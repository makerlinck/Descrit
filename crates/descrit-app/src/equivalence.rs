//! 等价关系（M2b 计划 §3.4.4；契约 `addEquivalence`、`removeEquivalence`）：记录与移除。只是词表层面的记录，
//! 不改动任何基准与修订；筛选、补全与名称解析读取这些数据。

use std::collections::HashSet;

use descrit_domain::{EquivalenceGroupId, MemberFacts, MergeConflict, TermId, merge_conflict};

use crate::references::remove_equivalence_member;
use crate::vocabulary::class_path;
use crate::{App, AppError, AppResult, Event, MemberRef, Tx};

/// 成员存在时返回它的约束事实；不存在时 404。
fn facts(tx: &mut dyn Tx, member: MemberRef) -> AppResult<MemberFacts> {
    match member {
        MemberRef::Library(t) => {
            let term = tx
                .term(t)?
                .ok_or_else(|| AppError::NotFound(format!("term {t}")))?;
            Ok(MemberFacts::Library {
                term: t,
                entity: term.entity,
                mirror_of: term.mirror_of,
            })
        }
        MemberRef::Reference(r) => {
            let rt = tx
                .reference_term(r)?
                .ok_or_else(|| AppError::NotFound(format!("reference term {r}")))?;
            Ok(MemberFacts::Reference {
                vocabulary: rt.vocabulary,
            })
        }
    }
}

/// 成员所在组的全部成员；不在组中时只有它自己。
fn side(
    tx: &mut dyn Tx,
    member: MemberRef,
) -> AppResult<(Option<EquivalenceGroupId>, Vec<MemberRef>)> {
    match tx.equivalence_group_of(member)? {
        Some(g) => Ok((Some(g), tx.equivalence_members(g)?)),
        None => Ok((None, vec![member])),
    }
}

fn describe(member: MemberRef) -> String {
    match member {
        MemberRef::Library(t) => format!("term {t}"),
        MemberRef::Reference(r) => format!("reference term {r}"),
    }
}

fn library(members: &[MemberRef]) -> Vec<TermId> {
    members
        .iter()
        .filter_map(|m| match m {
            MemberRef::Library(t) => Some(*t),
            MemberRef::Reference(_) => None,
        })
        .collect()
}

impl App {
    /// 记录 a ≡ b：两者所在的组合并（对称、可传递）。a 与 b 相同为 400，不存在为 404；已在同一组时不变；合并后
    /// 违反约束为 409（每个参考词库至多一个成员、资源库词条不能关联到不同实体或互为镜像、按等价类的蕴含不能成环）。
    /// 返回合并后的组。
    pub fn add_equivalence(&self, a: MemberRef, b: MemberRef) -> AppResult<EquivalenceGroupId> {
        if a == b {
            return Err(AppError::Invalid("a and b must be different terms".into()));
        }
        let mut tx = self.ports.store.begin()?;
        facts(tx.as_mut(), a)?;
        facts(tx.as_mut(), b)?;
        let (ga, members_a) = side(tx.as_mut(), a)?;
        let (gb, members_b) = side(tx.as_mut(), b)?;
        if let (Some(x), Some(y)) = (ga, gb)
            && x == y
        {
            return Ok(x);
        }
        let mut all = Vec::with_capacity(members_a.len() + members_b.len());
        for m in members_a.iter().chain(&members_b) {
            all.push(facts(tx.as_mut(), *m)?);
        }
        match merge_conflict(&all) {
            None => {}
            Some(MergeConflict::SameVocabulary(vocabulary)) => {
                return Err(AppError::VocabularyConflict {
                    message: MergeConflict::SameVocabulary(vocabulary).message(),
                    vocabulary,
                });
            }
            Some(c @ MergeConflict::Entities { entity, .. }) => {
                return Err(AppError::EntityConflict {
                    message: c.message(),
                    entity,
                });
            }
            Some(c) => return Err(AppError::Conflict(c.message())),
        }
        // 按等价类的蕴含：合并前两个类之间（任一方向）可达，合并后就成环
        let (lib_a, lib_b) = (library(&members_a), library(&members_b));
        let set = |v: &[TermId]| v.iter().copied().collect::<HashSet<TermId>>();
        if !lib_a.is_empty()
            && !lib_b.is_empty()
            && (class_path(tx.as_mut(), &lib_a, &set(&lib_b))?
                || class_path(tx.as_mut(), &lib_b, &set(&lib_a))?)
        {
            return Err(AppError::Conflict(
                "the merged group would form an implication cycle (computed by equivalence class)"
                    .into(),
            ));
        }
        let now = self.ports.clock.now();
        let group = match (ga, gb) {
            (Some(g), other) => {
                for m in &members_b {
                    tx.delete_equivalence_member(*m)?;
                    tx.insert_equivalence_member(g, *m)?;
                }
                if let Some(other) = other {
                    tx.delete_equivalence_group(other)?;
                }
                g
            }
            (None, Some(g)) => {
                tx.insert_equivalence_member(g, a)?;
                g
            }
            (None, None) => {
                let g = EquivalenceGroupId(self.ports.ids.ulid());
                tx.insert_equivalence_group(g, now)?;
                tx.insert_equivalence_member(g, a)?;
                tx.insert_equivalence_member(g, b)?;
                g
            }
        };
        tx.touch_equivalence_group(group, now)?;
        tx.commit()?;
        self.publish(Event::TermsChanged);
        Ok(group)
    }

    /// 把成员移出它所在的组；组只剩一个成员时解散。成员不存在为 404，不在任何组中为 409。返回剩下的组
    /// （已解散时为 None）。
    pub fn remove_equivalence(&self, member: MemberRef) -> AppResult<Option<EquivalenceGroupId>> {
        let mut tx = self.ports.store.begin()?;
        facts(tx.as_mut(), member)?;
        let Some(group) = tx.equivalence_group_of(member)? else {
            return Err(AppError::Conflict(format!(
                "{} is not in any equivalence group",
                describe(member)
            )));
        };
        remove_equivalence_member(tx.as_mut(), member)?;
        let remaining = !tx.equivalence_members(group)?.is_empty();
        if remaining {
            tx.touch_equivalence_group(group, self.ports.clock.now())?;
        }
        tx.commit()?;
        self.publish(Event::TermsChanged);
        Ok(remaining.then_some(group))
    }
}
