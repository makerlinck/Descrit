//! 资源筛选条件与集合。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{
    AssetOrigin, AssetStatus, BatchId, BatchVerdict, CollectionId, DatasetId, DomainError,
    MediaType, Rating, ReviewState, Timestamp, validate_term_name,
};

pub const FILTER_TEXT_MAX_CHARS: usize = 200;
pub const COLLECTION_NAME_MAX_CHARS: usize = 120;
/// `tags_include` / `tags_exclude` 的上限。
pub const FILTER_TAGS_MAX: usize = 50;

/// 资源筛选条件（契约 `AssetFilter`）。所有条件取交集；未提供的条件不限制。
///
/// 请求中的 `status` 缺省为 active；智能集合保存的筛选条件中没有 status 时不限制。
/// 空数组（`mime`、`review_states`）视为不限制。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<AssetStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<CollectionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<AssetOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<Vec<MediaType>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_states: Option<Vec<ReviewState>>,
    /// true 只包含 protected 的 draft；false 排除它们
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protected: Option<bool>,
    /// 基准分级在其中（没有分级的不匹配）；空数组不限制
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratings: Option<Vec<Rating>>,
    /// 每个词条都必须命中（按蕴含关系展开）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags_include: Option<Vec<String>>,
    /// 任一词条命中（按蕴含关系展开）的资源被排除
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags_exclude: Option<Vec<String>>,
    /// true 只包含有待审提议的资源；false 只包含没有的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_pending_proposals: Option<bool>,
    /// true 只包含有 open 问题的资源（`baselines.open_issues > 0`）；false 只包含没有的
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_issues: Option<bool>,
    /// 只包含该抽检批次的成员（批次不存在时不命中任何资源）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_batch: Option<AssetBatchFilter>,
    /// 只包含该数据集的成员（数据集不存在时不命中任何资源）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset_id: Option<DatasetId>,
    /// true 只包含基准有词条的资源；false 只包含没有的（含从未提交过的）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_tags: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_nl: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_items: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_rating: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_after: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_before: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_height: Option<u32>,
}

/// 契约 `AssetBatchFilter`：某个抽检批次的成员。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetBatchFilter {
    pub batch_id: BatchId,
    /// 只包含抽中（true）或未抽中（false）的成员
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampled: Option<bool>,
    /// 只包含结论在其中的抽中成员；空数组不限制
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verdicts: Vec<BatchVerdict>,
}

impl AssetFilter {
    pub fn validate(&self) -> Result<(), DomainError> {
        if let Some(text) = &self.text
            && text.chars().count() > FILTER_TEXT_MAX_CHARS
        {
            return Err(DomainError::Invalid(format!(
                "filter.text must be at most {FILTER_TEXT_MAX_CHARS} characters"
            )));
        }
        if self.min_width == Some(0) || self.min_height == Some(0) {
            return Err(DomainError::Invalid(
                "filter.min_width/min_height must be >= 1".into(),
            ));
        }
        for (field, names) in [
            ("tags_include", &self.tags_include),
            ("tags_exclude", &self.tags_exclude),
        ] {
            let Some(names) = names else { continue };
            if names.len() > FILTER_TAGS_MAX {
                return Err(DomainError::Invalid(format!(
                    "filter.{field} must have at most {FILTER_TAGS_MAX} names"
                )));
            }
            for (i, name) in names.iter().enumerate() {
                validate_term_name(name).map_err(|e| DomainError::InvalidAt {
                    path: format!("filter.{field}[{i}]"),
                    message: e.to_string(),
                })?;
            }
        }
        Ok(())
    }
}

/// 排序（契约 `AssetSort`）。同值时按 asset_id 升序保证稳定。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetSort {
    #[default]
    ImportedDesc,
    ImportedAsc,
    TitleAsc,
    TitleDesc,
    SizeDesc,
    SizeAsc,
    PixelsDesc,
    PixelsAsc,
}

impl AssetSort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ImportedDesc => "imported_desc",
            Self::ImportedAsc => "imported_asc",
            Self::TitleAsc => "title_asc",
            Self::TitleDesc => "title_desc",
            Self::SizeDesc => "size_desc",
            Self::SizeAsc => "size_asc",
            Self::PixelsDesc => "pixels_desc",
            Self::PixelsAsc => "pixels_asc",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionKind {
    Manual,
    Smart,
}

impl CollectionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Smart => "smart",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "manual" => Some(Self::Manual),
            "smart" => Some(Self::Smart),
            _ => None,
        }
    }
}

/// 集合：手动集合（可嵌套）或保存的筛选（智能集合）。
#[derive(Clone, Debug, PartialEq)]
pub struct Collection {
    pub id: CollectionId,
    pub name: String,
    pub kind: CollectionKind,
    pub parent_id: Option<CollectionId>,
    /// 仅智能集合有
    pub filter: Option<AssetFilter>,
    pub created_at: Timestamp,
}

