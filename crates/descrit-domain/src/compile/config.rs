//! 编译配置 `descrit.profile.v1`（契约 `ProfileConfig`，M3 的子集；plans/M3-datasets.md §3.4.1）。
//!
//! 配置按 JSON 树逐字段解析与校验：任何不合法之处都给出 JSON Pointer（契约 `details.pointer`，相对于配置本身，
//! 如 `/delete/2/entities/0`）。M3 子集之外的取值（`nl` 等格式、`plugin` 规则、`bucket` 插入、`nl_deletion`、
//! `translation`、`checks`）按不合法处理。解析成功后 [`ProfileConfig::to_value`] 给出补全默认值的规范形式：
//! 集合语义的枚举数组（审核状态、分级、必需字段、分类、条目类型）按固定顺序排列、去掉首尾空白的词条名，
//! 其余保持原样；`config_hash` 是它的规范 JSON 的 SHA-256（在 app 中计算）。
//!
//! 参数（`${name}`）只能作为数组中的一整个元素出现，并且类型与位置相符：`constant.tokens` 中为 string 参数，
//! `entity_intrinsics.entities` 中为 entity 参数。`${` 出现在其它会进入编译的字符串里（其它 token、词条名、
//! 分级映射的值、分隔符、shuffle 种子）都不合法；规则的 `label` 与参数的 `description` 是界面文字，不检查。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::{
    EntityId, ItemLabel, Rating, ReviewState, TermCategory, VocabularyId, validate_term_name,
};

pub const PROFILE_SCHEMA: &str = "descrit.profile.v1";
pub const PROFILE_MAX_PARAMS: usize = 32;
pub const PROFILE_MAX_RULES: usize = 100;
pub const PROFILE_MAX_ENTITIES: usize = 50;
pub const PROFILE_MAX_TERMS: usize = 500;
pub const PROFILE_MAX_TOKENS: usize = 50;
pub const PROFILE_TOKEN_MAX_CHARS: usize = 200;
pub const PROFILE_LABEL_MAX_CHARS: usize = 120;
pub const PARAM_DESCRIPTION_MAX_CHARS: usize = 500;
pub const SHUFFLE_SEED_MAX_CHARS: usize = 64;
pub const SEPARATOR_MAX_CHARS: usize = 16;
/// 绑定值（契约 `Bindings`）的最大字符数。
pub const BINDING_MAX_CHARS: usize = 200;

/// 配置或绑定中某个字段不合法。`pointer` 为 JSON Pointer（RFC 6901）。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{pointer}: {message}")]
pub struct ConfigError {
    pub pointer: String,
    pub message: String,
}

fn err(pointer: &str, message: impl Into<String>) -> ConfigError {
    ConfigError {
        pointer: pointer.to_string(),
        message: message.into(),
    }
}

/// JSON Pointer 中的一段（`~` → `~0`，`/` → `~1`）。
fn child(pointer: &str, key: &str) -> String {
    format!("{pointer}/{}", key.replace('~', "~0").replace('/', "~1"))
}

fn index(pointer: &str, i: usize) -> String {
    format!("{pointer}/{i}")
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum ParamType {
    /// 文本（用于 `constant.tokens`）
    String,
    /// 实体（用于 `entity_intrinsics.entities`），绑定值为 entity_id
    Entity,
}

impl ParamType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Entity => "entity",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "string" => Some(Self::String),
            "entity" => Some(Self::Entity),
            _ => None,
        }
    }
}

/// 参数声明（契约 `ParamDecl`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParamDecl {
    pub kind: ParamType,
    pub required: bool,
    pub description: Option<String>,
}

/// 准入要求的字段（契约 `ProfileAdmission.require`），按这个顺序判断。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum RequiredField {
    Tags,
    Nl,
    Items,
}

impl RequiredField {
    pub const ALL: [RequiredField; 3] = [Self::Tags, Self::Nl, Self::Items];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tags => "tags",
            Self::Nl => "nl",
            Self::Items => "items",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.as_str() == s)
    }
}

/// 准入（契约 `ProfileAdmission`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admission {
    /// 不为空，按 `ReviewState::ALL` 的顺序
    pub review_states: Vec<ReviewState>,
    /// None 不限制；否则不为空，按 `Rating::ALL` 的顺序
    pub ratings: Option<Vec<Rating>>,
    /// 按 `RequiredField::ALL` 的顺序
    pub require: Vec<RequiredField>,
}

impl Admission {
    pub fn requires(&self, field: RequiredField) -> bool {
        self.require.contains(&field)
    }
}

