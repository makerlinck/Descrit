//! 基准：内容、规范化与校验、审核状态机（docs/01 §2、docs/02 §1–3）。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Deserializer, Serialize};

use crate::{DomainError, ReviewState, validate_term_name};

/// 完整文档的格式标识。
pub const BASELINE_SCHEMA: &str = "descrit.baseline.v1";
pub const BBOX_COORD_SPACE: &str = "abs_centralized";
pub const BBOX_FORMAT: &str = "yxyx";

pub const MAX_TAGS: usize = 500;
pub const MAX_ITEMS: usize = 200;
pub const MAX_ITEM_TERMS: usize = 100;
pub const MAX_NL_CHARS: usize = 10_000;
pub const MAX_ITEM_TEXT_CHARS: usize = 2_000;
/// 条目原文（`BaselineItem.content`）的最大字符数。
pub const MAX_ITEM_CONTENT_CHARS: usize = 500;
/// `nl_links` 的最大条数。
pub const MAX_NL_LINKS: usize = 300;
/// 一条链接的最大词条数。
pub const MAX_LINK_TERMS: usize = 16;
/// 卡片悬停显示的词条数（`AssetSummary.tags_preview`）。
pub const TAGS_PREVIEW: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rating {
    General,
    Sensitive,
    Questionable,
    Explicit,
}

impl Rating {
    pub const ALL: [Rating; 4] = [
        Self::General,
        Self::Sensitive,
        Self::Questionable,
        Self::Explicit,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Sensitive => "sensitive",
            Self::Questionable => "questionable",
            Self::Explicit => "explicit",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemLabel {
    Object,
    Watermark,
    Censor,
    Border,
    Style,
    /// 画面中的文字（水印或署名之外的，如招牌、对白、标题）；原文在 `content`
    Text,
}

impl ItemLabel {
    pub const ALL: [ItemLabel; 6] = [
        Self::Object,
        Self::Watermark,
        Self::Censor,
        Self::Border,
        Self::Style,
        Self::Text,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Object => "object",
            Self::Watermark => "watermark",
            Self::Censor => "censor",
            Self::Border => "border",
            Self::Style => "style",
            Self::Text => "text",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.as_str() == s)
    }

    /// 全局条目：bbox 必须是整图。
    pub fn is_global(self) -> bool {
        matches!(self, Self::Border | Self::Style)
    }

    /// 可以带原文（`content`）的条目：watermark 与 text。
    pub fn has_content(self) -> bool {
        matches!(self, Self::Watermark | Self::Text)
    }
}

impl ReviewState {
    pub const ALL: [ReviewState; 5] = [
        Self::Empty,
        Self::Draft,
        Self::Derived,
        Self::Sampled,
        Self::Verified,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Draft => "draft",
            Self::Derived => "derived",
            Self::Sampled => "sampled",
            Self::Verified => "verified",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

/// EXIF 方向校正后的原图尺寸（bbox 的参考尺寸）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceSize {
    pub width: u32,
    pub height: u32,
}

/// 必填但可以为 null 的字段：缺少时报错，而不是当作 null。
fn nullable<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d)
}

/// 区域条目（契约 `BaselineItem`）。bbox 为 `[y_min, x_min, y_max, x_max]`（abs_centralized）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaselineItem {
    pub id: String,
    pub label: ItemLabel,
    /// 英文描述，可以为空串
    pub text: String,
    /// 画面中文字的原文（任何语言，原样），只用于 watermark 与 text
    #[serde(deserialize_with = "nullable")]
    pub content: Option<String>,
    pub bbox: [f64; 4],
    pub terms: Vec<String>,
}

/// 片段链接的来源（契约 `NlLink.origin`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkOrigin {
    /// 描述模型给出、经对齐找到原文位置
    Model,
    /// 按词条的表面形式在 NL 中匹配补上
    Surface,
    /// 人工添加
    Human,
}

/// NL 中的一个片段与它所表达的词条、区域条目之间的链接（契约 `NlLink`）。
/// `span` 为 `[start, end)`，以 UTF-16 码元计。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NlLink {
    pub span: [u32; 2],
    pub terms: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub item: Option<String>,
    pub origin: LinkOrigin,
}

impl NlLink {
    pub fn start(&self) -> usize {
        self.span[0] as usize
    }

    pub fn end(&self) -> usize {
        self.span[1] as usize
    }

    /// 两个区间部分交叉（相交，但谁也不包含谁）。
    pub fn crosses(&self, other: &NlLink) -> bool {
        spans_cross(self.span, other.span)
    }
}

/// 两个半开区间部分交叉：相交，但谁也不包含谁。
pub fn spans_cross(a: [u32; 2], b: [u32; 2]) -> bool {
    let overlap = a[0] < b[1] && b[0] < a[1];
    let nested = (a[0] <= b[0] && b[1] <= a[1]) || (b[0] <= a[0] && a[1] <= b[1]);
    overlap && !nested
}

/// 链接的规范顺序：start 升序、end 降序（外层在前）。
pub fn sort_links(links: &mut [NlLink]) {
    links.sort_by(|a, b| a.span[0].cmp(&b.span[0]).then(b.span[1].cmp(&a.span[1])));
}

