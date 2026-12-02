//! 等价关系与词条的弃用、镜像（契约 `addEquivalence`、`patchTerm`）。
//!
//! 等价组是一组指同一个东西的词条（资源库词条或参考词条），对称、可传递：记录 a ≡ b 时两者所在的组合并。
//! 蕴含关系按等价类计算：X 蕴含 Y 视为 X 所在的类蕴含 Y 所在的类（不在任何组中的词条自成一类）。这里只有
//! 纯规则；读取词条与组的数据由调用方以回调或事实列表提供。

use std::collections::HashSet;

use crate::{BaselineContent, BaselineItem, DomainError, EntityId, NlLink, TermId, VocabularyId};

/// 合并约束要用到的成员事实。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberFacts {
    Library {
        term: TermId,
        /// 本词条是其身份词条的实体
        entity: Option<EntityId>,
        mirror_of: Option<TermId>,
    },
    Reference {
        vocabulary: VocabularyId,
    },
}

/// 合并后的组违反的约束（契约 `addEquivalence` 的 409）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeConflict {
    /// 同一个参考词库在组中有两个成员（一对一）
    SameVocabulary(VocabularyId),
    /// 两个资源库词条关联到不同的实体；`entity` 是 b 关联的实体（合并的另一方，契约 409 的 `details.entity_id`）
    Entities {
        a: TermId,
        b: TermId,
        entity: EntityId,
    },
    /// 两个资源库词条互为镜像
    Mirrors { a: TermId, b: TermId },
}

impl MergeConflict {
    pub fn message(&self) -> String {
        match self {
            Self::SameVocabulary(v) => format!(
                "the group would contain two members of reference vocabulary {v} (at most one each)"
            ),
            Self::Entities { a, b, entity } => {
                format!(
                    "terms {a} and {b} are identity terms of different entities ({b}: {entity})"
                )
            }
            Self::Mirrors { a, b } => {
                format!("terms {a} and {b} are mirrors of each other and cannot be equivalent")
            }
        }
    }
}

/// 合并后的组（两个组的全部成员）违反的第一个约束；没有时为 None。两个组各自都满足约束，所以只需检查并集。
pub fn merge_conflict(members: &[MemberFacts]) -> Option<MergeConflict> {
    let mut vocabularies = HashSet::new();
    let mut library: Vec<(TermId, Option<EntityId>, Option<TermId>)> = Vec::new();
    for m in members {
        match m {
            MemberFacts::Reference { vocabulary } => {
                if !vocabularies.insert(*vocabulary) {
                    return Some(MergeConflict::SameVocabulary(*vocabulary));
                }
            }
            MemberFacts::Library {
                term,
                entity,
                mirror_of,
            } => library.push((*term, *entity, *mirror_of)),
        }
    }
    for (i, (a, ea, ma)) in library.iter().enumerate() {
        for (b, eb, mb) in &library[i + 1..] {
            if let (Some(x), Some(y)) = (ea, eb)
                && x != y
            {
                return Some(MergeConflict::Entities {
                    a: *a,
                    b: *b,
                    entity: *y,
                });
            }
            if *ma == Some(*b) || *mb == Some(*a) {
                return Some(MergeConflict::Mirrors { a: *a, b: *b });
            }
        }
    }
    None
}