/// `entity_intrinsics.entities` 中的一个元素。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntityRef {
    Id(EntityId),
    /// entity 参数的引用（参数名，不含 `${}`）
    Param(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntitySelector {
    /// 画面中出现的实体：身份词条（按等价类）出现在基准 tags 中的实体
    Present,
    List(Vec<EntityRef>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteKind {
    /// 分类在其中的词条（按 `TermCategory::ALL` 的顺序）
    Category { categories: Vec<TermCategory> },
    EntityIntrinsics {
        entities: EntitySelector,
        include_identity: bool,
    },
    /// 名称（去掉首尾空白）按词条名或别名解析
    Terms {
        terms: Vec<String>,
        expand_implied: bool,
    },
    ItemLabels {
        labels: Vec<ItemLabel>,
        with_grounded_terms: bool,
    },
}

impl DeleteKind {
    pub fn type_str(&self) -> &'static str {
        match self {
            Self::Category { .. } => "category",
            Self::EntityIntrinsics { .. } => "entity_intrinsics",
            Self::Terms { .. } => "terms",
            Self::ItemLabels { .. } => "item_labels",
        }
    }
}

/// 删除规则（契约 `DeleteRule`）。规则按数组下标编号，追踪按下标引用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteRule {
    pub enabled: bool,
    pub label: Option<String>,
    pub kind: DeleteKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsertPosition {
    Head,
    Tail,
}

impl InsertPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Head => "head",
            Self::Tail => "tail",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "head" => Some(Self::Head),
            "tail" => Some(Self::Tail),
            _ => None,
        }
    }
}

/// `constant.tokens` 中的一个元素。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenRef {
    Text(String),
    /// string 参数的引用（参数名）
    Param(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InsertKind {
    Constant {
        tokens: Vec<TokenRef>,
    },
    /// 分级 → token（M3 只有 `field: rating`）
    Map {
        map: BTreeMap<Rating, String>,
    },
}

/// 插入规则（契约 `InsertRule`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InsertRule {
    pub enabled: bool,
    pub label: Option<String>,
    pub position: InsertPosition,
    pub kind: InsertKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TagOrder {
    Baseline,
    Category,
    Shuffle,
}

impl TagOrder {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Category => "category",
            Self::Shuffle => "shuffle",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "baseline" => Some(Self::Baseline),
            "category" => Some(Self::Category),
            "shuffle" => Some(Self::Shuffle),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Underscore {
    Keep,
    Space,
}

impl Underscore {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Space => "space",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "keep" => Some(Self::Keep),
            "space" => Some(Self::Space),
            _ => None,
        }
    }
}

/// 渲染（契约 `ProfileRender`；M3 只有 tags 格式）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Render {
    pub target_vocabulary: Option<VocabularyId>,
    pub tag_order: TagOrder,
    pub shuffle_seed: Option<String>,
    pub underscore: Underscore,
    pub escape_parens: bool,
    pub separator: String,
}

impl Render {
    /// 是否有字符转换（`underscore = space` 或 `escape_parens`）：没有时 verbatim 特征不影响输出。
    pub fn transforms_chars(&self) -> bool {
        self.underscore == Underscore::Space || self.escape_parens
    }
}

/// 编译配置（契约 `ProfileConfig`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileConfig {
    pub params: BTreeMap<String, ParamDecl>,
    pub admission: Admission,
    pub delete: Vec<DeleteRule>,
    pub insert: Vec<InsertRule>,
    pub render: Render,
}

/// 契约 `ParamName`：`^[a-z][a-z0-9_]{0,31}$`。
pub fn valid_param_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

/// 契约 `ParamRef`：整个字符串是 `${name}` 时返回参数名。
pub fn param_ref(s: &str) -> Option<&str> {
    s.strip_prefix("${")
        .and_then(|r| r.strip_suffix('}'))
        .filter(|name| valid_param_name(name))
}

fn has_placeholder(s: &str) -> bool {
    s.contains("${")
}

// ---------- JSON 树的读取 ----------

fn object<'a>(v: &'a Value, ptr: &str) -> Result<&'a Map<String, Value>, ConfigError> {
    v.as_object().ok_or_else(|| err(ptr, "must be an object"))
}

/// 只允许 `allowed` 中的键；第一个（按键排序）不认识的键报错。
fn only_keys(m: &Map<String, Value>, ptr: &str, allowed: &[&str]) -> Result<(), ConfigError> {
    let mut unknown: Vec<&String> = m
        .keys()
        .filter(|k| !allowed.contains(&k.as_str()))
        .collect();
    unknown.sort();
    match unknown.first() {
        Some(k) => Err(err(&child(ptr, k), "unknown or unsupported field")),
        None => Ok(()),
    }
}

fn required<'a>(m: &'a Map<String, Value>, ptr: &str, key: &str) -> Result<&'a Value, ConfigError> {
    m.get(key)
        .ok_or_else(|| err(&child(ptr, key), "required field is missing"))
}

fn string<'a>(v: &'a Value, ptr: &str) -> Result<&'a str, ConfigError> {
    v.as_str().ok_or_else(|| err(ptr, "must be a string"))
}

fn boolean(v: &Value, ptr: &str) -> Result<bool, ConfigError> {
    v.as_bool().ok_or_else(|| err(ptr, "must be a boolean"))
}

fn opt_bool(
    m: &Map<String, Value>,
    ptr: &str,
    key: &str,
    default: bool,
) -> Result<bool, ConfigError> {
    match m.get(key) {
        None => Ok(default),
        Some(v) => boolean(v, &child(ptr, key)),
    }
}

