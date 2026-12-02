//! 词表：新建词条、修改分类 / 特征 / 别名 / 蕴含关系与弃用、镜像，
//! 以及名称解析。

use std::collections::HashSet;

use descrit_domain::{
    MirrorChange, MirrorError, ReferenceCategory, TermCategory, TermId, TermTrait, VocabularyId,
    class_reaches, in_verbatim_list, mirror_change, near_key, patch_deprecation,
    validate_term_name,
};

use crate::issues::IssueChanges;
use crate::{
    App, AppError, AppResult, Event, MemberRef, ReferenceTermRecord, ReferenceVocabularyRecord,
    StoreError, TermRecord, Tx,
};

// ---------- 名称解析 ----------

/// 名称解析命中的步骤。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResolveStep {
    /// 1. 资源库词条名
    Name,
    /// 2. 资源库别名
    Alias,
    /// 3. 参考词条与资源库词条等价（人工：已启用的参考词库按优先顺序；提供方：该模型的参考词库）
    Equivalent,
    /// 4. 提供方输出：解析结果已弃用且有替代 → 替代词条
    Replaced,
}

/// 名称解析的上下文。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolveContext {
    /// 人工提交（含接受提议）与解析接口
    Human,
    /// 提供方输出（标注任务）
    Provider { model_id: String },
}

/// 名称解析：提交、标注任务（与 dev-seed）都经过它（解析接口与补全是只读查询，在 descrit-query 中按同样的
/// 顺序报告数据）。一个事务内建一个：参考词库在建立时读取一次。
///
/// | 步骤 | 人工提交 | 提供方输出 |
/// | --- | --- | --- |
/// | 1 | 资源库词条名 | 同左 |
/// | 2 | 资源库别名 | 同左 |
/// | 3 | 已启用的参考词库（按顺序）中同名、与资源库词条等价的参考词条 → 该资源库词条 | 该模型的参考词库中的 |
/// | 4 | —（保留已弃用的词条，由人决定） | 已弃用且有替代 → 替代词条 |
/// | 5 | 新建资源库词条（`new_term` 给出分类与特征） | 只有自动填充时新建 |
///
/// 映射为 exclude 的参考词条不参与第 3 步与新词条的分类。
pub(crate) struct Resolver {
    context: ResolveContext,
    /// 人工：已启用的参考词库（按优先顺序）；提供方：该模型的参考词库（不论是否启用，没有登记时为空）
    vocabularies: Vec<ReferenceVocabularyRecord>,
    /// 全部参考词库（接受提议时取提议所属提供方的参考词库，不论是否启用）
    all: Vec<ReferenceVocabularyRecord>,
}

impl Resolver {
    pub(crate) fn human(tx: &mut dyn Tx) -> AppResult<Self> {
        let all = tx.reference_vocabularies()?;
        Ok(Self {
            context: ResolveContext::Human,
            vocabularies: all.iter().filter(|v| v.enabled).cloned().collect(),
            all,
        })
    }

    pub(crate) fn provider(tx: &mut dyn Tx, model_id: &str) -> AppResult<Self> {
        let all = tx.reference_vocabularies()?;
        Ok(Self {
            context: ResolveContext::Provider {
                model_id: model_id.to_string(),
            },
            vocabularies: all
                .iter()
                .filter(|v| v.origin.model_id() == Some(model_id))
                .cloned()
                .collect(),
            all,
        })
    }

    /// 模型标签表登记成的参考词库（接受提议时新词条的分类先看它）。
    pub(crate) fn model_vocabulary(&self, model_id: &str) -> Option<VocabularyId> {
        self.all
            .iter()
            .find(|v| v.origin.model_id() == Some(model_id))
            .map(|v| v.id)
    }

