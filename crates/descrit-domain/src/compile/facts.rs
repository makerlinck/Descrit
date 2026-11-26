//! 词条事实（plans/M3-datasets.md §3.4.4）：基准文档中只有名称，编译读到的词表信息都在这里。
//!
//! 编译任务每次开始执行（首次与续跑）时由 app 读取一次词表（[`VocabularyRows`]），用 [`FactTable::build`] 得到
//! 运行用的事实表，之后整个执行期间不变。每个资源的指纹只包含文档中出现的名称的事实（与运行级的
//! `rule_classes`），所以词表中与本资源无关的变化不影响缓存。
//!
//! 等价类：等价组中的资源库词条为一类（类的键为 `g:<group_id>`），不在组中的词条自成一类（`t:<term_id>`）。
//! 蕴含、身份词条与固有属性都按等价类计算：X 蕴含 Y 视为 X 所在的类蕴含 Y 所在的类；实体的身份词条或固有属性
//! 是某个类的成员时，整个类都算。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;
use serde_json::{Map, Value};

use super::{DeleteKind, EntitySelector, ProfileConfig, TagOrder};
use crate::{EntityId, EquivalenceGroupId, TermCategory, TermId};

/// 词表中的一个资源库词条（事实表的输入）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermRow {
    pub id: TermId,
    pub name: String,
    pub category: TermCategory,
    pub verbatim: bool,
    pub deprecated: bool,
    pub replaced_by: Option<TermId>,
    /// 本词条是其身份词条的实体
    pub entity: Option<EntityId>,
}

/// 编译读取的词表（app 经存储端口一次读出）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VocabularyRows {
    pub terms: Vec<TermRow>,
    /// (词条, 它直接蕴含的词条)
    pub implications: Vec<(TermId, TermId)>,
    /// 等价组中的资源库成员
    pub groups: Vec<(EquivalenceGroupId, TermId)>,
    /// 命名基准（`render.target_vocabulary`）的参考词库在各等价组中的成员名；没有命名基准时为空
    pub vocabulary_names: Vec<(EquivalenceGroupId, String)>,
    /// (实体, 固有属性词条)
    pub intrinsics: Vec<(EntityId, TermId)>,
}

/// 一个名称的词条事实，进入指纹（字段名与取值都稳定，修改语义时递增 `COMPILER_VERSION`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TermFacts {
    /// 删除规则 `category` 用的分类
    pub category: TermCategory,
    pub verbatim: bool,
    /// 等价类的键
    pub class: String,
    /// 本类（直接或间接）蕴含的其它类，升序
    pub implies: Vec<String>,
    /// 本类是其身份词条的实体
    pub identity_of: Option<EntityId>,
    /// 本类是其固有属性的实体，升序
    pub intrinsic_of: Vec<EntityId>,
    /// 弃用且有替代时，沿替代链（遇到环时停在环前）得到的词条名
    pub replaced_by: Option<String>,
    /// 命名基准下的输出名：替代后的词条所在等价组中命名基准参考词库的成员名（与当前名称相同时为 None）
    pub vocabulary_name: Option<String>,
    /// 输出的词条（替代后）的分类：category 排序用
    pub output_category: TermCategory,
    /// 输出的词条（替代后）带 verbatim 特征：不做字符转换
    pub output_verbatim: bool,
}

impl TermFacts {
    /// 资源库中没有这个名称时（正常情况下不会出现：基准中的名称都是资源库词条）的事实：unknown、自成一类。
    pub fn unknown(name: &str) -> Self {
        Self {
            category: TermCategory::Unknown,
            verbatim: false,
            class: format!("n:{name}"),
            implies: Vec::new(),
            identity_of: None,
            intrinsic_of: Vec::new(),
            replaced_by: None,
            vocabulary_name: None,
            output_category: TermCategory::Unknown,
            output_verbatim: false,
        }
    }
}

/// 编译时查询名称的事实。
pub trait Facts {
    fn term(&self, name: &str) -> Option<&TermFacts>;
}