/// 可以缺少或为 null 的字符串，至多 `max` 个字符。
fn nullable_string(
    m: &Map<String, Value>,
    ptr: &str,
    key: &str,
    max: usize,
) -> Result<Option<String>, ConfigError> {
    let p = child(ptr, key);
    match m.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let s = string(v, &p)?;
            if s.chars().count() > max {
                return Err(err(&p, format!("must be at most {max} characters")));
            }
            Ok(Some(s.to_string()))
        }
    }
}

fn array<'a>(v: &'a Value, ptr: &str) -> Result<&'a Vec<Value>, ConfigError> {
    v.as_array().ok_or_else(|| err(ptr, "must be an array"))
}

fn sized_array<'a>(
    v: &'a Value,
    ptr: &str,
    min: usize,
    max: usize,
) -> Result<&'a Vec<Value>, ConfigError> {
    let a = array(v, ptr)?;
    if a.len() < min {
        return Err(err(ptr, format!("must have at least {min} items")));
    }
    if a.len() > max {
        return Err(err(ptr, format!("must have at most {max} items")));
    }
    Ok(a)
}

fn enum_value<T>(
    v: &Value,
    ptr: &str,
    parse: fn(&str) -> Option<T>,
    what: &str,
) -> Result<T, ConfigError> {
    let s = string(v, ptr)?;
    parse(s).ok_or_else(|| err(ptr, format!("unsupported {what} {s:?}")))
}

/// 枚举值的集合：不重复，至少 `min` 个；返回按 `Ord`（即枚举的声明顺序）排列的结果。
fn enum_set<T: Ord + Copy>(
    v: &Value,
    ptr: &str,
    min: usize,
    parse: fn(&str) -> Option<T>,
    what: &str,
) -> Result<Vec<T>, ConfigError> {
    let items = sized_array(v, ptr, min, usize::MAX)?;
    let mut seen = BTreeSet::new();
    for (i, item) in items.iter().enumerate() {
        let p = index(ptr, i);
        if !seen.insert(enum_value(item, &p, parse, what)?) {
            return Err(err(&p, "duplicate item"));
        }
    }
    Ok(seen.into_iter().collect())
}

