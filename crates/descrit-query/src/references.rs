//! 参考词库的只读查询（M2b）：参考词库列表与详情、参考词条的补全建议与浏览、等价组视图，以及名称解析接口
//! 用到的同名参考词条。
//!
//! 映射后的分类在读取时由 `category_map_json` 得到；按分类的条件换成按来源分类（`source_category`）的条件，
//! 走 `reference_terms` 上的覆盖索引：
//! - 前缀组：先沿 `(vrid, count DESC, name, …)` 在 count 最高的 1 万个词条中找（凑够即停，结果精确），
//!   凑不够时对 `(vrid, near_key, count, source_category, name)` 的前缀范围排序；
//! - 包含组：近似键 3 个字符以上用三元组索引（FTS5 trigram）取候选再用 instr 复核；不足 3 个字符时只在每个
//!   参考词库 count 最高的 5 000 个词条中查找。
//!
//! 候选按 count 降序、以小的 LIMIT 分批读取，同名的被跳过而不够时再扩大。

use std::collections::{BTreeMap, HashMap, HashSet};

use descrit_domain::{
    CategoryMap, EquivalenceGroupId, ReferenceCategory, ReferenceFormat, ReferenceTermId,
    TermCategory, TermId, Timestamp, VocabularyId, near_key, source_category_order,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params_from_iter};
use serde::{Deserialize, Serialize};

use crate::annotation::{BRIEF, BRIEF_LEN, brief_from_row};
use crate::{
    EquivalenceGroupView, EquivalenceMemberView, Queries, QueryError, QueryResult,
    ReferenceTermMatch, ReferenceTermPage, ReferenceTermRef, ReferenceVocabularyList,
    ReferenceVocabularyView, SourceCategoryView, TermBrief, VocabularyOriginView, cursor, data_err,
};

/// 浏览的默认与最大页大小（契约 `listReferenceTerms`）。
pub const REFERENCE_TERM_PAGE_DEFAULT: u32 = 20;
pub const REFERENCE_TERM_PAGE_MAX: u32 = 500;
/// 提供 q 时（补全建议）的上限。
pub const REFERENCE_TERM_SUGGEST_MAX: u32 = 50;

/// 参考词库的一行。
#[derive(Clone, Debug)]
pub(crate) struct Vocabulary {
    pub vrid: i64,
    pub id: VocabularyId,
    pub name: String,
    pub origin_kind: String,
    pub model_id: Option<String>,
    pub file_name: Option<String>,
    pub format: Option<ReferenceFormat>,
    pub enabled: bool,
    pub priority: u32,
    pub map: CategoryMap,
    pub note: Option<String>,
    pub term_count: u64,
    pub source_counts: BTreeMap<String, u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

fn vocabulary_row(r: &Row<'_>) -> QueryResult<Vocabulary> {
    let id: String = r.get(1)?;
    let format: Option<String> = r.get(6)?;
    let map: String = r.get(9)?;
    let counts: String = r.get(12)?;
    let created: String = r.get(13)?;
    let updated: String = r.get(14)?;
    Ok(Vocabulary {
        vrid: r.get(0)?,
        id: VocabularyId::parse(&id).map_err(data_err)?,
        name: r.get(2)?,
        origin_kind: r.get(3)?,
        model_id: r.get(4)?,
        file_name: r.get(5)?,
        format: format
            .map(|f| ReferenceFormat::parse(&f).ok_or_else(|| data_err(format!("format {f}"))))
            .transpose()?,
        enabled: r.get(7)?,
        priority: r.get(8)?,
        map: serde_json::from_str(&map).map_err(data_err)?,
        note: r.get(10)?,
        term_count: r.get::<_, i64>(11)? as u64,
        source_counts: serde_json::from_str(&counts).map_err(data_err)?,
        created_at: Timestamp::parse(&created).map_err(data_err)?,
        updated_at: Timestamp::parse(&updated).map_err(data_err)?,
    })
}

/// 全部参考词库，按 priority 升序（这张表至多几十行）。
pub(crate) fn vocabularies(conn: &Connection) -> QueryResult<Vec<Vocabulary>> {
    let mut st = conn.prepare_cached(
        "SELECT vrid, vocabulary_id, name, origin_kind, model_id, file_name, format, enabled, priority,
                category_map_json, note, term_count, source_counts_json, created_at, updated_at
         FROM reference_vocabularies ORDER BY priority, vocabulary_id",
    )?;
    let mut rows = st.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(vocabulary_row(r)?);
    }
    Ok(out)
}

fn vocabulary_view(v: Vocabulary) -> ReferenceVocabularyView {
    let mut source_categories: Vec<SourceCategoryView> = v
        .source_counts
        .iter()
        .map(|(value, count)| SourceCategoryView {
            value: value.clone(),
            count: *count,
            maps_to: v.map.get(value),
        })
        .collect();
    source_categories.sort_by(|a, b| source_category_order(&a.value, &b.value));
    ReferenceVocabularyView {
        vocabulary_id: v.id,
        name: v.name,
        origin: VocabularyOriginView {
            kind: if v.origin_kind == "model" {
                "model"
            } else {
                "file"
            },
            model_id: v.model_id,
            file_name: v.file_name,
            format: v.format,
        },
        enabled: v.enabled,
        priority: v.priority,
        term_count: v.term_count,
        source_categories,
        note: v.note,
        created_at: v.created_at,
        updated_at: v.updated_at,
    }
}