    /// `vocabularies` 中名称为 `name`、映射不是 exclude 的参考词条，按 `vocabularies` 的顺序，带映射后的分类。
    fn references<'a>(
        tx: &mut dyn Tx,
        vocabularies: impl IntoIterator<Item = &'a ReferenceVocabularyRecord>,
        name: &str,
    ) -> AppResult<
        Vec<(
            &'a ReferenceVocabularyRecord,
            ReferenceTermRecord,
            ReferenceCategory,
        )>,
    > {
        let vocabularies: Vec<&ReferenceVocabularyRecord> = vocabularies.into_iter().collect();
        if vocabularies.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<VocabularyId> = vocabularies.iter().map(|v| v.id).collect();
        let found = tx.reference_terms_named(name, &ids)?;
        let mut out = Vec::new();
        for v in vocabularies {
            for r in found.iter().filter(|r| r.vocabulary == v.id) {
                let mapped = v.category_map.get(&r.source_category);
                if mapped != ReferenceCategory::Exclude {
                    out.push((v, r.clone(), mapped));
                }
            }
        }
        Ok(out)
    }

    /// 步骤 1–4：名称解析为已有的资源库词条；None 表示需要新建（步骤 5）。
    pub(crate) fn existing(
        &self,
        tx: &mut dyn Tx,
        name: &str,
    ) -> AppResult<Option<(TermRecord, ResolveStep)>> {
        let found = if let Some(t) = tx.term_by_name(name)? {
            Some((t, ResolveStep::Name))
        } else if let Some(t) = tx.term_by_alias(name)? {
            Some((t, ResolveStep::Alias))
        } else {
            let mut equivalent = None;
            for (_, r, _) in Self::references(tx, &self.vocabularies, name)? {
                if let Some(t) = pick_equivalent(tx.library_equivalents(r.id)?) {
                    equivalent = Some((t, ResolveStep::Equivalent));
                    break;
                }
            }
            equivalent
        };
        let Some((term, step)) = found else {
            return Ok(None);
        };
        if matches!(self.context, ResolveContext::Provider { .. })
            && let Some(replacement) = replacement(tx, &term)?
        {
            return Ok(Some((replacement, ResolveStep::Replaced)));
        }
        Ok(Some((term, step)))
    }

    /// 步骤 5：新词条的分类与特征。`preferred` 为本次提交接受的提议所属提供方的参考词库（人工提交时）：
    /// 先看它，再看已启用的参考词库（按顺序；提供方输出时只看该模型的参考词库），取第一个具体分类，
    /// exclude 与 unknown 跳过，都没有时为 unknown。名称在给出分类的参考词库（没有分类时为最先含有它的参考词库）
    /// 的 verbatim 名单中时带 verbatim 特征。
    pub(crate) fn new_term(
        &self,
        tx: &mut dyn Tx,
        name: &str,
        preferred: Option<VocabularyId>,
    ) -> AppResult<(TermCategory, Vec<TermTrait>)> {
        let preferred = preferred.and_then(|id| self.all.iter().find(|v| v.id == id));
        let order = preferred.into_iter().chain(
            self.vocabularies
                .iter()
                .filter(|v| Some(v.id) != preferred.map(|p| p.id)),
        );
        let candidates = Self::references(tx, order, name)?;
        let chosen = candidates.iter().find(|(_, _, c)| c.is_concrete());
        let category = descrit_domain::new_term_category(candidates.iter().map(|(_, _, c)| *c));
        let source = chosen
            .or(candidates.first())
            .map(|(v, _, _)| *v)
            .or(preferred)
            .or_else(|| match self.context {
                ResolveContext::Provider { .. } => self.vocabularies.first(),
                ResolveContext::Human => None,
            });
        let traits = if source.is_some_and(|v| in_verbatim_list(v.verbatim_list.as_deref(), name)) {
            vec![TermTrait::Verbatim]
        } else {
            Vec::new()
        };
        Ok((category, traits))
    }
}

/// 同一等价组中有多个资源库词条时（「统一」的对象）：不是已弃用的优先，其中取名称最小的（存储层已按名称
/// 排序）；都已弃用时取名称最小的（提供方输出随后在第 4 步换成它的替代）。
fn pick_equivalent(terms: Vec<TermRecord>) -> Option<TermRecord> {
    let i = terms.iter().position(|t| !t.deprecated).unwrap_or(0);
    terms.into_iter().nth(i)
}

