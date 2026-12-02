//! 标识符：资源为 SHA-256 十六进制，其它对象为 ULID。

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("invalid asset id: {0}")]
    AssetId(String),
    #[error("invalid ULID: {0}")]
    Ulid(String),
}

/// 资源 ID：原始字节 SHA-256 的小写十六进制（64 个字符）。
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct AssetId(String);

impl AssetId {
    pub fn parse(s: &str) -> Result<Self, IdError> {
        if s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Ok(Self(s.to_string()))
        } else {
            Err(IdError::AssetId(s.to_string()))
        }
    }

    pub fn from_digest(digest: &[u8; 32]) -> Self {
        Self(hex_lower(digest))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for AssetId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for AssetId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        AssetId::parse(&s).map_err(serde::de::Error::custom)
    }
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0x0f)] as char);
    }
    out
}

/// 契约中的 ULID 格式：26 个 Crockford Base32 大写字符。
fn parse_ulid(s: &str) -> Result<ulid::Ulid, IdError> {
    let valid = s.len() == 26
        && s.as_bytes()[0] <= b'7'
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'H' | b'J' | b'K' | b'M' | b'N' | b'P'..=b'T' | b'V'..=b'Z'));
    if !valid {
        return Err(IdError::Ulid(s.to_string()));
    }
    ulid::Ulid::from_string(s).map_err(|_| IdError::Ulid(s.to_string()))
}

macro_rules! ulid_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
        pub struct $name(pub ulid::Ulid);

        impl $name {
            pub fn parse(s: &str) -> Result<Self, IdError> {
                parse_ulid(s).map(Self)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let mut buf = [0u8; ulid::ULID_LEN];
                f.write_str(self.0.array_to_str(&mut buf))
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                $name::parse(&s).map_err(serde::de::Error::custom)
            }
        }
    };
}

ulid_id!(
    /// 集合 ID
    CollectionId
);
ulid_id!(
    /// 来源记录 ID
    SourceId
);
ulid_id!(
    /// 任务 ID
    JobId
);
ulid_id!(
    /// 上传会话 ID
    UploadSessionId
);
ulid_id!(
    /// 提议 ID
    ProposalId
);
ulid_id!(
    /// 参考词库 ID
    VocabularyId
);
ulid_id!(
    /// 等价组 ID
    EquivalenceGroupId
);
ulid_id!(
    /// 实体 ID
    EntityId
);
ulid_id!(
    /// 问题 ID
    IssueId
);
ulid_id!(
    /// 抽检批次 ID
    BatchId
);
ulid_id!(
    /// 编译配置（profile）ID
    ProfileId
);
ulid_id!(
    /// 数据集 ID
    DatasetId
);
ulid_id!(
    /// 数据集目标 ID
    TargetId
);
ulid_id!(
    /// 构建 ID
    BuildId
);
ulid_id!(
    /// 编译运行 ID
    RunId
);
ulid_id!(
    /// 导出记录 ID
    ExportId
);
ulid_id!(
    /// 调用记录 ID（每次写入时新生成）
    CallId
);
ulid_id!(
    /// 用户提示词预设 ID（内置预设的 id 为 `builtin:<用途>`，见 `prompt::PresetId`）
    UserPresetId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_id_requires_lowercase_hex64() {
        let ok = "a".repeat(64);
        assert!(AssetId::parse(&ok).is_ok());
        assert!(AssetId::parse(&"A".repeat(64)).is_err());
        assert!(AssetId::parse(&"a".repeat(63)).is_err());
        assert!(AssetId::parse(&format!("{}g", "a".repeat(63))).is_err());
        assert_eq!(AssetId::from_digest(&[0xab; 32]).as_str(), "ab".repeat(32));
    }

    #[test]
    fn ulid_round_trip_and_pattern() {
        let id = JobId(ulid::Ulid::from_parts(1_795_581_060_123, 42));
        let s = id.to_string();
        assert_eq!(s.len(), 26);
        assert_eq!(JobId::parse(&s).unwrap(), id);
        assert!(JobId::parse(&s.to_lowercase()).is_err());
        assert!(JobId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAI").is_err());
        assert!(JobId::parse("81ARZ3NDEKTSV4RRFFQ69G5FAV").is_err());
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<JobId>(&json).unwrap(), id);
    }
}
