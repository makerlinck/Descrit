//! 开发用：写入合成资源行（不含文件），可选带基准、词表与提议，用于查询性能测试。
//!
//! 基准经 `BaselineCommitter` 写入（与提交用例同一条路径），所以投影、计数与 blob 与真实提交一致。

use std::collections::{HashSet, VecDeque};

use descrit_domain::{
    ACTOR_HUMAN, Asset, AssetId, AssetOrigin, AssetStatus, BaselineContent, BaselineItem,
    CommitKind, IMPORTER_LOCAL, ItemLabel, MediaType, PROVIDER_WD14, Proposal, ProposalEntry,
    ProposalId, ProposalKind, ProposalStatus, Rating, ReferenceSize, ReviewState, Source, SourceId,
    TermCategory, TermId,
};

use crate::baseline::{BaselineCommitter, init_baseline};
use crate::issues::IssueChanges;
use crate::vocabulary::Resolver;
use crate::{App, AppError, AppResult, Tx};

/// 每个事务写入的行数。
const BATCH: u64 = 10_000;
/// 合成词条数与蕴含关系数。
pub(crate) const SEED_TERMS: usize = 20_000;
const SEED_IMPLICATIONS: usize = 2_000;
/// 覆盖约一半资源的词条。
#[cfg(test)]
const SEED_COMMON_TERM: &str = "seed_t00000";

pub(crate) fn seed_term_name(i: usize) -> String {
    format!("seed_t{i:05}")
}

impl App {
    /// 写入 `count` 个合成资源（每个带一条来源记录），约 5% 在回收站中。`baselines` 为 true 时另外生成
    /// 2 万个词条（含 2 000 条蕴含关系）、70% 的资源有基准（草稿 40%，其中八分之一为 protected；verified 30%），
    /// 平均 25 个词条（Zipf 分布，其中一个词条覆盖约 50% 的资源）、0–3 个条目、带分级，10% 的资源有一条待审的
    /// tags 提议。返回写入的资源数。
    pub fn dev_seed(&self, count: u64, baselines: bool) -> AppResult<u64> {
        self.seed_assets(count, baselines, None)
    }

    /// [`App::dev_seed`] 的实现；`review` 为 `--review` 在写入资源时的附加部分（未知词条、verified 资源的待审
    /// 提议，以及收集入批的候选，见 `seed_review`）。
    pub(crate) fn seed_assets(
        &self,
        count: u64,
        baselines: bool,
        mut review: Option<&mut ReviewRows>,
    ) -> AppResult<u64> {
        let now = self.ports.clock.now();
        let nonce = self.ports.ids.ulid().0;
        let mut rng = SplitMix64(nonce as u64 ^ (nonce >> 64) as u64);
        let terms = if baselines {
            self.seed_terms(&mut rng)?
        } else {
            Vec::new()
        };
        let mut written = 0u64;
        while written < count {
            let n = BATCH.min(count - written);
            let mut tx = self.ports.store.begin()?;
            let mut trashed = Vec::new();
            let mut batch = Vec::with_capacity(n as usize);
            let mut used = std::collections::BTreeSet::new();
            for i in written..written + n {
                let r = rng.next();
                let id = AssetId::parse(&format!("{:032x}{:032x}", nonce, u128::from(i)))
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                let media = [MediaType::Jpeg, MediaType::Png, MediaType::Webp][(r % 3) as usize];
                let width = 256 + (r >> 8) as u32 % 3840;
                let height = 256 + (r >> 24) as u32 % 3840;
                // 导入时间分布在过去两年内
                let imported_at = now.add_millis(-(((r >> 32) % (2 * 365 * 86_400)) as i64 * 1000));
                let name = format!(
                    "seed/{:02}/img_{i:07}.{}",
                    i % 100,
                    ["jpg", "png", "webp"][(r % 3) as usize]
                );
                tx.insert_asset(&Asset {
                    id: id.clone(),
                    media,
                    byte_size: 20_000 + (r >> 40) % 8_000_000,
                    width,
                    height,
                    origin: AssetOrigin::Imported,
                    title: descrit_domain::default_title(&name),
                    imported_at,
                })?;
                let size = ReferenceSize { width, height };
                init_baseline(tx.as_mut(), &id, size)?;
                tx.insert_source(&Source {
                    id: SourceId(self.ports.ids.ulid()),
                    asset_id: id.clone(),
                    importer: IMPORTER_LOCAL.to_string(),
                    original_name: name,
                    original_path: None,
                    fetched_at: imported_at,
                })?;
                let mut state = None;
                if baselines {
                    let (changed, s) = self.seed_baseline(
                        tx.as_mut(),
                        &id,
                        size,
                        &terms,
                        &mut rng,
                        review.as_deref_mut(),
                    )?;
                    used.extend(changed);
                    state = s;
                }
                if r.is_multiple_of(20) {
                    trashed.push(id.clone());
                } else if let Some(rows) = review.as_deref_mut()
                    && state == Some(ReviewState::Draft)
                {
                    rows.drafts.push(id.clone());
                }
                batch.push(id);
            }
            tx.set_asset_status(&trashed, AssetStatus::Active, AssetStatus::Trashed, now)?;
            // 与真实路径相同：verified 且有待审提议的 active 资源开 pending_proposals 问题；usage 变化了的
            // unknown 词条开 unknown_terms 问题（合成词条都有分类，这里只是判断一次）
            if baselines {
                self.sync_issues(tx.as_mut(), &IssueChanges::assets(batch).with_terms(used))?;
            }
            tx.commit()?;
            written += n;
        }
        Ok(written)
    }

