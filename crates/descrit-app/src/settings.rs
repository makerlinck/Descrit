//! 服务端保存的设置：自动填充来源与 NL 门槛（契约 `Settings`）。

use descrit_domain::{AutofillSettings, NlGateSettings, ProposalKind, valid_provider_id};

use crate::{App, AppError, AppResult, Event, Tx};

/// `settings` 表中自动填充来源的键。
pub const AUTOFILL_KEY: &str = "autofill";
/// `settings` 表中 NL 门槛的键。
pub const NL_GATE_KEY: &str = "nl_gate";

/// 读取自动填充来源；没有保存过时为默认值（tags 与 rating 为 builtin:wd14）。
pub fn read_autofill(tx: &mut dyn Tx) -> AppResult<AutofillSettings> {
    match tx.setting(AUTOFILL_KEY)? {
        Some(json) => serde_json::from_str(&json)
            .map_err(|e| AppError::Internal(format!("invalid stored autofill settings: {e}"))),
        None => Ok(AutofillSettings::default()),
    }
}

/// 读取 NL 门槛；没有保存过时为默认值。
pub fn read_nl_gate(tx: &mut dyn Tx) -> AppResult<NlGateSettings> {
    match tx.setting(NL_GATE_KEY)? {
        Some(json) => serde_json::from_str(&json)
            .map_err(|e| AppError::Internal(format!("invalid stored nl_gate settings: {e}"))),
        None => Ok(NlGateSettings::default()),
    }
}

/// 修改自动填充来源：外层 None 表示不修改，`Some(None)` 表示「无」。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AutofillPatch {
    pub tags: Option<Option<String>>,
    pub rating: Option<Option<String>>,
    pub nl: Option<Option<String>>,
    pub items: Option<Option<String>>,
}

impl AutofillPatch {
    fn is_empty(&self) -> bool {
        self.tags.is_none() && self.rating.is_none() && self.nl.is_none() && self.items.is_none()
    }
}

/// 修改 NL 门槛：None 表示不修改。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NlGatePatch {
    pub min_chars: Option<u32>,
    pub max_chars: Option<u32>,
    pub max_unaligned_ratio: Option<f64>,
    pub min_reference_coverage: Option<f64>,
}

impl NlGatePatch {
    fn apply(&self, gate: &mut NlGateSettings) {
        if let Some(v) = self.min_chars {
            gate.min_chars = v;
        }
        if let Some(v) = self.max_chars {
            gate.max_chars = v;
        }
        if let Some(v) = self.max_unaligned_ratio {
            gate.max_unaligned_ratio = v;
        }
        if let Some(v) = self.min_reference_coverage {
            gate.min_reference_coverage = v;
        }
    }
}

/// 修改设置（契约 `SettingsPatch`）：None 表示不修改这一组。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsPatch {
    pub autofill: Option<AutofillPatch>,
    pub nl_gate: Option<NlGatePatch>,
}

/// 服务端保存的全部设置。
#[derive(Clone, Debug, PartialEq)]
pub struct AppSettings {
    pub autofill: AutofillSettings,
    pub nl_gate: NlGateSettings,
}

impl App {
    /// 只修改自动填充来源（见 [`App::update_settings`]）。
    pub fn patch_settings(&self, patch: AutofillPatch) -> AppResult<AutofillSettings> {
        Ok(self
            .update_settings(SettingsPatch {
                autofill: Some(patch),
                nl_gate: None,
            })?
            .autofill)
    }

    /// 只修改提供的字段：
    /// - autofill：提供方必须是支持该类型的标注提供方（不要求当前可用），否则 400；
    /// - nl_gate：合并后校验（各字段的范围，max_chars 不小于 min_chars），否则 400。
    ///
    /// 推送 settings.changed；autofill.nl 或 autofill.items 变化时另推送 llm_providers.changed 或
    /// region_providers.changed（提供方的 used_by 随之变化）。
    pub fn update_settings(&self, patch: SettingsPatch) -> AppResult<AppSettings> {
        if patch.autofill.as_ref().is_some_and(AutofillPatch::is_empty) {
            return Err(AppError::InvalidAt {
                path: "autofill".into(),
                message: "patch must contain at least one field".into(),
            });
        }
        let fields = patch.autofill.map(|a| {
            [
                (ProposalKind::Tags, a.tags),
                (ProposalKind::Rating, a.rating),
                (ProposalKind::Nl, a.nl),
                (ProposalKind::Items, a.items),
            ]
        });
        // 与保存、删除提供方互斥：校验时存在的提供方在写入前不会被删除
        let _guard = self.remote_guard();
        if let Some(fields) = &fields {
            let annotators = self.annotators()?;
            for (kind, value) in fields {
                if let Some(Some(provider)) = value {
                    let supported = valid_provider_id(provider)
                        && annotators
                            .iter()
                            .any(|a| a.provider == *provider && a.kinds.contains(kind));
                    if !supported {
                        return Err(AppError::InvalidAt {
                            path: format!("autofill.{}", kind.as_str()),
                            message: format!(
                                "{provider} is not an annotator for {}",
                                kind.as_str()
                            ),
                        });
                    }
                }
            }
        }
        let mut tx = self.ports.store.begin()?;
        let mut autofill = read_autofill(tx.as_mut())?;
        let before = autofill.clone();
        if let Some(fields) = fields {
            for (kind, value) in fields {
                if let Some(provider) = value {
                    autofill.set(kind, provider);
                }
            }
            let json = serde_json::to_string(&autofill).expect("settings serialize");
            tx.set_setting(AUTOFILL_KEY, &json)?;
        }
        let mut nl_gate = read_nl_gate(tx.as_mut())?;
        if let Some(p) = patch.nl_gate {
            p.apply(&mut nl_gate);
            nl_gate.validate()?;
            let json = serde_json::to_string(&nl_gate).expect("settings serialize");
            tx.set_setting(NL_GATE_KEY, &json)?;
        }
        tx.commit()?;
        self.publish(Event::SettingsChanged);
        if before.nl != autofill.nl {
            self.publish(Event::LlmProvidersChanged);
        }
        if before.items != autofill.items {
            self.publish(Event::RegionProvidersChanged);
        }
        Ok(AppSettings { autofill, nl_gate })
    }
}
