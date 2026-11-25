//! 数据库 schema。1.0 前只有一份当前版本，不写迁移：版本不一致时拒绝启动。

use std::path::Path;

use rusqlite::Connection;

/// 当前 schema 版本（`PRAGMA user_version`）。schema 改变时递增，旧库直接删除重建。
pub const SCHEMA_VERSION: i64 = 3;

/// 数据库文件名（位于数据目录下）。
pub const DB_FILE: &str = "descrit.sqlite";

/// 数据目录锁文件（与数据库同目录）。同一数据目录同时只能被一个进程打开。
pub const LOCK_FILE: &str = "descrit.lock";

pub const SCHEMA: &str = r#"
CREATE TABLE assets (
  rid          INTEGER PRIMARY KEY,         -- 内部整数键：基准与投影按它连接（比 64 字符的 asset_id 便宜）
  asset_id     TEXT NOT NULL UNIQUE,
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
  kind             TEXT NOT NULL CHECK (kind IN ('import','trash_purge','annotate')),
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

-- ---------- 词表（M2a） ----------
CREATE TABLE terms (
  term_id      INTEGER PRIMARY KEY,
  name         TEXT NOT NULL UNIQUE,          -- 原样保存
  near_key     TEXT NOT NULL,                 -- 近似键：Unicode 小写，空格换成下划线
  category     TEXT NOT NULL CHECK (category IN
               ('general','character','copyright','artist','meta','unknown')),
  traits       TEXT NOT NULL DEFAULT '',      -- 逗号分隔
  usage_count  INTEGER NOT NULL DEFAULT 0     -- 当前基准中含该词条的资源数（含回收站），由触发器维护
);
CREATE INDEX terms_near ON terms(near_key);

CREATE TABLE term_aliases (
  alias     TEXT PRIMARY KEY,                 -- 不与任何词条名或其它别名相同（应用层保证）
  term_id   INTEGER NOT NULL REFERENCES terms(term_id),
  near_key  TEXT NOT NULL
);
CREATE INDEX term_aliases_term ON term_aliases(term_id);
CREATE INDEX term_aliases_near ON term_aliases(near_key);

CREATE TABLE term_implications (            -- very_long_hair → long_hair
  term_id     INTEGER NOT NULL REFERENCES terms(term_id),
  implied_id  INTEGER NOT NULL REFERENCES terms(term_id),
  PRIMARY KEY (term_id, implied_id)
) WITHOUT ROWID;
CREATE INDEX term_implications_reverse ON term_implications(implied_id, term_id);

CREATE TABLE vocabulary_imports (           -- 已导入词表的模型标签表（按文件的 sha256）
  tags_sha256  TEXT PRIMARY KEY,
  model_id     TEXT NOT NULL,
  imported_at  TEXT NOT NULL
);

-- ---------- 基准（M2a） ----------
CREATE TABLE blobs (                        -- 内容寻址：规范化的基准文档
  hash  TEXT PRIMARY KEY,                   -- sha256(规范化 JSON)
  body  TEXT NOT NULL
);

CREATE TABLE baselines (                    -- 每个资源在导入时建一行（revision 0、empty）
  rid                INTEGER PRIMARY KEY REFERENCES assets(rid),
  asset_id           TEXT NOT NULL UNIQUE REFERENCES assets(asset_id),
  revision           INTEGER NOT NULL,      -- 单调递增，清空也递增
  review_state       TEXT NOT NULL CHECK (review_state IN
                     ('empty','draft','derived','sampled','verified')),
  protected          INTEGER NOT NULL DEFAULT 0 CHECK (protected IN (0,1)),
  nl                 TEXT,
  rating             TEXT CHECK (rating IN ('general','sensitive','questionable','explicit')),
  content_hash       TEXT NOT NULL REFERENCES blobs(hash),
  tag_count          INTEGER NOT NULL DEFAULT 0,
  item_count         INTEGER NOT NULL DEFAULT 0,
  pending_proposals  INTEGER NOT NULL DEFAULT 0,   -- status=pending 的提议数，由触发器维护
  tags_preview       TEXT NOT NULL DEFAULT '[]',   -- 前 8 个词条名（JSON），卡片用；M2a 词条不能改名
  updated_at         TEXT,                  -- 从未提交过时为 NULL
  CHECK (protected = 0 OR review_state = 'draft')
);
CREATE INDEX baselines_blob ON baselines(content_hash);
CREATE INDEX baselines_state ON baselines(review_state, protected);            -- 计数与按状态筛选
CREATE INDEX baselines_pending ON baselines(rid) WHERE pending_proposals > 0;  -- 有待审提议的资源

CREATE TABLE baseline_terms (             -- 按资源的整数键（baselines.rid）
  rid       INTEGER NOT NULL REFERENCES baselines(rid),
  term_id   INTEGER NOT NULL REFERENCES terms(term_id),
  position  INTEGER NOT NULL,
  PRIMARY KEY (rid, term_id)
) WITHOUT ROWID;
CREATE INDEX baseline_terms_term ON baseline_terms(term_id, rid);

CREATE TABLE baseline_items (
  asset_id  TEXT NOT NULL REFERENCES baselines(asset_id),
  item_id   TEXT NOT NULL,
  position  INTEGER NOT NULL,
  label     TEXT NOT NULL CHECK (label IN ('object','watermark','censor','border','style')),
  text      TEXT NOT NULL,
  bbox      TEXT NOT NULL,                  -- JSON [y_min, x_min, y_max, x_max]
  PRIMARY KEY (asset_id, item_id)
) WITHOUT ROWID;

CREATE TABLE item_terms (                   -- Grounding：词条落到区域
  asset_id  TEXT NOT NULL,
  item_id   TEXT NOT NULL,
  term_id   INTEGER NOT NULL REFERENCES terms(term_id),
  PRIMARY KEY (asset_id, item_id, term_id)
) WITHOUT ROWID;

CREATE TABLE baseline_revisions (
  asset_id      TEXT NOT NULL,
  revision      INTEGER NOT NULL,
  content_hash  TEXT NOT NULL REFERENCES blobs(hash),
  review_state  TEXT NOT NULL,
  protected     INTEGER NOT NULL DEFAULT 0,
  action        TEXT NOT NULL CHECK (action IN
                ('auto_fill','edit','verify','save_draft','batch_pass','batch_fail',
                 'derive','rederive','revert','clear')),
  actor         TEXT NOT NULL,              -- 'human' 或提供方 id
  proposal_ids  TEXT NOT NULL,              -- JSON 数组
  tag_count     INTEGER NOT NULL,           -- 修订摘要用
  item_count    INTEGER NOT NULL,
  has_nl        INTEGER NOT NULL,
  rating        TEXT,
  created_at    TEXT NOT NULL,
  PRIMARY KEY (asset_id, revision)
) WITHOUT ROWID;
CREATE INDEX baseline_revisions_blob ON baseline_revisions(content_hash);

-- ---------- 提议（M2a） ----------
CREATE TABLE proposals (
  proposal_id      TEXT PRIMARY KEY,
  asset_id         TEXT NOT NULL REFERENCES assets(asset_id),
  provider         TEXT NOT NULL,            -- 'builtin:wd14'；替代按 (asset_id, provider, kind)
  provider_version TEXT NOT NULL,            -- '<model_id>@<sha256 前 12 位>'
  params_hash      TEXT NOT NULL,            -- 规范化参数 JSON 的 sha256
  kind             TEXT NOT NULL CHECK (kind IN ('tags','nl','items','rating')),
  payload_json     TEXT NOT NULL,            -- 提供方输出：高于阈值的标签与置信度、rating 四项分数
  entries_json     TEXT NOT NULL,            -- 条目及其 resolution
  open_entries     INTEGER NOT NULL,         -- 待处理的条目数：pending 时为 resolution=open 的条目数，其它状态为 0
                                            -- （superseded 的提议保留 open 条目，但不再处理）
  base_revision    INTEGER NOT NULL,
  status           TEXT NOT NULL CHECK (status IN ('pending','applied','accepted','rejected','superseded')),
  created_at       TEXT NOT NULL,
  closed_at        TEXT,
  CHECK ((status = 'pending') = (open_entries > 0))
);
CREATE INDEX proposals_latest ON proposals(asset_id, provider, kind, created_at DESC);
CREATE INDEX proposals_pending ON proposals(asset_id) WHERE status = 'pending';
CREATE INDEX proposals_asset ON proposals(asset_id, created_at DESC);

-- ---------- 设置（M2a） ----------
CREATE TABLE settings (
  key         TEXT PRIMARY KEY,
  value_json  TEXT NOT NULL
);

-- ---------- 计数的增量维护 ----------
CREATE TRIGGER baseline_terms_usage_add AFTER INSERT ON baseline_terms BEGIN
  UPDATE terms SET usage_count = usage_count + 1 WHERE term_id = NEW.term_id;
END;
CREATE TRIGGER baseline_terms_usage_remove AFTER DELETE ON baseline_terms BEGIN
  UPDATE terms SET usage_count = usage_count - 1 WHERE term_id = OLD.term_id;
END;
CREATE TRIGGER proposals_pending_insert AFTER INSERT ON proposals WHEN NEW.status = 'pending' BEGIN
  UPDATE baselines SET pending_proposals = pending_proposals + 1 WHERE asset_id = NEW.asset_id;
END;
CREATE TRIGGER proposals_pending_update AFTER UPDATE OF status ON proposals
  WHEN (OLD.status = 'pending') <> (NEW.status = 'pending') BEGIN
  UPDATE baselines SET pending_proposals = pending_proposals + (CASE WHEN NEW.status = 'pending' THEN 1 ELSE -1 END)
    WHERE asset_id = NEW.asset_id;
END;
CREATE TRIGGER proposals_pending_delete AFTER DELETE ON proposals WHEN OLD.status = 'pending' BEGIN
  UPDATE baselines SET pending_proposals = pending_proposals - 1 WHERE asset_id = OLD.asset_id;
END;

-- 资源库统计：按（资源状态, 审核状态, protected, 有待审提议）计数。每个资源恰好一行基准，所以基准行的
-- 插入、删除、状态变化与资源状态的变化覆盖全部情况；GET /api/library/stats 只读这张小表，与资源数无关。
-- 增减都用 upsert（减到没有的组合会留下负数而不是被忽略，测试中能发现）。
CREATE TABLE library_counts (
  status        TEXT NOT NULL,              -- assets.status
  review_state  TEXT NOT NULL,
  protected     INTEGER NOT NULL,
  pending       INTEGER NOT NULL,           -- pending_proposals > 0
  n             INTEGER NOT NULL,
  PRIMARY KEY (status, review_state, protected, pending)
) WITHOUT ROWID;
CREATE TRIGGER baselines_count_insert AFTER INSERT ON baselines BEGIN
  INSERT INTO library_counts (status, review_state, protected, pending, n)
    SELECT a.status, NEW.review_state, NEW.protected, NEW.pending_proposals > 0, 1 FROM assets a WHERE a.rid = NEW.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
END;
CREATE TRIGGER baselines_count_delete AFTER DELETE ON baselines BEGIN
  INSERT INTO library_counts (status, review_state, protected, pending, n)
    SELECT a.status, OLD.review_state, OLD.protected, OLD.pending_proposals > 0, -1 FROM assets a WHERE a.rid = OLD.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
END;
CREATE TRIGGER baselines_count_update AFTER UPDATE OF review_state, protected, pending_proposals ON baselines
  WHEN OLD.review_state <> NEW.review_state OR OLD.protected <> NEW.protected
    OR (OLD.pending_proposals > 0) <> (NEW.pending_proposals > 0) BEGIN
  INSERT INTO library_counts (status, review_state, protected, pending, n)
    SELECT a.status, OLD.review_state, OLD.protected, OLD.pending_proposals > 0, -1 FROM assets a WHERE a.rid = OLD.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
  INSERT INTO library_counts (status, review_state, protected, pending, n)
    SELECT a.status, NEW.review_state, NEW.protected, NEW.pending_proposals > 0, 1 FROM assets a WHERE a.rid = NEW.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
END;
CREATE TRIGGER assets_count_status AFTER UPDATE OF status ON assets WHEN OLD.status <> NEW.status BEGIN
  INSERT INTO library_counts (status, review_state, protected, pending, n)
    SELECT OLD.status, b.review_state, b.protected, b.pending_proposals > 0, -1 FROM baselines b WHERE b.rid = OLD.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
  INSERT INTO library_counts (status, review_state, protected, pending, n)
    SELECT NEW.status, b.review_state, b.protected, b.pending_proposals > 0, 1 FROM baselines b WHERE b.rid = NEW.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
END;
"#;

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error(
        "database schema version {found} does not match {expected}; delete the data directory and restart"
    )]
    VersionMismatch { found: i64, expected: i64 },
    #[error("database has tables but no schema version; delete the data directory and restart")]
    Unversioned,
    #[error("database is inconsistent ({0}); delete the data directory and restart")]
    Inconsistent(String),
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
    check_baselines(&conn)?;
    Ok(conn)
}

