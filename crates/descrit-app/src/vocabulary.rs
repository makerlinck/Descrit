//! 词表：新建词条、修改分类 / 特征 / 别名 / 蕴含关系（M2a 计划 §3.5.1）。

use std::collections::HashSet;

use descrit_domain::{TermCategory, TermId, TermTrait, near_key, validate_term_name};

use crate::{App, AppError, AppResult, Event, Tx};

/// 新建词条（契约 `TermCreate`）。
#[derive(Clone, Debug, PartialEq)]
pub struct TermCreate {
    pub name: String,
    pub category: TermCategory,
    pub traits: Vec<TermTrait>,
    pub aliases: Vec<String>,
    /// 用户已确认「确实新建」
    pub allow_near_duplicate: bool,
}

/// 修改词条（契约 `TermPatch`）；None 表示不修改。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TermPatch {
    pub category: Option<TermCategory>,
    /// 整体替换
    pub traits: Option<Vec<TermTrait>>,
    pub add_aliases: Vec<String>,
    pub remove_aliases: Vec<String>,
    /// 整体替换直接蕴含关系
    pub implies: Option<Vec<TermId>>,
}

fn invalid_at(path: String, message: impl Into<String>) -> AppError {
    AppError::InvalidAt {
        path,
        message: message.into(),
    }
}

/// 校验并去掉首尾空白；去掉空白后重复的名称为错误（契约 `uniqueItems`）。
fn checked_names(raw: &[String], field: &str) -> AppResult<Vec<String>> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for (i, r) in raw.iter().enumerate() {
        let name = validate_term_name(r)
            .map_err(|e| invalid_at(format!("{field}[{i}]"), e.to_string()))?;
        if !seen.insert(name.clone()) {
            return Err(invalid_at(
                format!("{field}[{i}]"),
                format!("duplicate name {name}"),
            ));
        }
        out.push(name);
    }
    Ok(out)
}

/// `name` 已是某个词条的名称或别名时返回该词条。
fn existing(tx: &mut dyn Tx, name: &str) -> AppResult<Option<TermId>> {
    if let Some(t) = tx.term_by_name(name)? {
        return Ok(Some(t.id));
    }
    Ok(tx.term_by_alias(name)?.map(|t| t.id))
}

impl App {
    /// 新建词条：同名（或与别名同名）→ `term_exists`；与已有词条名或别名近似重复且未允许 → `near_duplicate`。
    pub fn create_term(&self, req: TermCreate) -> AppResult<TermId> {
        let name =
            validate_term_name(&req.name).map_err(|e| invalid_at("name".into(), e.to_string()))?;
        let aliases = checked_names(&req.aliases, "aliases")?;
        if let Some(i) = aliases.iter().position(|a| *a == name) {
            return Err(invalid_at(
                format!("aliases[{i}]"),
                "an alias must differ from the term name",
            ));
        }
        let mut tx = self.ports.store.begin()?;
        if let Some(id) = existing(tx.as_mut(), &name)? {
            return Err(AppError::TermExists { name, term_id: id });
        }
        for alias in &aliases {
            if let Some(id) = existing(tx.as_mut(), alias)? {
                return Err(AppError::TermExists {
                    name: alias.clone(),
                    term_id: id,
                });
            }
        }
        if !req.allow_near_duplicate {
            let mut ids: Vec<TermId> = tx
                .terms_by_near_key(&near_key(&name))?
                .into_iter()
                .filter(|(term, alias)| alias.as_deref().unwrap_or(&term.name) != name)
                .map(|(term, _)| term.id)
                .collect();
            ids.sort();
            ids.dedup();
            if !ids.is_empty() {
                return Err(AppError::NearDuplicate {
                    name,
                    term_ids: ids,
                });
            }
        }
        let id = tx.insert_term(&name, req.category, &req.traits)?;
        for alias in &aliases {
            tx.insert_alias(alias, id)?;
        }
        tx.commit()?;
        self.publish(Event::TermsChanged);
        Ok(id)
    }

    /// 修改分类、特征、别名与蕴含关系。M2a 不能改名，也不能删除词条。
    pub fn patch_term(&self, id: TermId, patch: TermPatch) -> AppResult<()> {
        let add = checked_names(&patch.add_aliases, "add_aliases")?;
        let mut tx = self.ports.store.begin()?;
        let term = tx
            .term(id)?
            .ok_or_else(|| AppError::NotFound(format!("term {id}")))?;
        if patch.category.is_some() || patch.traits.is_some() {
            tx.update_term(
                id,
                patch.category.unwrap_or(term.category),
                patch.traits.as_deref().unwrap_or(&term.traits),
            )?;
        }
        for alias in &patch.remove_aliases {
            tx.delete_alias(alias, id)?;
        }
        let own: HashSet<String> = tx.term_aliases(id)?.into_iter().collect();
        for alias in &add {
            if own.contains(alias) {
                continue;
            }
            if let Some(other) = existing(tx.as_mut(), alias)? {
                return Err(AppError::TermExists {
                    name: alias.clone(),
                    term_id: other,
                });
            }
            tx.insert_alias(alias, id)?;
        }
        if let Some(implies) = &patch.implies {
            let mut seen = HashSet::new();
            for (i, target) in implies.iter().enumerate() {
                if *target == id {
                    return Err(invalid_at(
                        format!("implies[{i}]"),
                        "a term cannot imply itself",
                    ));
                }
                if !seen.insert(*target) {
                    return Err(invalid_at(
                        format!("implies[{i}]"),
                        format!("duplicate term {target}"),
                    ));
                }
                if tx.term(*target)?.is_none() {
                    return Err(invalid_at(
                        format!("implies[{i}]"),
                        format!("term {target} does not exist"),
                    ));
                }
            }
            // 成环：从新的蕴含目标出发能回到本词条
            if tx.implied_closure(implies)?.contains(&id) {
                return Err(AppError::Conflict(format!(
                    "implications of term {id} would form a cycle"
                )));
            }
            tx.set_implications(id, implies)?;
        }
        tx.commit()?;
        self.publish(Event::TermsChanged);
        Ok(())
    }
}