/// 按等价类的蕴含是否从 `from` 到达 `targets`：从 `from` 中的词条出发，每到一个词条先展开到它所在等价类的全部
/// 资源库词条（`class(t)`，不在组中时为空或只含它自己），再沿它直接蕴含的词条（`implied(t)`）前进。
/// `from` 展开后就与 `targets` 相交也算到达（类蕴含自身，即长度为 1 的环）。
///
/// - 修改蕴含（`patchTerm` 的 implies）：新的直接蕴含 L 能到达本词条的类时成环；
/// - 记录等价：两个组的资源库词条之间（任一方向）可达时，合并后的类成环。
pub fn class_reaches<E>(
    from: &[TermId],
    targets: &HashSet<TermId>,
    mut implied: impl FnMut(TermId) -> Result<Vec<TermId>, E>,
    mut class: impl FnMut(TermId) -> Result<Vec<TermId>, E>,
) -> Result<bool, E> {
    /// 访问 `t` 与它的同类成员，返回其中是否有目标。
    fn visit<E>(
        t: TermId,
        targets: &HashSet<TermId>,
        seen: &mut HashSet<TermId>,
        stack: &mut Vec<TermId>,
        class: &mut impl FnMut(TermId) -> Result<Vec<TermId>, E>,
    ) -> Result<bool, E> {
        if !seen.insert(t) {
            return Ok(false);
        }
        stack.push(t);
        let mut hit = targets.contains(&t);
        for m in class(t)? {
            if seen.insert(m) {
                hit |= targets.contains(&m);
                stack.push(m);
            }
        }
        Ok(hit)
    }
    let mut seen = HashSet::new();
    let mut stack = Vec::new();
    for t in from {
        if visit(*t, targets, &mut seen, &mut stack, &mut class)? {
            return Ok(true);
        }
    }
    while let Some(t) = stack.pop() {
        for next in implied(t)? {
            if visit(next, targets, &mut seen, &mut stack, &mut class)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// 词条的弃用状态。不变量：`replaced_by` 只在已弃用时有值，且不是自身。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deprecation {
    pub deprecated: bool,
    pub replaced_by: Option<TermId>,
}

/// `patchTerm` 的 `deprecated` / `replaced_by`（None 表示请求中没有这个字段；`replaced_by` 为 `Some(None)` 表示
/// null）。返回修改后的状态：
/// - replaced_by 只能在（修改后）已弃用时设置，不得是自身（400）；
/// - 取消弃用时 replaced_by 一并清除；
/// - 只改 deprecated 为 true、不给 replaced_by 时保留已有的替代（之前没有弃用时没有替代）。
///
/// 替代词条必须存在、不能已弃用，以及「仍是别的词条的替代时不能弃用」由调用方检查（需要读取其它词条）。
pub fn patch_deprecation(
    term: TermId,
    current: Deprecation,
    deprecated: Option<bool>,
    replaced_by: Option<Option<TermId>>,
) -> Result<Deprecation, DomainError> {
    let now_deprecated = deprecated.unwrap_or(current.deprecated);
    if !now_deprecated {
        if let Some(Some(_)) = replaced_by {
            return Err(DomainError::Invalid(
                "replaced_by can only be set on a deprecated term".into(),
            ));
        }
        return Ok(Deprecation::default());
    }
    let replaced_by = replaced_by.unwrap_or(current.replaced_by);
    if replaced_by == Some(term) {
        return Err(DomainError::Invalid(
            "a term cannot be replaced by itself".into(),
        ));
    }
    Ok(Deprecation {
        deprecated: true,
        replaced_by,
    })
}

/// 镜像的修改（对称维护）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorChange {
    /// 不变
    Keep,
    /// 设置 a、b 互为镜像
    Pair { a: TermId, b: TermId },
    /// 解除 a、b 的镜像
    Unpair { a: TermId, b: TermId },
}

/// 镜像的修改违反的约束。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorError {
    /// 镜像为自身（400）
    SelfMirror,
    /// 一方已有其它镜像（409），`term` 为已有其它镜像的那一方
    Taken { term: TermId, mirror_of: TermId },
}