/// token 的格式（契约 `ConstantInsertRule.tokens` 与 `MapInsertRule.map` 的值）：1–200 个字符，不含控制字符。
fn token_text(v: &Value, ptr: &str) -> Result<String, ConfigError> {
    let s = string(v, ptr)?;
    let n = s.chars().count();
    if n == 0 || n > PROFILE_TOKEN_MAX_CHARS {
        return Err(err(
            ptr,
            format!("must be 1..={PROFILE_TOKEN_MAX_CHARS} characters"),
        ));
    }
    if s.chars()
        .any(|c| matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'))
    {
        return Err(err(ptr, "must not contain control characters"));
    }
    Ok(s.to_string())
}

fn no_placeholder(s: &str, ptr: &str) -> Result<(), ConfigError> {
    if has_placeholder(s) {
        return Err(err(
            ptr,
            "`${` may only appear as a whole parameter reference in constant.tokens or entity_intrinsics.entities",
        ));
    }
    Ok(())
}

fn label(m: &Map<String, Value>, ptr: &str) -> Result<Option<String>, ConfigError> {
    nullable_string(m, ptr, "label", PROFILE_LABEL_MAX_CHARS)
}

// ---------- 解析 ----------

impl ProfileConfig {
    /// 解析并校验（契约 `ProfileConfig`）。错误的 pointer 相对于配置本身（根为空串）。
    pub fn parse(v: &Value) -> Result<Self, ConfigError> {
        let m = object(v, "")?;
        only_keys(
            m,
            "",
            &[
                "schema",
                "params",
                "admission",
                "delete",
                "insert",
                "render",
            ],
        )?;
        let schema = string(required(m, "", "schema")?, "/schema")?;
        if schema != PROFILE_SCHEMA {
            return Err(err("/schema", format!("must be {PROFILE_SCHEMA}")));
        }
        let params = match m.get("params") {
            None => BTreeMap::new(),
            Some(v) => parse_params(v, "/params")?,
        };
        let admission = parse_admission(required(m, "", "admission")?, "/admission")?;
        let mut delete = Vec::new();
        if let Some(v) = m.get("delete") {
            for (i, rule) in sized_array(v, "/delete", 0, PROFILE_MAX_RULES)?
                .iter()
                .enumerate()
            {
                delete.push(parse_delete_rule(rule, &index("/delete", i), &params)?);
            }
        }
        let mut insert = Vec::new();
        if let Some(v) = m.get("insert") {
            for (i, rule) in sized_array(v, "/insert", 0, PROFILE_MAX_RULES)?
                .iter()
                .enumerate()
            {
                insert.push(parse_insert_rule(rule, &index("/insert", i), &params)?);
            }
        }
        let render = parse_render(required(m, "", "render")?, "/render")?;
        Ok(Self {
            params,
            admission,
            delete,
            insert,
            render,
        })
    }

    /// 补全默认值的规范形式（契约中「返回的 config 总是补全后的形式」）。
    pub fn to_value(&self) -> Value {
        let params: Map<String, Value> = self
            .params
            .iter()
            .map(|(name, p)| {
                (
                    name.clone(),
                    json!({
                        "type": p.kind.as_str(),
                        "required": p.required,
                        "description": p.description,
                    }),
                )
            })
            .collect();
        let delete: Vec<Value> = self
            .delete
            .iter()
            .map(|r| {
                let mut v = match &r.kind {
                    DeleteKind::Category { categories } => json!({
                        "categories": categories.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
                    }),
                    DeleteKind::EntityIntrinsics {
                        entities,
                        include_identity,
                    } => json!({
                        "entities": match entities {
                            EntitySelector::Present => json!("present"),
                            EntitySelector::List(list) => Value::Array(list.iter().map(|e| match e {
                                EntityRef::Id(id) => json!(id.to_string()),
                                EntityRef::Param(p) => json!(format!("${{{p}}}")),
                            }).collect()),
                        },
                        "include_identity": include_identity,
                    }),
                    DeleteKind::Terms {
                        terms,
                        expand_implied,
                    } => json!({ "terms": terms, "expand_implied": expand_implied }),
                    DeleteKind::ItemLabels {
                        labels,
                        with_grounded_terms,
                    } => json!({
                        "labels": labels.iter().map(|l| l.as_str()).collect::<Vec<_>>(),
                        "with_grounded_terms": with_grounded_terms,
                    }),
                };
                let o = v.as_object_mut().expect("object");
                o.insert("type".into(), json!(r.kind.type_str()));
                o.insert("enabled".into(), json!(r.enabled));
                o.insert("label".into(), json!(r.label));
                v
            })
            .collect();
        let insert: Vec<Value> = self
            .insert
            .iter()
            .map(|r| {
                let mut v = match &r.kind {
                    InsertKind::Constant { tokens } => json!({
                        "type": "constant",
                        "tokens": tokens.iter().map(|t| match t {
                            TokenRef::Text(s) => s.clone(),
                            TokenRef::Param(p) => format!("${{{p}}}"),
                        }).collect::<Vec<_>>(),
                    }),
                    InsertKind::Map { map } => json!({
                        "type": "map",
                        "field": "rating",
                        "map": map.iter().map(|(k, v)| (k.as_str().to_string(), json!(v)))
                            .collect::<Map<String, Value>>(),
                    }),
                };
                let o = v.as_object_mut().expect("object");
                o.insert("position".into(), json!(r.position.as_str()));
                o.insert("enabled".into(), json!(r.enabled));
                o.insert("label".into(), json!(r.label));
                v
            })
            .collect();
        let r = &self.render;
        json!({
            "schema": PROFILE_SCHEMA,
            "params": params,
            "admission": {
                "review_states": self.admission.review_states.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                "ratings": self.admission.ratings.as_ref()
                    .map(|rs| rs.iter().map(|r| r.as_str()).collect::<Vec<_>>()),
                "require": self.admission.require.iter().map(|f| f.as_str()).collect::<Vec<_>>(),
            },
            "delete": delete,
            "insert": insert,
            "render": {
                "format": "tags",
                "target_vocabulary": r.target_vocabulary.map(|v| v.to_string()),
                "tag_order": r.tag_order.as_str(),
                "shuffle_seed": r.shuffle_seed,
                "underscore": r.underscore.as_str(),
                "escape_parens": r.escape_parens,
                "separator": r.separator,
            },
        })
    }

    /// 被启用的规则（及其下标）。
    pub fn enabled_deletes(&self) -> impl Iterator<Item = (usize, &DeleteRule)> {
        self.delete.iter().enumerate().filter(|(_, r)| r.enabled)
    }

    pub fn enabled_inserts(&self) -> impl Iterator<Item = (usize, &InsertRule)> {
        self.insert.iter().enumerate().filter(|(_, r)| r.enabled)
    }

    /// 启用的 `terms` 规则中的全部名称（去重、排序）：运行级事实要解析它们（指纹的 `run_facts`）。与
    /// [`Self::rule_entities`] 一样只看启用的规则（未启用的规则不进入指纹，§8.1 第 19 条）。
    pub fn rule_term_names(&self) -> Vec<String> {
        let mut out = BTreeSet::new();
        for (_, r) in self.enabled_deletes() {
            if let DeleteKind::Terms { terms, .. } = &r.kind {
                out.extend(terms.iter().cloned());
            }
        }
        out.into_iter().collect()
    }

    /// 配置的语义投影（指纹中的 profile 部分，plans/M3-datasets.md §8.1 第 19 条）：规范形式去掉规则的 `label`、
    /// 参数的 `description`、未启用的规则（以及规则的 `enabled`），`tag_order` 不是 shuffle 时去掉 `shuffle_seed`。
    /// 只改这些的配置编译结果相同；`config_hash` 仍按完整的规范形式计算（决定是否产生新版本）。
    ///
    /// 规则在追踪中按「启用的规则中的序号」记录（展开时换成配置中的下标），所以缓存的追踪对投影相同的配置都成立。
    pub fn semantic_projection(&self) -> Value {
        let mut v = self.to_value();
        let o = v.as_object_mut().expect("object");
        if let Some(Value::Object(params)) = o.get_mut("params") {
            for p in params.values_mut() {
                if let Value::Object(p) = p {
                    p.remove("description");
                }
            }
        }
        for key in ["delete", "insert"] {
            if let Some(Value::Array(rules)) = o.get_mut(key) {
                rules.retain(|r| r["enabled"] == Value::Bool(true));
                for r in rules.iter_mut() {
                    if let Value::Object(r) = r {
                        r.remove("enabled");
                        r.remove("label");
                    }
                }
            }
        }
        if self.render.tag_order != TagOrder::Shuffle
            && let Some(Value::Object(render)) = o.get_mut("render")
        {
            render.remove("shuffle_seed");
        }
        v
    }

    /// 启用的规则中直接写出的实体 ID（不含参数引用）。
    pub fn rule_entities(&self) -> Vec<EntityId> {
        let mut out = BTreeSet::new();
        for (_, r) in self.enabled_deletes() {
            if let DeleteKind::EntityIntrinsics {
                entities: EntitySelector::List(list),
                ..
            } = &r.kind
            {
                for e in list {
                    if let EntityRef::Id(id) = e {
                        out.insert(*id);
                    }
                }
            }
        }
        out.into_iter().collect()
    }
}

fn parse_params(v: &Value, ptr: &str) -> Result<BTreeMap<String, ParamDecl>, ConfigError> {
    let m = object(v, ptr)?;
    if m.len() > PROFILE_MAX_PARAMS {
        return Err(err(ptr, format!("at most {PROFILE_MAX_PARAMS} parameters")));
    }
    let mut names: Vec<&String> = m.keys().collect();
    names.sort();
    let mut out = BTreeMap::new();
    for name in names {
        let p = child(ptr, name);
        if !valid_param_name(name) {
            return Err(err(&p, "parameter names must match ^[a-z][a-z0-9_]{0,31}$"));
        }
        let decl = object(&m[name], &p)?;
        only_keys(decl, &p, &["type", "required", "description"])?;
        let kind = enum_value(
            required(decl, &p, "type")?,
            &child(&p, "type"),
            ParamType::parse,
            "parameter type",
        )?;
        out.insert(
            name.clone(),
            ParamDecl {
                kind,
                required: opt_bool(decl, &p, "required", false)?,
                description: nullable_string(decl, &p, "description", PARAM_DESCRIPTION_MAX_CHARS)?,
            },
        );
    }
    Ok(out)
}

fn parse_admission(v: &Value, ptr: &str) -> Result<Admission, ConfigError> {
    let m = object(v, ptr)?;
    only_keys(m, ptr, &["review_states", "ratings", "require"])?;
    let review_states = enum_set(
        required(m, ptr, "review_states")?,
        &child(ptr, "review_states"),
        1,
        ReviewState::parse,
        "review state",
    )?;
    let ratings = match m.get("ratings") {
        None | Some(Value::Null) => None,
        Some(v) => Some(enum_set(
            v,
            &child(ptr, "ratings"),
            1,
            Rating::parse,
            "rating",
        )?),
    };
    let require = match m.get("require") {
        None => Vec::new(),
        Some(v) => enum_set(
            v,
            &child(ptr, "require"),
            0,
            RequiredField::parse,
            "required field",
        )?,
    };
    Ok(Admission {
        review_states,
        ratings,
        require,
    })
}

fn rule_type<'a>(m: &'a Map<String, Value>, ptr: &str) -> Result<&'a str, ConfigError> {
    string(required(m, ptr, "type")?, &child(ptr, "type"))
}