/// 一个参考词库上按来源分类的条件：映射后的分类在 `allowed` 中（exclude 从不在其中）。
enum SourceFilter {
    /// 来源分类不在这些之中（allowed 含 unknown：没有出现在映射中的来源分类都算）
    NotIn(Vec<String>),
    /// 来源分类在这些之中（allowed 不含 unknown）
    In(Vec<String>),
}

impl SourceFilter {
    fn new(map: &CategoryMap, categories: &[TermCategory]) -> Self {
        let allowed = |c: ReferenceCategory| {
            c != ReferenceCategory::Exclude
                && (categories.is_empty()
                    || c.term_category().is_some_and(|t| categories.contains(&t)))
        };
        if allowed(ReferenceCategory::Unknown) {
            Self::NotIn(
                map.entries()
                    .iter()
                    .filter(|(_, c)| !allowed(**c))
                    .map(|(s, _)| s.clone())
                    .collect(),
            )
        } else {
            Self::In(
                map.entries()
                    .iter()
                    .filter(|(_, c)| allowed(**c))
                    .map(|(s, _)| s.clone())
                    .collect(),
            )
        }
    }

    fn is_empty_set(&self) -> bool {
        matches!(self, Self::In(v) if v.is_empty())
    }

    /// 来源分类是否通过（与 `clause` 相同的条件，在内存中判断）。
    fn allows(&self, source: &str) -> bool {
        match self {
            Self::NotIn(v) => !v.iter().any(|s| s == source),
            Self::In(v) => v.iter().any(|s| s == source),
        }
    }

    /// `AND source_category ...` 子句（列名为 `col`）与参数。
    fn clause(&self, col: &str, params: &mut Vec<Value>) -> String {
        let (op, values) = match self {
            Self::NotIn(v) if v.is_empty() => return String::new(),
            Self::NotIn(v) => ("NOT IN", v),
            Self::In(v) => ("IN", v),
        };
        params.extend(values.iter().map(|s| Value::from(s.clone())));
        format!(" AND {col} {op} ({})", vec!["?"; values.len()].join(", "))
    }
}

/// 一个参考词条的候选（建议与浏览共用）。
#[derive(Clone, Debug)]
struct Candidate {
    id: ReferenceTermId,
    vrid: i64,
    name: String,
    source: String,
    count: Option<u64>,
}

fn candidate(r: &Row<'_>) -> rusqlite::Result<Candidate> {
    Ok(Candidate {
        id: ReferenceTermId(r.get(0)?),
        name: r.get(1)?,
        source: r.get(2)?,
        count: r.get::<_, Option<i64>>(3)?.map(|c| c as u64),
        vrid: r.get(4)?,
    })
}

/// 建议的顺序：count 降序（没有次数的在最后）、名称升序。
fn by_count(a: &Candidate, b: &Candidate) -> std::cmp::Ordering {
    b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name))
}