    /// 合成词条（已存在时复用）：分类按比例分布；蕴含关系只从编号大的指向编号小的，不会成环。
    fn seed_terms(&self, rng: &mut SplitMix64) -> AppResult<Vec<String>> {
        let names: Vec<String> = (0..SEED_TERMS).map(seed_term_name).collect();
        let mut tx = self.ports.store.begin()?;
        if tx.term_by_name(&names[0])?.is_some() {
            return Ok(names);
        }
        let mut ids: Vec<TermId> = Vec::with_capacity(SEED_TERMS);
        for (i, name) in names.iter().enumerate() {
            let category = match i % 50 {
                0..=39 => TermCategory::General,
                40..=44 => TermCategory::Character,
                45..=46 => TermCategory::Copyright,
                47..=48 => TermCategory::Artist,
                _ => TermCategory::Meta,
            };
            ids.push(tx.insert_term(name, category, &[])?);
        }
        let mut pairs = HashSet::new();
        while pairs.len() < SEED_IMPLICATIONS {
            let from = 1 + (rng.next() as usize) % (SEED_TERMS - 1);
            let to = (rng.next() as usize) % from;
            pairs.insert((from, to));
        }
        let mut by_from: Vec<(usize, Vec<TermId>)> = Vec::new();
        let mut sorted: Vec<(usize, usize)> = pairs.into_iter().collect();
        sorted.sort();
        for (from, to) in sorted {
            match by_from.last_mut() {
                Some((f, list)) if *f == from => list.push(ids[to]),
                _ => by_from.push((from, vec![ids[to]])),
            }
        }
        for (from, implied) in by_from {
            tx.set_implications(ids[from], &implied)?;
        }
        tx.commit()?;
        Ok(names)
    }

    /// 返回 usage 变化了的词条与写入后的审核状态（保持 empty 时为 None）。
    fn seed_baseline(
        &self,
        tx: &mut dyn Tx,
        asset: &AssetId,
        size: ReferenceSize,
        terms: &[String],
        rng: &mut SplitMix64,
        review: Option<&mut ReviewRows>,
    ) -> AppResult<(Vec<TermId>, Option<ReviewState>)> {
        let r = rng.next();
        let state = r % 100;
        if state >= 70 {
            return Ok((Vec::new(), None)); // 30% 保持 empty
        }
        let mut tags: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        // 常见词条覆盖约 50% 的资源（有基准的资源占 70%）
        if (r >> 8) % 100 < 71 {
            seen.insert(0);
            tags.push(terms[0].clone());
        }
        // 其余按 Zipf（s = 1，近似为对数均匀的秩）抽取，平均约 25 个
        let want = 15 + ((r >> 16) % 21) as usize;
        while tags.len() < want {
            let u = (rng.next() >> 11) as f64 / (1u64 << 53) as f64;
            let rank = ((terms.len() as f64).powf(u) as usize).clamp(1, terms.len() - 1);
            if seen.insert(rank) {
                tags.push(terms[rank].clone());
            }
        }
        // --review：未知词条（不在任何参考词库中）依次放进有基准的资源，每个名称被 1–5 个基准使用
        let review_mode = review.is_some();
        if let Some(name) = review.and_then(|rows| rows.unknown.pop_front()) {
            tags.push(name);
        }
        let (hw, hh) = (f64::from(size.width) / 2.0, f64::from(size.height) / 2.0);
        let items = (0..(r >> 24) % 4)
            .map(|k| BaselineItem {
                id: format!("it_{k}"),
                label: ItemLabel::Object,
                text: "a synthetic region".into(),
                content: None,
                bbox: [-hh / 2.0, -hw / 2.0, hh / 3.0, hw / 3.0],
                terms: tags.iter().take(2).cloned().collect(),
            })
            .collect();
        let content = BaselineContent {
            tags,
            nl: (r >> 28)
                .is_multiple_of(2)
                .then(|| "A synthetic description of the image.".to_string()),
            nl_links: Vec::new(),
            rating: Some(Rating::ALL[((r >> 30) % 4) as usize]),
            items,
        };
        // 草稿 40%（其中八分之一为 protected）、verified 30%
        let (kind, actor) = match state {
            0..=4 => (CommitKind::SaveDraft, ACTOR_HUMAN),
            5..=39 => (CommitKind::AutoFill, PROVIDER_WD14),
            _ => (CommitKind::Verify, ACTOR_HUMAN),
        };
        let current = tx
            .baseline(asset)?
            .ok_or_else(|| AppError::Internal(format!("baseline of {asset}")))?;
        let resolver = Resolver::human(tx)?;
        let prepared = BaselineCommitter::prepare(tx, &current, kind, &content, &resolver)?;
        let now = self.ports.clock.now();
        let written = BaselineCommitter::write(
            tx,
            &current,
            &prepared,
            actor,
            Vec::new(),
            now,
            &resolver,
            &Default::default(),
        )?;
        // 10% 的资源有一条待审的 tags 提议；--review 时 verified 的资源为 30%（产生约 9 000 个 pending_proposals 问题）
        let proposal = if review_mode && kind == CommitKind::Verify {
            (r >> 36) % 10 < 3
        } else {
            (r >> 36).is_multiple_of(10)
        };
        if proposal {
            let entries: Vec<ProposalEntry> = (0..3)
                .map(|k| {
                    ProposalEntry::add(
                        &terms[(terms.len() - 1 - k * 7) % terms.len()],
                        0.5 + k as f64 / 10.0,
                    )
                })
                .filter(|e| {
                    let tag = e.tag().expect("tag");
                    !prepared.content.tags.iter().any(|t| t == tag)
                })
                .collect();
            if !entries.is_empty() {
                tx.insert_proposal(&Proposal {
                    id: ProposalId(self.ports.ids.ulid()),
                    asset_id: asset.clone(),
                    provider: PROVIDER_WD14.into(),
                    provider_version: "seed@000000000000".into(),
                    params_hash: "seed".into(),
                    kind: ProposalKind::Tags,
                    payload_json: "{}".into(),
                    entries,
                    base_revision: written.record.revision,
                    status: ProposalStatus::Pending,
                    created_at: now,
                    closed_at: None,
                })?;
            }
        }
        Ok((written.usage_changed, Some(prepared.transition.state)))
    }
}

