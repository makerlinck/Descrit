//! 服务端保存的设置：自动填充来源（契约 `Settings`）。

use descrit_domain::{AutofillSettings, ProposalKind, valid_provider_id};

use crate::{App, AppError, AppResult, Event, Tx};

/// `settings` 表中自动填充来源的键。
pub const AUTOFILL_KEY: &str = "autofill";

/// 读取自动填充来源；没有保存过时为默认值（tags 与 rating 为 builtin:wd14）。
pub fn read_autofill(tx: &mut dyn Tx) -> AppResult<AutofillSettings> {
    match tx.setting(AUTOFILL_KEY)? {
        Some(json) => serde_json::from_str(&json)
            .map_err(|e| AppError::Internal(format!("invalid stored autofill settings: {e}"))),
        None => Ok(AutofillSettings::default()),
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

impl App {
    /// 只修改提供的字段。提供方必须是支持该类型的标注提供方（不要求当前可用），否则 400。
    pub fn patch_settings(&self, patch: AutofillPatch) -> AppResult<AutofillSettings> {
        let annotators = self.annotators();
        let fields = [
            (ProposalKind::Tags, patch.tags),
            (ProposalKind::Rating, patch.rating),
            (ProposalKind::Nl, patch.nl),
            (ProposalKind::Items, patch.items),
        ];
        for (kind, value) in &fields {
            if let Some(Some(provider)) = value {
                let supported = valid_provider_id(provider)
                    && annotators
                        .iter()
                        .any(|a| a.provider == provider && a.kinds.contains(kind));
                if !supported {
                    return Err(AppError::InvalidAt {
                        path: format!("autofill.{}", kind.as_str()),
                        message: format!("{provider} is not an annotator for {}", kind.as_str()),
                    });
                }
            }
        }
        let mut tx = self.ports.store.begin()?;
        let mut settings = read_autofill(tx.as_mut())?;
        for (kind, value) in fields {
            if let Some(provider) = value {
                settings.set(kind, provider);
            }
        }
        let json = serde_json::to_string(&settings).expect("settings serialize");
        tx.set_setting(AUTOFILL_KEY, &json)?;
        tx.commit()?;
        self.publish(Event::SettingsChanged);
        Ok(settings)
    }
}
