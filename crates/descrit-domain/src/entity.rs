//! 实体与固有属性（M2b 计划 §3.4.3；契约 `Entity`、`createEntity`）。
//!
//! 实体是一个具体的角色、作品、画师或物件。它的身份词条是资源库中指它的词条（分类与 kind 对应），固有属性是
//! 编译时「删除实体固有特征」的依据（docs/03），可以是任意分类的词条。这里只有纯规则。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{DomainError, TermCategory, TermId};

/// 名称的长度上限（字符数，去掉首尾空白之后）。
pub const ENTITY_NAME_MAX_CHARS: usize = 120;
/// 身份词条的个数上限（契约 `EntityCreate.terms.maxItems`）。
pub const ENTITY_TERMS_MAX: usize = 20;
/// 固有属性的个数上限（契约 `EntityCreate.intrinsics.maxItems`）。
pub const ENTITY_INTRINSICS_MAX: usize = 500;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Character,
    Copyright,
    Artist,
    Object,
}

impl EntityKind {
    pub const ALL: [EntityKind; 4] = [Self::Character, Self::Copyright, Self::Artist, Self::Object];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Character => "character",
            Self::Copyright => "copyright",
            Self::Artist => "artist",
            Self::Object => "object",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// 身份词条的分类：character / copyright / artist 为同名分类，object 为 general。
    pub fn identity_category(self) -> TermCategory {
        match self {
            Self::Character => TermCategory::Character,
            Self::Copyright => TermCategory::Copyright,
            Self::Artist => TermCategory::Artist,
            Self::Object => TermCategory::General,
        }
    }

    /// 分类为 `category` 的词条能否作为这一类实体的身份词条。
    pub fn accepts(self, category: TermCategory) -> bool {
        self.identity_category() == category
    }
}

/// 实体名称：去掉首尾空白后 1–120 个字符，不含控制字符。
pub fn validate_entity_name(raw: &str) -> Result<String, DomainError> {
    let name = raw.trim();
    let n = name.chars().count();
    if n == 0 || n > ENTITY_NAME_MAX_CHARS {
        return Err(DomainError::InvalidAt {
            path: "name".into(),
            message: format!("entity name must be 1..={ENTITY_NAME_MAX_CHARS} characters"),
        });
    }
    if name.chars().any(char::is_control) {
        return Err(DomainError::InvalidAt {
            path: "name".into(),
            message: "entity name must not contain control characters".into(),
        });
    }
    Ok(name.to_string())
}

/// 身份词条与固有属性列表本身的规则（词条是否存在、分类与关联由调用方按存储的数据检查）：各自不重复、
/// 不超过上限，固有属性不得包含本实体的身份词条。违反时为 400（`details.path` 指向出错的那一项）。
pub fn validate_entity_lists(terms: &[TermId], intrinsics: &[TermId]) -> Result<(), DomainError> {
    let check = |list: &[TermId], max: usize, field: &str| -> Result<(), DomainError> {
        if list.len() > max {
            return Err(DomainError::InvalidAt {
                path: field.into(),
                message: format!("at most {max} items"),
            });
        }
        let mut seen = HashSet::with_capacity(list.len());
        if let Some(i) = list.iter().position(|t| !seen.insert(*t)) {
            return Err(DomainError::InvalidAt {
                path: format!("{field}[{i}]"),
                message: format!("duplicate term {}", list[i]),
            });
        }
        Ok(())
    };
    check(terms, ENTITY_TERMS_MAX, "terms")?;
    check(intrinsics, ENTITY_INTRINSICS_MAX, "intrinsics")?;
    let identity: HashSet<TermId> = terms.iter().copied().collect();
    if let Some(i) = intrinsics.iter().position(|t| identity.contains(t)) {
        return Err(DomainError::InvalidAt {
            path: format!("intrinsics[{i}]"),
            message: format!(
                "term {} is an identity term of this entity and cannot be an intrinsic",
                intrinsics[i]
            ),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_and_identity_category_table() {
        use TermCategory::*;
        // (kind, 可以作为身份词条的分类)
        let table = [
            (EntityKind::Character, Character),
            (EntityKind::Copyright, Copyright),
            (EntityKind::Artist, Artist),
            (EntityKind::Object, General),
        ];
        for (kind, accepted) in table {
            assert_eq!(kind.identity_category(), accepted);
            for c in TermCategory::ALL {
                assert_eq!(kind.accepts(c), c == accepted, "{kind:?} × {c:?}");
            }
            assert_eq!(EntityKind::parse(kind.as_str()), Some(kind));
        }
        // meta 与 unknown 不对应任何实体
        for c in [Meta, Unknown] {
            assert!(EntityKind::ALL.iter().all(|k| !k.accepts(c)));
        }
        assert_eq!(EntityKind::parse("general"), None);
        assert_eq!(
            serde_json::to_string(&EntityKind::Object).unwrap(),
            "\"object\""
        );
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(validate_entity_name("  Alice ").unwrap(), "Alice");
        assert_eq!(
            validate_entity_name(&"名".repeat(120))
                .unwrap()
                .chars()
                .count(),
            120
        );
        for bad in ["", "   ", "a\u{0}b"] {
            assert!(validate_entity_name(bad).is_err(), "{bad:?}");
        }
        assert!(validate_entity_name(&"x".repeat(121)).is_err());
    }

    #[test]
    fn list_rules_table() {
        let t = |ids: &[i64]| ids.iter().map(|i| TermId(*i)).collect::<Vec<_>>();
        let many = |n: i64| (1..=n).map(TermId).collect::<Vec<_>>();
        // (身份词条, 固有属性, 出错的 path；None 为通过)
        let cases: Vec<(Vec<TermId>, Vec<TermId>, Option<&str>)> = vec![
            (t(&[]), t(&[]), None),
            (t(&[1, 2]), t(&[3, 4]), None),
            (many(20), t(&[]), None),
            (many(21), t(&[]), Some("terms")),
            (t(&[1]), (2..=501).map(TermId).collect(), None),
            (t(&[1]), (2..=502).map(TermId).collect(), Some("intrinsics")),
            (t(&[1, 2, 1]), t(&[]), Some("terms[2]")),
            (t(&[1]), t(&[3, 3]), Some("intrinsics[1]")),
            (t(&[1, 2]), t(&[3, 2]), Some("intrinsics[1]")),
        ];
        for (terms, intrinsics, want) in cases {
            let got = match validate_entity_lists(&terms, &intrinsics) {
                Ok(()) => None,
                Err(DomainError::InvalidAt { path, .. }) => Some(path),
                Err(e) => panic!("unexpected {e:?}"),
            };
            assert_eq!(got.as_deref(), want, "{terms:?} / {intrinsics:?}");
        }
    }
}