/// 第 4 步：词条已弃用且有替代时返回替代词条（提供方输出）。替代词条本身不会是已弃用的（设置时校验，
/// 且仍是替代的词条不能弃用），所以只换一次；没有替代时保持原样。
fn replacement(tx: &mut dyn Tx, term: &TermRecord) -> AppResult<Option<TermRecord>> {
    match (term.deprecated, term.replaced_by) {
        (true, Some(r)) => Ok(tx.term(r)?),
        _ => Ok(None),
    }
}

/// 资源库词条所在等价类的资源库词条（不在组中时为空）。
pub(crate) fn class_members(tx: &mut dyn Tx, term: TermId) -> Result<Vec<TermId>, StoreError> {
    let Some(group) = tx.equivalence_group_of(MemberRef::Library(term))? else {
        return Ok(Vec::new());
    };
    Ok(tx
        .equivalence_members(group)?
        .into_iter()
        .filter_map(|m| match m {
            MemberRef::Library(t) => Some(t),
            MemberRef::Reference(_) => None,
        })
        .collect())
}

/// 按等价类的蕴含是否从 `from` 到达 `targets`（见 `descrit_domain::class_reaches`）。
pub(crate) fn class_path(
    tx: &mut dyn Tx,
    from: &[TermId],
    targets: &HashSet<TermId>,
) -> AppResult<bool> {
    // 两个回调都要读事务：经 RefCell 共享同一个可变借用
    let tx = std::cell::RefCell::new(tx);
    Ok(class_reaches(
        from,
        targets,
        |t| tx.borrow_mut().implied_terms(t),
        |t| class_members(*tx.borrow_mut(), t),
    )?)
}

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
    pub deprecated: Option<bool>,
    /// `Some(None)` 为 null（清除替代）
    pub replaced_by: Option<Option<TermId>>,
    /// `Some(None)` 为 null（清除双方的镜像）
    pub mirror_of: Option<Option<TermId>>,
    /// `Some(Some(v))` 为人工设置；`Some(None)` 回到默认规则
    pub localizable: Option<Option<bool>>,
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

    /// 修改分类、特征、别名、蕴含关系、弃用与替代、镜像。不能改名，也不能删除词条。弃用、镜像与蕴含都不改动
    /// 任何基准与提议。
    pub fn patch_term(&self, id: TermId, patch: TermPatch) -> AppResult<()> {
        let add = checked_names(&patch.add_aliases, "add_aliases")?;
        let mut tx = self.ports.store.begin()?;
        let term = tx
            .term(id)?
            .ok_or_else(|| AppError::NotFound(format!("term {id}")))?;
        // 已是某个实体的身份词条时，分类必须仍与实体的 kind 对应（先解除关联）
        if let (Some(category), Some(entity)) = (patch.category, term.entity)
            && let Some(e) = tx.entity(entity)?
            && !e.kind.accepts(category)
        {
            return Err(AppError::EntityConflict {
                message: format!(
                    "term {id} is an identity term of {} entity {entity}; category {} does not match",
                    e.kind.as_str(),
                    category.as_str()
                ),
                entity,
            });
        }
        if patch.category.is_some() || patch.traits.is_some() {
            tx.update_term(
                id,
                patch.category.unwrap_or(term.category),
                patch.traits.as_deref().unwrap_or(&term.traits),
            )?;
        }
        if let Some(localizable) = patch.localizable {
            tx.set_term_localizable(id, localizable)?;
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
            // 成环（按等价类计算）：从新的蕴含目标出发能回到本词条所在的类；目标与本词条等价也算（类蕴含自身）
            let mut own: HashSet<TermId> = class_members(tx.as_mut(), id)?.into_iter().collect();
            own.insert(id);
            if class_path(tx.as_mut(), implies, &own)? {
                return Err(AppError::Conflict(format!(
                    "implications of term {id} would form a cycle (computed by equivalence class)"
                )));
            }
            tx.set_implications(id, implies)?;
        }
        if patch.deprecated.is_some() || patch.replaced_by.is_some() {
            patch_term_deprecation(tx.as_mut(), &term, patch.deprecated, patch.replaced_by)?;
        }
        if let Some(mirror_of) = patch.mirror_of {
            patch_term_mirror(tx.as_mut(), &term, mirror_of)?;
        }
        // 分类改变：unknown_terms 的条件随之变化
        let issues = match patch.category {
            Some(c) if c != term.category => {
                self.sync_issues(tx.as_mut(), &IssueChanges::terms([id]))?
            }
            _ => Default::default(),
        };
        tx.commit()?;
        self.publish(Event::TermsChanged);
        self.publish_issue_effects(&issues, &[]);
        Ok(())
    }
}

