//! SQLite 仓储（M2b）：问题队列。由 `SqliteTx` 的同名方法调用。
//!
//! 「同一类型同一主题至多一个 current 问题」由部分唯一索引 `issues_current` 保证，状态的组合由 CHECK 保证；
//! `issue_counts` 与 `baselines.open_issues`（进而 `library_counts.issues`）由触发器维护。

use descrit_app::{StoreError, StoreResult};
use descrit_domain::{Issue, IssueId, IssueKind, IssueStatus, IssueSubject, ResolvedBy, Timestamp};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

fn db(e: rusqlite::Error) -> StoreError {
    StoreError(e.to_string())
}

fn conversion(msg: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        msg.to_string().into(),
    )
}

const COLUMNS: &str = "issue_id, kind, subject, status, current, resolved_by, ref_json, created_at, updated_at, closed_at";

fn issue_from_row(r: &Row<'_>) -> rusqlite::Result<Issue> {
    let text = |i: usize| -> rusqlite::Result<String> { r.get(i) };
    let ts = |s: String| Timestamp::parse(&s).map_err(conversion);
    let kind = IssueKind::parse(&text(1)?).ok_or_else(|| conversion("issue kind"))?;
    let subject = text(2)?;
    Ok(Issue {
        id: IssueId::parse(&text(0)?).map_err(conversion)?,
        kind,
        subject: IssueSubject::parse(kind, &subject)
            .ok_or_else(|| conversion(format!("issue subject {subject}")))?,
        status: IssueStatus::parse(&text(3)?).ok_or_else(|| conversion("issue status"))?,
        current: r.get(4)?,
        resolved_by: r
            .get::<_, Option<String>>(5)?
            .map(|s| ResolvedBy::parse(&s).ok_or_else(|| conversion("resolved_by")))
            .transpose()?,
        ref_json: r.get(6)?,
        created_at: ts(text(7)?)?,
        updated_at: ts(text(8)?)?,
        closed_at: r.get::<_, Option<String>>(9)?.map(ts).transpose()?,
    })
}

fn check(issue: &Issue) -> StoreResult<()> {
    issue.check().map_err(StoreError)
}

pub fn issue(conn: &Connection, id: IssueId) -> StoreResult<Option<Issue>> {
    conn.prepare_cached(&format!("SELECT {COLUMNS} FROM issues WHERE issue_id = ?1"))
        .and_then(|mut st| st.query_row([id.to_string()], issue_from_row).optional())
        .map_err(db)
}

pub fn current_issue(
    conn: &Connection,
    kind: IssueKind,
    subject: &IssueSubject,
) -> StoreResult<Option<Issue>> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM issues WHERE kind = ?1 AND subject = ?2 AND current = 1"
    ))
    .and_then(|mut st| {
        st.query_row(params![kind.as_str(), subject.key()], issue_from_row)
            .optional()
    })
    .map_err(db)
}

pub fn insert_issue(conn: &Connection, i: &Issue) -> StoreResult<()> {
    check(i)?;
    conn.prepare_cached(&format!(
        "INSERT INTO issues ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
    ))
    .and_then(|mut st| {
        st.execute(params![
            i.id.to_string(),
            i.kind.as_str(),
            i.subject.key(),
            i.status.as_str(),
            i.current,
            i.resolved_by.map(ResolvedBy::as_str),
            i.ref_json,
            i.created_at.to_rfc3339(),
            i.updated_at.to_rfc3339(),
            i.closed_at.map(Timestamp::to_rfc3339),
        ])
    })
    .map_err(db)?;
    Ok(())
}

pub fn update_issue(conn: &Connection, i: &Issue) -> StoreResult<()> {
    check(i)?;
    conn.prepare_cached(
        "UPDATE issues SET status = ?2, current = ?3, resolved_by = ?4, updated_at = ?5, closed_at = ?6
         WHERE issue_id = ?1",
    )
    .and_then(|mut st| {
        st.execute(params![
            i.id.to_string(),
            i.status.as_str(),
            i.current,
            i.resolved_by.map(ResolvedBy::as_str),
            i.updated_at.to_rfc3339(),
            i.closed_at.map(Timestamp::to_rfc3339),
        ])
    })
    .map_err(db)?;
    Ok(())
}

pub fn issues_with_status(
    conn: &Connection,
    kinds: &[IssueKind],
    status: IssueStatus,
) -> StoreResult<Vec<Issue>> {
    let mut params = vec![Value::from(status.as_str().to_string())];
    let mut sql = format!("SELECT {COLUMNS} FROM issues WHERE status = ?1");
    if !kinds.is_empty() {
        params.extend(kinds.iter().map(|k| Value::from(k.as_str().to_string())));
        sql.push_str(&format!(
            " AND kind IN ({})",
            vec!["?"; kinds.len()].join(", ")
        ));
    }
    sql.push_str(" ORDER BY created_at, issue_id");
    conn.prepare(&sql)
        .and_then(|mut st| {
            st.query_map(params_from_iter(params.iter()), issue_from_row)?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(db)
}

pub fn delete_issues_of(
    conn: &Connection,
    kind: IssueKind,
    subject: &IssueSubject,
) -> StoreResult<u64> {
    let n = conn
        .prepare_cached("DELETE FROM issues WHERE kind = ?1 AND subject = ?2")
        .and_then(|mut st| st.execute(params![kind.as_str(), subject.key()]))
        .map_err(db)?;
    Ok(n as u64)
}

#[cfg(test)]
mod tests {
    use descrit_app::Store;

    use crate::SqliteStore;

    /// 端口一致性（与内存实现相同的一组操作），之后核对触发器维护的计数。
    #[test]
    fn entity_issue_port_conformance_on_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(crate::DB_FILE);
        let store = SqliteStore::open(&path).unwrap();
        descrit_app::testing::entity_issue_port_conformance(&store as &dyn Store);
        drop(store);
        let conn = rusqlite::Connection::open(&path).unwrap();
        let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(n("SELECT open_issues FROM baselines"), 1);
        assert_eq!(
            n("SELECT COALESCE(SUM(n), 0) FROM library_counts WHERE issues = 1"),
            1
        );
        let mut st = conn
            .prepare("SELECT kind, status, n FROM issue_counts WHERE n <> 0 ORDER BY 1, 2")
            .unwrap();
        let counts: Vec<(String, String, i64)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            counts,
            [
                ("pending_proposals".into(), "open".into(), 1),
                ("unknown_terms".into(), "resolved".into(), 1),
            ]
        );
    }
}