fn parse_delete_rule(
    v: &Value,
    ptr: &str,
    params: &BTreeMap<String, ParamDecl>,
) -> Result<DeleteRule, ConfigError> {
    let m = object(v, ptr)?;
    let common = ["type", "enabled", "label"];
    let with = |extra: &[&'static str]| -> Vec<&'static str> {
        common.iter().chain(extra).copied().collect()
    };
    let kind = match rule_type(m, ptr)? {
        "category" => {
            only_keys(m, ptr, &with(&["categories"]))?;
            DeleteKind::Category {
                categories: enum_set(
                    required(m, ptr, "categories")?,
                    &child(ptr, "categories"),
                    1,
                    TermCategory::parse,
                    "category",
                )?,
            }
        }
        "entity_intrinsics" => {
            only_keys(m, ptr, &with(&["entities", "include_identity"]))?;
            let p = child(ptr, "entities");
            let entities = match required(m, ptr, "entities")? {
                Value::String(s) if s == "present" => EntitySelector::Present,
                Value::String(_) => return Err(err(&p, "must be \"present\" or an array")),
                v => {
                    let items = sized_array(v, &p, 1, PROFILE_MAX_ENTITIES)?;
                    let mut list = Vec::with_capacity(items.len());
                    let mut seen = BTreeSet::new();
                    for (i, item) in items.iter().enumerate() {
                        let ip = index(&p, i);
                        let s = string(item, &ip)?;
                        if !seen.insert(s) {
                            return Err(err(&ip, "duplicate item"));
                        }
                        list.push(entity_ref(s, &ip, params)?);
                    }
                    EntitySelector::List(list)
                }
            };
            DeleteKind::EntityIntrinsics {
                entities,
                include_identity: opt_bool(m, ptr, "include_identity", false)?,
            }
        }
        "terms" => {
            only_keys(m, ptr, &with(&["terms", "expand_implied"]))?;
            let p = child(ptr, "terms");
            let items = sized_array(required(m, ptr, "terms")?, &p, 1, PROFILE_MAX_TERMS)?;
            let mut terms = Vec::with_capacity(items.len());
            let mut seen = BTreeSet::new();
            for (i, item) in items.iter().enumerate() {
                let ip = index(&p, i);
                let raw = string(item, &ip)?;
                no_placeholder(raw, &ip)?;
                let name = validate_term_name(raw).map_err(|e| err(&ip, e.to_string()))?;
                if !seen.insert(name.clone()) {
                    return Err(err(&ip, "duplicate item"));
                }
                terms.push(name);
            }
            DeleteKind::Terms {
                terms,
                expand_implied: opt_bool(m, ptr, "expand_implied", true)?,
            }
        }
        "item_labels" => {
            only_keys(m, ptr, &with(&["labels", "with_grounded_terms"]))?;
            DeleteKind::ItemLabels {
                labels: enum_set(
                    required(m, ptr, "labels")?,
                    &child(ptr, "labels"),
                    1,
                    parse_item_label,
                    "item label",
                )?,
                with_grounded_terms: opt_bool(m, ptr, "with_grounded_terms", false)?,
            }
        }
        other => {
            return Err(err(
                &child(ptr, "type"),
                format!("unsupported delete rule type {other:?}"),
            ));
        }
    };
    Ok(DeleteRule {
        enabled: opt_bool(m, ptr, "enabled", true)?,
        label: label(m, ptr)?,
        kind,
    })
}

fn parse_item_label(s: &str) -> Option<ItemLabel> {
    [
        ItemLabel::Object,
        ItemLabel::Watermark,
        ItemLabel::Censor,
        ItemLabel::Border,
        ItemLabel::Style,
    ]
    .into_iter()
    .find(|l| l.as_str() == s)
}

/// entities 中的元素：ULID 或 entity 参数的引用。
fn entity_ref(
    s: &str,
    ptr: &str,
    params: &BTreeMap<String, ParamDecl>,
) -> Result<EntityRef, ConfigError> {
    if let Some(name) = param_ref(s) {
        return match params.get(name) {
            None => Err(err(ptr, format!("parameter {name} is not declared"))),
            Some(p) if p.kind != ParamType::Entity => Err(err(
                ptr,
                format!(
                    "parameter {name} is a {} parameter; entities need an entity parameter",
                    p.kind.as_str()
                ),
            )),
            Some(_) => Ok(EntityRef::Param(name.to_string())),
        };
    }
    no_placeholder(s, ptr)?;
    EntityId::parse(s).map(EntityRef::Id).map_err(|_| {
        err(
            ptr,
            "must be an entity_id (ULID) or an entity parameter reference",
        )
    })
}

fn parse_insert_rule(
    v: &Value,
    ptr: &str,
    params: &BTreeMap<String, ParamDecl>,
) -> Result<InsertRule, ConfigError> {
    let m = object(v, ptr)?;
    let kind = match rule_type(m, ptr)? {
        "constant" => {
            only_keys(m, ptr, &["type", "tokens", "position", "enabled", "label"])?;
            let p = child(ptr, "tokens");
            let items = sized_array(required(m, ptr, "tokens")?, &p, 1, PROFILE_MAX_TOKENS)?;
            let mut tokens = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let ip = index(&p, i);
                let s = token_text(item, &ip)?;
                if let Some(name) = param_ref(&s) {
                    match params.get(name) {
                        None => return Err(err(&ip, format!("parameter {name} is not declared"))),
                        Some(d) if d.kind != ParamType::String => {
                            return Err(err(
                                &ip,
                                format!(
                                    "parameter {name} is an entity parameter; tokens need a string parameter"
                                ),
                            ));
                        }
                        Some(_) => tokens.push(TokenRef::Param(name.to_string())),
                    }
                } else {
                    no_placeholder(&s, &ip)?;
                    tokens.push(TokenRef::Text(s));
                }
            }
            InsertKind::Constant { tokens }
        }
        "map" => {
            only_keys(
                m,
                ptr,
                &["type", "field", "map", "position", "enabled", "label"],
            )?;
            let fp = child(ptr, "field");
            if string(required(m, ptr, "field")?, &fp)? != "rating" {
                return Err(err(&fp, "only the rating field can be mapped"));
            }
            let mp = child(ptr, "map");
            let entries = object(required(m, ptr, "map")?, &mp)?;
            if entries.is_empty() {
                return Err(err(&mp, "must have at least one entry"));
            }
            let mut keys: Vec<&String> = entries.keys().collect();
            keys.sort();
            let mut map = BTreeMap::new();
            for k in keys {
                let kp = child(&mp, k);
                let rating = Rating::parse(k)
                    .ok_or_else(|| err(&kp, format!("unsupported rating {k:?}")))?;
                let token = token_text(&entries[k], &kp)?;
                no_placeholder(&token, &kp)?;
                map.insert(rating, token);
            }
            InsertKind::Map { map }
        }
        other => {
            return Err(err(
                &child(ptr, "type"),
                format!("unsupported insert rule type {other:?}"),
            ));
        }
    };
    Ok(InsertRule {
        enabled: opt_bool(m, ptr, "enabled", true)?,
        label: label(m, ptr)?,
        position: enum_value(
            required(m, ptr, "position")?,
            &child(ptr, "position"),
            InsertPosition::parse,
            "position",
        )?,
        kind,
    })
}