/// `patchTerm` 的 `mirror_of`：`term` 当前的镜像为 `current`，目标词条当前的镜像为 `target_current`
/// （`patch` 为 None 即 null 时不用）。设置 A 的镜像为 B 时 B 的镜像也设为 A；任一方已有其它镜像时冲突；
/// null 清除双方。与等价组的约束（互为镜像的词条不能等价）由调用方检查。
pub fn mirror_change(
    term: TermId,
    current: Option<TermId>,
    patch: Option<TermId>,
    target_current: Option<TermId>,
) -> Result<MirrorChange, MirrorError> {
    let Some(target) = patch else {
        return Ok(match current {
            Some(b) => MirrorChange::Unpair { a: term, b },
            None => MirrorChange::Keep,
        });
    };
    if target == term {
        return Err(MirrorError::SelfMirror);
    }
    if current == Some(target) {
        return Ok(MirrorChange::Keep);
    }
    if let Some(other) = current {
        return Err(MirrorError::Taken {
            term,
            mirror_of: other,
        });
    }
    if let Some(other) = target_current {
        return Err(MirrorError::Taken {
            term: target,
            mirror_of: other,
        });
    }
    Ok(MirrorChange::Pair { a: term, b: target })
}

/// 名称换成代表词条后去重（保留第一次出现的位置）。
fn unify_names(names: &[String], others: &HashSet<&str>, representative: &str) -> Vec<String> {
    let mut seen = HashSet::with_capacity(names.len());
    let mut out = Vec::with_capacity(names.len());
    for n in names {
        let name = if others.contains(n.as_str()) {
            representative
        } else {
            n.as_str()
        };
        if seen.insert(name) {
            out.push(name.to_string());
        }
    }
    out
}

