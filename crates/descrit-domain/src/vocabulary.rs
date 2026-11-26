//! 参考词库（M2b 计划 §3.4.4、§3.4.5）：来源分类到 Descrit 分类的映射（booru 预设）、verbatim 名单、
//! 新词条的分类与 unknown 的补全规则、导入的上限。
//!
//! 资源库词表（`terms`）只含用户建立的与基准中用到的词条；标签集（模型标签表、图站导出、自定义列表）是参考
//! 词库，从不批量并入资源库词表。参考词库的来源分类原样保存，读取时经 [`CategoryMap`] 换成
//! [`ReferenceCategory`]（映射改变时不必改写词条行）。

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{DomainError, TermCategory, VERBATIM_WD14_KAOMOJI, WD14_KAOMOJI};

/// 导入文件的大小上限（契约 `importReferenceVocabulary`），超出时 413。
pub const REFERENCE_FILE_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// 一个参考词库至多的名称数（清理、去重之后），超出时 400。
pub const REFERENCE_NAMES_MAX: usize = 500_000;
/// 参考词条次数（`count`）的上限：存储为 64 位有符号整数。导入时超出为 400（`details.line`），模型标签表中超出的
/// 按没有次数处理（与无法解析的次数相同）。
pub const REFERENCE_COUNT_MAX: u64 = i64::MAX as u64;
/// 参考词库名称的字符数上限（去掉首尾空白之后）。
pub const REFERENCE_VOCABULARY_NAME_MAX_CHARS: usize = 120;
/// 参考词库备注的字符数上限。
pub const REFERENCE_NOTE_MAX_CHARS: usize = 2000;

/// 模型标签表的来源分类（booru 的数字分类）：0 general、4 character。rating 行（9）不登记。
pub const BOORU_SOURCE_GENERAL: &str = "0";
pub const BOORU_SOURCE_CHARACTER: &str = "4";

/// 参考词条 ID：正整数（契约 `ReferenceTermId`），在所属参考词库中按名称稳定。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReferenceTermId(pub i64);

impl fmt::Display for ReferenceTermId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// 来源分类映射到的分类（契约 `ReferenceCategory`）。`Exclude`：该来源分类的词条不参与建议、分类与名称
/// 解析（例如分级、画质词）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceCategory {
    General,
    Character,
    Copyright,
    Artist,
    Meta,
    Unknown,
    Exclude,
}

impl ReferenceCategory {
    pub const ALL: [ReferenceCategory; 7] = [
        Self::General,
        Self::Character,
        Self::Copyright,
        Self::Artist,
        Self::Meta,
        Self::Unknown,
        Self::Exclude,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Character => "character",
            Self::Copyright => "copyright",
            Self::Artist => "artist",
            Self::Meta => "meta",
            Self::Unknown => "unknown",
            Self::Exclude => "exclude",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == s)
    }

    /// 作为资源库词条的分类；`Exclude` 没有对应的分类。
    pub fn term_category(self) -> Option<TermCategory> {
        Some(match self {
            Self::General => TermCategory::General,
            Self::Character => TermCategory::Character,
            Self::Copyright => TermCategory::Copyright,
            Self::Artist => TermCategory::Artist,
            Self::Meta => TermCategory::Meta,
            Self::Unknown => TermCategory::Unknown,
            Self::Exclude => return None,
        })
    }

    /// 具体分类：既不是 unknown 也不是 exclude。新词条的分类与 unknown 的补全只取具体分类。
    pub fn is_concrete(self) -> bool {
        !matches!(self, Self::Unknown | Self::Exclude)
    }
}

impl From<TermCategory> for ReferenceCategory {
    fn from(c: TermCategory) -> Self {
        match c {
            TermCategory::General => Self::General,
            TermCategory::Character => Self::Character,
            TermCategory::Copyright => Self::Copyright,
            TermCategory::Artist => Self::Artist,
            TermCategory::Meta => Self::Meta,
            TermCategory::Unknown => Self::Unknown,
        }
    }
}

/// 导入时的初始映射（契约 `ReferenceVocabularyImport.category_preset`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CategoryPreset {
    /// booru 标签的数字分类
    #[default]
    Booru,
    /// 全部 unknown，由用户自己映射
    None,
}