fn parse_render(v: &Value, ptr: &str) -> Result<Render, ConfigError> {
    let m = object(v, ptr)?;
    only_keys(
        m,
        ptr,
        &[
            "format",
            "target_vocabulary",
            "tag_order",
            "shuffle_seed",
            "underscore",
            "escape_parens",
            "separator",
        ],
    )?;
    let fp = child(ptr, "format");
    let format = string(required(m, ptr, "format")?, &fp)?;
    if format != "tags" {
        return Err(err(&fp, format!("unsupported format {format:?}")));
    }
    let target_vocabulary = match m.get("target_vocabulary") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let p = child(ptr, "target_vocabulary");
            let s = string(v, &p)?;
            Some(
                VocabularyId::parse(s)
                    .map_err(|_| err(&p, "must be a vocabulary_id (ULID) or null"))?,
            )
        }
    };
    let tag_order = match m.get("tag_order") {
        None => TagOrder::Baseline,
        Some(v) => enum_value(v, &child(ptr, "tag_order"), TagOrder::parse, "tag order")?,
    };
    let shuffle_seed = nullable_string(m, ptr, "shuffle_seed", SHUFFLE_SEED_MAX_CHARS)?;
    if let Some(seed) = &shuffle_seed {
        no_placeholder(seed, &child(ptr, "shuffle_seed"))?;
    }
    let underscore = match m.get("underscore") {
        None => Underscore::Keep,
        Some(v) => enum_value(
            v,
            &child(ptr, "underscore"),
            Underscore::parse,
            "underscore mode",
        )?,
    };
    let separator = match m.get("separator") {
        None => ", ".to_string(),
        Some(v) => {
            let p = child(ptr, "separator");
            let s = string(v, &p)?;
            let n = s.chars().count();
            if n == 0 || n > SEPARATOR_MAX_CHARS {
                return Err(err(
                    &p,
                    format!("must be 1..={SEPARATOR_MAX_CHARS} characters"),
                ));
            }
            no_placeholder(s, &p)?;
            s.to_string()
        }
    };
    Ok(Render {
        target_vocabulary,
        tag_order,
        shuffle_seed,
        underscore,
        escape_parens: opt_bool(m, ptr, "escape_parens", false)?,
        separator,
    })
}