/// 三元组索引的 MATCH 表达式：近似键的全部三元组都出现（候选，之后用 instr 复核）。
fn trigram_query(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let mut grams: Vec<String> = chars.windows(3).map(|w| w.iter().collect()).collect();
    grams.sort();
    grams.dedup();
    grams
        .iter()
        .map(|g| format!("\"{}\"", g.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// 资源库中与参考词条对应的词条：同名、以它为别名、或与它等价（不是已弃用的中名称最小的；全部弃用时取名称
/// 最小的）的资源库词条。
fn library_terms(
    conn: &Connection,
    items: &[(ReferenceTermId, String)],
) -> QueryResult<HashMap<ReferenceTermId, TermBrief>> {
    let mut out = HashMap::new();
    if items.is_empty() {
        return Ok(out);
    }
    let names: Vec<Value> = items.iter().map(|(_, n)| Value::from(n.clone())).collect();
    let marks = vec!["?"; items.len()].join(", ");
    let mut by_name: HashMap<String, TermBrief> = HashMap::new();
    {
        let mut st = conn.prepare(&format!(
            "SELECT {BRIEF} FROM terms t WHERE t.name IN ({marks})"
        ))?;
        let mut rows = st.query(params_from_iter(names.iter()))?;
        while let Some(r) = rows.next()? {
            let b = brief_from_row(r, 0)?;
            by_name.insert(b.name.clone(), b);
        }
    }
    let mut by_alias: HashMap<String, TermBrief> = HashMap::new();
    {
        let mut st = conn.prepare(&format!(
            "SELECT {BRIEF}, a.alias FROM term_aliases a JOIN terms t ON t.term_id = a.term_id
             WHERE a.alias IN ({marks})"
        ))?;
        let mut rows = st.query(params_from_iter(names.iter()))?;
        while let Some(r) = rows.next()? {
            by_alias.insert(r.get(BRIEF_LEN)?, brief_from_row(r, 0)?);
        }
    }
    let mut by_equivalence: HashMap<ReferenceTermId, TermBrief> = HashMap::new();
    {
        let ids: Vec<Value> = items.iter().map(|(id, _)| Value::Integer(id.0)).collect();
        let mut st = conn.prepare(&format!(
            "SELECT {BRIEF}, m.reference_term_id FROM equivalence_members m
             JOIN equivalence_members l ON l.group_id = m.group_id AND l.term_id IS NOT NULL
             JOIN terms t ON t.term_id = l.term_id
             WHERE m.reference_term_id IN ({marks}) ORDER BY t.deprecated DESC, t.name DESC"
        ))?;
        let mut rows = st.query(params_from_iter(ids.iter()))?;
        while let Some(r) = rows.next()? {
            // 逆序逐个覆盖：留下不是已弃用的、名称最小的；全部弃用时留下名称最小的（与名称解析的第 3 步相同）
            by_equivalence.insert(ReferenceTermId(r.get(BRIEF_LEN)?), brief_from_row(r, 0)?);
        }
    }
    for (id, name) in items {
        let found = by_name
            .get(name)
            .or_else(|| by_alias.get(name))
            .or_else(|| by_equivalence.get(id));
        if let Some(b) = found {
            out.insert(*id, b.clone());
        }
    }
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct BrowseCursor {
    name: String,
}

impl Queries {
    /// 等价组（契约 `EquivalenceGroup`）；不存在时为 None。
    pub fn equivalence_group(
        &self,
        group: EquivalenceGroupId,
    ) -> QueryResult<Option<EquivalenceGroupView>> {
        self.with(|conn| equivalence_group(conn, group))
    }

    /// 参考词库，按 priority 升序。
    pub fn reference_vocabularies(&self) -> QueryResult<ReferenceVocabularyList> {
        self.with(|conn| {
            Ok(ReferenceVocabularyList {
                items: vocabularies(conn)?
                    .into_iter()
                    .map(vocabulary_view)
                    .collect(),
            })
        })
    }

    pub fn reference_vocabulary(
        &self,
        id: VocabularyId,
    ) -> QueryResult<Option<ReferenceVocabularyView>> {
        self.with(|conn| {
            Ok(vocabularies(conn)?
                .into_iter()
                .find(|v| v.id == id)
                .map(vocabulary_view))
        })
    }

    /// 参考词条的补全建议（`q`）或浏览（不带 `q`，必须且只能有一个参考词库）。
    ///
    /// 建议：在指定的参考词库（省略时为全部已启用的）中先匹配前缀、再匹配包含（近似键），组内按 count 降序、
    /// 名称升序；同名的参考词条只出现一次，取优先顺序在前的参考词库的那一条；映射为 exclude 的不返回。
    /// 浏览：按名称升序、游标分页；映射为 exclude 的同样不返回（`ReferenceTermMatch.category` 只能是
    /// `TermCategory`）。
    pub fn reference_terms(
        &self,
        q: Option<&str>,
        vocabulary_ids: &[VocabularyId],
        categories: &[TermCategory],
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<ReferenceTermPage> {
        let limit = limit.unwrap_or(REFERENCE_TERM_PAGE_DEFAULT);
        let max = if q.is_some() {
            REFERENCE_TERM_SUGGEST_MAX
        } else {
            REFERENCE_TERM_PAGE_MAX
        };
        if !(1..=max).contains(&limit) {
            return Err(QueryError::Invalid(format!("limit must be 1..={max}")));
        }
        let after: Option<BrowseCursor> = match (q, cursor_str) {
            (None, Some(c)) => Some(cursor::decode(c)?),
            _ => None,
        };
        self.with(|conn| {
            let all = vocabularies(conn)?;
            let mut searched = Vec::new();
            for id in vocabulary_ids {
                let v = all.iter().find(|v| v.id == *id).ok_or_else(|| {
                    QueryError::NotFound(format!("reference vocabulary {id} does not exist"))
                })?;
                if !searched.iter().any(|s: &&Vocabulary| s.id == *id) {
                    searched.push(v);
                }
            }
            searched.sort_by_key(|v| v.priority);
            match q {
                Some(q) => {
                    if vocabulary_ids.is_empty() {
                        searched = all.iter().filter(|v| v.enabled).collect();
                    }
                    suggest(conn, q, &searched, categories, limit as usize)
                }
                None => {
                    let [v] = searched.as_slice() else {
                        return Err(QueryError::Invalid(
                            "browsing needs exactly one vocabulary_id".into(),
                        ));
                    };
                    browse(conn, v, categories, limit, after)
                }
            }
        })
    }
}

fn match_view(
    c: &Candidate,
    v: &Vocabulary,
    library: &HashMap<ReferenceTermId, TermBrief>,
) -> QueryResult<ReferenceTermMatch> {
    let category = v
        .map
        .get(&c.source)
        .term_category()
        .ok_or_else(|| data_err("an excluded reference term was selected"))?;
    Ok(ReferenceTermMatch {
        reference_term_id: c.id,
        vocabulary_id: v.id,
        vocabulary_name: v.name.clone(),
        name: c.name.clone(),
        category,
        count: c.count,
        library_term: library.get(&c.id).cloned(),
    })
}

fn browse(
    conn: &Connection,
    v: &Vocabulary,
    categories: &[TermCategory],
    limit: u32,
    after: Option<BrowseCursor>,
) -> QueryResult<ReferenceTermPage> {
    let filter = SourceFilter::new(&v.map, categories);
    if filter.is_empty_set() {
        return Ok(ReferenceTermPage {
            items: Vec::new(),
            next_cursor: None,
        });
    }
    let mut params = vec![Value::Integer(v.vrid)];
    let mut sql =
        "SELECT reference_term_id, name, source_category, count, vrid FROM reference_terms
                   WHERE vrid = ?"
            .to_string();
    if let Some(c) = after {
        sql.push_str(" AND name > ?");
        params.push(Value::from(c.name));
    }
    sql.push_str(&filter.clause("source_category", &mut params));
    sql.push_str(" ORDER BY name LIMIT ?");
    params.push(Value::Integer(i64::from(limit) + 1));
    let mut found = conn
        .prepare_cached(&sql)?
        .query_map(params_from_iter(params.iter()), candidate)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let next_cursor = if found.len() > limit as usize {
        found.truncate(limit as usize);
        Some(cursor::encode(&BrowseCursor {
            name: found.last().expect("non-empty").name.clone(),
        }))
    } else {
        None
    };
    let library = library_terms(
        conn,
        &found
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect::<Vec<_>>(),
    )?;
    let items = found
        .iter()
        .map(|c| match_view(c, v, &library))
        .collect::<QueryResult<Vec<_>>>()?;
    Ok(ReferenceTermPage { items, next_cursor })
}

/// 包含组在近似键不足 3 个字符时只在所查参考词库合计 count 最高的这么多个（不是映射为 exclude 的）词条中查找
/// （三元组索引用不上，全表扫描 15 万行要几十毫秒；1–2 个字符的输入几乎总能由前缀组凑够）。
const SHORT_CONTAINS_SCAN: i64 = 5_000;
/// 前缀组先沿 count 降序的索引在每个参考词库 count 最高的这么多个词条中找：凑够就是精确的前 k 个（其余
/// 命中的 count 都不更高）；凑不够（罕见的前缀）再对前缀范围排序。常见的短前缀（命中几万行）因此不必排序。
const PREFIX_POPULAR_SCAN: i64 = 10_000;
/// 候选按 count 降序分批读取：第一批 limit × 参考词库数个，不够（同名的候选被跳过）时每次扩大 4 倍，
/// 直到读完或达到这个上限。
const SUGGEST_SCAN_CAP: i64 = 20_000;

/// 每个参考词库各取按 count 降序的前 k 个候选的方式。
enum PerVocabulary<'a> {
    /// 前缀（near_key 的范围 [key, upper)）
    Prefix { key: &'a str, upper: &'a str },
}

impl PerVocabulary<'_> {
    fn fetch(
        &self,
        conn: &Connection,
        v: &Vocabulary,
        f: &SourceFilter,
        k: i64,
    ) -> QueryResult<Vec<Candidate>> {
        let run = |sql: &str, params: Vec<Value>| -> QueryResult<Vec<Candidate>> {
            Ok(conn
                .prepare_cached(sql)?
                .query_map(params_from_iter(params.iter()), candidate)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        };
        // count 最高的前 n 个词条（沿 (vrid, count DESC, name, …) 的索引，不排序），外层过滤、凑够 k 个即停
        let popular =
            |n: i64, cond: &str, cond_params: Vec<Value>| -> QueryResult<Vec<Candidate>> {
                let mut params = vec![Value::Integer(v.vrid), Value::Integer(n)];
                params.extend(cond_params);
                let src = f.clause("source_category", &mut params);
                params.push(Value::Integer(k));
                run(
                    &format!(
                        "SELECT reference_term_id, name, source_category, count, vrid FROM
                       (SELECT reference_term_id, name, source_category, count, vrid, near_key
                        FROM reference_terms WHERE vrid = ? ORDER BY count DESC, name LIMIT ?)
                     WHERE {cond}{src} LIMIT ?"
                    ),
                    params,
                )
            };
        match self {
            Self::Prefix { key, upper } => {
                let found = popular(
                    PREFIX_POPULAR_SCAN,
                    "near_key >= ? AND near_key < ?",
                    vec![Value::from(key.to_string()), Value::from(upper.to_string())],
                )?;
                if found.len() as i64 >= k {
                    return Ok(found);
                }
                let mut params = vec![
                    Value::Integer(v.vrid),
                    Value::from(key.to_string()),
                    Value::from(upper.to_string()),
                ];
                let src = f.clause("source_category", &mut params);
                params.push(Value::Integer(k));
                run(
                    &format!(
                        "SELECT reference_term_id, name, source_category, count, vrid FROM reference_terms
                         WHERE vrid = ? AND near_key >= ? AND near_key < ?{src}
                         ORDER BY count DESC, name LIMIT ?"
                    ),
                    params,
                )
            }
        }
    }
}

/// 一组建议（前缀组或包含组）的收集。处理顺序（契约 `listReferenceTerms`）：先去掉映射为 exclude 的词条，再按
/// 名称去重——同名的只取一条「胜者」：搜索的参考词库中优先顺序最前、分类不是 unknown 的那条，都是 unknown 时取
/// 优先顺序最前的那条（有效分类，contracts/README），按它自己的 count 排序——最后按 category 筛选胜者的分类。
/// 候选（通过 exclude 与分类筛选的词条）按 count 降序到来，不是胜者的跳过（胜者通过分类筛选时会以它自己的
/// count 出现，不通过时这个名称不返回）。
struct Picker<'a> {
    /// 产生候选的参考词库与 exclude + 分类的条件（分类筛选后没有来源分类可取的参考词库不在其中）
    filters: &'a [(&'a Vocabulary, SourceFilter)],
    /// 全部搜索的参考词库（按优先顺序）与只去掉 exclude 的条件：判断胜者
    shadows: &'a [(&'a Vocabulary, SourceFilter)],
    /// 与 `shadows` 一一对应：映射为具体分类（不是 exclude、也不是 unknown）的条件
    concrete: &'a [SourceFilter],
    /// vrid → 在 `shadows` 中的位置
    rank: HashMap<i64, usize>,
    limit: usize,
    names: HashSet<String>,
    out: Vec<Candidate>,
}