/// 启动时的一致性检查：每个资源恰好一行基准，统计表的总数等于资源数（资源库统计、分页的 total 与查询的
/// 内连接都依赖这一点）。`baselines.rid` 是主键且引用 `assets.rid`（外键始终开启），所以两边行数相等即
/// 一一对应；10 万资源约 3 ms。不一致时（例如绕过存储层改过库）拒绝启动，不尝试修复。
fn check_baselines(conn: &Connection) -> Result<(), OpenError> {
    let (assets, baselines, counted): (i64, i64, i64) = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM assets), (SELECT COUNT(*) FROM baselines),
                (SELECT COALESCE(SUM(n), 0) FROM library_counts)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if assets == baselines && baselines == counted {
        return Ok(());
    }
    let missing: i64 = conn.query_row(
        "SELECT COUNT(*) FROM assets a WHERE NOT EXISTS (SELECT 1 FROM baselines b WHERE b.rid = a.rid)",
        [],
        |r| r.get(0),
    )?;
    Err(OpenError::Inconsistent(format!(
        "{assets} assets, {baselines} baseline rows ({missing} assets have none), library_counts total {counted}"
    )))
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

    /// 资源没有基准行（或统计表与资源数不符）时拒绝启动。
    #[test]
    fn rejects_assets_without_a_baseline_row() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE);
        drop(open_writer(&path).unwrap());
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "INSERT INTO assets (asset_id, kind, mime, byte_size, width, height, origin, imported_at)
                 VALUES ('a', 'image', 'image/png', 1, 1, 1, 'imported', '2026-01-01T00:00:00Z')",
            )
            .unwrap();
        let err = open_writer(&path).unwrap_err();
        assert!(
            matches!(&err, OpenError::Inconsistent(m) if m.contains("1 assets have none")),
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