// ---------- 参数绑定 ----------

/// 契约 `Bindings`：参数名 → 取值（string 参数为文本，entity 参数为 entity_id）。
pub type Bindings = BTreeMap<String, String>;

/// 绑定的格式校验（新建与修改目标、预览的 profile 形式）：参数名的格式、取值的长度、至多 32 项；绑定未声明的
/// 参数、entity 参数的值不是 ULID 时报错。pointer 为 `/bindings/<参数名>`。
pub fn validate_bindings(config: &ProfileConfig, bindings: &Bindings) -> Result<(), ConfigError> {
    if bindings.len() > PROFILE_MAX_PARAMS {
        return Err(err(
            "/bindings",
            format!("at most {PROFILE_MAX_PARAMS} bindings"),
        ));
    }
    for (name, value) in bindings {
        let p = child("/bindings", name);
        if !valid_param_name(name) {
            return Err(err(&p, "parameter names must match ^[a-z][a-z0-9_]{0,31}$"));
        }
        if value.chars().count() > BINDING_MAX_CHARS {
            return Err(err(
                &p,
                format!("must be at most {BINDING_MAX_CHARS} characters"),
            ));
        }
        // 绑定的值会原样插入 caption：不能含控制字符（换行会把一个 caption 拆成多行）
        if value.chars().any(char::is_control) {
            return Err(err(&p, "must not contain control characters"));
        }
        match config.params.get(name) {
            None => {
                return Err(err(
                    &p,
                    format!("parameter {name} is not declared by the profile"),
                ));
            }
            Some(d) if d.kind == ParamType::Entity && EntityId::parse(value).is_err() => {
                return Err(err(
                    &p,
                    "entity parameters must be bound to an entity_id (ULID)",
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// 进入编译与指纹的绑定：只保留配置声明了的参数（profile 换版本后不再声明的被忽略）。
pub fn effective_bindings(config: &ProfileConfig, bindings: &Bindings) -> Bindings {
    bindings
        .iter()
        .filter(|(k, _)| config.params.contains_key(*k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// 契约 `TargetProblem.kind`。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetProblemKind {
    MissingParam,
    InvalidBinding,
    EntityNotFound,
    VocabularyNotFound,
}

/// 目标不能预览与构建的原因（契约 `TargetProblem`）。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct TargetProblem {
    pub kind: TargetProblemKind,
    pub param: Option<String>,
    pub entity_id: Option<EntityId>,
    pub vocabulary_id: Option<VocabularyId>,
}

/// 目标的问题（契约 `Target.problems`），按解析到的版本的配置检查：
/// - missing_param：必填参数没有绑定，或必填的 string 参数为空串；
/// - invalid_binding：entity 参数绑定的值不是 ULID（例如 profile 换版本后参数类型改变）；
/// - entity_not_found：启用的规则中写出的实体、或 entity 参数绑定的实体不存在；
/// - vocabulary_not_found：命名基准的参考词库不存在。
///
/// 依次按参数名、实体 ID 排列。
pub fn target_problems(
    config: &ProfileConfig,
    bindings: &Bindings,
    entity_exists: &mut dyn FnMut(EntityId) -> bool,
    vocabulary_exists: &mut dyn FnMut(VocabularyId) -> bool,
) -> Vec<TargetProblem> {
    let problem = |kind, param: Option<&str>, entity_id, vocabulary_id| TargetProblem {
        kind,
        param: param.map(str::to_string),
        entity_id,
        vocabulary_id,
    };
    let mut out = Vec::new();
    let mut entities: BTreeMap<EntityId, Option<String>> = config
        .rule_entities()
        .into_iter()
        .map(|e| (e, None))
        .collect();
    for (name, decl) in &config.params {
        let value = bindings.get(name);
        let missing = match (decl.kind, value) {
            (_, None) => decl.required,
            (ParamType::String, Some(v)) => decl.required && v.is_empty(),
            (ParamType::Entity, Some(_)) => false,
        };
        if missing {
            out.push(problem(
                TargetProblemKind::MissingParam,
                Some(name),
                None,
                None,
            ));
            continue;
        }
        if let (ParamType::Entity, Some(v)) = (decl.kind, value) {
            match EntityId::parse(v) {
                Ok(id) => {
                    entities.entry(id).or_insert_with(|| Some(name.clone()));
                }
                Err(_) => out.push(problem(
                    TargetProblemKind::InvalidBinding,
                    Some(name),
                    None,
                    None,
                )),
            }
        }
    }
    for (id, param) in entities {
        if !entity_exists(id) {
            out.push(problem(
                TargetProblemKind::EntityNotFound,
                param.as_deref(),
                Some(id),
                None,
            ));
        }
    }
    if let Some(v) = config.render.target_vocabulary
        && !vocabulary_exists(v)
    {
        out.push(problem(
            TargetProblemKind::VocabularyNotFound,
            None,
            None,
            Some(v),
        ));
    }
    out
}

/// 规则中引用的实体在本次运行中的取值：写出的 ID 与 entity 参数的绑定；未绑定的可选参数不生效。
pub fn resolve_entities(list: &[EntityRef], bindings: &Bindings) -> Vec<EntityId> {
    let mut out: Vec<EntityId> = list
        .iter()
        .filter_map(|e| match e {
            EntityRef::Id(id) => Some(*id),
            EntityRef::Param(p) => bindings.get(p).and_then(|v| EntityId::parse(v).ok()),
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// 预设（契约 `ProfilePreset`），由服务端内置：「booru tags · 通用」与「角色 LoRA · booru」（§3.4.2、§8 第 4 条）。
pub struct ProfilePreset {
    pub preset_id: &'static str,
    pub name: &'static str,
    pub config: ProfileConfig,
}

fn preset_render() -> Render {
    Render {
        target_vocabulary: None,
        tag_order: TagOrder::Baseline,
        shuffle_seed: None,
        underscore: Underscore::Space,
        escape_parens: false,
        separator: ", ".into(),
    }
}

fn preset_admission() -> Admission {
    Admission {
        review_states: vec![ReviewState::Sampled, ReviewState::Verified],
        ratings: None,
        require: vec![RequiredField::Tags],
    }
}

pub fn profile_presets() -> Vec<ProfilePreset> {
    vec![
        ProfilePreset {
            preset_id: "booru_tags",
            name: "booru tags · 通用",
            config: ProfileConfig {
                params: BTreeMap::new(),
                admission: preset_admission(),
                delete: Vec::new(),
                insert: Vec::new(),
                render: preset_render(),
            },
        },
        ProfilePreset {
            preset_id: "character_lora",
            name: "角色 LoRA · booru",
            config: ProfileConfig {
                params: BTreeMap::from([
                    (
                        "entity".to_string(),
                        ParamDecl {
                            kind: ParamType::Entity,
                            required: true,
                            description: None,
                        },
                    ),
                    (
                        "trigger".to_string(),
                        ParamDecl {
                            kind: ParamType::String,
                            required: false,
                            description: None,
                        },
                    ),
                ]),
                admission: preset_admission(),
                delete: vec![DeleteRule {
                    enabled: true,
                    label: None,
                    kind: DeleteKind::EntityIntrinsics {
                        entities: EntitySelector::List(vec![EntityRef::Param("entity".into())]),
                        include_identity: true,
                    },
                }],
                insert: vec![InsertRule {
                    enabled: true,
                    label: None,
                    position: InsertPosition::Head,
                    kind: InsertKind::Constant {
                        tokens: vec![TokenRef::Param("trigger".into())],
                    },
                }],
                render: preset_render(),
            },
        },
    ]
}