/// booru 分类预设：0 → general、1 → artist、3 → copyright、4 → character、5 → meta、9 → exclude，
/// 其余 → unknown。
pub fn booru_category(source: &str) -> ReferenceCategory {
    match source {
        "0" => ReferenceCategory::General,
        "1" => ReferenceCategory::Artist,
        "3" => ReferenceCategory::Copyright,
        "4" => ReferenceCategory::Character,
        "5" => ReferenceCategory::Meta,
        "9" => ReferenceCategory::Exclude,
        _ => ReferenceCategory::Unknown,
    }
}

/// 来源分类 → 映射到的分类。没有出现的来源分类映射为 unknown；规范形式不含映射为 unknown 的项
/// （两种写法含义相同）。
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize)]
#[serde(transparent)]
pub struct CategoryMap(BTreeMap<String, ReferenceCategory>);

impl<'de> Deserialize<'de> for CategoryMap {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::new(
            BTreeMap::<String, ReferenceCategory>::deserialize(d)?,
        ))
    }
}

impl CategoryMap {
    /// 规范化：去掉映射为 unknown 的项。
    pub fn new(entries: impl IntoIterator<Item = (String, ReferenceCategory)>) -> Self {
        Self(
            entries
                .into_iter()
                .filter(|(_, c)| *c != ReferenceCategory::Unknown)
                .collect(),
        )
    }

    /// 按预设为文件中出现的来源分类建立初始映射。
    pub fn from_preset<'a>(
        preset: CategoryPreset,
        sources: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        match preset {
            CategoryPreset::None => Self::default(),
            CategoryPreset::Booru => Self::new(
                sources
                    .into_iter()
                    .map(|s| (s.to_string(), booru_category(s))),
            ),
        }
    }

    pub fn get(&self, source: &str) -> ReferenceCategory {
        self.0
            .get(source)
            .copied()
            .unwrap_or(ReferenceCategory::Unknown)
    }

    pub fn entries(&self) -> &BTreeMap<String, ReferenceCategory> {
        &self.0
    }

    /// 映射到 `categories` 之一的来源分类（`categories` 不含 unknown 时，没有出现在映射中的来源分类都不算）。
    /// 用于把「按映射后的分类筛选」换成按来源分类的条件。
    pub fn sources_mapped_to(&self, categories: &[ReferenceCategory]) -> Vec<&str> {
        self.0
            .iter()
            .filter(|(_, c)| categories.contains(c))
            .map(|(s, _)| s.as_str())
            .collect()
    }
}

/// 新词条的分类（§3.4.5）：按顺序给出各候选参考词库中同名词条映射后的分类（人工提交时先是接受的提议所属
/// 提供方的参考词库、再是已启用的参考词库按优先顺序；自动填充时只有该模型的参考词库），取第一个具体分类；
/// exclude 与 unknown 跳过，都没有时为 unknown。unknown 的补全用同一条规则（§3.4.4）。
pub fn new_term_category(candidates: impl IntoIterator<Item = ReferenceCategory>) -> TermCategory {
    candidates
        .into_iter()
        .find(|c| c.is_concrete())
        .and_then(ReferenceCategory::term_category)
        .unwrap_or(TermCategory::Unknown)
}

/// 导入文件的格式（契约 `ReferenceVocabulary.origin.format`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceFormat {
    Csv,
    Json,
    Lines,
}

impl ReferenceFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Json => "json",
            Self::Lines => "lines",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Csv, Self::Json, Self::Lines]
            .into_iter()
            .find(|f| f.as_str() == s)
    }
}

/// 参考词库的来源（契约 `ReferenceVocabulary.origin`）。
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum VocabularyOrigin {
    /// 模型标签表（扫描时自动登记）；不能删除，只能停用
    Model { model_id: String },
    /// 用户导入的文件
    File {
        file_name: Option<String>,
        format: ReferenceFormat,
    },
}

impl VocabularyOrigin {
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Model { .. } => "model",
            Self::File { .. } => "file",
        }
    }

    pub fn model_id(&self) -> Option<&str> {
        match self {
            Self::Model { model_id } => Some(model_id),
            Self::File { .. } => None,
        }
    }
}

