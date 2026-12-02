//! 提示词预设的用例（docs/05 §6.4）：列出与读取预设（内置预设来自程序，用户预设来自存储）、新建、改名、删除
//! 用户预设与保存新版本；标注任务提交时校验引用、每次开始执行时解析为具体的版本与正文。

use descrit_domain::prompt::{
    BUILTIN_NAME, PresetId, PromptPreset, PromptPurpose, PromptRef, PromptVersion, ResolvedPrompt,
    body_sha256, normalize_preset_name, normalize_prompt_body,
};
use descrit_domain::{Timestamp, UserPresetId};

use crate::{App, AppError, AppResult, Event, Tx};

/// 一个预设与它的全部版本（契约 `PromptPreset`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptPresetView {
    pub preset_id: PresetId,
    pub purpose: PromptPurpose,
    pub name: String,
    pub builtin: bool,
    /// 按版本号降序
    pub versions: Vec<PromptVersion>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

/// 列表中的一项（契约 `PromptPresetSummary`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptPresetSummary {
    pub preset_id: PresetId,
    pub purpose: PromptPurpose,
    pub name: String,
    pub builtin: bool,
    pub latest: PromptVersion,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

fn builtin_view(purpose: PromptPurpose) -> PromptPresetView {
    PromptPresetView {
        preset_id: purpose.builtin(),
        purpose,
        name: BUILTIN_NAME.into(),
        builtin: true,
        versions: vec![PromptVersion::builtin(purpose)],
        created_at: None,
        updated_at: None,
    }
}

fn user_view(preset: PromptPreset, versions: Vec<PromptVersion>) -> PromptPresetView {
    PromptPresetView {
        preset_id: PresetId::User(preset.id),
        purpose: preset.purpose,
        name: preset.name,
        builtin: false,
        versions,
        created_at: Some(preset.created_at),
        updated_at: Some(preset.updated_at),
    }
}

fn not_found(id: &str) -> AppError {
    AppError::NotFound(format!("prompt preset {id}"))
}

fn builtin_conflict(what: &str) -> AppError {
    AppError::Conflict(format!(
        "the built-in prompt preset is read-only and cannot be {what}"
    ))
}

fn invalid(path: &str, message: String) -> AppError {
    AppError::InvalidAt {
        path: path.into(),
        message,
    }
}

/// 用户预设的 id（内置预设与不合法的 id 由调用方处理）。
fn parse_id(id: &str) -> AppResult<PresetId> {
    PresetId::parse(id).map_err(|_| not_found(id))
}

/// 同一用途中名称已被占用（含内置预设的名称；`except` 为改名的预设自己）。
fn name_taken(
    tx: &mut dyn Tx,
    purpose: PromptPurpose,
    name: &str,
    except: Option<UserPresetId>,
) -> AppResult<bool> {
    if name == BUILTIN_NAME {
        return Ok(true);
    }
    Ok(tx
        .prompt_presets(Some(purpose))?
        .iter()
        .any(|p| p.name == name && Some(p.id) != except))
}

/// 解析引用：预设或版本不存在时为 None。version 为 None 时取最新版本。
pub(crate) fn resolve_prompt(
    tx: &mut dyn Tx,
    purpose: PromptPurpose,
    prompt: &PromptRef,
) -> AppResult<Option<ResolvedPrompt>> {
    let (preset_purpose, version) = match prompt.preset {
        PresetId::Builtin(p) => {
            let v = PromptVersion::builtin(p);
            let found = prompt.version.is_none_or(|n| n == v.version);
            (p, found.then_some(v))
        }
        PresetId::User(id) => match tx.prompt_preset(id)? {
            None => return Ok(None),
            Some(p) => {
                let v = match prompt.version {
                    None => tx.latest_prompt_version(id)?,
                    Some(n) => tx.prompt_version(id, n)?,
                };
                (p.purpose, v)
            }
        },
    };
    if preset_purpose != purpose {
        return Ok(None);
    }
    Ok(version.map(|v| ResolvedPrompt {
        purpose,
        preset: prompt.preset,
        version: v.version,
        body: v.body,
        sha256: v.sha256,
    }))
}

impl App {
    /// 预设（每种用途内置预设在前，其余按名称升序），每项带最新版本。
    pub fn prompt_presets(
        &self,
        purpose: Option<PromptPurpose>,
    ) -> AppResult<Vec<PromptPresetSummary>> {
        let mut tx = self.ports.store.begin()?;
        let users = tx.prompt_presets(purpose)?;
        let mut out = Vec::new();
        for p in PromptPurpose::ALL
            .into_iter()
            .filter(|p| purpose.is_none_or(|x| x == *p))
        {
            let b = builtin_view(p);
            out.push(PromptPresetSummary {
                preset_id: b.preset_id,
                purpose: p,
                name: b.name,
                builtin: true,
                latest: b.versions.into_iter().next().expect("builtin version"),
                created_at: None,
                updated_at: None,
            });
            for u in users.iter().filter(|u| u.purpose == p) {
                let latest = tx.latest_prompt_version(u.id)?.ok_or_else(|| {
                    AppError::Internal(format!("prompt preset {} has no versions", u.id))
                })?;
                out.push(PromptPresetSummary {
                    preset_id: PresetId::User(u.id),
                    purpose: p,
                    name: u.name.clone(),
                    builtin: false,
                    latest,
                    created_at: Some(u.created_at),
                    updated_at: Some(u.updated_at),
                });
            }
        }
        Ok(out)
    }