/// `--review` 在写入资源时的附加部分（见 `seed_review`）。
#[derive(Debug, Default)]
pub(crate) struct ReviewRows {
    /// 未知词条的用法（每个元素一次），依次放进有基准的资源
    pub unknown: VecDeque<String>,
    /// 写入的 active 草稿（批次的成员从中选）
    pub drafts: Vec<AssetId>,
}

/// 确定性的伪随机数（只用于生成测试数据）。
pub(crate) struct SplitMix64(pub u64);

impl SplitMix64 {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;
    use descrit_domain::{AssetStatus, ProposalStatus, ReviewState};

    #[test]
    fn seeds_rows_without_files() {
        let h = Harness::new();
        assert_eq!(h.app.dev_seed(250, false).unwrap(), 250);
        let state = h.state();
        assert_eq!(state.assets.len(), 250);
        assert_eq!(state.sources.len(), 250);
        assert_eq!(state.baselines.len(), 250, "每个资源都有基准行");
        assert!(state.cas.is_empty());
        assert!(
            state
                .assets
                .values()
                .any(|(_, s)| *s == AssetStatus::Trashed)
        );
        assert_eq!(h.app.dev_seed(10, false).unwrap(), 10, "再次写入不冲突");
    }

    #[test]
    fn seeds_baselines_terms_and_proposals() {
        let h = Harness::new();
        h.app.dev_seed(400, true).unwrap();
        let s = h.state();
        assert_eq!(s.terms.len(), super::SEED_TERMS);
        assert_eq!(s.implications.len(), super::SEED_IMPLICATIONS);
        let count = |st: ReviewState| {
            s.baselines
                .values()
                .filter(|b| b.review_state == st)
                .count()
        };
        let (draft, verified, empty) = (
            count(ReviewState::Draft),
            count(ReviewState::Verified),
            count(ReviewState::Empty),
        );
        assert_eq!(draft + verified + empty, 400);
        assert!((100..220).contains(&draft), "{draft}");
        assert!((70..170).contains(&verified), "{verified}");
        assert!(s.baselines.values().any(|b| b.protected));
        assert!(
            s.proposals
                .values()
                .any(|p| p.status == ProposalStatus::Pending)
        );
        let common = h.term_id(super::SEED_COMMON_TERM).unwrap();
        let share = h.usage(common) as f64 / 400.0;
        assert!((0.4..0.6).contains(&share), "{share}");
        h.app.dev_seed(10, true).unwrap();
        assert_eq!(h.state().terms.len(), super::SEED_TERMS, "词条复用");
    }
}