/// 字符串的 UTF-16 长度。
pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// 每个 UTF-16 下标（0..=len）是否落在字符边界上（不在代理对中间）。
pub fn utf16_boundaries(s: &str) -> Vec<bool> {
    let mut out = vec![false; utf16_len(s) + 1];
    let mut at = 0;
    out[0] = true;
    for c in s.chars() {
        at += c.len_utf16();
        out[at] = true;
    }
    out
}

/// 自动动作改写 tags 或 items 之后的级联：链接中已不在 `tags` 中的词条删去，指向已不存在条目的 `item` 置为
/// null，两者都空的链接删去。区间不变，所以链接之间的关系（唯一、嵌套、不交叉）保持成立。
pub fn cascade_links(links: &[NlLink], tags: &[String], items: &[BaselineItem]) -> Vec<NlLink> {
    let tag_set: HashSet<&str> = tags.iter().map(String::as_str).collect();
    let ids: HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    links
        .iter()
        .filter_map(|l| {
            let terms: Vec<String> = l
                .terms
                .iter()
                .filter(|t| tag_set.contains(t.as_str()))
                .cloned()
                .collect();
            let item = l.item.clone().filter(|i| ids.contains(i.as_str()));
            (!terms.is_empty() || item.is_some()).then_some(NlLink {
                span: l.span,
                terms,
                item,
                origin: l.origin,
            })
        })
        .collect()
}

/// 「统一资源库中的词条记录」改写词条名时，链接中的名称一并改写（改写后同一条链接中重复的名称只保留第一个）。
pub fn rename_link_terms(links: &mut [NlLink], renames: &HashMap<String, String>) {
    for l in links {
        let mut seen = HashSet::new();
        let terms = std::mem::take(&mut l.terms);
        l.terms = terms
            .into_iter()
            .map(|t| renames.get(&t).cloned().unwrap_or(t))
            .filter(|t| seen.insert(t.clone()))
            .collect();
    }
}

/// 基准中由人编辑的部分（契约 `BaselineContent`）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaselineContent {
    pub tags: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub nl: Option<String>,
    pub nl_links: Vec<NlLink>,
    #[serde(deserialize_with = "nullable")]
    pub rating: Option<Rating>,
    pub items: Vec<BaselineItem>,
}

impl BaselineContent {
    /// 空内容：无 tags、无 NL、无 items、无 rating。
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty() && self.items.is_empty() && self.nl.is_none() && self.rating.is_none()
    }
}

/// 完整的规范化文档 `descrit.baseline.v1`（存在 `blobs` 中）。字段顺序不重要：写入时按键排序。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaselineDocument {
    pub schema: String,
    pub reference_size: ReferenceSize,
    pub bbox_coord_space: String,
    pub bbox_format: String,
    pub tags: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub nl: Option<String>,
    pub nl_links: Vec<NlLink>,
    #[serde(deserialize_with = "nullable")]
    pub rating: Option<Rating>,
    pub items: Vec<BaselineItem>,
}

impl BaselineDocument {
    pub fn new(reference_size: ReferenceSize, content: BaselineContent) -> Self {
        Self {
            schema: BASELINE_SCHEMA.into(),
            reference_size,
            bbox_coord_space: BBOX_COORD_SPACE.into(),
            bbox_format: BBOX_FORMAT.into(),
            tags: content.tags,
            nl: content.nl,
            nl_links: content.nl_links,
            rating: content.rating,
            items: content.items,
        }
    }

    pub fn content(&self) -> BaselineContent {
        BaselineContent {
            tags: self.tags.clone(),
            nl: self.nl.clone(),
            nl_links: self.nl_links.clone(),
            rating: self.rating,
            items: self.items.clone(),
        }
    }
}

fn invalid_at(path: impl Into<String>, message: impl Into<String>) -> DomainError {
    DomainError::InvalidAt {
        path: path.into(),
        message: message.into(),
    }
}

/// 内容中出现的全部名称（tags、items[].terms 与 nl_links[].terms），已校验并去掉首尾空白。用于在规范化之前
/// 批量查询别名。
pub fn content_names(content: &BaselineContent) -> Result<Vec<String>, DomainError> {
    let mut names = Vec::with_capacity(content.tags.len());
    for (i, t) in content.tags.iter().enumerate() {
        names.push(checked_name(t, &format!("content.tags[{i}]"))?);
    }
    for (i, item) in content.items.iter().enumerate() {
        for (j, t) in item.terms.iter().enumerate() {
            names.push(checked_name(t, &format!("content.items[{i}].terms[{j}]"))?);
        }
    }
    for (i, link) in content.nl_links.iter().enumerate() {
        for (j, t) in link.terms.iter().enumerate() {
            names.push(checked_name(
                t,
                &format!("content.nl_links[{i}].terms[{j}]"),
            )?);
        }
    }
    Ok(names)
}

fn checked_name(raw: &str, path: &str) -> Result<String, DomainError> {
    validate_term_name(raw).map_err(|e| invalid_at(path, e.to_string()))
}

/// 保留两位小数；-0 归为 0，保证文档的哈希稳定。
fn round2(v: f64) -> f64 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

fn valid_item_id(id: &str) -> bool {
    id.strip_prefix("it_").is_some_and(|rest| {
        (1..=24).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
    })
}

