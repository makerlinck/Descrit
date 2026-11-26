//! 实体与固有属性（M2b 计划 §3.4.3；契约 `createEntity`、`patchEntity`、`deleteEntity`）。
//!
//! - 身份词条：分类必须与 kind 对应（400）；一个词条至多是一个实体的身份词条（409，`details.entity_id`）；
//!   同一等价组中的资源库词条不能关联到不同的实体（记录等价时由等价用例检查，这里检查反方向：409）；
//! - 固有属性：任意分类（可以已弃用），不得是本实体的身份词条（400），至多 500 个；整体替换；
//! - 删除：解除身份词条的关联、删除固有属性列表；词条与基准都不变。
//!
//! 都不改动基准，不影响问题队列。

use std::collections::HashSet;

use descrit_domain::{
    EntityId, EntityKind, TermId, validate_entity_lists, validate_entity_name, validate_note,
};

use crate::vocabulary::class_members;
use crate::{App, AppError, AppResult, EntityRecord, Event, Tx};

/// 新建实体（契约 `EntityCreate`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityCreate {
    pub kind: EntityKind,
    pub name: String,
    pub note: Option<String>,
    /// 身份词条
    pub terms: Vec<TermId>,
    pub intrinsics: Vec<TermId>,
}

/// 修改实体（契约 `EntityPatch`）；None 表示不修改。kind 不能修改。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EntityPatch {
    pub name: Option<String>,
    /// `Some(None)` 为 null（清除备注）
    pub note: Option<Option<String>>,
    /// 整体替换
    pub terms: Option<Vec<TermId>>,
    /// 整体替换
    pub intrinsics: Option<Vec<TermId>>,
}

fn invalid_at(path: String, message: impl Into<String>) -> AppError {
    AppError::InvalidAt {
        path,
        message: message.into(),
    }
}

fn checked_note(note: Option<&str>) -> AppResult<Option<String>> {
    validate_note(note).map_err(|e| invalid_at("note".into(), e.to_string()))
}

/// 同一 kind 中名称已被别的实体使用时 409（`details.entity_id` 只用于词条已关联的情形，这里不带）。
fn check_name(
    tx: &mut dyn Tx,
    kind: EntityKind,
    name: &str,
    own: Option<EntityId>,
) -> AppResult<()> {
    if let Some(other) = tx.entity_named(kind, name)?
        && Some(other.id) != own
    {
        return Err(AppError::Conflict(format!(
            "a {} entity named {name:?} already exists ({})",
            kind.as_str(),
            other.id
        )));
    }
    Ok(())
}

/// 身份词条：存在、分类与 kind 对应（400）；没有关联到别的实体，且所在等价组中没有属于别的实体的资源库词条
/// （409，`details.entity_id` 为那个实体）。
fn check_identity_terms(
    tx: &mut dyn Tx,
    entity: EntityId,
    kind: EntityKind,
    terms: &[TermId],
) -> AppResult<()> {
    for (i, t) in terms.iter().enumerate() {
        let term = tx
            .term(*t)?
            .ok_or_else(|| invalid_at(format!("terms[{i}]"), format!("term {t} does not exist")))?;
        if !kind.accepts(term.category) {
            return Err(invalid_at(
                format!("terms[{i}]"),
                format!(
                    "term {t} is {}; identity terms of {} entities must be {}",
                    term.category.as_str(),
                    kind.as_str(),
                    kind.identity_category().as_str()
                ),
            ));
        }
    }
    for t in terms {
        let term = tx.term(*t)?.expect("checked");
        if let Some(other) = term.entity
            && other != entity
        {
            return Err(AppError::EntityConflict {
                message: format!("term {t} is already an identity term of entity {other}"),
                entity: other,
            });
        }
        for member in class_members(tx, *t)? {
            if member == *t {
                continue;
            }
            if let Some(other) = tx.term(member)?.and_then(|m| m.entity)
                && other != entity
            {
                return Err(AppError::EntityConflict {
                    message: format!(
                        "term {t} is equivalent to term {member}, an identity term of entity {other}"
                    ),
                    entity: other,
                });
            }
        }
    }
    Ok(())
}

