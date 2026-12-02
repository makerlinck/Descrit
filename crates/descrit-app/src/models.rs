//! 标注提供方与模型：可用性、重新扫描、空闲卸载、同步的测试推理。

use std::time::Instant;

use descrit_domain::{
    AssetId, ExecutionProvider, MediaType, PROVIDER_WD14, ProposalKind, Rating, RatingScores,
    RemoteProviderProblem, llm_provider_id, region_provider_id,
};

use crate::{
    App, AppError, AppResult, Event, MediaErrorKind, ModelRegistry, RgbaImage, TagCategory,
};

/// 标注提供方（契约 `Annotator`）。
#[derive(Clone, Debug, PartialEq)]
pub struct Annotator {
    pub provider: String,
    /// 可以作为自动填充主来源的类型
    pub kinds: Vec<ProposalKind>,
    /// builtin:wd14 在推理运行库可用且至少有一个可用模型时为 true；llm:* 与 region:* 在没有引用凭据、或引用的凭据
    /// 存在时为 true（不表示服务连得上）
    pub available: bool,
    pub problem: Option<RemoteProviderProblem>,
    /// llm:* 为上游的模型 id；其余为 None
    pub model: Option<String>,
}

/// 测试推理的一个标签。
#[derive(Clone, Debug, PartialEq)]
pub struct ModelTestTag {
    pub name: String,
    pub category: TagCategory,
    pub confidence: f64,
}

/// 测试推理的结果（契约 `ModelTestResult`）。
#[derive(Clone, Debug, PartialEq)]
pub struct ModelTest {
    pub execution_provider: ExecutionProvider,
    /// 本次加载会话的耗时；已常驻时为 0
    pub load_ms: f64,
    /// 预处理与推理的耗时
    pub run_ms: f64,
    /// 不低于默认阈值的标签，按置信度降序，至多 50 个
    pub tags: Vec<ModelTestTag>,
    pub rating: Rating,
    pub scores: RatingScores,
}

/// 测试推理最多返回的标签数。
const TEST_TAGS: usize = 50;
/// 内置合成测试图的边长。
const SYNTHETIC_SIZE: u32 = 448;

/// 内置的合成测试图：中性灰底加一个色块，只用来证明加载与推理可用。
fn synthetic_image() -> RgbaImage {
    let n = SYNTHETIC_SIZE;
    let mut pixels = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let block = (n / 4..n * 3 / 4).contains(&x) && (n / 3..n * 2 / 3).contains(&y);
            let rgb = if block {
                [200, 40, 40]
            } else {
                [128, 128, 128]
            };
            pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    RgbaImage {
        width: n,
        height: n,
        pixels,
    }
}

impl App {
    /// 标注提供方及其可用性。
    /// 标注提供方：builtin:wd14，各 LLM 提供方的各个模型（`llm:<提供方>/<key>`，按 id 升序），各区域提供方
    /// （`region:<名称>`，按 id 升序）。
    pub fn annotators(&self) -> AppResult<Vec<Annotator>> {
        let registry = self.ports.models.registry();
        let available = registry.runtime.available()
            && registry
                .models
                .iter()
                .any(|m| registry.problem(m).is_none());
        let mut out = vec![Annotator {
            provider: PROVIDER_WD14.to_string(),
            kinds: vec![ProposalKind::Tags, ProposalKind::Rating],
            available,
            problem: None,
            model: None,
        }];
        let mut tx = self.ports.store.begin()?;
        let llm = tx.llm_providers()?;
        let region = tx.region_providers()?;
        drop(tx);
        let mut models = Vec::new();
        for p in llm {
            let problem = self.problem_of(p.credential.as_deref())?;
            for m in p.models {
                models.push(Annotator {
                    provider: llm_provider_id(&p.name, &m.key),
                    kinds: vec![ProposalKind::Nl],
                    available: problem.is_none(),
                    problem,
                    model: Some(m.model),
                });
            }
        }
        models.sort_by(|a, b| a.provider.cmp(&b.provider));
        out.extend(models);
        let mut regions = Vec::new();
        for p in region {
            let problem = self.problem_of(p.credential.as_deref())?;
            regions.push(Annotator {
                provider: region_provider_id(&p.name),
                kinds: vec![ProposalKind::Items],
                available: problem.is_none(),
                problem,
                model: None,
            });
        }
        regions.sort_by(|a, b| a.provider.cmp(&b.provider));
        out.extend(regions);
        Ok(out)
    }