/// 名称去掉首尾空白、别名解析为词条名、去重（保留第一次出现的位置）。
fn normalize_names(
    raw: &[String],
    path: &str,
    aliases: &HashMap<String, String>,
) -> Result<Vec<String>, DomainError> {
    let mut seen = HashSet::with_capacity(raw.len());
    let mut out = Vec::with_capacity(raw.len());
    for (i, t) in raw.iter().enumerate() {
        let name = checked_name(t, &format!("{path}[{i}]"))?;
        let name = aliases.get(&name).cloned().unwrap_or(name);
        if seen.insert(name.clone()) {
            out.push(name);
        }
    }
    Ok(out)
}

/// 规范化并校验提交的内容。`aliases` 为「别名 → 词条名」，至少包含
/// [`content_names`] 中是别名的那些名称。任何一条不满足时返回 `DomainError::InvalidAt`，`path` 指向出错的字段。
pub fn normalize_content(
    content: &BaselineContent,
    size: ReferenceSize,
    aliases: &HashMap<String, String>,
) -> Result<BaselineContent, DomainError> {
    if content.tags.len() > MAX_TAGS {
        return Err(invalid_at(
            "content.tags",
            format!("at most {MAX_TAGS} tags"),
        ));
    }
    if content.items.len() > MAX_ITEMS {
        return Err(invalid_at(
            "content.items",
            format!("at most {MAX_ITEMS} items"),
        ));
    }
    if content.nl_links.len() > MAX_NL_LINKS {
        return Err(invalid_at(
            "content.nl_links",
            format!("at most {MAX_NL_LINKS} links"),
        ));
    }
    let tags = normalize_names(&content.tags, "content.tags", aliases)?;
    // 去掉开头空白的长度（UTF-16）：链接的区间相对于提交的 nl，规范化后前移这么多
    let mut lead = 0;
    let nl = match &content.nl {
        Some(nl) if nl.chars().count() > MAX_NL_CHARS => {
            return Err(invalid_at(
                "content.nl",
                format!("at most {MAX_NL_CHARS} characters"),
            ));
        }
        Some(nl) => {
            let trimmed = nl.trim_start();
            lead = utf16_len(&nl[..nl.len() - trimmed.len()]);
            Some(trimmed.trim_end().to_string()).filter(|s| !s.is_empty())
        }
        None => None,
    };
    let tag_set: HashSet<&str> = tags.iter().map(String::as_str).collect();
    let (w, h) = (f64::from(size.width), f64::from(size.height));
    let (half_w, half_h) = (w / 2.0, h / 2.0);
    let mut ids = HashSet::with_capacity(content.items.len());
    let mut items = Vec::with_capacity(content.items.len());
    for (i, item) in content.items.iter().enumerate() {
        let at = |field: &str| format!("content.items[{i}].{field}");
        if !valid_item_id(&item.id) {
            return Err(invalid_at(
                at("id"),
                "item id must match ^it_[0-9a-z]{1,24}$",
            ));
        }
        if !ids.insert(item.id.as_str()) {
            return Err(invalid_at(
                at("id"),
                format!("duplicate item id {}", item.id),
            ));
        }
        if item.text.chars().count() > MAX_ITEM_TEXT_CHARS {
            return Err(invalid_at(
                at("text"),
                format!("at most {MAX_ITEM_TEXT_CHARS} characters"),
            ));
        }
        if item.terms.len() > MAX_ITEM_TERMS {
            return Err(invalid_at(
                at("terms"),
                format!("at most {MAX_ITEM_TERMS} terms"),
            ));
        }
        if item.bbox.iter().any(|v| !v.is_finite()) {
            return Err(invalid_at(at("bbox"), "bbox values must be finite"));
        }
        let bbox = item.bbox.map(round2);
        let [y0, x0, y1, x1] = bbox;
        if !(y0 < y1 && x0 < x1) {
            return Err(invalid_at(
                at("bbox"),
                "bbox must have y_min < y_max and x_min < x_max",
            ));
        }
        if y0 < -half_h || y1 > half_h || x0 < -half_w || x1 > half_w {
            return Err(invalid_at(
                at("bbox"),
                format!("bbox must lie within [-{half_h}, {half_h}] x [-{half_w}, {half_w}]"),
            ));
        }
        if item.label.is_global() && bbox != [-half_h, -half_w, half_h, half_w] {
            return Err(invalid_at(
                at("bbox"),
                format!(
                    "{} items must cover the whole image [{}, {}, {half_h}, {half_w}]",
                    item.label.as_str(),
                    -half_h,
                    -half_w
                ),
            ));
        }
        let terms = normalize_names(&item.terms, &at("terms"), aliases)?;
        if let Some((j, t)) = terms
            .iter()
            .enumerate()
            .find(|(_, t)| !tag_set.contains(t.as_str()))
        {
            return Err(invalid_at(
                format!("content.items[{i}].terms[{j}]"),
                format!("{t} is not in content.tags"),
            ));
        }
        let item_content = match &item.content {
            Some(c) if c.chars().count() > MAX_ITEM_CONTENT_CHARS => {
                return Err(invalid_at(
                    at("content"),
                    format!("at most {MAX_ITEM_CONTENT_CHARS} characters"),
                ));
            }
            Some(c) => Some(c.trim().to_string()).filter(|c| !c.is_empty()),
            None => None,
        };
        if item_content.is_some() && !item.label.has_content() {
            return Err(invalid_at(
                at("content"),
                "content is only allowed on watermark and text items",
            ));
        }
        items.push(BaselineItem {
            id: item.id.clone(),
            label: item.label,
            text: item.text.clone(),
            content: item_content,
            bbox,
            terms,
        });
    }
    let nl_links = normalize_links(content, nl.as_deref(), lead, &tag_set, &ids, aliases)?;
    Ok(BaselineContent {
        tags,
        nl,
        nl_links,
        rating: content.rating,
        items,
    })
}