impl Collection {
    /// 新建集合：校验名称，以及 kind 与 filter 的搭配。
    pub fn new(
        id: CollectionId,
        name: String,
        kind: CollectionKind,
        parent_id: Option<CollectionId>,
        filter: Option<AssetFilter>,
        created_at: Timestamp,
    ) -> Result<Self, DomainError> {
        validate_collection_name(&name)?;
        match (kind, &filter) {
            (CollectionKind::Smart, None) => {
                return Err(DomainError::Invalid(
                    "smart collection requires filter".into(),
                ));
            }
            (CollectionKind::Manual, Some(_)) => {
                return Err(DomainError::Invalid(
                    "manual collection must not have filter".into(),
                ));
            }
            (_, Some(f)) => f.validate()?,
            _ => {}
        }
        Ok(Self {
            id,
            name,
            kind,
            parent_id,
            filter,
            created_at,
        })
    }

    pub fn rename(&mut self, name: String) -> Result<(), DomainError> {
        validate_collection_name(&name)?;
        self.name = name;
        Ok(())
    }

    pub fn set_filter(&mut self, filter: AssetFilter) -> Result<(), DomainError> {
        if self.kind != CollectionKind::Smart {
            return Err(DomainError::Invalid(
                "filter is only valid for smart collections".into(),
            ));
        }
        filter.validate()?;
        self.filter = Some(filter);
        Ok(())
    }
}

pub fn validate_collection_name(name: &str) -> Result<(), DomainError> {
    let n = name.chars().count();
    if n == 0 || n > COLLECTION_NAME_MAX_CHARS || name.trim().is_empty() {
        return Err(DomainError::Invalid(format!(
            "collection name must be 1..={COLLECTION_NAME_MAX_CHARS} characters"
        )));
    }
    Ok(())
}

/// 把 `id` 移到 `new_parent` 之下是否会形成环（移到自己或自己的后代之下）。
pub fn would_create_cycle(
    parents: &HashMap<CollectionId, Option<CollectionId>>,
    id: CollectionId,
    new_parent: CollectionId,
) -> bool {
    let mut cursor = Some(new_parent);
    let mut steps = 0usize;
    while let Some(current) = cursor {
        if current == id {
            return true;
        }
        steps += 1;
        if steps > parents.len() {
            // 已有数据中存在环，按冲突处理
            return true;
        }
        cursor = parents.get(&current).copied().flatten();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cid(n: u128) -> CollectionId {
        CollectionId(ulid::Ulid(n))
    }

    #[test]
    fn filter_rejects_unknown_fields_and_validates() {
        let f: AssetFilter =
            serde_json::from_str(r#"{"text":"rain","mime":["image/png"]}"#).unwrap();
        assert_eq!(f.mime, Some(vec![MediaType::Png]));
        assert!(serde_json::from_str::<AssetFilter>(r#"{"tags":[]}"#).is_err());
        let f: AssetFilter = serde_json::from_str(
            r#"{"tags_include":["long_hair"],"tags_exclude":[],"ratings":["general"],"protected":true,"has_pending_proposals":false}"#,
        )
        .unwrap();
        assert!(f.validate().is_ok());
        let comma = AssetFilter {
            tags_include: Some(vec!["a,b".into()]),
            ..Default::default()
        };
        assert!(comma.validate().is_err());
        let many = AssetFilter {
            tags_exclude: Some(vec!["x".into(); FILTER_TAGS_MAX + 1]),
            ..Default::default()
        };
        assert!(many.validate().is_err());
        assert!(serde_json::from_str::<AssetFilter>(r#"{"mime":["image/gif"]}"#).is_err());
        let long = AssetFilter {
            text: Some("x".repeat(201)),
            ..Default::default()
        };
        assert!(long.validate().is_err());
        let zero = AssetFilter {
            min_width: Some(0),
            ..Default::default()
        };
        assert!(zero.validate().is_err());
        // 序列化时省略未设置的条件
        assert_eq!(
            serde_json::to_string(&AssetFilter::default()).unwrap(),
            "{}"
        );
    }

    #[test]
    fn collection_kind_and_filter_must_match() {
        let t = Timestamp::from_unix_millis(0);
        assert!(Collection::new(cid(1), "a".into(), CollectionKind::Smart, None, None, t).is_err());
        assert!(
            Collection::new(
                cid(1),
                "a".into(),
                CollectionKind::Manual,
                None,
                Some(AssetFilter::default()),
                t
            )
            .is_err()
        );
        assert!(Collection::new(cid(1), "".into(), CollectionKind::Manual, None, None, t).is_err());
        assert!(
            Collection::new(cid(1), "  ".into(), CollectionKind::Manual, None, None, t).is_err()
        );
        let mut c =
            Collection::new(cid(1), "a".into(), CollectionKind::Manual, None, None, t).unwrap();
        assert!(c.set_filter(AssetFilter::default()).is_err());
        assert!(c.rename("x".repeat(121)).is_err());
        assert!(c.rename("新名字".into()).is_ok());
    }

    #[test]
    fn detects_cycles() {
        // 1 ← 2 ← 3（3 的父是 2，2 的父是 1）
        let parents = HashMap::from([
            (cid(1), None),
            (cid(2), Some(cid(1))),
            (cid(3), Some(cid(2))),
        ]);
        assert!(would_create_cycle(&parents, cid(1), cid(1)));
        assert!(would_create_cycle(&parents, cid(1), cid(3)));
        assert!(would_create_cycle(&parents, cid(2), cid(3)));
        assert!(!would_create_cycle(&parents, cid(3), cid(1)));
        assert!(!would_create_cycle(&parents, cid(2), cid(1)));
    }
}