/// 「统一资源库中的词条记录」对一个基准内容的改写：tags、各条目的 terms 与 NL 片段链接的 terms 中
/// `others` 的名称换成 `representative`，换完后已存在的保留靠前的位置（之后的去掉）；NL、链接的区间、rating 与
/// 条目的其它字段不变。内容中没有 `others` 时返回 None（不需要改写）。
pub fn unify_content(
    content: &BaselineContent,
    others: &[&str],
    representative: &str,
) -> Option<BaselineContent> {
    let others: HashSet<&str> = others
        .iter()
        .copied()
        .filter(|o| *o != representative)
        .collect();
    let hit = |names: &[String]| names.iter().any(|n| others.contains(n.as_str()));
    if !hit(&content.tags)
        && !content.items.iter().any(|i| hit(&i.terms))
        && !content.nl_links.iter().any(|l| hit(&l.terms))
    {
        return None;
    }
    Some(BaselineContent {
        tags: unify_names(&content.tags, &others, representative),
        nl: content.nl.clone(),
        nl_links: content
            .nl_links
            .iter()
            .map(|l| NlLink {
                terms: unify_names(&l.terms, &others, representative),
                ..l.clone()
            })
            .collect(),
        rating: content.rating,
        items: content
            .items
            .iter()
            .map(|item| BaselineItem {
                terms: unify_names(&item.terms, &others, representative),
                ..item.clone()
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::convert::Infallible;

    use super::*;

    /// 测试中用一个字母代表实体
    fn entity(e: &str) -> EntityId {
        EntityId(ulid::Ulid(u128::from(e.as_bytes()[0])))
    }

    fn lib(t: i64, entity: Option<&str>, mirror: Option<i64>) -> MemberFacts {
        let entity = entity.map(self::entity);
        MemberFacts::Library {
            term: TermId(t),
            entity,
            mirror_of: mirror.map(TermId),
        }
    }

    fn reference(v: u128) -> MemberFacts {
        MemberFacts::Reference {
            vocabulary: VocabularyId(ulid::Ulid(v)),
        }
    }

    #[test]
    fn merge_constraints_table() {
        let v1 = VocabularyId(ulid::Ulid(1));
        let cases: Vec<(&str, Vec<MemberFacts>, Option<MergeConflict>)> = vec![
            ("空组", vec![], None),
            (
                "不同参考词库各一个",
                vec![reference(1), reference(2), lib(1, None, None)],
                None,
            ),
            (
                "同一参考词库两个",
                vec![reference(1), lib(1, None, None), reference(1)],
                Some(MergeConflict::SameVocabulary(v1)),
            ),
            (
                "多个资源库词条（统一的对象）",
                vec![lib(1, None, None), lib(2, None, None), lib(3, None, None)],
                None,
            ),
            (
                "同一实体",
                vec![lib(1, Some("e"), None), lib(2, Some("e"), None)],
                None,
            ),
            (
                "一个有实体、一个没有",
                vec![lib(1, Some("e"), None), lib(2, None, None)],
                None,
            ),
            (
                "不同实体",
                vec![
                    lib(1, Some("e"), None),
                    lib(2, None, None),
                    lib(3, Some("f"), None),
                ],
                Some(MergeConflict::Entities {
                    a: TermId(1),
                    b: TermId(3),
                    entity: entity("f"),
                }),
            ),
            (
                "互为镜像",
                vec![lib(1, None, Some(2)), lib(2, None, Some(1))],
                Some(MergeConflict::Mirrors {
                    a: TermId(1),
                    b: TermId(2),
                }),
            ),
            (
                "镜像在组外",
                vec![lib(1, None, Some(9)), lib(2, None, Some(8))],
                None,
            ),
            (
                "只有一方记着镜像（另一方在后面）",
                vec![lib(5, None, None), lib(6, None, Some(5))],
                Some(MergeConflict::Mirrors {
                    a: TermId(5),
                    b: TermId(6),
                }),
            ),
        ];
        for (name, members, expected) in cases {
            assert_eq!(merge_conflict(&members), expected, "{name}");
        }
    }

    /// 图：蕴含边（from → to）与等价类（组内的资源库词条）。
    struct Graph {
        edges: Vec<(i64, i64)>,
        classes: Vec<Vec<i64>>,
    }

    impl Graph {
        fn reaches(&self, from: &[i64], targets: &[i64]) -> bool {
            let implied: HashMap<i64, Vec<i64>> =
                self.edges.iter().fold(HashMap::new(), |mut m, (a, b)| {
                    m.entry(*a).or_default().push(*b);
                    m
                });
            let targets: HashSet<TermId> = targets.iter().map(|t| TermId(*t)).collect();
            let from: Vec<TermId> = from.iter().map(|t| TermId(*t)).collect();
            class_reaches::<Infallible>(
                &from,
                &targets,
                |t| {
                    Ok(implied
                        .get(&t.0)
                        .map(|v| v.iter().map(|x| TermId(*x)).collect())
                        .unwrap_or_default())
                },
                |t| {
                    Ok(self
                        .classes
                        .iter()
                        .find(|c| c.contains(&t.0))
                        .map(|c| c.iter().map(|x| TermId(*x)).collect())
                        .unwrap_or_default())
                },
            )
            .unwrap()
        }
    }

    #[test]
    fn class_level_reachability_table() {
        // (说明, 蕴含边, 等价类, from, targets, 期望)
        type Case = (
            &'static str,
            Vec<(i64, i64)>,
            Vec<Vec<i64>>,
            Vec<i64>,
            Vec<i64>,
            bool,
        );
        let cases: Vec<Case> = vec![
            ("没有边", vec![], vec![], vec![1], vec![2], false),
            ("直接", vec![(1, 2)], vec![], vec![1], vec![2], true),
            ("方向相反", vec![(2, 1)], vec![], vec![1], vec![2], false),
            (
                "间接",
                vec![(1, 3), (3, 4), (4, 2)],
                vec![],
                vec![1],
                vec![2],
                true,
            ),
            (
                "经过等价类：1→3，3≡5，5→2",
                vec![(1, 3), (5, 2)],
                vec![vec![3, 5]],
                vec![1],
                vec![2],
                true,
            ),
            (
                "没有等价时不经过",
                vec![(1, 3), (5, 2)],
                vec![],
                vec![1],
                vec![2],
                false,
            ),
            (
                "起点展开到类：1≡6，6→2",
                vec![(6, 2)],
                vec![vec![1, 6]],
                vec![1],
                vec![2],
                true,
            ),
            (
                "起点就与目标同类（自环）",
                vec![],
                vec![vec![1, 2]],
                vec![1],
                vec![2],
                true,
            ),
            (
                "到达目标的同类成员",
                vec![(1, 7)],
                vec![vec![7, 2]],
                vec![1],
                vec![2],
                true,
            ),
            (
                "环之外的分支不影响",
                vec![(1, 3), (3, 1), (4, 2)],
                vec![],
                vec![1],
                vec![2],
                false,
            ),
            ("多个起点", vec![(9, 2)], vec![], vec![1, 9], vec![2], true),
        ];
        for (name, edges, classes, from, targets, expected) in cases {
            let g = Graph { edges, classes };
            assert_eq!(g.reaches(&from, &targets), expected, "{name}");
        }
    }

    #[test]
    fn deprecation_patch_table() {
        let t = TermId(1);
        let r = TermId(2);
        let none = Deprecation::default();
        let dep = |by: Option<i64>| Deprecation {
            deprecated: true,
            replaced_by: by.map(TermId),
        };
        // (说明, 当前, deprecated, replaced_by, 期望；None 表示 400)
        type Case = (
            &'static str,
            Deprecation,
            Option<bool>,
            Option<Option<TermId>>,
            Option<Deprecation>,
        );
        let cases: Vec<Case> = vec![
            ("弃用", none, Some(true), None, Some(dep(None))),
            (
                "弃用并替代",
                none,
                Some(true),
                Some(Some(r)),
                Some(dep(Some(2))),
            ),
            ("没有弃用时设置替代", none, None, Some(Some(r)), None),
            (
                "取消弃用时同时设置替代",
                dep(None),
                Some(false),
                Some(Some(r)),
                None,
            ),
            (
                "已弃用时改替代",
                dep(Some(3)),
                None,
                Some(Some(r)),
                Some(dep(Some(2))),
            ),
            (
                "已弃用时清除替代",
                dep(Some(3)),
                None,
                Some(None),
                Some(dep(None)),
            ),
            (
                "再次弃用保留替代",
                dep(Some(3)),
                Some(true),
                None,
                Some(dep(Some(3))),
            ),
            (
                "取消弃用清除替代",
                dep(Some(3)),
                Some(false),
                None,
                Some(none),
            ),
            (
                "取消弃用并给 null",
                dep(Some(3)),
                Some(false),
                Some(None),
                Some(none),
            ),
            ("替代为自身", none, Some(true), Some(Some(t)), None),
            ("没有修改", none, None, None, Some(none)),
            (
                "没有弃用时 replaced_by 为 null",
                none,
                None,
                Some(None),
                Some(none),
            ),
        ];
        for (name, current, deprecated, replaced_by, expected) in cases {
            assert_eq!(
                patch_deprecation(t, current, deprecated, replaced_by).ok(),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn mirror_change_table() {
        let (a, b, c) = (TermId(1), TermId(2), TermId(3));
        type Case = (
            &'static str,
            Option<TermId>,
            Option<TermId>,
            Option<TermId>,
            Result<MirrorChange, MirrorError>,
        );
        let cases: Vec<Case> = vec![
            ("设置", None, Some(b), None, Ok(MirrorChange::Pair { a, b })),
            ("已是", Some(b), Some(b), Some(a), Ok(MirrorChange::Keep)),
            ("自身", None, Some(a), None, Err(MirrorError::SelfMirror)),
            (
                "本词条已有其它镜像",
                Some(c),
                Some(b),
                None,
                Err(MirrorError::Taken {
                    term: a,
                    mirror_of: c,
                }),
            ),
            (
                "目标已有其它镜像",
                None,
                Some(b),
                Some(c),
                Err(MirrorError::Taken {
                    term: b,
                    mirror_of: c,
                }),
            ),
            (
                "清除",
                Some(b),
                None,
                None,
                Ok(MirrorChange::Unpair { a, b }),
            ),
            ("没有镜像时清除", None, None, None, Ok(MirrorChange::Keep)),
        ];
        for (name, current, patch, target_current, expected) in cases {
            assert_eq!(
                mirror_change(a, current, patch, target_current),
                expected,
                "{name}"
            );
        }
    }
    /// 统一的改写：其它成员换成代表词条，重复时保留靠前的位置；条目的 terms 同样处理；没有其它成员时不改写。
    #[test]
    fn unify_content_table() {
        use crate::{ItemLabel, Rating};
        let item = |id: &str, terms: &[&str]| BaselineItem {
            id: id.into(),
            label: ItemLabel::Object,
            text: format!("text {id}"),
            content: None,
            bbox: [-1.0, -1.0, 1.0, 1.0],
            terms: terms.iter().map(|t| t.to_string()).collect(),
        };
        let content = |tags: &[&str], items: Vec<BaselineItem>| BaselineContent {
            tags: tags.iter().map(|t| t.to_string()).collect(),
            nl: Some("nl".into()),
            nl_links: Vec::new(),
            rating: Some(Rating::General),
            items,
        };
        let others = ["b", "c"];
        let cases: Vec<(&str, BaselineContent, Option<BaselineContent>)> = vec![
            (
                "换成代表词条，位置不变",
                content(&["x", "b", "y"], vec![]),
                Some(content(&["x", "a", "y"], vec![])),
            ),
            (
                "代表词条已在前面：去掉后面的",
                content(&["a", "x", "b"], vec![]),
                Some(content(&["a", "x"], vec![])),
            ),
            (
                "代表词条在后面：保留靠前的（被换掉的那个位置）",
                content(&["b", "x", "a"], vec![]),
                Some(content(&["a", "x"], vec![])),
            ),
            (
                "两个其它成员：只剩一个代表词条，在最靠前的位置",
                content(&["x", "c", "y", "b"], vec![]),
                Some(content(&["x", "a", "y"], vec![])),
            ),
            (
                "条目的 terms 同样处理，与 tags 各自去重",
                content(
                    &["a", "b", "c", "x"],
                    vec![
                        item("it_1", &["b", "x"]),
                        item("it_2", &["x", "a", "c"]),
                        item("it_3", &["x"]),
                    ],
                ),
                Some(content(
                    &["a", "x"],
                    vec![
                        item("it_1", &["a", "x"]),
                        item("it_2", &["x", "a"]),
                        item("it_3", &["x"]),
                    ],
                )),
            ),
            (
                "没有其它成员：不改写",
                content(&["a", "x"], vec![item("it_1", &["a"])]),
                None,
            ),
            (
                "只有条目中有（不合法的内容也照样改写，校验由写入口负责）",
                content(&["x"], vec![item("it_1", &["c"])]),
                Some(content(&["x"], vec![item("it_1", &["a"])])),
            ),
            ("空内容", content(&[], vec![]), None),
        ];
        for (name, input, want) in cases {
            assert_eq!(unify_content(&input, &others, "a"), want, "{name}");
        }
        // 代表词条本身出现在 others 中时忽略它
        assert_eq!(
            unify_content(&content(&["a", "x"], vec![]), &["a"], "a"),
            None
        );
        // NL 片段链接中的名称一并改写，区间不变
        let link = |span: [u32; 2], terms: &[&str]| NlLink {
            span,
            terms: terms.iter().map(|t| t.to_string()).collect(),
            item: None,
            origin: crate::LinkOrigin::Model,
        };
        let mut with_links = content(&["a", "b", "x"], vec![]);
        with_links.nl_links = vec![link([0, 2], &["b", "a"]), link([0, 1], &["x"])];
        let out = unify_content(&with_links, &others, "a").unwrap();
        assert_eq!(out.tags, ["a", "x"]);
        assert_eq!(
            out.nl_links,
            vec![link([0, 2], &["a"]), link([0, 1], &["x"])]
        );
    }
}