    /// 最近一次扫描的模型注册表。
    pub fn model_registry(&self) -> ModelRegistry {
        self.ports.models.registry()
    }

    /// 重新扫描模型目录，并把新的或变化了的标签表登记为参考词库（`register_model_references`）。
    pub fn rescan_models(&self) -> AppResult<ModelRegistry> {
        let registry = self.ports.models.rescan();
        self.publish(Event::SettingsChanged);
        self.register_model_references()?;
        Ok(registry)
    }

    /// 卸载空闲的模型会话（调度器定期调用）。
    pub fn unload_idle_models(&self) {
        let unloaded = self.ports.models.unload_idle();
        if !unloaded.is_empty() {
            tracing::info!(models = ?unloaded, "unloaded idle model sessions");
            self.publish(Event::SettingsChanged);
        }
    }

    /// 同步的测试推理：按需加载模型，对资源（省略时为内置的合成测试图）推理一次。不写入任何提议或基准。
    pub fn test_model(&self, model_id: &str, asset: Option<&AssetId>) -> AppResult<ModelTest> {
        let registry = self.ports.models.registry();
        let model = registry
            .get(model_id)
            .ok_or_else(|| AppError::NotFound(format!("model {model_id}")))?;
        if let Some(problem) = registry.problem(model) {
            return Err(AppError::ModelUnavailable {
                problem,
                message: format!("model {model_id} is unavailable"),
            });
        }
        let thresholds = model.thresholds;
        let source: Option<(AssetId, MediaType)> = match asset {
            Some(id) => {
                let mut tx = self.ports.store.begin()?;
                let (media, _) = tx
                    .asset_media(id)?
                    .ok_or_else(|| AppError::NotFound(format!("asset {id}")))?;
                Some((id.clone(), media))
            }
            None => None,
        };
        let image = match source {
            Some((id, media)) => self
                .ports
                .decoder
                .decode(&self.ports.cas.path(&id), media)
                .map_err(|e| match e.kind {
                    MediaErrorKind::TooLarge => {
                        AppError::Invalid(format!("image is too large: {e}"))
                    }
                    MediaErrorKind::Unreadable => {
                        AppError::Invalid(format!("cannot decode image: {e}"))
                    }
                })?,
            None => synthetic_image(),
        };
        let loaded = self.ports.models.session(model_id)?;
        if loaded.load_ms.is_some() {
            self.publish(Event::SettingsChanged);
        }
        let session = loaded.session;
        let started = Instant::now();
        let input = session.prepare(&image)?;
        let output = session.infer(&input)?;
        let run_ms = started.elapsed().as_secs_f64() * 1000.0;
        let mut tags: Vec<ModelTestTag> = session
            .tags()
            .tags
            .iter()
            .zip(&output.scores)
            .filter_map(|(tag, score)| {
                let threshold = match tag.category {
                    TagCategory::General => thresholds.general,
                    TagCategory::Character => thresholds.character,
                };
                let confidence = descrit_domain::round_confidence(f64::from(*score));
                (f64::from(*score) >= threshold).then(|| ModelTestTag {
                    name: tag.name.clone(),
                    category: tag.category,
                    confidence,
                })
            })
            .collect();
        tags.sort_by(|a, b| {
            b.confidence
                .total_cmp(&a.confidence)
                .then_with(|| a.name.cmp(&b.name))
        });
        tags.truncate(TEST_TAGS);
        let scores = output.rating.rounded();
        Ok(ModelTest {
            execution_provider: session.execution_provider(),
            load_ms: loaded.load_ms.unwrap_or(0.0),
            run_ms,
            tags,
            rating: scores.top().0,
            scores,
        })
    }
}