impl Picker<'_> {
    fn full(&self) -> bool {
        self.out.len() >= self.limit
    }

    /// 候选是不是它的名称的胜者：
    /// - 候选的分类是具体分类：顺序在它前面的参考词库中没有同名、具体分类的词条；
    /// - 候选的分类是 unknown：顺序在它前面的参考词库中没有同名、不是 exclude 的词条，其余参考词库中也没有同名、
    ///   具体分类的词条。
    ///
    /// 每次查找都是 `(vrid, name)` 唯一索引上的点查。
    fn is_winner(&self, conn: &Connection, c: &Candidate) -> QueryResult<bool> {
        let rank = self.rank[&c.vrid];
        let has = |v: &Vocabulary, f: &SourceFilter| -> QueryResult<bool> {
            if f.is_empty_set() {
                return Ok(false);
            }
            let mut params = vec![Value::Integer(v.vrid), Value::from(c.name.clone())];
            let src = f.clause("source_category", &mut params);
            Ok(conn
                .prepare_cached(&format!(
                    "SELECT 1 FROM reference_terms WHERE vrid = ? AND name = ?{src}"
                ))?
                .query_row(params_from_iter(params.iter()), |_| Ok(()))
                .optional()?
                .is_some())
        };
        let concrete = self.shadows[rank].0.map.get(&c.source).is_concrete();
        for (i, (v, any)) in self.shadows.iter().enumerate() {
            let beaten = match (i < rank, concrete) {
                (true, true) => has(v, &self.concrete[i])?,
                (true, false) => has(v, any)?,
                (false, true) => false,
                (false, false) => i != rank && has(v, &self.concrete[i])?,
            };
            if beaten {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// 依次考虑按 count 降序的候选，凑够 limit 为止。
    fn offer(&mut self, conn: &Connection, sorted: Vec<Candidate>) -> QueryResult<()> {
        for c in sorted {
            if self.full() {
                break;
            }
            if self.names.contains(&c.name) || !self.is_winner(conn, &c)? {
                continue;
            }
            self.names.insert(c.name.clone());
            self.out.push(c);
        }
        Ok(())
    }

    /// 每个参考词库各取按 count 降序的前 k 个、合并后依次考虑。结果精确的条件：凑够了，且每个没有读完的参考
    /// 词库读到的最后一个候选排在最后选中的那一个之后（没读到的候选不可能排在选中的前面）；否则 k 扩大 4 倍重来。
    fn offer_per_vocabulary(&mut self, conn: &Connection, how: PerVocabulary) -> QueryResult<()> {
        let (start, names) = (self.out.len(), self.names.clone());
        let mut k = self.limit as i64;
        loop {
            let mut found = Vec::new();
            let mut open_tails = Vec::new();
            let mut exhausted = true;
            for (v, f) in self.filters {
                let got = how.fetch(conn, v, f, k)?;
                if got.len() as i64 >= k {
                    exhausted = false;
                    open_tails.push(got.last().expect("k >= 1").clone());
                }
                found.extend(got);
            }
            found.sort_by(by_count);
            self.out.truncate(start);
            self.names.clone_from(&names);
            self.offer(conn, found)?;
            let exact = exhausted
                || (self.full()
                    && self.out.last().is_some_and(|last| {
                        open_tails
                            .iter()
                            .all(|t| by_count(t, last) != std::cmp::Ordering::Less)
                    }));
            if exact || k >= SUGGEST_SCAN_CAP {
                return Ok(());
            }
            k = (k * 4).min(SUGGEST_SCAN_CAP);
        }
    }

    /// 不足 3 个字符的包含组：所查参考词库合计 count 最高的 SHORT_CONTAINS_SCAN 个不是 exclude 的词条中，近似键
    /// 包含 `key` 但不以它开头、通过分类筛选的词条。每个参考词库沿 (vrid, count DESC, name) 的索引按序读出，
    /// 归并时取够这么多个就停：至多读 SHORT_CONTAINS_SCAN + 参考词库数 行，不排序（在 SQLite 中合并再排序
    /// 1.5 万行要多出约 10 ms）。
    fn offer_short_contains(&mut self, conn: &Connection, key: &str) -> QueryResult<()> {
        struct Head {
            c: Candidate,
            near_key: String,
        }
        fn next(rows: &mut rusqlite::Rows<'_>) -> QueryResult<Option<Head>> {
            Ok(match rows.next()? {
                Some(r) => Some(Head {
                    c: candidate(r)?,
                    near_key: r.get(5)?,
                }),
                None => None,
            })
        }
        let mut statements = Vec::with_capacity(self.shadows.len());
        let mut all_params = Vec::with_capacity(self.shadows.len());
        for (v, shadow) in self.shadows {
            let mut params = vec![Value::Integer(v.vrid)];
            let src = shadow.clause("source_category", &mut params);
            params.push(Value::Integer(SHORT_CONTAINS_SCAN));
            statements.push(conn.prepare_cached(&format!(
                "SELECT reference_term_id, name, source_category, count, vrid, near_key
                 FROM reference_terms WHERE vrid = ?{src} ORDER BY count DESC, name LIMIT ?"
            ))?);
            all_params.push(params);
        }
        let mut streams = Vec::with_capacity(statements.len());
        for (st, params) in statements.iter_mut().zip(&all_params) {
            streams.push(st.query(params_from_iter(params.iter()))?);
        }
        let mut heads = Vec::with_capacity(streams.len());
        for rows in &mut streams {
            heads.push(next(rows)?);
        }
        let allowed: HashMap<i64, &SourceFilter> =
            self.filters.iter().map(|(v, f)| (v.vrid, f)).collect();
        let mut found = Vec::new();
        for _ in 0..SHORT_CONTAINS_SCAN {
            // 各参考词库的下一行中按 count 降序、名称升序排在最前的（相同时取顺序靠前的参考词库）
            let Some(i) = heads
                .iter()
                .enumerate()
                .filter_map(|(i, h)| h.as_ref().map(|h| (i, h)))
                .min_by(|a, b| by_count(&a.1.c, &b.1.c))
                .map(|(i, _)| i)
            else {
                break;
            };
            let head = std::mem::replace(&mut heads[i], next(&mut streams[i])?).expect("picked");
            if head.near_key.find(key).is_some_and(|at| at > 0)
                && allowed
                    .get(&head.c.vrid)
                    .is_some_and(|f| f.allows(&head.c.source))
            {
                found.push(head.c);
            }
        }
        drop(streams);
        self.offer(conn, found)
    }

    /// 分批执行一条按 count 降序、以 `LIMIT ?` 结尾的查询（`params` 不含 LIMIT），直到凑够或读完。
    /// LIMIT 小时 SQLite 用 top-N 排序，比排序全部命中行便宜得多。
    fn offer_query(&mut self, conn: &Connection, sql: &str, params: &[Value]) -> QueryResult<()> {
        let mut fetch = (self.limit * self.filters.len()) as i64;
        let mut seen = 0usize;
        loop {
            let mut p = params.to_vec();
            p.push(Value::Integer(fetch));
            let found = conn
                .prepare_cached(sql)?
                .query_map(params_from_iter(p.iter()), candidate)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let exhausted = (found.len() as i64) < fetch;
            self.offer(conn, found.into_iter().skip(seen).collect())?;
            if self.full() || exhausted || fetch >= SUGGEST_SCAN_CAP {
                return Ok(());
            }
            seen = fetch as usize;
            fetch = (fetch * 4).min(SUGGEST_SCAN_CAP);
        }
    }
}

fn suggest(
    conn: &Connection,
    q: &str,
    searched: &[&Vocabulary],
    categories: &[TermCategory],
    limit: usize,
) -> QueryResult<ReferenceTermPage> {
    let empty = ReferenceTermPage {
        items: Vec::new(),
        next_cursor: None,
    };
    // 参考词条的名称不含控制字符（导入与登记时按 clean_provider_tag 把它们清理为空格）：q 中的控制字符同样按空格
    // 处理。否则 NUL 会提前结束三元组索引的 MATCH 表达式中的字符串（FTS5 报未结束的字符串，500）
    let q: String = q
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let key = near_key(q.trim());
    if key.is_empty() {
        return Ok(empty);
    }
    let filters: Vec<(&Vocabulary, SourceFilter)> = searched
        .iter()
        .map(|v| (*v, SourceFilter::new(&v.map, categories)))
        .filter(|(_, f)| !f.is_empty_set())
        .collect();
    if filters.is_empty() {
        return Ok(empty);
    }
    let shadows: Vec<(&Vocabulary, SourceFilter)> = searched
        .iter()
        .map(|v| (*v, SourceFilter::new(&v.map, &[])))
        .collect();
    let concrete_categories: Vec<TermCategory> = TermCategory::ALL
        .into_iter()
        .filter(|c| *c != TermCategory::Unknown)
        .collect();
    let concrete: Vec<SourceFilter> = searched
        .iter()
        .map(|v| SourceFilter::new(&v.map, &concrete_categories))
        .collect();
    let by_vrid: HashMap<i64, &Vocabulary> = filters.iter().map(|(v, _)| (v.vrid, *v)).collect();
    let mut picker = Picker {
        filters: &filters,
        shadows: &shadows,
        concrete: &concrete,
        rank: shadows
            .iter()
            .enumerate()
            .map(|(i, (v, _))| (v.vrid, i))
            .collect(),
        limit,
        names: HashSet::new(),
        out: Vec::new(),
    };

    // 前缀组（不用 LIKE：`_` 是 LIKE 的通配符）
    let upper = format!("{key}\u{10FFFF}");
    picker.offer_per_vocabulary(
        conn,
        PerVocabulary::Prefix {
            key: &key,
            upper: &upper,
        },
    )?;

    // 包含组：不是前缀的包含匹配
    if !picker.full() {
        if key.chars().count() >= 3 {
            // 三元组索引给出候选（外层，CROSS JOIN 固定连接顺序），instr 复核
            let mut params = vec![Value::from(trigram_query(&key)), Value::from(key.clone())];
            let ors: Vec<String> = filters
                .iter()
                .map(|(v, f)| {
                    params.push(Value::Integer(v.vrid));
                    format!(
                        "(rt.vrid = ?{})",
                        f.clause("rt.source_category", &mut params)
                    )
                })
                .collect();
            let sql = format!(
                "SELECT rt.reference_term_id, rt.name, rt.source_category, rt.count, rt.vrid
                 FROM reference_terms_fts f CROSS JOIN reference_terms rt
                 WHERE f.reference_terms_fts MATCH ? AND rt.reference_term_id = f.rowid
                   AND instr(rt.near_key, ?) > 1 AND ({})
                 ORDER BY rt.count DESC, rt.name LIMIT ?",
                ors.join(" OR ")
            );
            picker.offer_query(conn, &sql, &params)?;
        } else {
            // 三元组索引用不上：只在所查参考词库合计 count 最高的 SHORT_CONTAINS_SCAN 个词条中查找
            picker.offer_short_contains(conn, &key)?;
        }
    }

    let picked = picker.out;
    let library = library_terms(
        conn,
        &picked
            .iter()
            .map(|c| (c.id, c.name.clone()))
            .collect::<Vec<_>>(),
    )?;
    let items = picked
        .iter()
        .map(|c| match_view(c, by_vrid[&c.vrid], &library))
        .collect::<QueryResult<Vec<_>>>()?;
    Ok(ReferenceTermPage {
        items,
        next_cursor: None,
    })
}

// ---------- 等价组与名称解析接口用到的同名参考词条 ----------

/// 已启用的参考词库中名称为 `name`、映射不是 exclude 的参考词条，按 priority 排序（`TermResolution.references`）。
pub(crate) fn enabled_references(
    conn: &Connection,
    vocabularies: &[Vocabulary],
    name: &str,
) -> QueryResult<Vec<ReferenceTermRef>> {
    let enabled: Vec<&Vocabulary> = vocabularies.iter().filter(|v| v.enabled).collect();
    if enabled.is_empty() {
        return Ok(Vec::new());
    }
    let mut params: Vec<Value> = enabled.iter().map(|v| Value::Integer(v.vrid)).collect();
    params.push(Value::from(name.to_string()));
    let sql = format!(
        "SELECT reference_term_id, name, source_category, count, vrid FROM reference_terms
         WHERE vrid IN ({}) AND name = ?",
        vec!["?"; enabled.len()].join(", ")
    );
    let found = conn
        .prepare_cached(&sql)?
        .query_map(params_from_iter(params.iter()), candidate)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for v in enabled {
        for c in found.iter().filter(|c| c.vrid == v.vrid) {
            let category = v.map.get(&c.source);
            if category != ReferenceCategory::Exclude {
                out.push(ReferenceTermRef {
                    reference_term_id: c.id,
                    vocabulary_id: v.id,
                    vocabulary_name: v.name.clone(),
                    name: c.name.clone(),
                    category,
                });
            }
        }
    }
    Ok(out)
}

/// 与参考词条在同一组中的资源库词条：不是已弃用的中名称最小的；全部弃用时取名称最小的（与名称解析的第 3 步
/// 相同）。
pub(crate) fn library_equivalent(
    conn: &Connection,
    reference: ReferenceTermId,
) -> QueryResult<Option<TermBrief>> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT {BRIEF} FROM equivalence_members m
             JOIN equivalence_members l ON l.group_id = m.group_id AND l.term_id IS NOT NULL
             JOIN terms t ON t.term_id = l.term_id
             WHERE m.reference_term_id = ?1 ORDER BY t.deprecated, t.name LIMIT 1"
        ))?
        .query_row([reference.0], |r| brief_from_row(r, 0))
        .optional()?)
}