    /// 一个预设与它的全部版本；不存在（含 id 不合法）时 NotFound。
    pub fn prompt_preset(&self, id: &str) -> AppResult<PromptPresetView> {
        match parse_id(id)? {
            PresetId::Builtin(p) => Ok(builtin_view(p)),
            PresetId::User(uid) => {
                let mut tx = self.ports.store.begin()?;
                self.user_preset(tx.as_mut(), uid)?
                    .ok_or_else(|| not_found(id))
            }
        }
    }

    fn user_preset(
        &self,
        tx: &mut dyn Tx,
        id: UserPresetId,
    ) -> AppResult<Option<PromptPresetView>> {
        let Some(preset) = tx.prompt_preset(id)? else {
            return Ok(None);
        };
        let versions = tx.prompt_versions(id)?;
        Ok(Some(user_view(preset, versions)))
    }

    /// 新建用户预设（版本 1）。名称或正文不合法：InvalidAt（`name` / `body`）；同一用途中名称已存在：Conflict。
    pub fn create_prompt_preset(
        &self,
        purpose: PromptPurpose,
        name: &str,
        body: &str,
    ) -> AppResult<PromptPresetView> {
        let name = normalize_preset_name(name).map_err(|m| invalid("name", m))?;
        let body = normalize_prompt_body(body).map_err(|m| invalid("body", m))?;
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        if name_taken(tx.as_mut(), purpose, &name, None)? {
            return Err(AppError::Conflict(format!(
                "a {} prompt preset named {name} already exists",
                purpose.as_str()
            )));
        }
        let preset = PromptPreset {
            id: UserPresetId(self.ports.ids.ulid()),
            purpose,
            name,
            created_at: now,
            updated_at: now,
        };
        tx.put_prompt_preset(&preset)?;
        tx.insert_prompt_version(
            preset.id,
            &PromptVersion {
                version: 1,
                sha256: body_sha256(&body),
                body,
                created_at: Some(now),
            },
        )?;
        let view = self
            .user_preset(tx.as_mut(), preset.id)?
            .expect("just inserted");
        tx.commit()?;
        self.publish(Event::PromptsChanged);
        Ok(view)
    }

    /// 改名（不产生版本）。内置预设、同一用途中名称已存在：Conflict。
    pub fn rename_prompt_preset(&self, id: &str, name: &str) -> AppResult<PromptPresetView> {
        let uid = match parse_id(id)? {
            PresetId::Builtin(_) => return Err(builtin_conflict("renamed")),
            PresetId::User(uid) => uid,
        };
        let name = normalize_preset_name(name).map_err(|m| invalid("name", m))?;
        let mut tx = self.ports.store.begin()?;
        let Some(mut preset) = tx.prompt_preset(uid)? else {
            return Err(not_found(id));
        };
        if preset.name == name {
            return Ok(self.user_preset(tx.as_mut(), uid)?.expect("exists"));
        }
        if name_taken(tx.as_mut(), preset.purpose, &name, Some(uid))? {
            return Err(AppError::Conflict(format!(
                "a {} prompt preset named {name} already exists",
                preset.purpose.as_str()
            )));
        }
        preset.name = name;
        preset.updated_at = self.ports.clock.now();
        tx.put_prompt_preset(&preset)?;
        let view = self.user_preset(tx.as_mut(), uid)?.expect("exists");
        tx.commit()?;
        self.publish(Event::PromptsChanged);
        Ok(view)
    }

    /// 删除用户预设（连同全部版本）。不检查引用：引用它的标注任务在下一次开始执行时失败（prompt_not_found）。
    pub fn delete_prompt_preset(&self, id: &str) -> AppResult<()> {
        let uid = match parse_id(id)? {
            PresetId::Builtin(_) => return Err(builtin_conflict("deleted")),
            PresetId::User(uid) => uid,
        };
        let mut tx = self.ports.store.begin()?;
        if !tx.delete_prompt_preset(uid)? {
            return Err(not_found(id));
        }
        tx.commit()?;
        self.publish(Event::PromptsChanged);
        Ok(())
    }

    /// 保存新版本：规范化后的正文与最新版本相同时不产生版本（返回 false），否则版本号为最新 + 1（返回 true）。
    pub fn save_prompt_version(&self, id: &str, body: &str) -> AppResult<(PromptPresetView, bool)> {
        let uid = match parse_id(id)? {
            PresetId::Builtin(_) => return Err(builtin_conflict("changed")),
            PresetId::User(uid) => uid,
        };
        let body = normalize_prompt_body(body).map_err(|m| invalid("body", m))?;
        let mut tx = self.ports.store.begin()?;
        let Some(mut preset) = tx.prompt_preset(uid)? else {
            return Err(not_found(id));
        };
        let latest = tx.latest_prompt_version(uid)?;
        if latest.as_ref().is_some_and(|l| l.body == body) {
            return Ok((self.user_preset(tx.as_mut(), uid)?.expect("exists"), false));
        }
        let now = self.ports.clock.now();
        tx.insert_prompt_version(
            uid,
            &PromptVersion {
                version: latest.map_or(1, |l| l.version + 1),
                sha256: body_sha256(&body),
                body,
                created_at: Some(now),
            },
        )?;
        preset.updated_at = now;
        tx.put_prompt_preset(&preset)?;
        let view = self.user_preset(tx.as_mut(), uid)?.expect("exists");
        tx.commit()?;
        self.publish(Event::PromptsChanged);
        Ok((view, true))
    }
}