/// 运行用的事实表。
#[derive(Clone, Debug, Default)]
pub struct FactTable {
    by_name: HashMap<String, TermFacts>,
    class_of: HashMap<TermId, String>,
}

impl Facts for FactTable {
    fn term(&self, name: &str) -> Option<&TermFacts> {
        self.by_name.get(name)
    }
}

impl Facts for BTreeMap<String, TermFacts> {
    fn term(&self, name: &str) -> Option<&TermFacts> {
        self.get(name)
    }
}

fn group_key(g: EquivalenceGroupId) -> String {
    format!("g:{g}")
}

fn term_key(t: TermId) -> String {
    format!("t:{}", t.0)
}

impl FactTable {
    pub fn build(rows: VocabularyRows) -> Self {
        let group_of: HashMap<TermId, EquivalenceGroupId> =
            rows.groups.iter().map(|(g, t)| (*t, *g)).collect();
        let class = |t: TermId| -> String {
            match group_of.get(&t) {
                Some(g) => group_key(*g),
                None => term_key(t),
            }
        };
        let terms: HashMap<TermId, &TermRow> = rows.terms.iter().map(|t| (t.id, t)).collect();

        // 类之间的直接蕴含（去掉类到自身的边）
        let mut edges: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (from, to) in &rows.implications {
            let (a, b) = (class(*from), class(*to));
            if a != b {
                edges.entry(a).or_default().insert(b);
            }
        }
        let mut closure: HashMap<String, BTreeSet<String>> = HashMap::new();
        fn reach(
            c: &str,
            edges: &HashMap<String, BTreeSet<String>>,
            closure: &mut HashMap<String, BTreeSet<String>>,
            visiting: &mut BTreeSet<String>,
        ) -> BTreeSet<String> {
            if let Some(done) = closure.get(c) {
                return done.clone();
            }
            // 按等价类的蕴含不成环（记录等价与修改蕴含时检查）；这里只防止异常数据导致无限递归
            if !visiting.insert(c.to_string()) {
                return BTreeSet::new();
            }
            let mut out = BTreeSet::new();
            for next in edges.get(c).into_iter().flatten() {
                out.insert(next.clone());
                out.extend(reach(next, edges, closure, visiting));
            }
            out.remove(c);
            visiting.remove(c);
            closure.insert(c.to_string(), out.clone());
            out
        }

        let mut identity: HashMap<String, EntityId> = HashMap::new();
        for t in &rows.terms {
            if let Some(e) = t.entity {
                // 同一等价组中的资源库词条不关联到不同的实体（记录等价时检查），取 ID 最小的
                identity
                    .entry(class(t.id))
                    .and_modify(|cur| *cur = (*cur).min(e))
                    .or_insert(e);
            }
        }
        let mut intrinsic: HashMap<String, BTreeSet<EntityId>> = HashMap::new();
        for (e, t) in &rows.intrinsics {
            intrinsic.entry(class(*t)).or_default().insert(*e);
        }
        let vocabulary: HashMap<String, &str> = rows
            .vocabulary_names
            .iter()
            .map(|(g, name)| (group_key(*g), name.as_str()))
            .collect();

        let mut by_name = HashMap::with_capacity(rows.terms.len());
        let mut class_of = HashMap::with_capacity(rows.terms.len());
        for t in &rows.terms {
            let c = class(t.id);
            let implies = reach(&c, &edges, &mut closure, &mut BTreeSet::new());
            // 弃用的替代：沿替代链，遇到环时停在环前
            let mut output: &TermRow = t;
            if t.deprecated && t.replaced_by.is_some() {
                let mut seen = BTreeSet::from([t.id]);
                while output.deprecated
                    && let Some(next) = output.replaced_by.and_then(|n| terms.get(&n))
                {
                    if !seen.insert(next.id) {
                        break;
                    }
                    output = *next;
                }
            }
            let replaced_by = (output.id != t.id).then(|| output.name.clone());
            let vocabulary_name = vocabulary
                .get(&class(output.id))
                .filter(|v| **v != output.name)
                .map(|v| v.to_string());
            class_of.insert(t.id, c.clone());
            by_name.insert(
                t.name.clone(),
                TermFacts {
                    category: t.category,
                    verbatim: t.verbatim,
                    identity_of: identity.get(&c).copied(),
                    intrinsic_of: intrinsic
                        .get(&c)
                        .map(|s| s.iter().copied().collect())
                        .unwrap_or_default(),
                    implies: implies.into_iter().collect(),
                    class: c,
                    replaced_by,
                    vocabulary_name,
                    output_category: output.category,
                    output_verbatim: output.verbatim,
                },
            );
        }
        Self { by_name, class_of }
    }

