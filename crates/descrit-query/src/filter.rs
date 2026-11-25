//! 把 `AssetFilter` 翻译成 SQL 条件（资源表别名为 `a`，基准表别名为 `b`）。

use std::collections::BTreeSet;

use descrit_domain::{
    AssetFilter, AssetStatus, CollectionId, CollectionKind, search_fold, validate_term_name,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params_from_iter};

use crate::{QueryResult, data_err};

/// 一组以 AND 连接的条件及其参数（按出现顺序绑定 `?`）。
#[derive(Default, Debug)]
pub struct Where {
    clauses: Vec<Clause>,
    params: Vec<Value>,
    /// 有条件引用了基准表 `b`
    pub baseline: bool,
    /// 请求本身的 tags_exclude（展开后的词条）：放在最后，计数时改为「总数 − 命中数」
    excluded: Option<BTreeSet<i64>>,
    /// `clauses`（不含 `excluded`）只涉及资源状态、审核状态、protected 与待审提议时，与之等价的
    /// 统计表 `library_counts` 上的条件与参数：计数直接对该表求和。之后再加入任何条件都会清除它
    counts: Option<(String, Vec<Value>)>,
    /// 条件只有 status 与词条时从词条一侧计数（见 `TermCount`）；之后再加入任何条件都会清除它
    term_count: Option<TermCount>,
}

/// 只有 status 与词条条件时的计数方式。
#[derive(Debug)]
enum TermCount {
    /// status 加一个 tags_include（展开后的词条）：总数就是含有这些词条之一的资源数
    Include(AssetStatus, BTreeSet<i64>),
    /// status 加 tags_exclude：总数读统计表，命中数从词条一侧计数
    Exclude(AssetStatus),
}

#[derive(Debug)]
struct Clause {
    sql: String,
    /// `a.status = ?`：所有排序索引都以 status 开头
    status: bool,
}

impl Where {
    pub fn push(&mut self, clause: impl Into<String>, params: impl IntoIterator<Item = Value>) {
        self.counts = None;
        self.term_count = None;
        self.clauses.push(Clause {
            sql: clause.into(),
            status: false,
        });
        self.params.extend(params);
    }

    /// 引用基准表 `b` 的条件。
    pub fn push_baseline(
        &mut self,
        clause: impl Into<String>,
        params: impl IntoIterator<Item = Value>,
    ) {
        self.baseline = true;
        self.push(clause, params);
    }

    pub fn push_status(&mut self, status: AssetStatus) {
        self.counts = None;
        self.term_count = None;
        self.clauses.push(Clause {
            sql: "a.status = ?".into(),
            status: true,
        });
        self.params.push(Value::from(status.as_str().to_string()));
    }

    /// 按排序取一页：沿以 status 开头的排序索引走，取够一页就停。
    pub fn sql(&self) -> String {
        self.with_excluded(self.render(false))
    }

    /// 与 `sql()` / `scan_sql()` 对应的参数。
    pub fn params(&self) -> Vec<Value> {
        let mut out = self.params.clone();
        if let Some(ids) = &self.excluded {
            out.extend(tag_clause(ids, true).1);
        }
        out
    }

    fn with_excluded(&self, sql: String) -> String {
        match &self.excluded {
            Some(ids) => format!("{sql} AND {}", tag_clause(ids, true).0),
            None => sql,
        }
    }