/// verbatim 名单的内容（模型 manifest 的 `verbatim` 值，记在参考词库上）。未知的名单为 None。
pub fn verbatim_list(list: &str) -> Option<&'static [&'static str]> {
    match list {
        VERBATIM_WD14_KAOMOJI => Some(&WD14_KAOMOJI),
        _ => None,
    }
}

/// 名称是否在参考词库的 verbatim 名单中：从它新建资源库词条时带 verbatim 特征。
pub fn in_verbatim_list(list: Option<&str>, name: &str) -> bool {
    list.and_then(verbatim_list)
        .is_some_and(|names| names.contains(&name))
}

/// 来源分类的显示顺序：十进制整数按数值升序在前，其余按字符串升序在后（空串在最前）。
pub fn source_category_order(a: &str, b: &str) -> Ordering {
    let num = |s: &str| {
        (!s.is_empty() && s.len() <= 18 && s.bytes().all(|c| c.is_ascii_digit()))
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x.cmp(&y).then_with(|| a.cmp(b)),
        (Some(_), None) => {
            if b.is_empty() {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (None, Some(_)) => {
            if a.is_empty() {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (None, None) => a.cmp(b),
    }
}

/// 参考词库的名称：去掉首尾空白后 1–120 个字符，不含控制字符。
pub fn validate_vocabulary_name(raw: &str) -> Result<String, DomainError> {
    let name = raw.trim();
    let n = name.chars().count();
    if n == 0 || n > REFERENCE_VOCABULARY_NAME_MAX_CHARS {
        return Err(DomainError::Invalid(format!(
            "vocabulary name must be 1..={REFERENCE_VOCABULARY_NAME_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(DomainError::Invalid(
            "vocabulary name must not contain control characters".into(),
        ));
    }
    Ok(name.to_string())
}

/// 备注：至多 2000 个字符；空白的备注视为没有。
pub fn validate_note(raw: Option<&str>) -> Result<Option<String>, DomainError> {
    match raw {
        None => Ok(None),
        Some(s) if s.chars().count() > REFERENCE_NOTE_MAX_CHARS => Err(DomainError::Invalid(
            format!("note must be at most {REFERENCE_NOTE_MAX_CHARS} characters"),
        )),
        Some(s) if s.trim().is_empty() => Ok(None),
        Some(s) => Ok(Some(s.to_string())),
    }
}

/// 模型登记的参考词库名称：取模型名称；与已有参考词库重名时依次加 ` (2)`、` (3)`……
pub fn unique_vocabulary_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    let base: String = base
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(REFERENCE_VOCABULARY_NAME_MAX_CHARS - 6)
        .collect();
    let base = if base.is_empty() {
        "model".to_string()
    } else {
        base
    };
    if !taken(&base) {
        return base;
    }
    (2..)
        .map(|i| format!("{base} ({i})"))
        .find(|n| !taken(n))
        .expect("an unused name exists")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn booru_preset_table() {
        let cases = [
            ("0", ReferenceCategory::General),
            ("1", ReferenceCategory::Artist),
            ("2", ReferenceCategory::Unknown),
            ("3", ReferenceCategory::Copyright),
            ("4", ReferenceCategory::Character),
            ("5", ReferenceCategory::Meta),
            ("9", ReferenceCategory::Exclude),
            ("", ReferenceCategory::Unknown),
            ("general", ReferenceCategory::Unknown),
            ("00", ReferenceCategory::Unknown),
        ];
        for (source, expected) in cases {
            assert_eq!(booru_category(source), expected, "{source:?}");
        }
    }

    #[test]
    fn category_maps_default_to_unknown_and_round_trip() {
        let booru = CategoryMap::from_preset(CategoryPreset::Booru, ["0", "4", "9", "7", ""]);
        assert_eq!(booru.get("0"), ReferenceCategory::General);
        assert_eq!(booru.get("4"), ReferenceCategory::Character);
        assert_eq!(booru.get("9"), ReferenceCategory::Exclude);
        assert_eq!(booru.get("7"), ReferenceCategory::Unknown);
        assert_eq!(booru.get("absent"), ReferenceCategory::Unknown);
        assert_eq!(booru.entries().len(), 3, "unknown 项不保存");
        let none = CategoryMap::from_preset(CategoryPreset::None, ["0", "4"]);
        assert_eq!(none.get("0"), ReferenceCategory::Unknown);
        assert!(none.entries().is_empty());

        let odd = CategoryMap::new([
            ("a\"b\\c".to_string(), ReferenceCategory::Meta),
            ("中文".to_string(), ReferenceCategory::Exclude),
            ("x".to_string(), ReferenceCategory::Unknown),
        ]);
        let json = serde_json::to_string(&odd).unwrap();
        assert_eq!(serde_json::from_str::<CategoryMap>(&json).unwrap(), odd);
        assert_eq!(
            serde_json::from_str::<CategoryMap>(r#"{"0":"general","9":"exclude","2":"unknown"}"#)
                .unwrap(),
            CategoryMap::new([
                ("0".into(), ReferenceCategory::General),
                ("9".into(), ReferenceCategory::Exclude)
            ]),
            "读取时同样去掉 unknown 项"
        );
        for bad in ["[]", r#"{"0":1}"#, r#"{"0":"bogus"}"#] {
            assert!(serde_json::from_str::<CategoryMap>(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            booru.sources_mapped_to(&[ReferenceCategory::General, ReferenceCategory::Exclude]),
            vec!["0", "9"]
        );
    }

    /// 新词条的分类：取第一个具体分类，exclude 与 unknown 跳过；都没有时为 unknown。
    #[test]
    fn new_term_category_table() {
        use ReferenceCategory as R;
        let cases: [(&[R], TermCategory); 7] = [
            (&[], TermCategory::Unknown),
            (&[R::General], TermCategory::General),
            (&[R::Exclude, R::Character], TermCategory::Character),
            (&[R::Unknown, R::Artist], TermCategory::Artist),
            (&[R::Exclude], TermCategory::Unknown),
            (&[R::Unknown, R::Exclude], TermCategory::Unknown),
            (&[R::Meta, R::General], TermCategory::Meta),
        ];
        for (candidates, expected) in cases {
            assert_eq!(
                new_term_category(candidates.iter().copied()),
                expected,
                "{candidates:?}"
            );
        }
        assert_eq!(R::Exclude.term_category(), None);
        assert!(R::General.is_concrete());
        assert!(!R::Unknown.is_concrete());
        for c in TermCategory::ALL {
            assert_eq!(R::from(c).term_category(), Some(c));
        }
    }

    #[test]
    fn verbatim_lists() {
        assert!(in_verbatim_list(Some("wd14-kaomoji"), "^_^"));
        assert!(!in_verbatim_list(Some("wd14-kaomoji"), "1girl"));
        assert!(!in_verbatim_list(None, "^_^"));
        assert!(!in_verbatim_list(Some("other"), "^_^"));
    }

    #[test]
    fn source_categories_sort_naturally() {
        let mut v = vec!["10", "b", "9", "", "0", "a", "01"];
        v.sort_by(|a, b| source_category_order(a, b));
        assert_eq!(v, ["", "0", "01", "9", "10", "a", "b"]);
    }

    #[test]
    fn vocabulary_names_and_notes() {
        assert_eq!(validate_vocabulary_name("  danbooru ").unwrap(), "danbooru");
        assert!(validate_vocabulary_name("  ").is_err());
        assert!(validate_vocabulary_name(&"x".repeat(121)).is_err());
        assert!(validate_vocabulary_name(&"字".repeat(120)).is_ok());
        assert!(validate_vocabulary_name("a\nb").is_err());
        assert_eq!(validate_note(Some("  ")).unwrap(), None);
        assert_eq!(validate_note(Some("n")).unwrap().as_deref(), Some("n"));
        assert!(validate_note(Some(&"x".repeat(2001))).is_err());
        let taken = ["wd", "wd (2)"];
        assert_eq!(
            unique_vocabulary_name("wd", |n| taken.contains(&n)),
            "wd (3)"
        );
        assert_eq!(
            unique_vocabulary_name(" new ", |n| taken.contains(&n)),
            "new"
        );
        assert_eq!(unique_vocabulary_name("", |_| false), "model");
    }
}
