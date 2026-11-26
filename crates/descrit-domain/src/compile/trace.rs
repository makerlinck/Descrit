//! 编译追踪（契约 `CompileTrace`；plans/M3-datasets.md §3.4.6）。
//!
//! [`Trace`] 是存进输出缓存（`output_cache.trace_json`）的紧凑形式：按基准 tags / items 的下标记录去向，只记
//! 默认之外的部分（删除及规则序号、改名、verbatim、去重），另记插入的 token、最终 token 序列与警告。字符转换由
//! 配置与改名后的名称决定（verbatim 的不转换），展开时重新计算，不存储。[`Trace::expand`] 展开为接口返回的
//! [`CompileTrace`]（带名称与最终文本），预览与产物详情共用。

use serde::{Deserialize, Serialize};

use super::config::{InsertPosition, ProfileConfig, Underscore};
use super::{OutputWarning, SkipReason};
use crate::{BaselineContent, ItemLabel, ReviewState};

/// 改名的原因（契约 `TraceRename.reason`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenameReason {
    /// 弃用的词条换成替代词条
    Deprecated,
    /// 按命名基准换成参考词库的成员名
    TargetVocabulary,
}

/// 实际改变了文本的字符转换（契约 `TraceTag.transforms`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transform {
    Underscore,
    EscapeParens,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rename {
    #[serde(rename = "k")]
    pub reason: RenameReason,
    #[serde(rename = "t")]
    pub to: String,
}

/// 插入的 token。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inserted {
    /// 插入规则在启用的插入规则中的序号（展开时换成 `ProfileConfig.insert` 的下标）
    #[serde(rename = "r")]
    pub rule: u32,
    #[serde(rename = "p")]
    pub position: InsertPosition,
    #[serde(rename = "t")]
    pub token: String,
    #[serde(rename = "u", default, skip_serializing_if = "std::ops::Not::not")]
    pub deduplicated: bool,
}

/// 紧凑的追踪（见模块说明）。下标都是基准中的位置。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    #[serde(rename = "s", default, skip_serializing_if = "Option::is_none")]
    pub skip: Option<SkipReason>,
    #[serde(rename = "w", default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<OutputWarning>,
    /// 被删除的词条：(下标, 删除它的规则在启用的删除规则中的序号，升序)
    #[serde(rename = "d", default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<(u32, Vec<u32>)>,
    /// 被删除的条目：(下标, 删除它的规则在启用的删除规则中的序号，升序)
    #[serde(rename = "di", default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_items: Vec<(u32, Vec<u32>)>,
    /// 改名：(下标, 依次应用的改名)
    #[serde(rename = "r", default, skip_serializing_if = "Vec::is_empty")]
    pub renamed: Vec<(u32, Vec<Rename>)>,
    /// 带 verbatim 特征（输出的词条）的词条
    #[serde(rename = "v", default, skip_serializing_if = "Vec::is_empty")]
    pub verbatim: Vec<u32>,
    /// 转换后与前面的 token 相同而被去掉的词条
    #[serde(rename = "u", default, skip_serializing_if = "Vec::is_empty")]
    pub deduplicated: Vec<u32>,
    #[serde(rename = "i", default, skip_serializing_if = "Vec::is_empty")]
    pub inserted: Vec<Inserted>,
    /// 最终的 token 序列：非负数为词条的下标，负数 -(k + 1) 为 `inserted[k]`
    #[serde(rename = "o", default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<i64>,
}

impl Trace {
    /// 准入未通过（追踪中的 tags 与 items 为空）。
    pub fn not_admitted(&self) -> bool {
        self.skip.is_some_and(|s| s != SkipReason::EmptyOutput)
    }
}

/// 契约 `TraceRename`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TraceRename {
    pub reason: RenameReason,
    pub from: String,
    pub to: String,
}

/// 契约 `TraceTag`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TraceTag {
    pub name: String,
    pub deleted_by: Vec<u32>,
    pub renamed: Vec<TraceRename>,
    pub transforms: Vec<Transform>,
    pub verbatim: bool,
    pub deduplicated: bool,
    pub output: Option<String>,
    pub output_index: Option<u32>,
}

/// 契约 `TraceItem`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TraceItem {
    pub id: String,
    pub label: ItemLabel,
    pub deleted_by: Vec<u32>,
}

/// 契约 `TraceInsert`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TraceInsert {
    pub token: String,
    pub rule: u32,
    pub position: InsertPosition,
    pub deduplicated: bool,
    pub output_index: Option<u32>,
}

/// 契约 `CompileTrace`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CompileTrace {
    pub revision: u64,
    pub review_state: ReviewState,
    pub skip_reason: Option<SkipReason>,
    pub tags: Vec<TraceTag>,
    pub items: Vec<TraceItem>,
    pub inserted: Vec<TraceInsert>,
    pub text: Option<String>,
    pub warnings: Vec<OutputWarning>,
}

