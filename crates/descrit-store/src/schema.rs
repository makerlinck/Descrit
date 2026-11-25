//! 数据库 schema。1.0 前只有一份当前版本，不写迁移：版本不一致时拒绝启动。

use std::path::Path;

use rusqlite::Connection;

/// 当前 schema 版本（`PRAGMA user_version`）。schema 改变时递增，旧库直接删除重建。
pub const SCHEMA_VERSION: i64 = 2;

/// 数据库文件名（位于数据目录下）。
pub const DB_FILE: &str = "descrit.sqlite";

/// 数据目录锁文件（与数据库同目录）。同一数据目录同时只能被一个进程打开。
pub const LOCK_FILE: &str = "descrit.lock";

pub const SCHEMA: &str = r#"
CREATE TABLE assets (
  asset_id     TEXT PRIMARY KEY,
  kind         TEXT NOT NULL CHECK (kind IN ('image')),
  mime         TEXT NOT NULL,
  byte_size    INTEGER NOT NULL,
  width        INTEGER NOT NULL,
  height       INTEGER NOT NULL,
  origin       TEXT NOT NULL CHECK (origin IN ('imported','derived')),
  status       TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','trashed','purged')),
  title        TEXT NOT NULL DEFAULT '',
  title_fold   TEXT NOT NULL DEFAULT '',  -- search_fold(title)，文本筛选用
  imported_at  TEXT NOT NULL,
  trashed_at   TEXT
);
-- 每种排序一个索引：status 前缀 + 排序键 + asset_id（同值时升序）
CREATE INDEX assets_imported_desc ON assets(status, imported_at DESC, asset_id);
CREATE INDEX assets_imported_asc  ON assets(status, imported_at, asset_id);
CREATE INDEX assets_title_asc     ON assets(status, title COLLATE NOCASE, asset_id);
CREATE INDEX assets_title_desc    ON assets(status, title COLLATE NOCASE DESC, asset_id);
CREATE INDEX assets_size_desc     ON assets(status, byte_size DESC, asset_id);
CREATE INDEX assets_size_asc      ON assets(status, byte_size, asset_id);
CREATE INDEX assets_pixels_desc   ON assets(status, (width * height) DESC, asset_id);
CREATE INDEX assets_pixels_asc    ON assets(status, (width * height), asset_id);

CREATE TABLE sources (
  source_id     TEXT PRIMARY KEY,
  asset_id      TEXT NOT NULL REFERENCES assets(asset_id),
  importer      TEXT NOT NULL,
  original_name TEXT NOT NULL,
  name_fold     TEXT NOT NULL,            -- search_fold(original_name)，文本筛选用
  original_path TEXT,
  site          TEXT,
  url           TEXT,
  external_id   TEXT,
  author        TEXT,
  license       TEXT,
  raw_json      TEXT,
  fetched_at    TEXT NOT NULL
);
CREATE INDEX sources_asset ON sources(asset_id, fetched_at);

CREATE TABLE collections (
  collection_id  TEXT PRIMARY KEY,
  name           TEXT NOT NULL,
  kind           TEXT NOT NULL CHECK (kind IN ('manual','smart')),
  parent_id      TEXT REFERENCES collections(collection_id) ON DELETE CASCADE,
  query_json     TEXT,
  created_at     TEXT NOT NULL
);
CREATE INDEX collections_parent ON collections(parent_id);

CREATE TABLE collection_members (
  collection_id  TEXT NOT NULL REFERENCES collections(collection_id) ON DELETE CASCADE,
  asset_id       TEXT NOT NULL REFERENCES assets(asset_id),
  added_at       TEXT NOT NULL,
  PRIMARY KEY (collection_id, asset_id)
) WITHOUT ROWID;
CREATE INDEX collection_members_asset ON collection_members(asset_id);