/// 资源库词条所在的等价组。
pub(crate) fn group_of_term(
    conn: &Connection,
    term: TermId,
) -> QueryResult<Option<EquivalenceGroupId>> {
    let id: Option<String> = conn
        .prepare_cached("SELECT group_id FROM equivalence_members WHERE term_id = ?1")?
        .query_row([term.0], |r| r.get(0))
        .optional()?;
    id.map(|s| EquivalenceGroupId::parse(&s).map_err(data_err))
        .transpose()
}

/// 等价组（契约 `EquivalenceGroup`）：资源库成员在前（按名称），参考成员在后（按参考词库的 priority）。
pub(crate) fn equivalence_group(
    conn: &Connection,
    group: EquivalenceGroupId,
) -> QueryResult<Option<EquivalenceGroupView>> {
    let exists = conn
        .prepare_cached("SELECT 1 FROM equivalence_groups WHERE group_id = ?1")?
        .query_row([group.to_string()], |_| Ok(()))
        .optional()?
        .is_some();
    if !exists {
        return Ok(None);
    }
    let mut members = Vec::new();
    {
        let mut st = conn.prepare_cached(&format!(
            "SELECT {BRIEF}, t.usage_count FROM equivalence_members m JOIN terms t ON t.term_id = m.term_id
             WHERE m.group_id = ?1 ORDER BY t.name"
        ))?;
        let mut rows = st.query([group.to_string()])?;
        while let Some(r) = rows.next()? {
            members.push(EquivalenceMemberView::Library {
                term: brief_from_row(r, 0)?,
                usage: r.get::<_, i64>(BRIEF_LEN)? as u64,
            });
        }
    }
    let vocabs = vocabularies(conn)?;
    let mut refs = Vec::new();
    {
        let mut st = conn.prepare_cached(
            "SELECT rt.reference_term_id, rt.name, rt.source_category, rt.count, rt.vrid
             FROM equivalence_members m JOIN reference_terms rt ON rt.reference_term_id = m.reference_term_id
             WHERE m.group_id = ?1",
        )?;
        let found = st
            .query_map([group.to_string()], candidate)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for c in found {
            let v = vocabs
                .iter()
                .find(|v| v.vrid == c.vrid)
                .ok_or_else(|| data_err(format!("vocabulary {}", c.vrid)))?;
            refs.push((
                v.priority,
                ReferenceTermRef {
                    reference_term_id: c.id,
                    vocabulary_id: v.id,
                    vocabulary_name: v.name.clone(),
                    name: c.name,
                    category: v.map.get(&c.source),
                },
            ));
        }
    }
    refs.sort_by_key(|(p, _)| *p);
    members.extend(
        refs.into_iter()
            .map(|(_, r)| EquivalenceMemberView::Reference { reference_term: r }),
    );
    Ok(Some(EquivalenceGroupView {
        group_id: group,
        members,
    }))
}