/// 字符转换：`underscore = space` 把 `_` 换成空格，`escape_parens` 把 `(` `)` 换成 `\(` `\)`。返回转换后的文本与
/// 实际改变了文本的转换。
pub fn transform(name: &str, config: &ProfileConfig) -> (String, Vec<Transform>) {
    let mut out = name.to_string();
    let mut applied = Vec::new();
    if config.render.underscore == Underscore::Space && out.contains('_') {
        out = out.replace('_', " ");
        applied.push(Transform::Underscore);
    }
    if config.render.escape_parens && (out.contains('(') || out.contains(')')) {
        out = out.replace('(', "\\(").replace(')', "\\)");
        applied.push(Transform::EscapeParens);
    }
    (out, applied)
}

fn lookup<T: Clone>(pairs: &[(u32, T)], i: u32) -> Option<T> {
    pairs
        .binary_search_by_key(&i, |(k, _)| *k)
        .ok()
        .map(|p| pairs[p].1.clone())
}

impl Trace {
    /// 展开为接口形状。`content` 为编译所用的基准内容，`config` 为编译所用的配置（与指纹中的 config_hash 对应），
    /// `text` 为编译得到的文本（跳过时为 None）。
    pub fn expand(
        &self,
        content: &BaselineContent,
        revision: u64,
        review_state: ReviewState,
        config: &ProfileConfig,
        text: Option<String>,
    ) -> CompileTrace {
        let position = |idx: i64| -> Option<u32> {
            self.order.iter().position(|o| *o == idx).map(|p| p as u32)
        };
        // 紧凑追踪按「启用的规则中的序号」记录规则，展开时换成配置中的下标（契约的 deleted_by、rule）
        let deletes: Vec<u32> = config.enabled_deletes().map(|(i, _)| i as u32).collect();
        let inserts: Vec<u32> = config.enabled_inserts().map(|(i, _)| i as u32).collect();
        let index = |table: &[u32], ord: u32| table.get(ord as usize).copied().unwrap_or(ord);
        let rules = |ords: Option<Vec<u32>>| -> Vec<u32> {
            ords.unwrap_or_default()
                .into_iter()
                .map(|o| index(&deletes, o))
                .collect()
        };
        let (tags, items) = if self.not_admitted() {
            (Vec::new(), Vec::new())
        } else {
            let tags = content
                .tags
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let i = i as u32;
                    let deleted_by = rules(lookup(&self.deleted, i));
                    let verbatim = self.verbatim.binary_search(&i).is_ok();
                    if !deleted_by.is_empty() {
                        return TraceTag {
                            name: name.clone(),
                            deleted_by,
                            renamed: Vec::new(),
                            transforms: Vec::new(),
                            verbatim,
                            deduplicated: false,
                            output: None,
                            output_index: None,
                        };
                    }
                    let renames = lookup(&self.renamed, i).unwrap_or_default();
                    let mut from = name.clone();
                    let renamed: Vec<TraceRename> = renames
                        .into_iter()
                        .map(|r| {
                            let step = TraceRename {
                                reason: r.reason,
                                from: from.clone(),
                                to: r.to.clone(),
                            };
                            from = r.to;
                            step
                        })
                        .collect();
                    let (output, transforms) = if verbatim {
                        (from, Vec::new())
                    } else {
                        transform(&from, config)
                    };
                    let deduplicated = self.deduplicated.binary_search(&i).is_ok();
                    TraceTag {
                        name: name.clone(),
                        deleted_by,
                        renamed,
                        transforms,
                        verbatim,
                        deduplicated,
                        output: Some(output),
                        output_index: if deduplicated {
                            None
                        } else {
                            position(i64::from(i))
                        },
                    }
                })
                .collect();
            let items = content
                .items
                .iter()
                .enumerate()
                .map(|(j, item)| TraceItem {
                    id: item.id.clone(),
                    label: item.label,
                    deleted_by: rules(lookup(&self.deleted_items, j as u32)),
                })
                .collect();
            (tags, items)
        };
        let inserted = self
            .inserted
            .iter()
            .enumerate()
            .map(|(k, ins)| TraceInsert {
                token: ins.token.clone(),
                rule: index(&inserts, ins.rule),
                position: ins.position,
                deduplicated: ins.deduplicated,
                output_index: if ins.deduplicated {
                    None
                } else {
                    position(-(k as i64) - 1)
                },
            })
            .collect();
        CompileTrace {
            revision,
            review_state,
            skip_reason: self.skip,
            tags,
            items,
            inserted,
            text,
            warnings: self.warnings.clone(),
        }
    }
}