    /// 满足条件的资源数。有 tags_exclude 时按「不含排除条件的总数 − 其中命中排除词条的数量」计算：
    /// 两个计数都很便宜（命中数从词条的投影出发），而 `NOT IN` 要对每个资源探查一次。
    ///
    /// 除排除条件外只有状态类条件时，「总数」直接读统计表，与资源数无关。
    pub fn count(&self, conn: &Connection) -> QueryResult<u64> {
        if let Some(TermCount::Include(status, ids)) = &self.term_count {
            return Ok(count_with_terms(conn, *status, ids)?.max(0) as u64);
        }
        let base = self.render(self.clauses.iter().any(|c| !c.status));
        let total: i64 = match &self.counts {
            Some((clause, params)) => conn
                .prepare_cached(&format!(
                    "SELECT COALESCE(SUM(n), 0) FROM library_counts WHERE {clause}"
                ))?
                .query_row(params_from_iter(params.iter()), |r| r.get(0))?,
            None => conn
                .prepare_cached(&format!(
                    "SELECT COUNT(*) FROM {} WHERE {base}",
                    self.from()
                ))?
                .query_row(params_from_iter(self.params.iter()), |r| r.get(0))?,
        };
        if total < 0 {
            return Err(data_err(format!("negative count {total}")));
        }
        let Some(ids) = &self.excluded else {
            return Ok(total as u64);
        };
        let hit: i64 = match &self.term_count {
            Some(TermCount::Exclude(status)) => count_with_terms(conn, *status, ids)?,
            _ => {
                let (clause, ids) = tag_clause(ids, false);
                let mut params = self.params.clone();
                params.extend(ids);
                conn.prepare_cached(&format!(
                    "SELECT COUNT(*) FROM {} WHERE +{base} AND {clause}",
                    self.from()
                ))?
                .query_row(params_from_iter(params.iter()), |r| r.get(0))?
            }
        };
        // 两条语句各自是一个读快照，并发写入时可能相差几个资源；不让差值变成负数
        Ok(total.saturating_sub(hit).max(0) as u64)
    }

    /// 需要访问全部匹配行的语句（计数、展开选择）。除 status 外还有其它条件时，
    /// status 索引几乎不缩小范围（大部分资源是 active），却要为每一行回表；
    /// 写成 `+a.status` 让 SQLite 改为顺序扫描表（10 万行：约 14ms，回表约 130ms）。
    /// 集合成员条件（`a.asset_id IN (...)`）仍可走主键。
    pub fn scan_sql(&self) -> String {
        self.with_excluded(self.render(self.clauses.iter().any(|c| !c.status)))
    }