/// 提议条目读取时的分类：`names` 中不是资源库词条的名称在提供方（模型）参考词库中映射后的分类；exclude 与
/// 不在其中的名称不出现在结果中（读取方按 unknown 处理）。
pub(crate) fn provider_categories(
    conn: &Connection,
    vocabularies: &[Vocabulary],
    model_id: &str,
    names: &[&str],
) -> QueryResult<HashMap<String, TermCategory>> {
    let mut out = HashMap::new();
    let Some(v) = vocabularies
        .iter()
        .find(|v| v.model_id.as_deref() == Some(model_id))
    else {
        return Ok(out);
    };
    for batch in names.chunks(500) {
        let mut params = vec![Value::Integer(v.vrid)];
        params.extend(batch.iter().map(|n| Value::from(n.to_string())));
        let mut st = conn.prepare(&format!(
            "SELECT name, source_category FROM reference_terms WHERE vrid = ? AND name IN ({})",
            vec!["?"; batch.len()].join(", ")
        ))?;
        let mut rows = st.query(params_from_iter(params.iter()))?;
        while let Some(r) = rows.next()? {
            let name: String = r.get(0)?;
            let source: String = r.get(1)?;
            if let Some(c) = v.map.get(&source).term_category() {
                out.insert(name, c);
            }
        }
    }
    Ok(out)
}
