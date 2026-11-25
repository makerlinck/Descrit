//! 把 `AssetFilter` 翻译成 SQL 条件（资源表别名为 `a`）。

use descrit_domain::{
    AssetFilter, AssetStatus, CollectionId, CollectionKind, ReviewState, search_fold,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension};

use crate::{QueryResult, data_err};

/// 一组以 AND 连接的条件及其参数（按出现顺序绑定 `?`）。
#[derive(Default, Debug)]
pub struct Where {
    clauses: Vec<Clause>,
    pub params: Vec<Value>,
}

#[derive(Debug)]
struct Clause {
    sql: String,
    /// `a.status = ?`：所有排序索引都以 status 开头
    status: bool,
}

impl Where {
    pub fn push(&mut self, clause: impl Into<String>, params: impl IntoIterator<Item = Value>) {
        self.clauses.push(Clause {
            sql: clause.into(),
            status: false,
        });
        self.params.extend(params);
    }

    pub fn push_status(&mut self, status: AssetStatus) {
        self.clauses.push(Clause {
            sql: "a.status = ?".into(),
            status: true,
        });
        self.params.push(Value::from(status.as_str().to_string()));
    }

    /// 按排序取一页：沿以 status 开头的排序索引走，取够一页就停。
    pub fn sql(&self) -> String {
        self.render(false)
    }

    /// 需要访问全部匹配行的语句（计数、展开选择）。除 status 外还有其它条件时，
    /// status 索引几乎不缩小范围（大部分资源是 active），却要为每一行回表；
    /// 写成 `+a.status` 让 SQLite 改为顺序扫描表（10 万行：约 14ms，回表约 130ms）。
    /// 集合成员条件（`a.asset_id IN (...)`）仍可走主键。
    pub fn scan_sql(&self) -> String {
        self.render(self.clauses.iter().any(|c| !c.status))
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
    push_conditions(conn, filter, &mut Vec::new(), &mut w)?;
    Ok(w)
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
    push_conditions(conn, filter, visited, w)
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

fn push_conditions(
    conn: &Connection,
    f: &AssetFilter,
    visited: &mut Vec<CollectionId>,
    w: &mut Where,
) -> QueryResult<()> {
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
    // M1 尚无基准，全部资源均为 empty
    if let Some(states) = f.review_states.as_ref().filter(|s| !s.is_empty())
        && !states.contains(&ReviewState::Empty)
    {
        w.push("0", []);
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
    Ok(())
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
        assert_eq!(w.params.len(), 2);
    }

    #[test]
    fn escapes_like_wildcards() {
        assert_eq!(like_pattern("50%_a\\b"), "%50\\%\\_a\\\\b%");
    }
}