    /// 计数与展开选择时的 FROM 子句：只有条件引用了基准时才连接基准表。连接时先按整数键顺序扫描基准表、
    /// 再按 rid 取资源行（两边都按 rid 顺序访问）；反过来沿资源的排序索引逐行查基准表要慢得多。
    pub fn from(&self) -> &'static str {
        if self.baseline {
            "baselines b CROSS JOIN assets a ON a.rid = b.rid"
        } else {
            "assets a"
        }
    }

    fn render(&self, unindexed_status: bool) -> String {
        if self.clauses.is_empty() {
            return "1".to_string();
        }
        self.clauses
            .iter()
            .map(|c| {
                if c.status && unindexed_status {
                    format!("+{}", c.sql)
                } else {
                    c.sql.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    }
}

/// 请求筛选：status 缺省为 active。
pub fn request_filter(conn: &Connection, filter: &AssetFilter) -> QueryResult<Where> {
    let mut w = Where::default();
    w.push_status(filter.status.unwrap_or(AssetStatus::Active));
    let excluded = push_conditions(conn, filter, &mut Vec::new(), &mut w)?;
    w.excluded = excluded;
    // 排除条件不在 clauses 中（计数时另外减去），统计表上的条件同样不含它
    w.counts = counts_clause(&AssetFilter {
        tags_exclude: None,
        ..filter.clone()
    });
    w.term_count = term_count(conn, filter, w.excluded.is_some())?;
    Ok(w)
}

/// 筛选只含 status 与词条条件（一个 tags_include，或只有 tags_exclude）时，按词条一侧计数的方式。
fn term_count(
    conn: &Connection,
    f: &AssetFilter,
    has_excluded: bool,
) -> QueryResult<Option<TermCount>> {
    let bare = AssetFilter {
        status: f.status,
        tags_include: f.tags_include.clone(),
        tags_exclude: f.tags_exclude.clone(),
        ..AssetFilter::default()
    };
    if bare != *f {
        return Ok(None);
    }
    let status = f.status.unwrap_or(AssetStatus::Active);
    let include = f.tags_include.as_deref().unwrap_or_default();
    Ok(match include {
        [] if has_excluded => Some(TermCount::Exclude(status)),
        [name] if !has_excluded => match resolve_name(conn, name)? {
            Some(id) => Some(TermCount::Include(status, implying_closure(conn, id)?)),
            None => None, // 条件为 0，按资源计数同样便宜
        },
        _ => None,
    })
}

/// 状态为 `status`、含有 `ids` 中任一词条的资源数。两种做法按规模选：
/// - 命中少（各词条 usage 之和不超过要排除的那部分资源数）：逐个命中的资源取资源行检查 status；
/// - 命中多：从词条一侧计数（投影 `baseline_terms` 按 (term_id, rid) 有索引），不必为每个命中的资源取一次
///   资源行。active 时为「全部 − 不是 active 的」（回收站通常很小），其它状态只在该状态的资源中计数。
///
/// 10 万资源中 5 万个命中时约 19 → 5 ms；500 个命中时与逐个检查相同（约 0.2 ms）。
fn count_with_terms(
    conn: &Connection,
    status: AssetStatus,
    ids: &BTreeSet<i64>,
) -> QueryResult<i64> {
    // 没有资源使用的词条（usage_count = 0，例如刚建的蕴含词条）不参与；usage 之和是命中数的上界
    let marks = vec!["?"; ids.len()].join(", ");
    let used: Vec<(i64, i64)> = conn
        .prepare(&format!(
            "SELECT term_id, usage_count FROM terms WHERE term_id IN ({marks}) AND usage_count > 0"
        ))?
        .query_map(params_from_iter(ids.iter()), |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if used.is_empty() {
        return Ok(0);
    }
    let usage: i64 = used.iter().map(|(_, u)| u).sum();
    let marks = vec!["?"; used.len()].join(", ");
    let term_params = || -> Vec<Value> { used.iter().map(|(i, _)| Value::Integer(*i)).collect() };
    let status_value = Value::from(status.as_str().to_string());
    // 与 status 不同（active 时）或相同（其它状态时）的资源数：从统计表读，与资源数无关
    let active = status == AssetStatus::Active;
    let side: i64 = conn
        .prepare_cached(if active {
            "SELECT COALESCE(SUM(n), 0) FROM library_counts WHERE status <> ?1"
        } else {
            "SELECT COALESCE(SUM(n), 0) FROM library_counts WHERE status = ?1"
        })?
        .query_row([&status_value], |r| r.get(0))?;
    if usage <= side {
        let mut params = vec![status_value];
        params.extend(term_params());
        return Ok(conn
            .prepare(&format!(
                "SELECT COUNT(*) FROM assets a WHERE +a.status = ? AND a.rid IN
                   (SELECT bt.rid FROM baseline_terms bt WHERE bt.term_id IN ({marks}))"
            ))?
            .query_row(params_from_iter(params.iter()), |r| r.get(0))?);
    }
    // 每个 (rid, term_id) 至多一行：只有一个词条时不必去重
    let distinct = if used.len() == 1 {
        "COUNT(*)"
    } else {
        "COUNT(DISTINCT bt.rid)"
    };
    let count = |extra: &str, params: Vec<Value>| -> QueryResult<i64> {
        let mut all = term_params();
        all.extend(params);
        Ok(conn
            .prepare(&format!(
                "SELECT {distinct} FROM baseline_terms bt WHERE bt.term_id IN ({marks}){extra}"
            ))?
            .query_row(params_from_iter(all.iter()), |r| r.get(0))?)
    };
    if active {
        let all = count("", vec![])?;
        // 列出其它状态而不写 `<> 'active'`：后者不能走以 status 开头的索引
        let other = count(
            " AND bt.rid IN (SELECT rid FROM assets WHERE status IN ('trashed', 'purged'))",
            vec![],
        )?;
        // 两条语句各自是一个读快照，并发写入时可能相差几个资源
        Ok((all - other).max(0))
    } else {
        count(
            " AND bt.rid IN (SELECT rid FROM assets WHERE status = ?)",
            vec![status_value],
        )
    }
}

/// 筛选只含 status、review_states、protected、has_pending_proposals 时，`library_counts` 上的等价条件。
/// 其它任何条件（包括空数组）都返回 None，由 `Where::count` 按资源计数。
fn counts_clause(f: &AssetFilter) -> Option<(String, Vec<Value>)> {
    let covered = AssetFilter {
        status: f.status,
        review_states: f.review_states.clone(),
        protected: f.protected,
        has_pending_proposals: f.has_pending_proposals,
        ..AssetFilter::default()
    };
    if covered != *f {
        return None;
    }
    let status = f.status.unwrap_or(AssetStatus::Active);
    let mut clauses = vec!["status = ?".to_string()];
    let mut params = vec![Value::from(status.as_str().to_string())];
    if let Some(states) = f.review_states.as_ref().filter(|s| !s.is_empty()) {
        clauses.push(format!(
            "review_state IN ({})",
            vec!["?"; states.len()].join(", ")
        ));
        params.extend(states.iter().map(|s| Value::from(s.as_str().to_string())));
    }
    if let Some(protected) = f.protected {
        clauses.push("protected = ?".into());
        params.push(Value::Integer(i64::from(protected)));
    }
    if let Some(pending) = f.has_pending_proposals {
        clauses.push("pending = ?".into());
        params.push(Value::Integer(i64::from(pending)));
    }
    Some((clauses.join(" AND "), params))
}

/// 智能集合保存的筛选：没有 status 时不限制。
fn saved_filter(
    conn: &Connection,
    filter: &AssetFilter,
    visited: &mut Vec<CollectionId>,
    w: &mut Where,
) -> QueryResult<()> {
    if let Some(status) = filter.status {
        w.push_status(status);
    }
    if let Some(excluded) = push_conditions(conn, filter, visited, w)? {
        let (sql, params) = tag_clause(&excluded, true);
        w.push(sql, params);
    }
    Ok(())
}

/// 资源属于集合 `id`：手动集合取成员，智能集合取其保存的筛选（循环引用时为空）。
pub fn push_collection(
    conn: &Connection,
    id: CollectionId,
    visited: &mut Vec<CollectionId>,
    w: &mut Where,
) -> QueryResult<()> {
    let row: Option<(String, Option<String>)> = conn
        .prepare_cached("SELECT kind, query_json FROM collections WHERE collection_id = ?1")?
        .query_row([id.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((kind, query_json)) = row else {
        w.push("0", []);
        return Ok(());
    };
    match CollectionKind::parse(&kind) {
        Some(CollectionKind::Manual) => w.push(
            "a.asset_id IN (SELECT m.asset_id FROM collection_members m WHERE m.collection_id = ?)",
            [Value::from(id.to_string())],
        ),
        Some(CollectionKind::Smart) => {
            if visited.contains(&id) {
                w.push("0", []);
                return Ok(());
            }
            visited.push(id);
            let saved: AssetFilter =
                serde_json::from_str(query_json.as_deref().unwrap_or("{}")).map_err(data_err)?;
            saved_filter(conn, &saved, visited, w)?;
        }
        None => return Err(data_err(format!("collection kind {kind}"))),
    }
    Ok(())
}

/// 名称（去掉首尾空白后原样，区分大小写）解析为词条：词条名或别名。
pub fn resolve_name(conn: &Connection, raw: &str) -> QueryResult<Option<i64>> {
    let Ok(name) = validate_term_name(raw) else {
        return Ok(None);
    };
    let id: Option<i64> = conn
        .prepare_cached(
            "SELECT term_id FROM terms WHERE name = ?1
             UNION ALL SELECT term_id FROM term_aliases WHERE alias = ?1 LIMIT 1",
        )?
        .query_row([name], |r| r.get(0))
        .optional()?;
    Ok(id)
}

/// 按蕴含关系展开：{T} ∪ {X | X 直接或间接蕴含 T}。
pub fn implying_closure(conn: &Connection, term: i64) -> QueryResult<BTreeSet<i64>> {
    let mut st =
        conn.prepare_cached("SELECT term_id FROM term_implications WHERE implied_id = ?1")?;
    let mut seen = BTreeSet::from([term]);
    let mut stack = vec![term];
    while let Some(t) = stack.pop() {
        let next = st
            .query_map([t], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for n in next {
            if seen.insert(n) {
                stack.push(n);
            }
        }
    }
    Ok(seen)
}

/// `a.rid [NOT] IN (含有这些词条之一的资源)`：非关联子查询只执行一次，按整数键匹配。
pub fn tag_clause(ids: &BTreeSet<i64>, negate: bool) -> (String, Vec<Value>) {
    let marks = vec!["?"; ids.len()].join(", ");
    let op = if negate { "NOT IN" } else { "IN" };
    (
        format!("a.rid {op} (SELECT bt.rid FROM baseline_terms bt WHERE bt.term_id IN ({marks}))"),
        ids.iter().map(|i| Value::Integer(*i)).collect(),
    )
}

/// 推入除 tags_exclude 之外的条件；返回 tags_exclude 展开后的词条（没有时为 None），由调用方放在最后。
fn push_conditions(
    conn: &Connection,
    f: &AssetFilter,
    visited: &mut Vec<CollectionId>,
    w: &mut Where,
) -> QueryResult<Option<BTreeSet<i64>>> {
    if let Some(id) = f.collection_id {
        push_collection(conn, id, visited, w)?;
    }
    if let Some(text) = f.text.as_deref().filter(|t| !t.is_empty()) {
        let pattern = Value::from(like_pattern(&search_fold(text)));
        // 在折叠后的列上匹配（Unicode 不区分大小写，见 search_fold）；
        // 非关联子查询只执行一次（10 万行计数：约 43ms，逐行 EXISTS 约 108ms）
        w.push(
            "(a.title_fold LIKE ? ESCAPE '\\' OR a.asset_id IN (SELECT s.asset_id FROM sources s WHERE s.name_fold LIKE ? ESCAPE '\\'))",
            [pattern.clone(), pattern],
        );
    }
    if let Some(origin) = f.origin {
        w.push("a.origin = ?", [Value::from(origin.as_str().to_string())]);
    }
    if let Some(mimes) = f.mime.as_ref().filter(|m| !m.is_empty()) {
        let marks = vec!["?"; mimes.len()].join(", ");
        w.push(
            format!("a.mime IN ({marks})"),
            mimes.iter().map(|m| Value::from(m.mime().to_string())),
        );
    }
    if let Some(states) = f.review_states.as_ref().filter(|s| !s.is_empty()) {
        let marks = vec!["?"; states.len()].join(", ");
        w.push_baseline(
            format!("b.review_state IN ({marks})"),
            states.iter().map(|s| Value::from(s.as_str().to_string())),
        );
    }
    if let Some(protected) = f.protected {
        // protected 只在 draft 时可能为 1（表上有 CHECK）
        w.push_baseline("b.protected = ?", [Value::Integer(i64::from(protected))]);
    }
    if let Some(ratings) = f.ratings.as_ref().filter(|r| !r.is_empty()) {
        let marks = vec!["?"; ratings.len()].join(", ");
        w.push_baseline(
            format!("b.rating IN ({marks})"),
            ratings.iter().map(|r| Value::from(r.as_str().to_string())),
        );
    }
    if let Some(pending) = f.has_pending_proposals {
        // 部分索引 baselines_pending 只含有待审提议的资源（约一成），非关联子查询只执行一次
        let op = if pending { "IN" } else { "NOT IN" };
        w.push(
            format!("a.rid {op} (SELECT p.rid FROM baselines p WHERE p.pending_proposals > 0)"),
            [],
        );
    }
    // 每个包含条件都必须命中（按蕴含展开）；无法解析的名称不命中任何资源
    for name in f.tags_include.iter().flatten() {
        match resolve_name(conn, name)? {
            Some(id) => {
                let (sql, params) = tag_clause(&implying_closure(conn, id)?, false);
                w.push(sql, params);
            }
            None => w.push("0", []),
        }
    }
    // 任一排除条件命中的资源被排除；无法解析的名称不排除任何资源
    let mut excluded = BTreeSet::new();
    for name in f.tags_exclude.iter().flatten() {
        if let Some(id) = resolve_name(conn, name)? {
            excluded.extend(implying_closure(conn, id)?);
        }
    }
    if let Some(after) = f.imported_after {
        w.push("a.imported_at >= ?", [Value::from(after.to_rfc3339())]);
    }
    if let Some(before) = f.imported_before {
        w.push("a.imported_at < ?", [Value::from(before.to_rfc3339())]);
    }
    if let Some(min) = f.min_width {
        w.push("a.width >= ?", [Value::from(i64::from(min))]);
    }
    if let Some(min) = f.min_height {
        w.push("a.height >= ?", [Value::from(i64::from(min))]);
    }
    Ok((!excluded.is_empty()).then_some(excluded))
}

/// 包含匹配的 LIKE 模式（转义通配符）；调用方先对搜索词做 search_fold。
fn like_pattern(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('%');
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_sql_unindexes_status_only_with_other_conditions() {
        let mut w = Where::default();
        w.push_status(AssetStatus::Active);
        assert_eq!(
            (w.sql(), w.scan_sql()),
            ("a.status = ?".into(), "a.status = ?".into())
        );
        w.push("a.width >= ?", [Value::from(10)]);
        assert_eq!(w.sql(), "a.status = ? AND a.width >= ?");
        assert_eq!(w.scan_sql(), "+a.status = ? AND a.width >= ?");
        assert_eq!(w.params().len(), 2);
        assert_eq!(w.from(), "assets a");
        w.push_baseline("b.protected = ?", [Value::from(1)]);
        assert!(w.from().starts_with("baselines b CROSS JOIN assets a"));
    }

    /// 只有状态类条件时计数走统计表；其它条件（含空数组、智能集合、词条）都按资源计数。
    #[test]
    fn counts_from_the_stats_table_only_for_state_conditions() {
        use descrit_domain::ReviewState;
        let clause = |f: AssetFilter| counts_clause(&f).map(|(sql, params)| (sql, params.len()));
        assert_eq!(
            clause(AssetFilter::default()),
            Some(("status = ?".into(), 1))
        );
        assert_eq!(
            clause(AssetFilter {
                status: Some(AssetStatus::Trashed),
                review_states: Some(vec![ReviewState::Draft, ReviewState::Empty]),
                protected: Some(false),
                has_pending_proposals: Some(true),
                ..Default::default()
            }),
            Some((
                "status = ? AND review_state IN (?, ?) AND protected = ? AND pending = ?".into(),
                5
            ))
        );
        assert_eq!(
            clause(AssetFilter {
                review_states: Some(vec![]),
                ..Default::default()
            }),
            Some(("status = ?".into(), 1)),
            "空数组不限制"
        );
        for other in [
            AssetFilter {
                min_width: Some(1),
                ..Default::default()
            },
            AssetFilter {
                mime: Some(vec![]),
                ..Default::default()
            },
            AssetFilter {
                tags_include: Some(vec!["x".into()]),
                ..Default::default()
            },
            AssetFilter {
                collection_id: Some(CollectionId(ulid::Ulid(1))),
                ..Default::default()
            },
            AssetFilter {
                ratings: Some(vec![descrit_domain::Rating::General]),
                protected: Some(true),
                ..Default::default()
            },
        ] {
            assert_eq!(clause(other.clone()), None, "{other:?}");
        }
        // 之后再加入条件时不再走统计表
        let mut w = Where {
            counts: counts_clause(&AssetFilter::default()),
            ..Default::default()
        };
        w.push("a.width >= ?", [Value::from(10)]);
        assert!(w.counts.is_none());
    }

    #[test]
    fn escapes_like_wildcards() {
        assert_eq!(like_pattern("50%_a\\b"), "%50\\%\\_a\\\\b%");
    }
}