CREATE TABLE jobs (
  job_id           TEXT PRIMARY KEY,
  kind             TEXT NOT NULL CHECK (kind IN ('import','trash_purge')),
  params_json      TEXT NOT NULL,
  resource_class   TEXT NOT NULL CHECK (resource_class IN ('cpu','gpu','net','llm')),
  status           TEXT NOT NULL CHECK (status IN ('queued','running','done','failed','cancelled')),
  subject          TEXT,
  progress_json    TEXT NOT NULL,           -- 计数：total/done/failed/skipped/added/duplicates/purged
  error            TEXT,                    -- JobError JSON
  cancel_requested INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0,1)),
  held             INTEGER NOT NULL DEFAULT 0 CHECK (held IN (0,1)),     -- 上传会话 finish 之前
  planned          INTEGER NOT NULL DEFAULT 0 CHECK (planned IN (0,1)),  -- 任务项已生成
  idempotency_key  TEXT UNIQUE,
  created_at       TEXT NOT NULL,
  started_at       TEXT,
  finished_at      TEXT
);
CREATE INDEX jobs_created ON jobs(created_at DESC, job_id DESC);
CREATE INDEX jobs_status ON jobs(status, created_at, job_id);

CREATE TABLE job_items (
  job_id    TEXT NOT NULL REFERENCES jobs(job_id) ON DELETE CASCADE,
  item_key  TEXT NOT NULL,
  seq       INTEGER NOT NULL,               -- 插入顺序，处理与分页都按它
  label     TEXT NOT NULL,
  status    TEXT NOT NULL CHECK (status IN ('pending','done','failed','skipped')),
  error     TEXT,                           -- JobError JSON
  asset_id  TEXT,
  PRIMARY KEY (job_id, item_key)
) WITHOUT ROWID;
CREATE UNIQUE INDEX job_items_seq ON job_items(job_id, seq);
CREATE INDEX job_items_status ON job_items(job_id, status, seq);

CREATE TABLE upload_sessions (
  session_id        TEXT PRIMARY KEY,
  job_id            TEXT NOT NULL UNIQUE REFERENCES jobs(job_id) ON DELETE CASCADE,
  state             TEXT NOT NULL CHECK (state IN ('open','finished','cancelled')),
  created_at        TEXT NOT NULL,
  last_activity_at  TEXT NOT NULL
);
"#;

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error(
        "database schema version {found} does not match {expected}; delete the data directory and restart"
    )]
    VersionMismatch { found: i64, expected: i64 },
    #[error("database has tables but no schema version; delete the data directory and restart")]
    Unversioned,
    #[error("the data directory is in use by another descrit process (lock file {path})")]
    InUse { path: std::path::PathBuf },
    #[error("cannot lock the data directory ({path}): {source}")]
    Lock {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

fn configure(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(())
}

/// 打开写连接：新库建 schema；版本不一致时报错。
pub fn open_writer(path: &Path) -> Result<Connection, OpenError> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    configure(&conn)?;
    init_schema(&conn)?;
    Ok(conn)
}

fn init_schema(conn: &Connection) -> Result<(), OpenError> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    if version != 0 {
        return Err(OpenError::VersionMismatch {
            found: version,
            expected: SCHEMA_VERSION,
        });
    }
    let tables: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
        [],
        |r| r.get(0),
    )?;
    if tables > 0 {
        return Err(OpenError::Unversioned);
    }
    conn.execute_batch(&format!(
        "BEGIN; {SCHEMA} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
    ))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_schema_and_rejects_other_versions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE);
        drop(open_writer(&path).unwrap());
        drop(open_writer(&path).unwrap()); // 同版本可以重复打开
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", 99).unwrap();
        }
        let err = open_writer(&path).unwrap_err();
        assert!(
            matches!(err, OpenError::VersionMismatch { found: 99, .. }),
            "{err}"
        );
    }

    #[test]
    fn rejects_unversioned_database_with_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE);
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE t (x)")
            .unwrap();
        assert!(matches!(open_writer(&path), Err(OpenError::Unversioned)));
    }
}
