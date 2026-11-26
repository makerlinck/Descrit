//! 模型标签表 `selected_tags.csv`（表头 `tag_id,name,category,count`）。

use descrit_app::{TableTag, TagCategory, TagTable};
use descrit_domain::{
    REFERENCE_COUNT_MAX, Rating, clean_provider_tag, verbatim_list as verbatim_names,
};
use sha2::{Digest, Sha256};

/// CSV 类别：0 general、4 character、9 rating。
const CATEGORY_GENERAL: u32 = 0;
const CATEGORY_CHARACTER: u32 = 4;
const CATEGORY_RATING: u32 = 9;

/// 解析后的标签表，以及它与模型输出的对应关系。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParsedTags {
    pub table: TagTable,
    /// CSV 数据行数，等于模型输出的长度
    pub rows: usize,
    /// `table.tags[i]` 在模型输出中的下标
    pub score_index: Vec<u32>,
    /// rating 四项（general、sensitive、questionable、explicit）在模型输出中的下标
    pub rating_index: [u32; 4],
}

impl ParsedTags {
    /// general 与 character 标签数（契约 `Model.tag_count`）。
    pub fn tag_count(&self) -> u64 {
        self.table.tags.len() as u64
    }
}

/// 小写十六进制 sha256。
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub(crate) fn hex(digest: &[u8]) -> String {
    use std::fmt::Write;
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// 解析标签表。名称按 `clean_provider_tag` 清理，清理后为空的行丢弃（仍占模型输出中的一个位置）；
/// rating 行必须正好是 general、sensitive、questionable、explicit 四个（顺序不限）。
/// `verbatim_list` 为模型的 verbatim 名单（清理后的名称在其中即带 verbatim 标记）。`count` 列可选，
/// 无法解析或超过 [`REFERENCE_COUNT_MAX`] 的次数记为 None（次数只用于参考词库的建议排序）。
pub(crate) fn parse(bytes: &[u8], verbatim_list: Option<&str>) -> Result<ParsedTags, String> {
    let verbatim: &[&str] = verbatim_list.and_then(verbatim_names).unwrap_or(&[]);
    let sha256 = sha256_hex(bytes);
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(false)
        .from_reader(body);
    let headers = reader
        .headers()
        .map_err(|e| format!("cannot read the header: {e}"))?
        .clone();
    let column = |name: &str| headers.iter().position(|h| h.trim() == name);
    let count_col = column("count");
    let (Some(name_col), Some(category_col)) = (column("name"), column("category")) else {
        return Err(format!(
            "the header must contain `name` and `category` columns (got {:?})",
            headers.iter().collect::<Vec<_>>()
        ));
    };

    let mut tags = Vec::new();
    let mut score_index = Vec::new();
    let mut rating_index: [Option<u32>; 4] = [None; 4];
    let mut rows = 0usize;
    for (i, record) in reader.records().enumerate() {
        let line = i + 2;
        let record = record.map_err(|e| format!("line {line}: {e}"))?;
        let index = u32::try_from(rows).map_err(|_| "too many rows".to_string())?;
        rows += 1;
        let raw_category = record.get(category_col).unwrap_or_default().trim();
        let category: u32 = raw_category
            .parse()
            .map_err(|_| format!("line {line}: invalid category {raw_category:?}"))?;
        let name = clean_provider_tag(record.get(name_col).unwrap_or_default());
        match category {
            CATEGORY_GENERAL | CATEGORY_CHARACTER => {
                let Some(name) = name else { continue };
                tags.push(TableTag {
                    verbatim: verbatim.contains(&name.as_str()),
                    count: count_col
                        .and_then(|c| record.get(c))
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .filter(|n| *n <= REFERENCE_COUNT_MAX),
                    name,
                    category: if category == CATEGORY_GENERAL {
                        TagCategory::General
                    } else {
                        TagCategory::Character
                    },
                });
                score_index.push(index);
            }
            CATEGORY_RATING => {
                let rating = name.as_deref().and_then(Rating::parse).ok_or_else(|| {
                    format!(
                        "line {line}: unknown rating {:?} (expected general, sensitive, questionable or explicit)",
                        name.as_deref().unwrap_or_default()
                    )
                })?;
                let slot = &mut rating_index[rating_slot(rating)];
                if slot.is_some() {
                    return Err(format!("line {line}: duplicate rating {}", rating.as_str()));
                }
                *slot = Some(index);
            }
            other => return Err(format!("line {line}: unknown category {other}")),
        }
    }
    if rows == 0 {
        return Err("the tag table has no rows".into());
    }
    let missing: Vec<&str> = Rating::ALL
        .into_iter()
        .filter(|r| rating_index[rating_slot(*r)].is_none())
        .map(Rating::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!("missing rating rows: {}", missing.join(", ")));
    }
    Ok(ParsedTags {
        table: TagTable {
            sha256,
            verbatim_list: verbatim_list.map(str::to_string),
            tags,
        },
        rows,
        score_index,
        rating_index: rating_index.map(|i| i.expect("checked above")),
    })
}

