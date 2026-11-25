//! 不透明游标：JSON 的十六进制编码。

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{QueryError, QueryResult};

pub fn encode<T: Serialize>(value: &T) -> String {
    let json = serde_json::to_vec(value).expect("cursor serializes");
    descrit_domain::hex_lower(&json)
}

pub fn decode<T: DeserializeOwned>(cursor: &str) -> QueryResult<T> {
    let invalid = || QueryError::Invalid("invalid cursor".into());
    if !cursor.len().is_multiple_of(2) {
        return Err(invalid());
    }
    let bytes = (0..cursor.len())
        .step_by(2)
        .map(|i| {
            cursor
                .get(i..i + 2)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        })
        .collect::<Option<Vec<u8>>>()
        .ok_or_else(invalid)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_rejects_garbage() {
        let c = encode(&("a", 1));
        assert_eq!(decode::<(String, i64)>(&c).unwrap(), ("a".to_string(), 1));
        assert!(decode::<(String, i64)>("zz").is_err());
        assert!(decode::<(String, i64)>("abc").is_err());
        assert!(decode::<(String, i64)>(&encode(&"x")).is_err());
    }
}