/// 校验并规范化 `nl_links`（规则见 docs/01 §2.2）：区间按 `lead`（nl 开头被去掉的空白，UTF-16）前移；
/// 区间在 nl 之内、不切开代理对；每条至少有一个词条或条目；词条按 tags 的规则解析、去重，至多 16 个，且在
/// tags 中；条目在 items 中；区间互不相同、两两不部分交叉；最后按 (start 升序, end 降序) 排序。
fn normalize_links(
    content: &BaselineContent,
    nl: Option<&str>,
    lead: usize,
    tags: &HashSet<&str>,
    item_ids: &HashSet<&str>,
    aliases: &HashMap<String, String>,
) -> Result<Vec<NlLink>, DomainError> {
    let Some(nl) = nl else {
        if content.nl_links.is_empty() {
            return Ok(Vec::new());
        }
        return Err(invalid_at(
            "content.nl_links",
            "nl_links must be empty when nl is null",
        ));
    };
    let boundaries = utf16_boundaries(nl);
    let len = boundaries.len() - 1;
    let mut out: Vec<NlLink> = Vec::with_capacity(content.nl_links.len());
    for (i, link) in content.nl_links.iter().enumerate() {
        let at = |field: &str| format!("content.nl_links[{i}].{field}");
        let [s, e] = link.span.map(|v| v as usize);
        if s < lead || e < lead {
            return Err(invalid_at(
                at("span"),
                "span starts inside the leading whitespace of nl",
            ));
        }
        let (s, e) = (s - lead, e - lead);
        if s >= e || e > len {
            return Err(invalid_at(
                at("span"),
                format!("span must satisfy 0 <= start < end <= {len} (UTF-16 length of nl)"),
            ));
        }
        if !boundaries[s] || !boundaries[e] {
            return Err(invalid_at(at("span"), "span splits a surrogate pair"));
        }
        let terms = normalize_names(&link.terms, &at("terms"), aliases)?;
        if terms.len() > MAX_LINK_TERMS {
            return Err(invalid_at(
                at("terms"),
                format!("at most {MAX_LINK_TERMS} terms"),
            ));
        }
        if let Some((j, t)) = terms
            .iter()
            .enumerate()
            .find(|(_, t)| !tags.contains(t.as_str()))
        {
            return Err(invalid_at(
                format!("content.nl_links[{i}].terms[{j}]"),
                format!("{t} is not in content.tags"),
            ));
        }
        if let Some(item) = &link.item
            && !item_ids.contains(item.as_str())
        {
            return Err(invalid_at(
                at("item"),
                format!("{item} is not an id in content.items"),
            ));
        }
        if terms.is_empty() && link.item.is_none() {
            return Err(invalid_at(
                format!("content.nl_links[{i}]"),
                "a link needs at least one term or an item",
            ));
        }
        let span = [s as u32, e as u32];
        if let Some(j) = out.iter().position(|o| o.span == span) {
            return Err(invalid_at(
                at("span"),
                format!(
                    "same span as content.nl_links[{j}]; links with the same span must be merged"
                ),
            ));
        }
        if let Some(j) = out.iter().position(|o| spans_cross(o.span, span)) {
            return Err(invalid_at(
                at("span"),
                format!("span partially overlaps content.nl_links[{j}]"),
            ));
        }
        out.push(NlLink {
            span,
            terms,
            item: link.item.clone(),
            origin: link.origin,
        });
    }
    sort_links(&mut out);
    Ok(out)
}

/// 修订记录的动作（契约 `RevisionAction`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionAction {
    AutoFill,
    Verify,
    Edit,
    SaveDraft,
    Revert,
    Clear,
    BatchPass,
    /// 抽检批次撤销后回到 draft
    BatchRevoke,
    /// 「统一资源库中的词条记录」把等价词条改写为代表词条（状态不变）
    TermUnify,
    Derive,
    Rederive,
}

impl RevisionAction {
    pub const ALL: [RevisionAction; 11] = [
        Self::AutoFill,
        Self::Verify,
        Self::Edit,
        Self::SaveDraft,
        Self::Revert,
        Self::Clear,
        Self::BatchPass,
        Self::BatchRevoke,
        Self::TermUnify,
        Self::Derive,
        Self::Rederive,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AutoFill => "auto_fill",
            Self::Verify => "verify",
            Self::Edit => "edit",
            Self::SaveDraft => "save_draft",
            Self::Revert => "revert",
            Self::Clear => "clear",
            Self::BatchPass => "batch_pass",
            Self::BatchRevoke => "batch_revoke",
            Self::TermUnify => "term_unify",
            Self::Derive => "derive",
            Self::Rederive => "rederive",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == s)
    }
}

