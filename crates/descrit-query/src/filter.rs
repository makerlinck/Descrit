//! 把 `AssetFilter` 翻译成 SQL 条件（资源表别名为 `a`，基准表别名为 `b`）。
//!
//! 词条条件（`tags_include` / `tags_exclude`）按等价与蕴含关系展开（`expand_term`）。总数的计算按条件选做法：
//! - 只有状态类条件：对统计表 `library_counts` 求和；
//! - 只有 status 与一个单一词条的 tags_include，或只有 status 与 tags_exclude：从词条一侧计数（`TermCount`）；
//! - status、词条、基准上的条件（审核状态、protected、分级、待审提议、问题）与抽检批次的其它组合：每个条件读出
//!   一个按 rid 排序的资源列表，在内存中归并（`RidCount`）——只做顺序的索引扫描，不逐行探查；
//! - 其它：按资源逐行计数。

use std::collections::BTreeSet;

use descrit_domain::{
    AssetBatchFilter, AssetFilter, AssetStatus, CollectionId, CollectionKind, search_fold,
    validate_term_name,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params_from_iter};

use crate::{QueryResult, data_err};

/// 页面查询中词条条件改为逐行探查（`EXISTS`）的密度：含有这些词条的资源数（usage 之和）至少占全部资源的
/// 1 / DENSE_DIVISOR。沿排序索引取一页时，命中密集的条件很快凑够一页，逐行探查 (rid, term_id) 主键只需几百次；
/// 而 `rid IN (子查询)` 每次都要先把全部命中的资源建成临时索引（5 万个资源约 12 ms）。命中稀疏时相反。
const DENSE_DIVISOR: i64 = 10;
/// 逐行探查时每行要查的词条数上限（展开后的词条更多时仍用 `IN`）。
const DENSE_MAX_TERMS: usize = 16;

/// 一个词条条件展开后的词条，以及估计命中数用的 usage。
#[derive(Debug, Clone)]
pub struct TermSet {
    /// 展开后的全部词条（页面查询用：usage 为 0 的词条也在其中，并发写入时不会漏掉刚用上的词条）
    ids: BTreeSet<i64>,
    /// 其中 usage > 0 的词条及其 usage（计数用）
    used: Vec<(i64, i64)>,
    /// 页面查询用逐行探查
    dense: bool,
}

impl TermSet {
    fn new(conn: &Connection, ids: BTreeSet<i64>, total_assets: i64) -> QueryResult<Self> {
        let marks = vec!["?"; ids.len()].join(", ");
        let used: Vec<(i64, i64)> = conn
            .prepare(&format!(
                "SELECT term_id, usage_count FROM terms WHERE term_id IN ({marks}) AND usage_count > 0
                 ORDER BY term_id"
            ))?
            .query_map(params_from_iter(ids.iter()), |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let usage: i64 = used.iter().map(|(_, u)| u).sum();
        let dense = ids.len() <= DENSE_MAX_TERMS && usage * DENSE_DIVISOR >= total_assets.max(1);
        Ok(Self { ids, used, dense })
    }
}

/// 一组以 AND 连接的条件及其参数（按出现顺序绑定 `?`）。
#[derive(Default, Debug)]
pub struct Where {
    clauses: Vec<Clause>,
    params: Vec<Value>,
    /// 有条件引用了基准表 `b`
    pub baseline: bool,
    /// 请求本身的 tags_exclude（展开后的词条）：放在最后，计数时改为「总数 − 命中数」
    excluded: Option<TermSet>,
    /// `clauses`（不含 `excluded`）只涉及资源状态、审核状态、protected 与待审提议时，与之等价的
    /// 统计表 `library_counts` 上的条件与参数：计数直接对该表求和。之后再加入任何条件都会清除它
    counts: Option<(String, Vec<Value>)>,
    /// 条件只有 status 与词条时从词条一侧计数（见 `TermCount`）；之后再加入任何条件都会清除它
    term_count: Option<TermCount>,
    /// 条件只有 status、词条与基准上的条件时按资源列表归并计数（见 `RidCount`）；之后再加入任何条件都会清除它
    rid_count: Option<RidCount>,
}

/// 只有 status 与词条条件时的计数方式。
#[derive(Debug)]
enum TermCount {
    /// status 加一个 tags_include（展开后只有一个用到的词条）：总数就是含有这个词条的资源数
    Include(AssetStatus, Vec<(i64, i64)>),
    /// status 加 tags_exclude：总数读统计表，命中数从词条一侧计数
    Exclude(AssetStatus),
}

#[derive(Debug)]
struct Clause {
    /// 计数、展开选择等访问全部匹配行的语句用的形式
    sql: String,
    /// 页面查询（沿排序索引取够一页即停）用的形式；None 时与 `sql` 相同
    page_sql: Option<String>,
    /// `a.status = ?`：所有排序索引都以 status 开头
    status: bool,
}

impl Where {
    fn invalidate(&mut self) {
        self.counts = None;
        self.term_count = None;
        self.rid_count = None;
    }

