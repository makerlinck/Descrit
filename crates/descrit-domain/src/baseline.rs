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
}

impl ItemLabel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Object => "object",
            Self::Watermark => "watermark",
            Self::Censor => "censor",
            Self::Border => "border",
            Self::Style => "style",
        }
    }

    /// 全局条目：bbox 必须是整图。
    pub fn is_global(self) -> bool {
        matches!(self, Self::Border | Self::Style)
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
    pub text: String,
    pub bbox: [f64; 4],
    pub terms: Vec<String>,
}

/// 基准中由人编辑的部分（契约 `BaselineContent`）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaselineContent {
    pub tags: Vec<String>,
    #[serde(deserialize_with = "nullable")]
    pub nl: Option<String>,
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
            rating: content.rating,
            items: content.items,
        }
    }

    pub fn content(&self) -> BaselineContent {
        BaselineContent {
            tags: self.tags.clone(),
            nl: self.nl.clone(),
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

/// 内容中出现的全部名称（tags 与 items[].terms），已校验并去掉首尾空白。用于在规范化之前批量查询别名。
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

/// 规范化并校验提交的内容（M2a 计划 §3.5.2）。`aliases` 为「别名 → 词条名」，至少包含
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
    let tags = normalize_names(&content.tags, "content.tags", aliases)?;
    let nl = match &content.nl {
        Some(nl) if nl.chars().count() > MAX_NL_CHARS => {
            return Err(invalid_at(
                "content.nl",
                format!("at most {MAX_NL_CHARS} characters"),
            ));
        }
        Some(nl) => Some(nl.trim().to_string()).filter(|s| !s.is_empty()),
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
        items.push(BaselineItem {
            id: item.id.clone(),
            label: item.label,
            text: item.text.clone(),
            bbox,
            terms,
        });
    }
    Ok(BaselineContent {
        tags,
        nl,
        rating: content.rating,
        items,
    })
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

/// 审核状态机（M2a 计划 §3.5.3）。`empty` 为规范化之后的内容是否为空。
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
            bbox,
            terms: terms.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn content(tags: &[&str], items: Vec<BaselineItem>) -> BaselineContent {
        BaselineContent {
            tags: tags.iter().map(|s| s.to_string()).collect(),
            nl: None,
            rating: None,
            items,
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
            serde_json::from_str(r#"{"tags":[],"nl":null,"rating":null,"items":[]}"#).unwrap();
        assert!(ok.is_empty());
        for bad in [
            r#"{"tags":[],"rating":null,"items":[]}"#,
            r#"{"tags":[],"nl":null,"items":[]}"#,
            r#"{"tags":[],"nl":null,"rating":null,"items":[],"x":1}"#,
            r#"{"tags":[],"nl":null,"rating":"safe","items":[]}"#,
        ] {
            assert!(
                serde_json::from_str::<BaselineContent>(bad).is_err(),
                "{bad}"
            );
        }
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