fn rating_slot(rating: Rating) -> usize {
    match rating {
        Rating::General => 0,
        Rating::Sensitive => 1,
        Rating::Questionable => 2,
        Rating::Explicit => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use descrit_domain::VERBATIM_WD14_KAOMOJI;

    const RATINGS: &str =
        "9999,general,9,1\n9998,sensitive,9,1\n9997,questionable,9,1\n9996,explicit,9,1\n";

    fn csv(body: &str) -> Vec<u8> {
        format!("tag_id,name,category,count\n{body}").into_bytes()
    }

    #[test]
    fn parses_quoted_names_ratings_and_kaomoji() {
        let bytes = csv(&format!(
            "{RATINGS}1,1girl,0,100\n2,\"long, hair\",0,90\n3,\"hatsune_miku\",4,80\n4,\" , \",0,1\n5,^_^,0,5\n6,1girl,0,1\n"
        ));
        let parsed = parse(&bytes, Some(VERBATIM_WD14_KAOMOJI)).unwrap();
        assert_eq!(parsed.rows, 10);
        assert_eq!(parsed.rating_index, [0, 1, 2, 3]);
        let names: Vec<(&str, TagCategory, bool)> = parsed
            .table
            .tags
            .iter()
            .map(|t| (t.name.as_str(), t.category, t.verbatim))
            .collect();
        assert_eq!(
            names,
            vec![
                ("1girl", TagCategory::General, false),
                ("long hair", TagCategory::General, false),
                ("hatsune_miku", TagCategory::Character, false),
                ("^_^", TagCategory::General, true),
                ("1girl", TagCategory::General, false),
            ],
            "逗号删除、空白合并；清理后为空的行丢弃；重复的名称保留（由 app 去重）"
        );
        assert_eq!(parsed.score_index, vec![4, 5, 6, 8, 9]);
        assert_eq!(
            parsed
                .table
                .tags
                .iter()
                .map(|t| t.count)
                .collect::<Vec<_>>(),
            [Some(100), Some(90), Some(80), Some(5), Some(1)],
            "count 列"
        );
        assert_eq!(
            parsed.table.verbatim_list.as_deref(),
            Some(VERBATIM_WD14_KAOMOJI)
        );
        assert_eq!(parsed.tag_count(), 5);
        assert_eq!(parsed.table.sha256, sha256_hex(&bytes));
        assert_eq!(parsed.table.sha256.len(), 64);
    }

    #[test]
    fn ratings_may_appear_in_any_order_and_bom_is_ignored() {
        let mut bytes = b"\xEF\xBB\xBF".to_vec();
        bytes.extend(csv(
            "1,solo,0,1\n9,explicit,9,1\n8,general,9,1\n7,questionable,9,1\n6,sensitive,9,1\n",
        ));
        let parsed = parse(&bytes, None).unwrap();
        assert_eq!(parsed.rating_index, [2, 4, 3, 1]);
        assert_eq!(parsed.table.verbatim_list, None);
        assert_eq!(parsed.score_index, vec![0]);
    }

    #[test]
    fn invalid_tables() {
        let cases = [
            (csv("1,solo,0,1\n"), "missing rating rows"),
            (
                csv("9999,general,9,1\n9998,sensitive,9,1\n9997,questionable,9,1\n"),
                "explicit",
            ),
            (
                csv(&format!("{RATINGS}9,general,9,1\n")),
                "duplicate rating",
            ),
            (csv(&format!("{RATINGS}9,safe,9,1\n")), "unknown rating"),
            (
                csv(&format!("{RATINGS}9,artist_name,1,1\n")),
                "unknown category",
            ),
            (csv(&format!("{RATINGS}9,x,zero,1\n")), "invalid category"),
            (csv(&format!("{RATINGS}9,x,0\n")), "line 6"),
            (csv(""), "no rows"),
            (b"tag_id,tag,count\n1,a,1\n".to_vec(), "header"),
            (b"\xff\xfe,name,category\n".to_vec(), "header"),
        ];
        for (bytes, expected) in cases {
            let err = parse(&bytes, None).unwrap_err();
            assert!(
                err.contains(expected),
                "{err:?} should mention {expected:?}"
            );
        }
    }
}