    pub fn push(&mut self, clause: impl Into<String>, params: impl IntoIterator<Item = Value>) {
        self.invalidate();
        self.clauses.push(Clause {
            sql: clause.into(),
            page_sql: None,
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

    /// 资源（不）含有 `set` 中任一词条。
    fn push_terms(&mut self, set: &TermSet, negate: bool) {
        self.invalidate();
        let (sql, page_sql, params) = term_clause(set, negate);
        self.clauses.push(Clause {
            sql,
            page_sql,
            status: false,
        });
        self.params.extend(params);
    }

    pub fn push_status(&mut self, status: AssetStatus) {
        self.invalidate();
        self.clauses.push(Clause {
            sql: "a.status = ?".into(),
            page_sql: None,
            status: true,
        });
        self.params.push(Value::from(status.as_str().to_string()));
    }

    /// 按排序取一页：沿以 status 开头的排序索引走，取够一页就停。
    pub fn sql(&self) -> String {
        self.with_excluded(self.render(false, true), true)
    }

    /// 与 `sql()` / `scan_sql()` 对应的参数（两种形式的参数相同）。
    pub fn params(&self) -> Vec<Value> {
        let mut out = self.params.clone();
        if let Some(set) = &self.excluded {
            out.extend(term_clause(set, true).2);
        }
        out
    }

    fn with_excluded(&self, sql: String, page: bool) -> String {
        match &self.excluded {
            Some(set) => {
                let (scan, page_form, _) = term_clause(set, true);
                let clause = if page {
                    page_form.unwrap_or(scan)
                } else {
                    scan
                };
                format!("{sql} AND {clause}")
            }
            None => sql,
        }
    }

    /// 满足条件的资源数。有 tags_exclude 时按「不含排除条件的总数 − 其中命中排除词条的数量」计算：
    /// 两个计数都很便宜（命中数从词条的投影出发），而 `NOT IN` 要对每个资源探查一次。
    ///
    /// 除排除条件外只有状态类条件时，「总数」直接读统计表，与资源数无关。
    pub fn count(&self, conn: &Connection) -> QueryResult<u64> {
        if let Some(plan) = &self.rid_count {
            return plan.count(conn);
        }
        if let Some(TermCount::Include(status, used)) = &self.term_count {
            return Ok(count_with_terms(conn, *status, used)?.max(0) as u64);
        }
        let base = self.render(self.clauses.iter().any(|c| !c.status), false);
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
        let Some(set) = &self.excluded else {
            return Ok(total as u64);
        };
        let hit: i64 = match &self.term_count {
            Some(TermCount::Exclude(status)) => count_with_terms(conn, *status, &set.used)?,
            _ => {
                let (clause, _, ids) = term_clause(set, false);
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
        self.with_excluded(
            self.render(self.clauses.iter().any(|c| !c.status), false),
            false,
        )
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

    fn render(&self, unindexed_status: bool, page: bool) -> String {
        if self.clauses.is_empty() {
            return "1".to_string();
        }
        self.clauses
            .iter()
            .map(|c| {
                let sql = match (&c.page_sql, page) {
                    (Some(p), true) => p,
                    _ => &c.sql,
                };
                if c.status && unindexed_status {
                    format!("+{sql}")
                } else {
                    sql.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    }
}

/// 请求筛选：status 缺省为 active。
pub fn request_filter(conn: &Connection, filter: &AssetFilter) -> QueryResult<Where> {
    let total_assets: i64 = conn
        .prepare_cached("SELECT COALESCE(SUM(n), 0) FROM library_counts")?
        .query_row([], |r| r.get(0))?;
    let mut w = Where::default();
    let status = filter.status.unwrap_or(AssetStatus::Active);
    w.push_status(status);
    let sets = push_conditions(conn, filter, &mut Vec::new(), &mut w, total_assets)?;
    w.excluded = sets.excluded.clone();
    // 排除条件不在 clauses 中（计数时另外减去），统计表上的条件同样不含它
    w.counts = counts_clause(&AssetFilter {
        tags_exclude: None,
        ..filter.clone()
    });
    let plan = count_plan(filter, status, &sets);
    match plan {
        CountPlan::Rows => {}
        CountPlan::Term(t) => w.term_count = Some(t),
        CountPlan::Rids(r) => w.rid_count = Some(r),
    }
    Ok(w)
}

/// 词条条件展开后的结果（`push_conditions` 的返回值）。
#[derive(Debug, Default)]
struct TermSets {
    /// 每个 tags_include 一项；None 表示名称无法解析（不命中任何资源）
    includes: Vec<Option<TermSet>>,
    /// tags_exclude 展开后的并集；没有可以解析的名称时为 None
    excluded: Option<TermSet>,
}

enum CountPlan {
    /// 按资源逐行计数（或统计表）
    Rows,
    Term(TermCount),
    Rids(RidCount),
}

/// 计数的做法（见模块说明）。
fn count_plan(f: &AssetFilter, status: AssetStatus, sets: &TermSets) -> CountPlan {
    let covered = AssetFilter {
        status: f.status,
        tags_include: f.tags_include.clone(),
        tags_exclude: f.tags_exclude.clone(),
        review_states: f.review_states.clone(),
        protected: f.protected,
        ratings: f.ratings.clone(),
        has_pending_proposals: f.has_pending_proposals,
        has_issues: f.has_issues,
        review_batch: f.review_batch.clone(),
        dataset_id: f.dataset_id,
        has_tags: f.has_tags,
        has_nl: f.has_nl,
        has_items: f.has_items,
        has_rating: f.has_rating,
        ..AssetFilter::default()
    };
    if covered != *f {
        return CountPlan::Rows;
    }
    let bare = AssetFilter {
        status: f.status,
        tags_include: f.tags_include.clone(),
        tags_exclude: f.tags_exclude.clone(),
        ..AssetFilter::default()
    };
    let conds = baseline_conditions(f);
    let has_excluded = sets.excluded.is_some();
    if bare == *f {
        match sets.includes.as_slice() {
            // 展开后只有一个用到的词条时 COUNT(*) 走索引最便宜；多个时 COUNT(DISTINCT) 要去重十几万行，改为归并
            [] if sets.excluded.as_ref().is_some_and(|e| e.used.len() <= 1) => {
                return CountPlan::Term(TermCount::Exclude(status));
            }
            [] => return CountPlan::Rows,                      // 统计表
            [None] if !has_excluded => return CountPlan::Rows, // 条件为 0，按资源计数同样便宜
            [Some(set)] if !has_excluded && set.used.len() <= 1 => {
                return CountPlan::Term(TermCount::Include(status, set.used.clone()));
            }
            _ => {}
        }
    } else if sets.includes.is_empty()
        && !has_excluded
        && f.ratings.as_ref().is_none_or(Vec::is_empty)
        && f.review_batch.is_none()
        && f.dataset_id.is_none()
        && [f.has_tags, f.has_nl, f.has_items, f.has_rating]
            .iter()
            .all(Option::is_none)
    {
        return CountPlan::Rows; // 统计表
    }
    let batch = match &f.review_batch {
        Some(b) => match batch_members_clause(b) {
            Some(clause) => Some(clause),
            None => return CountPlan::Rows, // 条件为 0，按资源计数同样便宜
        },
        None => None,
    };
    CountPlan::Rids(RidCount {
        status,
        includes: sets.includes.clone(),
        excluded: sets.excluded.clone(),
        conditions: conds,
        batch,
        dataset: f.dataset_id.map(|d| Value::from(d.to_string())),
    })
}

/// 基准上的条件（审核状态、protected、分级、待审提议、问题），用于 `RidCount` 读出资源列表；没有时为 None。
fn baseline_conditions(f: &AssetFilter) -> Option<(String, Vec<Value>)> {
    let mut clauses = Vec::new();
    let mut params = Vec::new();
    if let Some(states) = f.review_states.as_ref().filter(|s| !s.is_empty()) {
        clauses.push(format!(
            "b.review_state IN ({})",
            vec!["?"; states.len()].join(", ")
        ));
        params.extend(states.iter().map(|s| Value::from(s.as_str().to_string())));
    }
    if let Some(protected) = f.protected {
        clauses.push("b.protected = ?".into());
        params.push(Value::Integer(i64::from(protected)));
    }
    if let Some(ratings) = f.ratings.as_ref().filter(|r| !r.is_empty()) {
        clauses.push(format!(
            "b.rating IN ({})",
            vec!["?"; ratings.len()].join(", ")
        ));
        params.extend(ratings.iter().map(|r| Value::from(r.as_str().to_string())));
    }
    if let Some(pending) = f.has_pending_proposals {
        clauses.push(
            if pending {
                "b.pending_proposals > 0"
            } else {
                "b.pending_proposals = 0"
            }
            .into(),
        );
    }
    if let Some(issues) = f.has_issues {
        clauses.push(
            if issues {
                "b.open_issues > 0"
            } else {
                "b.open_issues = 0"
            }
            .into(),
        );
    }
    clauses.extend(content_conditions(f));
    (!clauses.is_empty()).then(|| (clauses.join(" AND "), params))
}

/// `has_tags`、`has_nl`、`has_items`、`has_rating`：基准的内容摘要（漏斗的跳转用）。
fn content_conditions(f: &AssetFilter) -> Vec<String> {
    let mut out = Vec::new();
    for (flag, yes, no) in [
        (f.has_tags, "b.tag_count > 0", "b.tag_count = 0"),
        (f.has_nl, "b.nl IS NOT NULL", "b.nl IS NULL"),
        (f.has_items, "b.item_count > 0", "b.item_count = 0"),
        (f.has_rating, "b.rating IS NOT NULL", "b.rating IS NULL"),
    ] {
        if let Some(v) = flag {
            out.push(if v { yes } else { no }.to_string());
        }
    }
    out
}

/// 按资源列表归并计数：每个 tags_include、基准上的条件各读出一个按 rid 排序的资源列表（顺序的索引或表扫描），
/// 取交集；status 为 active 时减去不是 active 的资源（回收站通常很小），其它状态时与该状态的资源取交集；
/// 最后减去含有排除词条的资源。代价与各列表的长度之和成正比（10 万资源中 5 万个命中的词条约 5 ms），
/// 不随条件的组合变成逐行探查。
#[derive(Debug)]
struct RidCount {
    status: AssetStatus,
    includes: Vec<Option<TermSet>>,
    excluded: Option<TermSet>,
    conditions: Option<(String, Vec<Value>)>,
    /// 批次成员的条件（`batch_members_clause`）：成员按 asset_id 连接资源取 rid，再排序
    batch: Option<(String, Vec<Value>)>,
    /// 数据集的成员（dataset_id）：成员表按 (dsid, rid) 有序
    dataset: Option<Value>,
}

/// 读出一列 rid（语句的第一列）。
fn rid_list(conn: &Connection, sql: &str, params: &[Value]) -> QueryResult<Vec<i64>> {
    let mut st = conn.prepare_cached(sql)?;
    let mut rows = st.query(params_from_iter(params.iter()))?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(r.get(0)?);
    }
    Ok(out)
}

/// 含有这些词条之一的资源（按 rid 升序、不重复）。投影 `baseline_terms` 的 (term_id, rid) 索引让每个词条的
/// rid 本来有序；多个词条时排序去重。
fn term_rids(conn: &Connection, used: &[(i64, i64)]) -> QueryResult<Vec<i64>> {
    let ids: Vec<Value> = used.iter().map(|(i, _)| Value::Integer(*i)).collect();
    let marks = vec!["?"; ids.len()].join(", ");
    let mut out = rid_list(
        conn,
        &format!("SELECT rid FROM baseline_terms WHERE term_id IN ({marks})"),
        &ids,
    )?;
    if used.len() > 1 {
        out.sort_unstable();
        out.dedup();
    }
    Ok(out)
}

/// 有序列表的交集。
fn intersect(a: &[i64], b: &[i64]) -> Vec<i64> {
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::with_capacity(a.len().min(b.len()));
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                out.push(a[i]);
                i += 1;
                j += 1;
            }
        }
    }
    out
}

/// 有序列表的差集 a − b。
fn minus(a: &[i64], b: &[i64]) -> Vec<i64> {
    let mut j = 0;
    let mut out = Vec::with_capacity(a.len());
    for x in a {
        while j < b.len() && b[j] < *x {
            j += 1;
        }
        if j >= b.len() || b[j] != *x {
            out.push(*x);
        }
    }
    out
}

impl RidCount {
    /// 只留下状态为 `self.status` 的资源：active 时减去不是 active 的（回收站通常很小），其它状态时与该状态的
    /// 资源取交集。
    fn with_status(
        &self,
        conn: &Connection,
        acc: Vec<i64>,
        status: &Value,
    ) -> QueryResult<Vec<i64>> {
        // 列出其它状态而不写 `<> 'active'`：后者不能走以 status 开头的索引
        Ok(if self.status == AssetStatus::Active {
            let other = rid_list(
                conn,
                "SELECT rid FROM assets WHERE status = 'trashed' ORDER BY rid",
                &[],
            )?;
            minus(&acc, &other)
        } else {
            let same = rid_list(
                conn,
                "SELECT rid FROM assets WHERE status = ? ORDER BY rid",
                std::slice::from_ref(status),
            )?;
            intersect(&acc, &same)
        })
    }

    fn count(&self, conn: &Connection) -> QueryResult<u64> {
        let mut lists: Vec<Vec<i64>> = Vec::new();
        for set in &self.includes {
            match set {
                Some(set) if !set.used.is_empty() => lists.push(term_rids(conn, &set.used)?),
                // 无法解析的名称、或展开后的词条都没有资源使用
                _ => return Ok(0),
            }
        }
        if let Some((clause, params)) = &self.conditions {
            lists.push(rid_list(
                conn,
                &format!("SELECT b.rid FROM baselines b WHERE {clause} ORDER BY b.rid"),
                params,
            )?);
        }
        if let Some((clause, params)) = &self.batch {
            lists.push(rid_list(
                conn,
                &format!(
                    "SELECT a.rid FROM review_batch_members m CROSS JOIN assets a ON a.asset_id = m.asset_id
                      WHERE {clause} ORDER BY a.rid"
                ),
                params,
            )?);
        }
        if let Some(dataset) = &self.dataset {
            lists.push(rid_list(
                conn,
                "SELECT m.rid FROM dataset_members m
                  WHERE m.dsid = (SELECT dsid FROM datasets WHERE dataset_id = ?) ORDER BY m.rid",
                std::slice::from_ref(dataset),
            )?);
        }
        let status = Value::from(self.status.as_str().to_string());
        if lists.is_empty() {
            // 只有 status 与 tags_exclude：总数读统计表，减去含有排除词条、状态相同的资源数
            let total: i64 = conn
                .prepare_cached("SELECT COALESCE(SUM(n), 0) FROM library_counts WHERE status = ?")?
                .query_row([&status], |r| r.get(0))?;
            let hit = match self.excluded.as_ref().filter(|s| !s.used.is_empty()) {
                Some(set) => self
                    .with_status(conn, term_rids(conn, &set.used)?, &status)?
                    .len(),
                None => 0,
            };
            return Ok((total.max(0) as u64).saturating_sub(hit as u64));
        }
        let mut acc = match lists.len() {
            0 => unreachable!("handled above"),
            _ => {
                lists.sort_by_key(Vec::len);
                let mut acc = lists.swap_remove(0);
                for l in &lists {
                    if acc.is_empty() {
                        break;
                    }
                    acc = intersect(&acc, l);
                }
                if acc.is_empty() {
                    return Ok(0);
                }
                self.with_status(conn, acc, &status)?
            }
        };
        if let Some(set) = self.excluded.as_ref().filter(|s| !s.used.is_empty()) {
            acc = minus(&acc, &term_rids(conn, &set.used)?);
        }
        Ok(acc.len() as u64)
    }
}

/// 状态为 `status`、含有 `used` 中任一词条的资源数（`used` 为 usage > 0 的词条及其 usage）。两种做法按规模选：
/// - 命中少（各词条 usage 之和不超过要排除的那部分资源数）：逐个命中的资源取资源行检查 status；
/// - 命中多：从词条一侧计数（投影 `baseline_terms` 按 (term_id, rid) 有索引），不必为每个命中的资源取一次
///   资源行。active 时为「全部 − 不是 active 的」（回收站通常很小），其它状态只在该状态的资源中计数。
///
/// 10 万资源中 5 万个命中时约 19 → 5 ms；500 个命中时与逐个检查相同（约 0.2 ms）。
fn count_with_terms(
    conn: &Connection,
    status: AssetStatus,
    used: &[(i64, i64)],
) -> QueryResult<i64> {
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
            " AND bt.rid IN (SELECT rid FROM assets WHERE status = 'trashed')",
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

/// 筛选只含 status、review_states、protected、has_pending_proposals、has_issues 时，`library_counts` 上的
/// 等价条件。
/// 其它任何条件（包括空数组）都返回 None，由 `Where::count` 按资源计数。
fn counts_clause(f: &AssetFilter) -> Option<(String, Vec<Value>)> {
    let covered = AssetFilter {
        status: f.status,
        review_states: f.review_states.clone(),
        protected: f.protected,
        has_pending_proposals: f.has_pending_proposals,
        has_issues: f.has_issues,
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
    if let Some(issues) = f.has_issues {
        clauses.push("issues = ?".into());
        params.push(Value::Integer(i64::from(issues)));
    }
    Some((clauses.join(" AND "), params))
}

/// 智能集合保存的筛选：没有 status 时不限制。
fn saved_filter(
    conn: &Connection,
    filter: &AssetFilter,
    visited: &mut Vec<CollectionId>,
    w: &mut Where,
    total_assets: i64,
) -> QueryResult<()> {
    if let Some(status) = filter.status {
        w.push_status(status);
    }
    if let Some(excluded) = push_conditions(conn, filter, visited, w, total_assets)?.excluded {
        w.push_terms(&excluded, true);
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
    let total_assets: i64 = conn
        .prepare_cached("SELECT COALESCE(SUM(n), 0) FROM library_counts")?
        .query_row([], |r| r.get(0))?;
    collection_clause(conn, id, visited, w, total_assets)
}

fn collection_clause(
    conn: &Connection,
    id: CollectionId,
    visited: &mut Vec<CollectionId>,
    w: &mut Where,
    total_assets: i64,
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
            saved_filter(conn, &saved, visited, w, total_assets)?;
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

/// 筛选的展开（契约 `AssetFilter.tags_include`）：与 `term` 等价（同一等价组）的全部资源库词条，以及（直接或
/// 间接）蕴含它们的词条；蕴含关系在等价类之间计算——X 蕴含 Y 视为 X 所在的类蕴含 Y 所在的类，所以每加入一个
/// 词条都连同它所在类的资源库词条一起加入。
pub fn expand_term(conn: &Connection, term: i64) -> QueryResult<BTreeSet<i64>> {
    let mut implying =
        conn.prepare_cached("SELECT term_id FROM term_implications WHERE implied_id = ?1")?;
    let mut class = conn.prepare_cached(
        "SELECT l.term_id FROM equivalence_members m
         JOIN equivalence_members l ON l.group_id = m.group_id AND l.term_id IS NOT NULL
         WHERE m.term_id = ?1",
    )?;
    let mut seen = BTreeSet::new();
    let mut stack = Vec::new();
    let mut add = |t: i64, seen: &mut BTreeSet<i64>, stack: &mut Vec<i64>| -> QueryResult<()> {
        if !seen.insert(t) {
            return Ok(());
        }
        stack.push(t);
        for m in class.query_map([t], |r| r.get::<_, i64>(0))? {
            let m = m?;
            if seen.insert(m) {
                stack.push(m);
            }
        }
        Ok(())
    };
    add(term, &mut seen, &mut stack)?;
    while let Some(t) = stack.pop() {
        let next = implying
            .query_map([t], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for n in next {
            add(n, &mut seen, &mut stack)?;
        }
    }
    Ok(seen)
}

/// 资源（不）含有 `set` 中任一词条：计数与展开选择用 `a.rid [NOT] IN (非关联子查询)`（只执行一次，按整数键
/// 匹配）；页面查询在命中密集时改为逐行探查 (rid, term_id) 主键。两种形式的参数相同。
fn term_clause(set: &TermSet, negate: bool) -> (String, Option<String>, Vec<Value>) {
    let marks = vec!["?"; set.ids.len()].join(", ");
    let op = if negate { "NOT IN" } else { "IN" };
    let scan =
        format!("a.rid {op} (SELECT bt.rid FROM baseline_terms bt WHERE bt.term_id IN ({marks}))");
    let page = set.dense.then(|| {
        let not = if negate { "NOT " } else { "" };
        format!(
            "{not}EXISTS (SELECT 1 FROM baseline_terms x WHERE x.rid = a.rid AND x.term_id IN ({marks}))"
        )
    });
    (
        scan,
        page,
        set.ids.iter().map(|i| Value::Integer(*i)).collect(),
    )
}

/// 推入除 tags_exclude 之外的条件（词条条件放在最后）；返回各词条条件展开后的结果，tags_exclude 由调用方放在
/// 最后。
fn push_conditions(
    conn: &Connection,
    f: &AssetFilter,
    visited: &mut Vec<CollectionId>,
    w: &mut Where,
    total_assets: i64,
) -> QueryResult<TermSets> {
    if let Some(id) = f.collection_id {
        collection_clause(conn, id, visited, w, total_assets)?;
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
    if let Some(issues) = f.has_issues {
        // 部分索引 baselines_issues 只含有 open 问题的资源
        let op = if issues { "IN" } else { "NOT IN" };
        w.push(
            format!("a.rid {op} (SELECT p.rid FROM baselines p WHERE p.open_issues > 0)"),
            [],
        );
    }
    if let Some(batch) = &f.review_batch {
        // 批次的成员（沿成员表的筛选索引，非关联子查询只执行一次）；批次不存在时不命中任何资源
        match batch_members_clause(batch) {
            Some((clause, params)) => w.push(
                format!(
                    "a.asset_id IN (SELECT m.asset_id FROM review_batch_members m WHERE {clause})"
                ),
                params,
            ),
            None => w.push("0", []),
        }
    }
    if let Some(dataset) = f.dataset_id {
        // 数据集的成员（数据集不存在时子查询为 NULL，不命中任何资源）
        w.push(
            "a.rid IN (SELECT m.rid FROM dataset_members m
                        WHERE m.dsid = (SELECT dsid FROM datasets WHERE dataset_id = ?))",
            [Value::from(dataset.to_string())],
        );
    }
    for clause in content_conditions(f) {
        w.push_baseline(clause, []);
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
    // 每个包含条件都必须命中（按等价与蕴含展开）；无法解析的名称不命中任何资源。逐行探查的（密集的）放在
    // 最后：前面的条件先排除的行不必探查
    let mut sets = TermSets::default();
    for name in f.tags_include.iter().flatten() {
        let set = match resolve_name(conn, name)? {
            Some(id) => Some(TermSet::new(conn, expand_term(conn, id)?, total_assets)?),
            None => None,
        };
        sets.includes.push(set);
    }
    if sets.includes.iter().any(Option::is_none) {
        w.push("0", []);
    }
    let mut ordered: Vec<&TermSet> = sets.includes.iter().flatten().collect();
    ordered.sort_by_key(|s| s.dense);
    for set in ordered {
        w.push_terms(set, false);
    }
    // 任一排除条件命中的资源被排除；无法解析的名称不排除任何资源
    let mut excluded = BTreeSet::new();
    for name in f.tags_exclude.iter().flatten() {
        if let Some(id) = resolve_name(conn, name)? {
            excluded.extend(expand_term(conn, id)?);
        }
    }
    if !excluded.is_empty() {
        sets.excluded = Some(TermSet::new(conn, excluded, total_assets)?);
    }
    Ok(sets)
}

/// `AssetFilter.review_batch` 的成员条件（成员表 `review_batch_members m` 上，沿它的筛选索引）与参数；不可能命中
/// 时（只要未抽中的成员、却又限定了结论）为 None。脱离的成员行（资源被清除过）不算：同一个文件再导入的资源从未
/// 加入这个批次。
fn batch_members_clause(batch: &AssetBatchFilter) -> Option<(String, Vec<Value>)> {
    let mut sql = "m.batch_id = ? AND m.purged = 0".to_string();
    let mut params = vec![Value::from(batch.batch_id.to_string())];
    if batch.verdicts.is_empty() {
        if let Some(sampled) = batch.sampled {
            sql.push_str(" AND m.sampled = ?");
            params.push(Value::Integer(i64::from(sampled)));
        }
    } else {
        if batch.sampled == Some(false) {
            return None;
        }
        sql.push_str(&format!(
            " AND m.sampled = 1 AND m.verdict IN ({})",
            vec!["?"; batch.verdicts.len()].join(", ")
        ));
        params.extend(
            batch
                .verdicts
                .iter()
                .map(|v| Value::from(v.as_str().to_string())),
        );
    }
    Some((sql, params))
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