/// 写基准的动作：四种人工动作与系统的自动填充。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CommitKind {
    Verify,
    SaveDraft,
    Revert,
    Clear,
    AutoFill,
    /// 「统一资源库中的词条记录」：由用户发起，把等价词条改写为代表词条；审核状态与 protected 不变
    /// （`term_unify`）。不经过人工提交的用例，不记录批次结论，不算事后缺陷
    Unify,
}

/// 提交后的状态与记录的动作。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Transition {
    pub state: ReviewState,
    pub protected: bool,
    pub action: RevisionAction,
}

/// 自动来源能否直接写基准：empty，或未被人工保存过的 draft。
pub fn auto_fill_allowed(state: ReviewState, protected: bool) -> bool {
    state == ReviewState::Empty || (state == ReviewState::Draft && !protected)
}

/// 审核状态机。`empty` 为规范化之后的内容是否为空。
/// 自动填充只能作用于 empty 或未保护的 draft，否则为冲突。
pub fn transition(
    kind: CommitKind,
    state: ReviewState,
    protected: bool,
    empty: bool,
) -> Result<Transition, DomainError> {
    let cleared = Transition {
        state: ReviewState::Empty,
        protected: false,
        action: RevisionAction::Clear,
    };
    Ok(match kind {
        CommitKind::AutoFill => {
            if !auto_fill_allowed(state, protected) {
                return Err(DomainError::Conflict(format!(
                    "auto fill is not allowed on a {} baseline{}",
                    state.as_str(),
                    if protected { " (protected)" } else { "" }
                )));
            }
            Transition {
                state: if empty {
                    ReviewState::Empty
                } else {
                    ReviewState::Draft
                },
                protected: false,
                action: RevisionAction::AutoFill,
            }
        }
        // 统一只把词条换成同组的代表词条，不会使内容变空；状态与 protected 不变
        CommitKind::Unify => Transition {
            state,
            protected,
            action: RevisionAction::TermUnify,
        },
        _ if empty => cleared,
        CommitKind::Clear => cleared,
        CommitKind::Verify => Transition {
            state: ReviewState::Verified,
            protected: false,
            action: if state == ReviewState::Verified {
                RevisionAction::Edit
            } else {
                RevisionAction::Verify
            },
        },
        CommitKind::SaveDraft => Transition {
            state: ReviewState::Draft,
            protected: true,
            action: RevisionAction::SaveDraft,
        },
        CommitKind::Revert => Transition {
            state: ReviewState::Verified,
            protected: false,
            action: RevisionAction::Revert,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: ReferenceSize = ReferenceSize {
        width: 100,
        height: 60,
    };

    fn item(id: &str, label: ItemLabel, bbox: [f64; 4], terms: &[&str]) -> BaselineItem {
        BaselineItem {
            id: id.into(),
            label,
            text: String::new(),
            content: None,
            bbox,
            terms: terms.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn content(tags: &[&str], items: Vec<BaselineItem>) -> BaselineContent {
        BaselineContent {
            tags: tags.iter().map(|s| s.to_string()).collect(),
            nl: None,
            nl_links: vec![],
            rating: None,
            items,
        }
    }

    fn link(span: [u32; 2], terms: &[&str], item: Option<&str>) -> NlLink {
        NlLink {
            span,
            terms: terms.iter().map(|s| s.to_string()).collect(),
            item: item.map(str::to_string),
            origin: LinkOrigin::Model,
        }
    }

    fn path_of(r: Result<BaselineContent, DomainError>) -> String {
        match r {
            Err(DomainError::InvalidAt { path, .. }) => path,
            other => panic!("expected InvalidAt, got {other:?}"),
        }
    }

    #[test]
    fn normalizes_names_nl_and_bbox() {
        let aliases = HashMap::from([("longhair".to_string(), "long_hair".to_string())]);
        let mut c = content(
            &["  long_hair ", "longhair", "Long Hair", "1girl", "1girl"],
            vec![item(
                "it_1",
                ItemLabel::Object,
                [-10.004, -20.005, 10.0049, -0.001],
                &["longhair", " 1girl"],
            )],
        );
        c.nl = Some("  a girl  ".into());
        let n = normalize_content(&c, SIZE, &aliases).unwrap();
        assert_eq!(n.tags, vec!["long_hair", "Long Hair", "1girl"]);
        assert_eq!(n.nl.as_deref(), Some("a girl"));
        assert_eq!(n.items[0].terms, vec!["long_hair", "1girl"]);
        assert_eq!(n.items[0].bbox, [-10.0, -20.01, 10.0, 0.0]);
        assert!(n.items[0].bbox[3].is_sign_positive(), "-0 归为 0");
        // 空白 NL 归为 null；空内容
        let mut blank = content(&[], vec![]);
        blank.nl = Some("   ".into());
        let n = normalize_content(&blank, SIZE, &HashMap::new()).unwrap();
        assert!(n.is_empty());
    }

    #[test]
    fn each_validation_rule_reports_its_path() {
        let none = HashMap::new();
        let ok_box = [-10.0, -10.0, 10.0, 10.0];
        let cases: Vec<(BaselineContent, &str)> = vec![
            (content(&["a,b"], vec![]), "content.tags[0]"),
            (content(&["ok", "  "], vec![]), "content.tags[1]"),
            (
                content(&[], vec![item("x1", ItemLabel::Object, ok_box, &[])]),
                "content.items[0].id",
            ),
            (
                content(&[], vec![item("it_A", ItemLabel::Object, ok_box, &[])]),
                "content.items[0].id",
            ),
            (
                content(
                    &[],
                    vec![
                        item("it_1", ItemLabel::Object, ok_box, &[]),
                        item("it_1", ItemLabel::Object, ok_box, &[]),
                    ],
                ),
                "content.items[1].id",
            ),
            (
                content(
                    &[],
                    vec![item(
                        "it_1",
                        ItemLabel::Object,
                        [0.0, 0.0, f64::NAN, 1.0],
                        &[],
                    )],
                ),
                "content.items[0].bbox",
            ),
            (
                content(
                    &[],
                    vec![item("it_1", ItemLabel::Object, [5.0, 0.0, 5.0, 1.0], &[])],
                ),
                "content.items[0].bbox",
            ),
            (
                content(
                    &[],
                    vec![item("it_1", ItemLabel::Object, [0.0, 2.0, 1.0, 1.0], &[])],
                ),
                "content.items[0].bbox",
            ),
            (
                content(
                    &[],
                    vec![item("it_1", ItemLabel::Object, [-31.0, 0.0, 1.0, 1.0], &[])],
                ),
                "content.items[0].bbox",
            ),
            (
                content(
                    &[],
                    vec![item("it_1", ItemLabel::Object, [0.0, 0.0, 1.0, 50.01], &[])],
                ),
                "content.items[0].bbox",
            ),
            (
                content(&[], vec![item("it_1", ItemLabel::Border, ok_box, &[])]),
                "content.items[0].bbox",
            ),
            (
                content(
                    &["a"],
                    vec![item("it_1", ItemLabel::Object, ok_box, &["a", "b"])],
                ),
                "content.items[0].terms[1]",
            ),
        ];
        for (c, expected) in cases {
            assert_eq!(path_of(normalize_content(&c, SIZE, &none)), expected);
        }
        let many = content(&vec!["t"; MAX_TAGS + 1], vec![]);
        assert_eq!(
            path_of(normalize_content(&many, SIZE, &none)),
            "content.tags"
        );
        let items: Vec<BaselineItem> = (0..=MAX_ITEMS)
            .map(|i| item(&format!("it_{i}"), ItemLabel::Object, ok_box, &[]))
            .collect();
        assert_eq!(
            path_of(normalize_content(&content(&[], items), SIZE, &none)),
            "content.items"
        );
        let mut long = content(&[], vec![]);
        long.nl = Some("x".repeat(MAX_NL_CHARS + 1));
        assert_eq!(path_of(normalize_content(&long, SIZE, &none)), "content.nl");
    }

    #[test]
    fn global_items_use_the_whole_image_and_bounds_are_inclusive() {
        let odd = ReferenceSize {
            width: 101,
            height: 61,
        };
        let full = [-30.5, -50.5, 30.5, 50.5];
        let c = content(
            &["a"],
            vec![
                item("it_1", ItemLabel::Style, full, &["a"]),
                item("it_2", ItemLabel::Censor, full, &[]),
            ],
        );
        let n = normalize_content(&c, odd, &HashMap::new()).unwrap();
        assert_eq!(n.items[0].bbox, full);
    }

    #[test]
    fn content_requires_every_field() {
        let ok: BaselineContent =
            serde_json::from_str(r#"{"tags":[],"nl":null,"nl_links":[],"rating":null,"items":[]}"#)
                .unwrap();
        assert!(ok.is_empty());
        for bad in [
            r#"{"tags":[],"nl_links":[],"rating":null,"items":[]}"#,
            r#"{"tags":[],"nl":null,"nl_links":[],"items":[]}"#,
            r#"{"tags":[],"nl":null,"rating":null,"items":[]}"#,
            r#"{"tags":[],"nl":null,"nl_links":[],"rating":null,"items":[],"x":1}"#,
            r#"{"tags":[],"nl":null,"nl_links":[],"rating":"safe","items":[]}"#,
            r#"{"tags":[],"nl":"a","nl_links":[{"span":[0,1],"terms":[],"origin":"human"}],"rating":null,"items":[]}"#,
            r#"{"tags":[],"nl":"a","nl_links":[{"span":[0,1],"terms":[],"item":null}],"rating":null,"items":[]}"#,
            r#"{"tags":[],"nl":"a","nl_links":[{"span":[-1,1],"terms":[],"item":null,"origin":"human"}],"rating":null,"items":[]}"#,
            r#"{"tags":[],"nl":null,"nl_links":[],"rating":null,"items":[{"id":"it_1","label":"object","text":"","bbox":[0,0,1,1],"terms":[]}]}"#,
        ] {
            assert!(
                serde_json::from_str::<BaselineContent>(bad).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn item_content_is_trimmed_and_only_for_watermark_and_text() {
        let none = HashMap::new();
        let ok_box = [-10.0, -10.0, 10.0, 10.0];
        let mut wm = item("it_1", ItemLabel::Watermark, ok_box, &[]);
        wm.content = Some("  @mira_draws ".into());
        let mut tx = item("it_2", ItemLabel::Text, ok_box, &[]);
        tx.content = Some("   ".into());
        let n = normalize_content(&content(&[], vec![wm, tx]), SIZE, &none).unwrap();
        assert_eq!(n.items[0].content.as_deref(), Some("@mira_draws"));
        assert_eq!(n.items[1].content, None, "空串归为 null");
        let mut obj = item("it_1", ItemLabel::Object, ok_box, &[]);
        obj.content = Some("x".into());
        assert_eq!(
            path_of(normalize_content(&content(&[], vec![obj]), SIZE, &none)),
            "content.items[0].content"
        );
        let mut obj = item("it_1", ItemLabel::Object, ok_box, &[]);
        obj.content = Some(" ".into());
        assert!(
            normalize_content(&content(&[], vec![obj]), SIZE, &none).is_ok(),
            "空白归为 null 之后不算有原文"
        );
        let mut long = item("it_1", ItemLabel::Text, ok_box, &[]);
        long.content = Some("字".repeat(MAX_ITEM_CONTENT_CHARS + 1));
        assert_eq!(
            path_of(normalize_content(&content(&[], vec![long]), SIZE, &none)),
            "content.items[0].content"
        );
        assert_eq!(ItemLabel::parse("text"), Some(ItemLabel::Text));
        assert!(!ItemLabel::Text.is_global());
    }

    #[test]
    fn links_are_shifted_resolved_and_sorted() {
        let aliases = HashMap::from([("longhair".to_string(), "long_hair".to_string())]);
        let ok_box = [-10.0, -10.0, 10.0, 10.0];
        // "  A girl with long hair 🙂 holds a red umbrella.  "：开头两个空白
        let mut c = content(
            &["long_hair", "red_umbrella", "1girl"],
            vec![item("it_1", ItemLabel::Object, ok_box, &["red_umbrella"])],
        );
        let nl = "  A girl with long hair 🙂 holds a red umbrella.  ";
        c.nl = Some(nl.into());
        let at = |needle: &str| {
            let b = nl.find(needle).unwrap();
            let s = utf16_len(&nl[..b]) as u32;
            [s, s + utf16_len(needle) as u32]
        };
        c.nl_links = vec![
            link(at("red umbrella"), &["red_umbrella"], Some("it_1")),
            link(at("long hair"), &["longhair", "long_hair"], None),
            link(at("girl with long hair"), &["1girl"], None),
            link(at("umbrella"), &[], Some("it_1")),
        ];
        let n = normalize_content(&c, SIZE, &aliases).unwrap();
        let trimmed = n.nl.as_deref().unwrap();
        assert_eq!(trimmed, "A girl with long hair 🙂 holds a red umbrella.");
        let spans: Vec<[u32; 2]> = n.nl_links.iter().map(|l| l.span).collect();
        let t16: Vec<u16> = trimmed.encode_utf16().collect();
        let text = |sp: [u32; 2]| String::from_utf16(&t16[sp[0] as usize..sp[1] as usize]).unwrap();
        assert_eq!(
            spans.iter().map(|s| text(*s)).collect::<Vec<_>>(),
            [
                "girl with long hair",
                "long hair",
                "red umbrella",
                "umbrella"
            ],
            "前移、按 (start 升序, end 降序) 排序"
        );
        assert_eq!(n.nl_links[1].terms, ["long_hair"], "别名解析并去重");
        // emoji 之后的区间：UTF-16 下标（emoji 占 2 个码元）
        assert_eq!(text(n.nl_links[2].span), "red umbrella");
    }

    #[test]
    fn link_rules_report_paths() {
        let none = HashMap::new();
        let ok_box = [-10.0, -10.0, 10.0, 10.0];
        let base = |links: Vec<NlLink>, nl: Option<&str>| {
            let mut c = content(
                &["a", "b"],
                vec![item("it_1", ItemLabel::Object, ok_box, &[])],
            );
            c.nl = nl.map(str::to_string);
            c.nl_links = links;
            c
        };
        let nl = Some(" x🙂 abcdef");
        let cases: Vec<(BaselineContent, &str)> = vec![
            (
                base(vec![link([0, 1], &["a"], None)], None),
                "content.nl_links",
            ),
            (
                base(vec![link([0, 1], &["a"], None)], Some("   ")),
                "content.nl_links",
            ),
            (
                base(vec![link([0, 2], &["a"], None)], nl),
                "content.nl_links[0].span",
            ),
            (
                base(vec![link([3, 3], &["a"], None)], nl),
                "content.nl_links[0].span",
            ),
            (
                base(vec![link([3, 99], &["a"], None)], nl),
                "content.nl_links[0].span",
            ),
            // 去掉开头空白之后「🙂」占下标 1..3，[3, 5] 前移为 [2, 4]，2 在代理对中间
            (
                base(vec![link([3, 5], &["a"], None)], nl),
                "content.nl_links[0].span",
            ),
            (
                base(vec![link([1, 5], &[], None)], nl),
                "content.nl_links[0]",
            ),
            (
                base(vec![link([1, 5], &["c"], None)], nl),
                "content.nl_links[0].terms[0]",
            ),
            (
                base(vec![link([1, 5], &["a,b"], None)], nl),
                "content.nl_links[0].terms[0]",
            ),
            (
                base(vec![link([1, 5], &[], Some("it_9"))], nl),
                "content.nl_links[0].item",
            ),
            (
                base(
                    vec![link([5, 8], &["a"], None), link([5, 8], &["b"], None)],
                    nl,
                ),
                "content.nl_links[1].span",
            ),
            (
                base(
                    vec![link([5, 8], &["a"], None), link([6, 9], &["b"], None)],
                    nl,
                ),
                "content.nl_links[1].span",
            ),
        ];
        for (c, expected) in cases {
            assert_eq!(
                path_of(normalize_content(&c, SIZE, &none)),
                expected,
                "{c:?}"
            );
        }
        let many: Vec<String> = (0..17).map(|i| format!("t{i}")).collect();
        let mut c = base(vec![], nl);
        c.tags = many.clone();
        c.nl_links = vec![NlLink {
            span: [5, 8],
            terms: many,
            item: None,
            origin: LinkOrigin::Human,
        }];
        assert_eq!(
            path_of(normalize_content(&c, SIZE, &none)),
            "content.nl_links[0].terms"
        );
        let c = base(
            (0..=MAX_NL_LINKS as u32)
                .map(|i| link([i, i + 1], &["a"], None))
                .collect(),
            nl,
        );
        assert_eq!(
            path_of(normalize_content(&c, SIZE, &none)),
            "content.nl_links"
        );
        // 嵌套与相邻都可以
        let ok = base(
            vec![
                link([5, 9], &["a"], None),
                link([5, 7], &["b"], None),
                link([9, 10], &["b"], None),
                link([1, 5], &[], Some("it_1")),
            ],
            nl,
        );
        assert!(normalize_content(&ok, SIZE, &none).is_ok());
    }

    #[test]
    fn cascade_and_rename() {
        let ok_box = [-10.0, -10.0, 10.0, 10.0];
        let links = vec![
            link([0, 4], &["a", "b"], Some("it_1")),
            link([5, 9], &["b"], None),
            link([10, 12], &["c"], Some("it_2")),
        ];
        let tags = vec!["a".to_string(), "c".to_string()];
        let items = vec![item("it_2", ItemLabel::Object, ok_box, &[])];
        let out = cascade_links(&links, &tags, &items);
        assert_eq!(
            out,
            vec![
                link([0, 4], &["a"], None),
                link([10, 12], &["c"], Some("it_2"))
            ]
        );
        let mut renamed = links.clone();
        rename_link_terms(
            &mut renamed,
            &HashMap::from([("b".to_string(), "a".to_string())]),
        );
        assert_eq!(renamed[0].terms, ["a"], "改名后重复的只保留一个");
        assert_eq!(renamed[1].terms, ["a"]);
        assert!(spans_cross([0, 5], [3, 8]));
        assert!(!spans_cross([0, 5], [5, 8]));
        assert!(!spans_cross([0, 8], [3, 5]));
        assert!(!spans_cross([3, 5], [3, 5]));
    }

    #[test]
    fn state_table() {
        use CommitKind::*;
        use ReviewState::*;
        let t = |k, s, p, e| transition(k, s, p, e).map(|t| (t.state, t.protected, t.action));
        for (s, p) in [
            (Empty, false),
            (Draft, false),
            (Draft, true),
            (Verified, false),
        ] {
            let expected_verify = if s == Verified {
                RevisionAction::Edit
            } else {
                RevisionAction::Verify
            };
            assert_eq!(
                t(Verify, s, p, false).unwrap(),
                (Verified, false, expected_verify)
            );
            assert_eq!(
                t(SaveDraft, s, p, false).unwrap(),
                (Draft, true, RevisionAction::SaveDraft)
            );
            assert_eq!(
                t(Revert, s, p, false).unwrap(),
                (Verified, false, RevisionAction::Revert)
            );
            for k in [Verify, SaveDraft, Revert, Clear] {
                assert_eq!(
                    t(k, s, p, true).unwrap(),
                    (Empty, false, RevisionAction::Clear),
                    "空内容 {k:?}"
                );
            }
            assert_eq!(
                t(Clear, s, p, false).unwrap(),
                (Empty, false, RevisionAction::Clear)
            );
            let auto = t(AutoFill, s, p, false);
            if s == Empty || (s == Draft && !p) {
                assert_eq!(auto.unwrap(), (Draft, false, RevisionAction::AutoFill));
            } else {
                assert!(matches!(auto, Err(DomainError::Conflict(_))), "{s:?} {p}");
            }
        }
        assert_eq!(
            t(AutoFill, Draft, false, true).unwrap(),
            (Empty, false, RevisionAction::AutoFill)
        );
        // 统一：每种状态（含 protected 的草稿与 sampled）都保持状态与 protected
        for (s, p) in [
            (Draft, false),
            (Draft, true),
            (Derived, false),
            (Sampled, false),
            (Verified, false),
        ] {
            assert_eq!(
                t(Unify, s, p, false).unwrap(),
                (s, p, RevisionAction::TermUnify),
                "{s:?} {p}"
            );
        }
    }
}