/// 固有属性：词条存在（400）。
fn check_intrinsics(tx: &mut dyn Tx, intrinsics: &[TermId]) -> AppResult<()> {
    for (i, t) in intrinsics.iter().enumerate() {
        if tx.term(*t)?.is_none() {
            return Err(invalid_at(
                format!("intrinsics[{i}]"),
                format!("term {t} does not exist"),
            ));
        }
    }
    Ok(())
}

/// 把身份词条整体替换为 `terms`：不在其中的旧词条解除关联。
fn link_terms(tx: &mut dyn Tx, entity: EntityId, terms: &[TermId]) -> AppResult<()> {
    let keep: HashSet<TermId> = terms.iter().copied().collect();
    for old in tx.entity_terms(entity)? {
        if !keep.contains(&old) {
            tx.set_term_entity(old, None)?;
        }
    }
    for t in terms {
        tx.set_term_entity(*t, Some(entity))?;
    }
    Ok(())
}

impl App {
    fn publish_entity_change(&self) {
        self.publish(Event::EntitiesChanged);
        // Term.entity 随之变化
        self.publish(Event::TermsChanged);
    }

    /// 新建实体。名称去掉首尾空白，同一 kind 内唯一（409）。
    pub fn create_entity(&self, req: EntityCreate) -> AppResult<EntityId> {
        let name = validate_entity_name(&req.name)?;
        let note = checked_note(req.note.as_deref())?;
        validate_entity_lists(&req.terms, &req.intrinsics)?;
        let now = self.ports.clock.now();
        let id = EntityId(self.ports.ids.ulid());
        let mut tx = self.ports.store.begin()?;
        check_identity_terms(tx.as_mut(), id, req.kind, &req.terms)?;
        check_intrinsics(tx.as_mut(), &req.intrinsics)?;
        check_name(tx.as_mut(), req.kind, &name, None)?;
        tx.insert_entity(&EntityRecord {
            id,
            kind: req.kind,
            name,
            note,
            created_at: now,
            updated_at: now,
        })?;
        link_terms(tx.as_mut(), id, &req.terms)?;
        tx.set_entity_intrinsics(id, &req.intrinsics)?;
        tx.commit()?;
        self.publish_entity_change();
        Ok(id)
    }

    /// 修改名称、备注、身份词条与固有属性（后两者整体替换）。规则同 [`App::create_entity`]。
    pub fn patch_entity(&self, id: EntityId, patch: EntityPatch) -> AppResult<()> {
        let name = patch
            .name
            .as_deref()
            .map(validate_entity_name)
            .transpose()?;
        let note = match &patch.note {
            Some(n) => Some(checked_note(n.as_deref())?),
            None => None,
        };
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut entity = tx
            .entity(id)?
            .ok_or_else(|| AppError::NotFound(format!("entity {id}")))?;
        let terms = match &patch.terms {
            Some(t) => t.clone(),
            None => tx.entity_terms(id)?,
        };
        let intrinsics = match &patch.intrinsics {
            Some(i) => i.clone(),
            None => tx.entity_intrinsics(id)?,
        };
        validate_entity_lists(&terms, &intrinsics)?;
        if patch.terms.is_some() {
            check_identity_terms(tx.as_mut(), id, entity.kind, &terms)?;
        }
        if patch.intrinsics.is_some() {
            check_intrinsics(tx.as_mut(), &intrinsics)?;
        }
        if let Some(name) = name {
            check_name(tx.as_mut(), entity.kind, &name, Some(id))?;
            entity.name = name;
        }
        if let Some(note) = note {
            entity.note = note;
        }
        entity.updated_at = now;
        tx.update_entity(&entity)?;
        if patch.terms.is_some() {
            link_terms(tx.as_mut(), id, &terms)?;
        }
        if patch.intrinsics.is_some() {
            tx.set_entity_intrinsics(id, &intrinsics)?;
        }
        tx.commit()?;
        self.publish_entity_change();
        Ok(())
    }

    /// 删除实体：解除身份词条的关联并删除固有属性列表；词条与基准都不变。
    pub fn delete_entity(&self, id: EntityId) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        if tx.entity(id)?.is_none() {
            return Err(AppError::NotFound(format!("entity {id}")));
        }
        link_terms(tx.as_mut(), id, &[])?;
        tx.set_entity_intrinsics(id, &[])?;
        tx.delete_entity(id)?;
        tx.commit()?;
        self.publish_entity_change();
        Ok(())
    }
}