    /// 词条所在等价类的键（规则中名称的解析结果，运行级事实）。
    pub fn class_of(&self, term: TermId) -> Option<&str> {
        self.class_of.get(&term).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

/// 配置的规则与渲染会读到的词条事实字段（plans/M3-datasets.md §8.1 第 19 条）：指纹中每个名称的事实只含这些字段，
/// 所以与配置无关的词表变化（例如没有分类规则、也不按分类排序时改了分类）不使缓存与修补失效。`replaced_by` 总是
/// 读到（弃用的词条总是换成替代）；`verbatim`（替代之前的词条的特征）管线不读。由测试保证：投影之外的字段改变时
/// 编译结果不变（`compile::tests::fingerprint_covers_what_the_pipeline_reads`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FactFields {
    /// 启用的分类规则
    pub category: bool,
    /// 启用的 terms 规则
    pub class: bool,
    /// 启用的、展开蕴含的 terms 规则
    pub implies: bool,
    /// 启用的实体规则中有 `present` 或 `include_identity`
    pub identity_of: bool,
    /// 启用的实体规则
    pub intrinsic_of: bool,
    /// 配置了命名基准
    pub vocabulary_name: bool,
    /// 按分类排序
    pub output_category: bool,
    /// 有字符转换
    pub output_verbatim: bool,
}

impl FactFields {
    pub fn of(config: &ProfileConfig) -> Self {
        let mut f = Self {
            vocabulary_name: config.render.target_vocabulary.is_some(),
            output_category: config.render.tag_order == TagOrder::Category,
            output_verbatim: config.render.transforms_chars(),
            ..Self::default()
        };
        for (_, r) in config.enabled_deletes() {
            match &r.kind {
                DeleteKind::Category { .. } => f.category = true,
                DeleteKind::Terms { expand_implied, .. } => {
                    f.class = true;
                    f.implies |= *expand_implied;
                }
                DeleteKind::EntityIntrinsics {
                    entities,
                    include_identity,
                } => {
                    f.intrinsic_of = true;
                    f.identity_of |= *include_identity || *entities == EntitySelector::Present;
                }
                DeleteKind::ItemLabels { .. } => {}
            }
        }
        f
    }

    /// 一个名称的事实中这些字段（与 `replaced_by`）的 JSON 对象（不在资源库中的名称为 null）。
    pub fn project(&self, facts: Option<&TermFacts>) -> Value {
        let Some(t) = facts else {
            return Value::Null;
        };
        let mut o = Map::new();
        let mut put = |on: bool, key: &str, v: Value| {
            if on {
                o.insert(key.to_string(), v);
            }
        };
        put(self.category, "category", serde_json::json!(t.category));
        put(self.class, "class", serde_json::json!(t.class));
        put(self.implies, "implies", serde_json::json!(t.implies));
        put(
            self.identity_of,
            "identity_of",
            serde_json::json!(t.identity_of),
        );
        put(
            self.intrinsic_of,
            "intrinsic_of",
            serde_json::json!(t.intrinsic_of),
        );
        put(true, "replaced_by", serde_json::json!(t.replaced_by));
        put(
            self.vocabulary_name,
            "vocabulary_name",
            serde_json::json!(t.vocabulary_name),
        );
        put(
            self.output_category,
            "output_category",
            serde_json::json!(t.output_category),
        );
        put(
            self.output_verbatim,
            "output_verbatim",
            serde_json::json!(t.output_verbatim),
        );
        Value::Object(o)
    }
}