/// 弃用与替代（契约 `patchTerm`）：规则见 `descrit_domain::patch_deprecation`；替代词条必须存在、不能已弃用
/// （400）；仍是别的词条的替代时不能弃用（409，先改那些词条的替代）。
fn patch_term_deprecation(
    tx: &mut dyn Tx,
    term: &TermRecord,
    deprecated: Option<bool>,
    replaced_by: Option<Option<TermId>>,
) -> AppResult<()> {
    let current = term.deprecation();
    let next = patch_deprecation(term.id, current, deprecated, replaced_by)
        .map_err(|e| invalid_at("replaced_by".into(), e.to_string()))?;
    if next == current {
        return Ok(());
    }
    if let Some(r) = next.replaced_by {
        let target = tx
            .term(r)?
            .ok_or_else(|| invalid_at("replaced_by".into(), format!("term {r} does not exist")))?;
        if target.deprecated {
            return Err(invalid_at(
                "replaced_by".into(),
                format!("term {r} is deprecated"),
            ));
        }
    }
    if next.deprecated && !current.deprecated {
        let dependents = tx.terms_replaced_by(term.id)?;
        if let Some(first) = dependents.first() {
            return Err(AppError::Conflict(format!(
                "term {} is the replacement of term {first}; change that replacement first",
                term.id
            )));
        }
    }
    tx.set_term_deprecation(term.id, next)?;
    Ok(())
}

/// 镜像（契约 `patchTerm`）：对称维护，规则见 `descrit_domain::mirror_change`；目标不存在或是自身为 400；
/// 任一方已有其它镜像、或两者在同一个等价组中为 409。
fn patch_term_mirror(
    tx: &mut dyn Tx,
    term: &TermRecord,
    mirror_of: Option<TermId>,
) -> AppResult<()> {
    let target_current = match mirror_of {
        Some(m) if m != term.id => {
            tx.term(m)?
                .ok_or_else(|| invalid_at("mirror_of".into(), format!("term {m} does not exist")))?
                .mirror_of
        }
        _ => None,
    };
    match mirror_change(term.id, term.mirror_of, mirror_of, target_current) {
        Ok(MirrorChange::Keep) => {}
        Ok(MirrorChange::Pair { a, b }) => {
            let group = tx.equivalence_group_of(MemberRef::Library(a))?;
            if group.is_some() && group == tx.equivalence_group_of(MemberRef::Library(b))? {
                return Err(AppError::Conflict(format!(
                    "terms {a} and {b} are equivalent and cannot be mirrors of each other"
                )));
            }
            tx.set_term_mirror(a, Some(b))?;
            tx.set_term_mirror(b, Some(a))?;
        }
        Ok(MirrorChange::Unpair { a, b }) => {
            tx.set_term_mirror(a, None)?;
            if tx.term(b)?.is_some_and(|t| t.mirror_of == Some(a)) {
                tx.set_term_mirror(b, None)?;
            }
        }
        Err(MirrorError::SelfMirror) => {
            return Err(invalid_at(
                "mirror_of".into(),
                "a term cannot be its own mirror",
            ));
        }
        Err(MirrorError::Taken { term, mirror_of }) => {
            return Err(AppError::Conflict(format!(
                "term {term} is already the mirror of term {mirror_of}; clear it first"
            )));
        }
    }
    Ok(())
}
