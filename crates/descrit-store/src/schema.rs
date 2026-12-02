//! 数据库 schema。1.0 前只有一份当前版本，不写迁移：版本不一致时拒绝启动。

use std::path::Path;

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension};

/// 当前 schema 版本（`PRAGMA user_version`）。schema 改变时递增，旧库直接删除重建。
pub const SCHEMA_VERSION: i64 = 8;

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
  status       TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','trashed')),  -- 清除时删除资源行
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
  kind             TEXT NOT NULL CHECK (kind IN
                   ('import','trash_purge','annotate','review_promote','review_revoke','term_unify',
                    'compile','export','fetch')),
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
-- 按状态找项（待处理、失败、跳过）的索引只含不是 done 的项：任务完成后几乎为空（10 万项的任务不再多一份
-- 10 万行的索引）。按状态查询的语句都带上 `status <> 'done'`，使 SQLite 能用这个部分索引
CREATE INDEX job_items_status ON job_items(job_id, status, seq) WHERE status <> 'done';

CREATE TABLE upload_sessions (
  session_id        TEXT PRIMARY KEY,
  job_id            TEXT NOT NULL UNIQUE REFERENCES jobs(job_id) ON DELETE CASCADE,
  state             TEXT NOT NULL CHECK (state IN ('open','finished','cancelled')),
  created_at        TEXT NOT NULL,
  last_activity_at  TEXT NOT NULL
);

-- ---------- 词表（M2a；M2b 增加弃用、替代、镜像、实体） ----------
-- 资源库词表：只含用户建立的词条与基准中用到的词条（参考词库从不批量并入）。
CREATE TABLE terms (
  term_id      INTEGER PRIMARY KEY,
  name         TEXT NOT NULL UNIQUE,          -- 原样保存
  near_key     TEXT NOT NULL,                 -- 近似键：Unicode 小写，空格换成下划线
  category     TEXT NOT NULL CHECK (category IN
               ('general','character','copyright','artist','meta','unknown')),
  traits       TEXT NOT NULL DEFAULT '',      -- 逗号分隔
  usage_count  INTEGER NOT NULL DEFAULT 0,    -- 当前基准中含该词条的资源数（含回收站），由触发器维护
  deprecated   INTEGER NOT NULL DEFAULT 0 CHECK (deprecated IN (0,1)),
  replaced_by  INTEGER REFERENCES terms(term_id),      -- 弃用后的替代词条
  mirror_of    INTEGER REFERENCES terms(term_id),      -- 左右镜像对（对称维护，M7 的派生使用）
  entity_id    TEXT REFERENCES entities(entity_id),    -- 本词条是其身份词条的实体
  localizable  INTEGER NOT NULL DEFAULT 0 CHECK (localizable IN (0,1)),         -- 有效值：人工设置的，或默认规则的结果
  localizable_manual INTEGER NOT NULL DEFAULT 0 CHECK (localizable_manual IN (0,1)),  -- 由人设置，不随默认规则变化
  CHECK (replaced_by IS NULL OR deprecated = 1),
  CHECK (replaced_by IS NULL OR replaced_by <> term_id),
  CHECK (mirror_of IS NULL OR mirror_of <> term_id)
);
CREATE INDEX terms_near ON terms(near_key);
-- 浏览 sort=usage 与补全的排序；带 near_key 使补全的包含组沿它走时不必回表（没有命中时约 20 → 6 ms）
CREATE INDEX terms_usage ON terms(usage_count DESC, name, near_key);
CREATE INDEX terms_unknown ON terms(term_id) WHERE category = 'unknown';        -- unknown 的补全与问题
CREATE INDEX terms_entity ON terms(entity_id) WHERE entity_id IS NOT NULL;
CREATE UNIQUE INDEX terms_mirror ON terms(mirror_of) WHERE mirror_of IS NOT NULL;  -- 镜像一对一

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

-- ---------- 实体（M2b） ----------
CREATE TABLE entities (
  entity_id   TEXT PRIMARY KEY,               -- ULID
  kind        TEXT NOT NULL CHECK (kind IN ('character','copyright','artist','object')),
  name        TEXT NOT NULL,
  note        TEXT,
  created_at  TEXT NOT NULL,
  updated_at  TEXT NOT NULL,
  UNIQUE (kind, name)
);
CREATE INDEX entities_name ON entities(name, entity_id);
CREATE TABLE entity_intrinsics (            -- 固有属性（整体替换）
  entity_id  TEXT NOT NULL REFERENCES entities(entity_id),
  term_id    INTEGER NOT NULL REFERENCES terms(term_id),
  PRIMARY KEY (entity_id, term_id)
) WITHOUT ROWID;
CREATE INDEX entity_intrinsics_term ON entity_intrinsics(term_id, entity_id);

-- ---------- 参考词库（M2b） ----------
-- 标签集（模型标签表、图站导出、自定义列表）。来源分类原样保存，映射后的分类在读取时由 category_map_json
-- 得到（映射改变时不改写词条行）。vrid 是内部整数键：参考词条与等价成员按它引用（比 26 字符的 ULID 省空间）。
CREATE TABLE reference_vocabularies (
  vrid                INTEGER PRIMARY KEY,
  vocabulary_id       TEXT NOT NULL UNIQUE,   -- ULID
  name                TEXT NOT NULL UNIQUE,
  origin_kind         TEXT NOT NULL CHECK (origin_kind IN ('model','file')),
  model_id            TEXT,                   -- origin_kind = 'model'
  file_name           TEXT,                   -- origin_kind = 'file'（上传时的文件名，可能没有）
  format              TEXT CHECK (format IN ('csv','json','lines')),
  enabled             INTEGER NOT NULL CHECK (enabled IN (0,1)),
  priority            INTEGER NOT NULL CHECK (priority >= 0),   -- 0 最优先；应用层保证 0..n-1 各一个
  category_map_json   TEXT NOT NULL,          -- 来源分类 → ReferenceCategory（不含 unknown 项）
  tags_sha256         TEXT,                   -- 模型标签表文件的 sha256：变化时按名称更新
  verbatim_list       TEXT,                   -- 模型的 verbatim 名单（如 wd14-kaomoji）
  note                TEXT,
  term_count          INTEGER NOT NULL DEFAULT 0,
  source_counts_json  TEXT NOT NULL DEFAULT '{}',   -- 来源分类 → 词条数（导入与更新时写入）
  created_at          TEXT NOT NULL,
  updated_at          TEXT NOT NULL,
  CHECK ((origin_kind = 'model') = (model_id IS NOT NULL)),
  CHECK ((origin_kind = 'file') = (format IS NOT NULL)),
  CHECK (origin_kind = 'file' OR file_name IS NULL)
);
CREATE UNIQUE INDEX reference_vocabularies_model ON reference_vocabularies(model_id) WHERE model_id IS NOT NULL;

-- AUTOINCREMENT：ID 不复用（消失的名称的 ID 不会被之后插入的名称拿到）；仍存在的名称在更新时保留 ID。
CREATE TABLE reference_terms (
  reference_term_id  INTEGER PRIMARY KEY AUTOINCREMENT,
  vrid               INTEGER NOT NULL REFERENCES reference_vocabularies(vrid),
  name               TEXT NOT NULL,           -- 按提供方的规则清理后的名称
  near_key           TEXT NOT NULL,
  source_category    TEXT NOT NULL DEFAULT '',  -- 原样的文本，没有时为空串
  count              INTEGER CHECK (count IS NULL OR count >= 0),
  UNIQUE (vrid, name)
);
-- 建议的前缀组：按 near_key 的范围扫描，覆盖索引（不回表）
CREATE INDEX reference_terms_near ON reference_terms(vrid, near_key, count, source_category, name);
-- 建议的包含组（近似键不足 3 个字符时）：按 count 降序扫描，凑够 limit 即停
CREATE INDEX reference_terms_count ON reference_terms(vrid, count DESC, name, near_key, source_category);
-- 建议的包含组（3 个字符以上）：近似键的三元组索引，候选再用 instr 复核。外部内容表，由存储层在写入与删除
-- 参考词条的同一语句组中批量维护（逐行触发器使导入 15 万行慢数倍）；不需要排序打分，所以 columnsize = 0。
-- 参考词条的名称（与 near_key）写入后不再改变。
CREATE VIRTUAL TABLE reference_terms_fts USING fts5(
  near_key, content = 'reference_terms', content_rowid = 'reference_term_id',
  tokenize = 'trigram', detail = none, columnsize = 0
);

-- ---------- 等价（M2b） ----------
-- 一组指同一个东西的词条：资源库成员（term_id）或参考成员（reference_term_id，vrid 为它的参考词库）。
-- 一个词条至多在一个组中；每个参考词库在一组中至多一个成员；一组至少 2 个成员（应用层保证）。
-- 参考成员另存参考词条的 vrid 与 near_key（写入时由存储层从 reference_terms 复制；参考词条的名称写入后不再改变）：
-- 补全的等价分支沿 equivalence_members_vrid 在已启用参考词库的成员上判断近似键，不必为每个成员回表读参考词条。
CREATE TABLE equivalence_groups (
  group_id    TEXT PRIMARY KEY,               -- ULID
  created_at  TEXT NOT NULL,
  updated_at  TEXT NOT NULL
);
CREATE TABLE equivalence_members (
  group_id           TEXT NOT NULL REFERENCES equivalence_groups(group_id),
  term_id            INTEGER UNIQUE REFERENCES terms(term_id),
  reference_term_id  INTEGER UNIQUE REFERENCES reference_terms(reference_term_id),
  vrid               INTEGER REFERENCES reference_vocabularies(vrid),
  near_key           TEXT,
  CHECK ((term_id IS NULL) <> (reference_term_id IS NULL)),
  CHECK ((reference_term_id IS NULL) = (vrid IS NULL)),
  CHECK ((reference_term_id IS NULL) = (near_key IS NULL))
);
CREATE INDEX equivalence_members_group ON equivalence_members(group_id);
CREATE UNIQUE INDEX equivalence_members_vocabulary ON equivalence_members(group_id, vrid)
  WHERE vrid IS NOT NULL;
CREATE INDEX equivalence_members_vrid ON equivalence_members(vrid, near_key, reference_term_id, group_id)
  WHERE vrid IS NOT NULL;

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
  tags_preview       TEXT NOT NULL DEFAULT '[]',   -- 前 8 个词条名（JSON），卡片用；词条不能改名
  updated_at         TEXT,                  -- 从未提交过时为 NULL
  review_batch_id    TEXT REFERENCES review_batches(batch_id),   -- 使它升为 sampled 的批次
  open_issues        INTEGER NOT NULL DEFAULT 0,   -- open 的 pending_proposals 问题数，由触发器维护
  CHECK (protected = 0 OR review_state = 'draft'),
  CHECK (review_batch_id IS NULL OR review_state = 'sampled')
);
CREATE INDEX baselines_blob ON baselines(content_hash);
CREATE INDEX baselines_state ON baselines(review_state, protected);            -- 计数与按状态筛选
CREATE INDEX baselines_pending ON baselines(rid) WHERE pending_proposals > 0;  -- 有待审提议的资源
CREATE INDEX baselines_issues ON baselines(rid) WHERE open_issues > 0;         -- 有 open 问题的资源
CREATE INDEX baselines_review_batch ON baselines(review_batch_id) WHERE review_batch_id IS NOT NULL;
-- review_batches.still_sampled：当前仍因该批次处于 sampled 的基准数
CREATE TRIGGER baselines_still_sampled AFTER UPDATE OF review_batch_id ON baselines
  WHEN OLD.review_batch_id IS NOT NEW.review_batch_id BEGIN
  UPDATE review_batches SET still_sampled = still_sampled - 1 WHERE batch_id = OLD.review_batch_id;
  UPDATE review_batches SET still_sampled = still_sampled + 1 WHERE batch_id = NEW.review_batch_id;
END;
CREATE TRIGGER baselines_still_sampled_delete AFTER DELETE ON baselines
  WHEN OLD.review_batch_id IS NOT NULL BEGIN
  UPDATE review_batches SET still_sampled = still_sampled - 1 WHERE batch_id = OLD.review_batch_id;
END;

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
  label     TEXT NOT NULL CHECK (label IN ('object','watermark','censor','border','style','text')),
  text      TEXT NOT NULL,
  content   TEXT,                           -- 画面中文字的原文（只用于 watermark 与 text）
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
                ('auto_fill','edit','verify','save_draft','batch_pass','batch_revoke',
                 'term_unify','derive','rederive','revert','clear')),
  actor         TEXT NOT NULL,              -- 'human'、提供方 id 或 'batch:<batch_id>'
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

-- ---------- 抽检批次（M2b） ----------
-- 计数列由存储层随成员行、基准的 review_batch_id 与资源状态在同一事务内增量维护（插入成员时由存储层一次性加上，
-- 其余由触发器），读取批次时不扫描成员（应用层只写状态与时间）。启动检查核对它们与成员行一致。
CREATE TABLE review_batches (
  batch_id          TEXT PRIMARY KEY,          -- ULID
  title             TEXT NOT NULL,
  sample_rate       REAL NOT NULL CHECK (sample_rate > 0 AND sample_rate <= 1),
  sample_seed       TEXT NOT NULL,
  pass_threshold    REAL NOT NULL CHECK (pass_threshold > 0 AND pass_threshold <= 1),
  defect_threshold  REAL NOT NULL CHECK (defect_threshold > 0 AND defect_threshold <= 1),
  status            TEXT NOT NULL CHECK (status IN ('open','passed','failed','cancelled','revoked')),
  member_count      INTEGER NOT NULL DEFAULT 0,
  sampled_count     INTEGER NOT NULL DEFAULT 0,
  pending           INTEGER NOT NULL DEFAULT 0,  -- 抽中、结论为 pending（含 excluded）
  pass              INTEGER NOT NULL DEFAULT 0,
  fixed             INTEGER NOT NULL DEFAULT 0,
  excluded          INTEGER NOT NULL DEFAULT 0,  -- 抽中、结论为 pending、资源已不是 active（或已清除）
  promoted          INTEGER NOT NULL DEFAULT 0,  -- promotion 为 promoted 或 revoked（升级过的成员）
  skipped           INTEGER NOT NULL DEFAULT 0,
  revoked_count     INTEGER NOT NULL DEFAULT 0,
  still_sampled     INTEGER NOT NULL DEFAULT 0,  -- baselines.review_batch_id 为本批次的基准数
  defects           INTEGER NOT NULL DEFAULT 0,
  -- 决定时的 excluded：决定后 verdicts、excluded 与 pass_rate 冻结（结论只在 open 批次中记录，pending / pass /
  -- fixed 本来就不再变化）；读取已决定的批次时用它代替随回收站维护的 excluded
  decided_excluded  INTEGER,
  job_id            TEXT,                      -- 最近一次升级或撤销任务（任务记录可以被删除，不加外键）
  created_at        TEXT NOT NULL,
  decided_at        TEXT,
  closed_at         TEXT,                      -- 取消或撤销的时间
  CHECK ((decided_at IS NULL) = (decided_excluded IS NULL)),
  CHECK (decided_excluded IS NULL OR (decided_excluded >= 0 AND decided_excluded <= pending))
);
CREATE INDEX review_batches_created ON review_batches(created_at DESC, batch_id DESC);
CREATE INDEX review_batches_status ON review_batches(status, created_at DESC, batch_id DESC);

-- 资源被清除后成员行保留（批次的历史计数不变），所以 asset_id 不加外键；清除时成员行脱离资源（purged = 1）：
-- 同一个文件再导入时得到同一个 asset_id，脱离的行不再是它的成员关系（不占 open 批次的名额、不记录结论与缺陷、
-- 不升级），只按清除时的样子留在批次的计数中（抽中、pending 的计入 excluded）。
CREATE TABLE review_batch_members (
  batch_id          TEXT NOT NULL REFERENCES review_batches(batch_id),
  asset_id          TEXT NOT NULL,
  entry_revision    INTEGER NOT NULL,          -- 入批修订（统一词条记录会更新它）
  entry_hash        TEXT NOT NULL,             -- 入批修订的 content_hash
  entry_protected   INTEGER NOT NULL CHECK (entry_protected IN (0,1)),
  sampled           INTEGER NOT NULL CHECK (sampled IN (0,1)),
  sample_rank       INTEGER NOT NULL,          -- sha256(sample_seed ‖ asset_id) 升序的名次，从 0 开始
  verdict           TEXT CHECK (verdict IN ('pending','pass','fixed')),
  verdict_revision  INTEGER,                   -- 记录结论的那次提交产生的修订
  promotion         TEXT CHECK (promotion IN ('promoted','skipped','revoked')),
  defect            INTEGER NOT NULL DEFAULT 0 CHECK (defect IN (0,1)),  -- 事后缺陷（每个资源至多计一次）
  purged            INTEGER NOT NULL DEFAULT 0 CHECK (purged IN (0,1)),  -- 资源已被清除（成员行脱离资源）
  CHECK ((sampled = 1) = (verdict IS NOT NULL)),
  CHECK (verdict_revision IS NULL OR verdict IN ('pass','fixed')),
  CHECK (sampled = 0 OR promotion IS NULL),
  PRIMARY KEY (batch_id, asset_id)
) WITHOUT ROWID;
-- 只为结论为 pending、没有脱离的抽中成员建（资源进出回收站时维护 excluded）：全部成员的 (asset_id) 索引随历史成员
-- 增长，插入 1 万个成员时随机写入它的代价会随之上升；其它按资源的查找都在已知批次中（主键）。
CREATE INDEX review_batch_members_pending ON review_batch_members(asset_id)
  WHERE verdict = 'pending' AND purged = 0;
CREATE UNIQUE INDEX review_batch_members_rank ON review_batch_members(batch_id, sample_rank);
-- 成员列表（抽中的在前，各自按 asset_id 升序）与按抽中 / 结论的筛选：每个 (sampled, verdict) 一段，段内按
-- asset_id 有序（未抽中的 verdict 为 NULL）；末尾的 purged 使资源列表的批次筛选（只要没有脱离的成员）仍是覆盖索引
CREATE INDEX review_batch_members_filter ON review_batch_members(batch_id, sampled, verdict, asset_id, purged);

-- 资源所在的 open 批次由成员行与批次的状态得出（不在 baselines 上另存一列：决定与取消只改批次的状态，不必改写
-- 1 万行基准）。同一资源同时至多在一个 open 批次中：加入 open 批次时，资源不能已是另一个 open 批次的成员；资源
-- 必须有基准行。
-- 逐个 open 批次（通常只有几个，沿 review_batches_status）探查成员主键，代价与资源参加过多少批次无关。脱离的行
-- 不算成员关系；新成员不能是脱离的。
CREATE TRIGGER batch_members_one_open BEFORE INSERT ON review_batch_members BEGIN
  SELECT RAISE(ABORT, 'a new review batch member cannot be detached')
   WHERE NEW.purged <> 0;
  SELECT RAISE(ABORT, 'a review batch member must have a baseline')
   WHERE NOT EXISTS (SELECT 1 FROM baselines WHERE asset_id = NEW.asset_id);
  SELECT RAISE(ABORT, 'the asset is already a member of another open review batch')
   WHERE (SELECT status FROM review_batches WHERE batch_id = NEW.batch_id) = 'open'
     AND EXISTS (SELECT 1 FROM review_batches rb CROSS JOIN review_batch_members m
                   ON m.batch_id = rb.batch_id AND m.asset_id = NEW.asset_id
                  WHERE rb.status = 'open' AND rb.batch_id <> NEW.batch_id AND m.purged = 0);
END;
-- 脱离的成员行只按清除时的样子保留：不再记录结论、缺陷与入批修订，不能重新接上；升级任务只能把它记为 skipped
CREATE TRIGGER batch_members_detached BEFORE UPDATE ON review_batch_members WHEN OLD.purged = 1
  AND (NEW.purged = 0 OR NEW.verdict IS NOT OLD.verdict OR NEW.verdict_revision IS NOT OLD.verdict_revision
       OR NEW.defect <> OLD.defect OR NEW.entry_revision <> OLD.entry_revision OR NEW.entry_hash <> OLD.entry_hash
       OR (NEW.promotion IS NOT OLD.promotion AND NOT (OLD.promotion IS NULL AND NEW.promotion = 'skipped')))
BEGIN
  SELECT RAISE(ABORT, 'the review batch member is detached (its asset was purged)');
END;

-- 成员行插入时的计数由存储层在同一次调用中按插入的行一次性加上（`insert_batch_members`；逐行触发器使插入
-- 1 万个成员慢约 40 ms），之后的变化由下面的触发器维护。
CREATE TRIGGER batch_members_update AFTER UPDATE OF verdict, promotion, defect ON review_batch_members BEGIN
  UPDATE review_batches SET
    pending = pending - (OLD.verdict IS 'pending') + (NEW.verdict IS 'pending'),
    pass = pass - (OLD.verdict IS 'pass') + (NEW.verdict IS 'pass'),
    fixed = fixed - (OLD.verdict IS 'fixed') + (NEW.verdict IS 'fixed'),
    excluded = excluded + (CASE WHEN (OLD.verdict IS 'pending') = (NEW.verdict IS 'pending') THEN 0
      WHEN NEW.purged = 0
           AND EXISTS (SELECT 1 FROM assets a WHERE a.asset_id = NEW.asset_id AND a.status = 'active') THEN 0
      ELSE (NEW.verdict IS 'pending') - (OLD.verdict IS 'pending') END),
    promoted = promoted - (OLD.promotion IS 'promoted' OR OLD.promotion IS 'revoked')
                        + (NEW.promotion IS 'promoted' OR NEW.promotion IS 'revoked'),
    skipped = skipped - (OLD.promotion IS 'skipped') + (NEW.promotion IS 'skipped'),
    revoked_count = revoked_count - (OLD.promotion IS 'revoked') + (NEW.promotion IS 'revoked'),
    defects = defects - OLD.defect + NEW.defect
  WHERE batch_id = NEW.batch_id;
END;
-- excluded（抽中、pending，且脱离或资源不是 active）随资源状态变化（移入 / 移出回收站）
CREATE TRIGGER assets_batch_excluded AFTER UPDATE OF status ON assets
  WHEN (OLD.status = 'active') <> (NEW.status = 'active') BEGIN
  UPDATE review_batches SET excluded = excluded + (CASE WHEN NEW.status = 'active' THEN -1 ELSE 1 END)
    WHERE batch_id IN (SELECT m.batch_id FROM review_batch_members m
                        WHERE m.asset_id = NEW.asset_id AND m.verdict = 'pending' AND m.purged = 0);
END;
-- 资源被删除（清除）时它的成员行全部脱离：先把仍为 active 的资源的 pending 成员计入 excluded（回收站中的资源已经
-- 计入），再标记 purged（之后按脱离计入 excluded，同一个 asset_id 再导入也不变）。没有全部成员的 (asset_id)
-- 索引，逐个批次探查成员主键（每个批次一次查找）
CREATE TRIGGER assets_batch_members_delete AFTER DELETE ON assets BEGIN
  UPDATE review_batches SET excluded = excluded + 1
    WHERE OLD.status = 'active'
      AND batch_id IN (SELECT m.batch_id FROM review_batch_members m
                        WHERE m.asset_id = OLD.asset_id AND m.verdict = 'pending' AND m.purged = 0);
  UPDATE review_batch_members SET purged = 1
    WHERE asset_id = OLD.asset_id AND purged = 0 AND batch_id IN (SELECT batch_id FROM review_batches);
END;

-- ---------- 问题队列（M2b） ----------
-- current = 1：open，或 dismissed 且条件仍成立。同一对象同一类型至多一个 current 问题（部分唯一索引）。
CREATE TABLE issues (
  issue_id     TEXT PRIMARY KEY,              -- ULID
  kind         TEXT NOT NULL CHECK (kind IN
               ('pending_proposals','unknown_terms','batch_failed','batch_defects','patch_stale')),
  subject      TEXT NOT NULL,                 -- asset_id、term_id、batch_id 或 <target_id>/<asset_id> 的文本
  status       TEXT NOT NULL CHECK (status IN ('open','resolved','dismissed')),
  current      INTEGER NOT NULL CHECK (current IN (0,1)),
  resolved_by  TEXT CHECK (resolved_by IN ('system','human')),
  ref_json     TEXT,                          -- 打开时的快照（如 batch_failed 的合格率）
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL,
  closed_at    TEXT,                          -- 解决或忽略的时间
  CHECK (status <> 'open' OR current = 1),
  CHECK (status <> 'resolved' OR current = 0),
  CHECK ((status = 'resolved') = (resolved_by IS NOT NULL)),
  CHECK ((status = 'open') = (closed_at IS NULL))
);
CREATE UNIQUE INDEX issues_current ON issues(kind, subject) WHERE current = 1;
CREATE INDEX issues_subject ON issues(kind, subject);
CREATE INDEX issues_status ON issues(status, created_at DESC, issue_id DESC);
CREATE INDEX issues_kind_status ON issues(kind, status, created_at DESC, issue_id DESC);

-- 问题计数：GET /api/issues/stats 只读这张表，由触发器维护（同 library_counts，减到没有的组合留下负数）。
CREATE TABLE issue_counts (
  kind    TEXT NOT NULL,
  status  TEXT NOT NULL,
  n       INTEGER NOT NULL,
  PRIMARY KEY (kind, status)
) WITHOUT ROWID;
CREATE TRIGGER issues_count_insert AFTER INSERT ON issues BEGIN
  INSERT INTO issue_counts (kind, status, n) VALUES (NEW.kind, NEW.status, 1)
    ON CONFLICT DO UPDATE SET n = n + 1;
END;
CREATE TRIGGER issues_count_delete AFTER DELETE ON issues BEGIN
  INSERT INTO issue_counts (kind, status, n) VALUES (OLD.kind, OLD.status, -1)
    ON CONFLICT DO UPDATE SET n = n - 1;
END;
CREATE TRIGGER issues_count_update AFTER UPDATE OF status ON issues WHEN OLD.status <> NEW.status BEGIN
  INSERT INTO issue_counts (kind, status, n) VALUES (OLD.kind, OLD.status, -1)
    ON CONFLICT DO UPDATE SET n = n - 1;
  INSERT INTO issue_counts (kind, status, n) VALUES (NEW.kind, NEW.status, 1)
    ON CONFLICT DO UPDATE SET n = n + 1;
END;
-- baselines.open_issues：资源的 open pending_proposals 问题数（subject 为 asset_id）。
CREATE TRIGGER issues_open_insert AFTER INSERT ON issues
  WHEN NEW.kind = 'pending_proposals' AND NEW.status = 'open' BEGIN
  UPDATE baselines SET open_issues = open_issues + 1 WHERE asset_id = NEW.subject;
END;
CREATE TRIGGER issues_open_delete AFTER DELETE ON issues
  WHEN OLD.kind = 'pending_proposals' AND OLD.status = 'open' BEGIN
  UPDATE baselines SET open_issues = open_issues - 1 WHERE asset_id = OLD.subject;
END;
CREATE TRIGGER issues_open_update AFTER UPDATE OF status ON issues
  WHEN NEW.kind = 'pending_proposals' AND (OLD.status = 'open') <> (NEW.status = 'open') BEGIN
  UPDATE baselines SET open_issues = open_issues + (CASE WHEN NEW.status = 'open' THEN 1 ELSE -1 END)
    WHERE asset_id = NEW.subject;
END;

-- ---------- 编译配置（M3） ----------
-- 名称不在版本化的配置里（改名不产生版本）；版本不可变，config_json 为补全默认值后的规范 JSON。
CREATE TABLE profiles (
  profile_id       TEXT PRIMARY KEY,           -- ULID
  name             TEXT NOT NULL UNIQUE,
  current_version  INTEGER NOT NULL CHECK (current_version >= 1),
  created_at       TEXT NOT NULL,
  updated_at       TEXT NOT NULL
);
CREATE TABLE profile_versions (
  profile_id   TEXT NOT NULL REFERENCES profiles(profile_id),
  version      INTEGER NOT NULL CHECK (version >= 1),
  config_json  TEXT NOT NULL,
  config_hash  TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  PRIMARY KEY (profile_id, version)
) WITHOUT ROWID;

-- ---------- 数据集（M3） ----------
-- dsid 是内部整数键：成员表按它与 assets.rid 引用（成员在资源被清除时删除，所以可以引用资源行）。
CREATE TABLE datasets (
  dsid            INTEGER PRIMARY KEY,
  dataset_id      TEXT NOT NULL UNIQUE,      -- ULID
  name            TEXT NOT NULL UNIQUE,
  description     TEXT,
  status          TEXT NOT NULL CHECK (status IN ('active','archived')),
  next_build_seq  INTEGER NOT NULL DEFAULT 1 CHECK (next_build_seq >= 1),
  created_at      TEXT NOT NULL,
  updated_at      TEXT NOT NULL
);
CREATE TABLE dataset_members (
  dsid  INTEGER NOT NULL REFERENCES datasets(dsid),
  rid   INTEGER NOT NULL REFERENCES assets(rid),
  PRIMARY KEY (dsid, rid)
) WITHOUT ROWID;
CREATE INDEX dataset_members_asset ON dataset_members(rid);

CREATE TABLE dataset_targets (
  target_id           TEXT PRIMARY KEY,      -- ULID
  dataset_id          TEXT NOT NULL REFERENCES datasets(dataset_id),
  name                TEXT NOT NULL,
  profile_id          TEXT NOT NULL REFERENCES profiles(profile_id),
  profile_version     INTEGER CHECK (profile_version IS NULL OR profile_version >= 1),  -- NULL 跟随最新
  bindings_json       TEXT NOT NULL,         -- 规范化的参数绑定
  exporter            TEXT NOT NULL CHECK (exporter IN ('builtin:folder','builtin:jsonl')),
  export_params_json  TEXT NOT NULL,         -- 补全默认值的导出设置（契约 ExportSpec）
  created_at          TEXT NOT NULL,
  updated_at          TEXT NOT NULL,
  UNIQUE (dataset_id, name)
);
CREATE INDEX dataset_targets_profile ON dataset_targets(profile_id);

-- 快照：构建冻结的成员与基准修订（snapshot_id 为内部整数键，不对外暴露）。条目按 asset_id 升序编号（seq），
-- 产物按 (运行, seq) 存放；资源被清除时条目保留并标为 purged（触发器），冻结的文档仍被 content_hash 引用。
CREATE TABLE snapshots (
  snapshot_id   INTEGER PRIMARY KEY,
  dataset_id    TEXT NOT NULL REFERENCES datasets(dataset_id),
  member_count  INTEGER NOT NULL CHECK (member_count >= 0),
  purged_count  INTEGER NOT NULL DEFAULT 0,  -- 资源已被清除的条目数（触发器维护）
  created_at    TEXT NOT NULL
);
CREATE TABLE snapshot_entries (
  snapshot_id   INTEGER NOT NULL REFERENCES snapshots(snapshot_id),
  seq           INTEGER NOT NULL CHECK (seq >= 0),   -- 快照内按 asset_id 升序的位置，从 0 开始
  asset_id      TEXT NOT NULL,               -- 资源被清除后保留，不加外键
  revision      INTEGER NOT NULL,
  content_hash  TEXT NOT NULL REFERENCES blobs(hash),
  review_state  TEXT NOT NULL CHECK (review_state IN ('empty','draft','derived','sampled','verified')),
  purged        INTEGER NOT NULL DEFAULT 0 CHECK (purged IN (0,1)),
  PRIMARY KEY (snapshot_id, seq)
) WITHOUT ROWID;
CREATE UNIQUE INDEX snapshot_entries_asset ON snapshot_entries(snapshot_id, asset_id);
CREATE INDEX snapshot_entries_blob ON snapshot_entries(content_hash);   -- blob 回收
CREATE INDEX snapshot_entries_purged ON snapshot_entries(snapshot_id) WHERE purged = 1;  -- 启动检查
-- 资源被删除（清除）时它的快照条目标为 purged：同一个文件再导入得到同一个 asset_id，但不接到旧条目上。逐个快照
-- 按 (snapshot_id, asset_id) 探查（快照数与构建数相同）
CREATE TRIGGER assets_snapshot_purge AFTER DELETE ON assets BEGIN
  UPDATE snapshots SET purged_count = purged_count + 1
    WHERE snapshot_id IN (SELECT e.snapshot_id FROM snapshot_entries e
                           WHERE e.asset_id = OLD.asset_id AND e.purged = 0
                             AND e.snapshot_id IN (SELECT snapshot_id FROM snapshots));
  UPDATE snapshot_entries SET purged = 1
    WHERE asset_id = OLD.asset_id AND purged = 0 AND snapshot_id IN (SELECT snapshot_id FROM snapshots);
END;

CREATE TABLE builds (
  build_id     TEXT PRIMARY KEY,             -- ULID
  dataset_id   TEXT NOT NULL REFERENCES datasets(dataset_id),
  seq          INTEGER NOT NULL CHECK (seq >= 1),   -- 数据集内递增、不复用（datasets.next_build_seq）
  label        TEXT,
  note         TEXT,
  snapshot_id  INTEGER NOT NULL UNIQUE REFERENCES snapshots(snapshot_id),
  created_at   TEXT NOT NULL,
  UNIQUE (dataset_id, seq)
);

-- 编译运行：一个构建中每个目标至多一次。rid 是内部整数键：产物按 (rid, seq) 存放。stats_json 的计数在每一步的
-- 同一事务内增量维护（启动检查核对它与产物的分组计数）。
CREATE TABLE compile_runs (
  rid               INTEGER PRIMARY KEY,
  run_id            TEXT NOT NULL UNIQUE,    -- ULID
  build_id          TEXT NOT NULL REFERENCES builds(build_id),
  target_id         TEXT NOT NULL REFERENCES dataset_targets(target_id),
  job_id            TEXT,                    -- 任务记录被删除后为 NULL
  snapshot_id       INTEGER NOT NULL REFERENCES snapshots(snapshot_id),
  profile_id        TEXT NOT NULL REFERENCES profiles(profile_id),
  profile_version   INTEGER NOT NULL,
  bindings_json     TEXT NOT NULL,
  compiler_version  TEXT NOT NULL,
  resolved_seed     TEXT,
  force             INTEGER NOT NULL CHECK (force IN (0,1)),
  status            TEXT NOT NULL CHECK (status IN ('queued','running','done','failed','cancelled')),
  stats_json        TEXT NOT NULL,
  revision          INTEGER NOT NULL DEFAULT 0,  -- 每次更新运行（产物改变时都在同一事务中更新）递增：对比的缓存键
  created_at        TEXT NOT NULL,
  finished_at       TEXT,
  UNIQUE (build_id, target_id)
);
CREATE INDEX compile_runs_target ON compile_runs(target_id, rid);
CREATE INDEX compile_runs_profile ON compile_runs(profile_id);
CREATE INDEX compile_runs_job ON compile_runs(job_id) WHERE job_id IS NOT NULL;

-- 输出缓存：按输入指纹，跨运行、构建与数据集共享。编译得到的文本直接存在行里（不进 blobs：缓存不清理，blob
-- 回收不必为它建索引）；trace_json 为紧凑追踪（按基准 tags 的下标）。
CREATE TABLE output_cache (
  input_fingerprint  TEXT PRIMARY KEY,
  status             TEXT NOT NULL CHECK (status IN ('ok','skipped')),
  skip_reason        TEXT CHECK (skip_reason IN
                     ('review_state','rating','missing_tags','missing_nl','missing_items','empty_output')),
  text               TEXT,
  warnings           INTEGER NOT NULL DEFAULT 0,   -- OutputWarning 的位
  trace_json         TEXT NOT NULL,
  created_at         TEXT NOT NULL,
  CHECK ((status = 'skipped') = (skip_reason IS NOT NULL)),
  CHECK ((status = 'skipped') = (text IS NULL))
) WITHOUT ROWID;

-- 产物：(运行, 快照内的位置)。最终文本为修补（patch_hash，只在 patched 时有值）或缓存中的编译结果；追踪从缓存读。
-- skip_reason 与 warnings 从缓存复制一份，使统计（与启动检查）只读这张表。
CREATE TABLE outputs (
  run                INTEGER NOT NULL REFERENCES compile_runs(rid),
  seq                INTEGER NOT NULL,
  input_fingerprint  TEXT NOT NULL REFERENCES output_cache(input_fingerprint),
  status             TEXT NOT NULL CHECK (status IN ('ok','skipped','patched')),
  skip_reason        TEXT,
  warnings           INTEGER NOT NULL DEFAULT 0,
  patch              TEXT NOT NULL DEFAULT 'none' CHECK (patch IN ('none','applied','stale')),
  patch_hash         TEXT REFERENCES blobs(hash),
  cache_hit          INTEGER NOT NULL CHECK (cache_hit IN (0,1)),
  PRIMARY KEY (run, seq),
  CHECK ((status = 'patched') = (patch = 'applied')),
  CHECK ((status = 'patched') = (patch_hash IS NOT NULL)),
  CHECK ((status = 'skipped') = (skip_reason IS NOT NULL)),
  CHECK (status <> 'skipped' OR patch = 'none')
) WITHOUT ROWID;
CREATE INDEX outputs_status ON outputs(run, status, seq);
CREATE INDEX outputs_patch ON outputs(run, patch, seq);
-- 启动检查按运行核对统计：沿它流式分组
CREATE INDEX outputs_tally ON outputs(run, status, skip_reason, patch, cache_hit, warnings);
CREATE INDEX outputs_patch_blob ON outputs(patch_hash) WHERE patch_hash IS NOT NULL;  -- blob 回收

-- 修补属于目标；run_id 为写入或 rebase 时所基于的运行（运行被删除后为 NULL）。stale 为 patch_stale 的条件
-- （该目标最近一次对该资源产生非跳过产物的运行中，指纹不等于 base_fingerprint），由用例维护。
CREATE TABLE patches (
  target_id         TEXT NOT NULL REFERENCES dataset_targets(target_id),
  asset_id          TEXT NOT NULL,
  run_id            TEXT,
  base_build_seq    INTEGER NOT NULL CHECK (base_build_seq >= 1),   -- 基线运行所属构建的 seq（运行删除后保留）
  base_fingerprint  TEXT NOT NULL,
  content_hash      TEXT NOT NULL REFERENCES blobs(hash),
  note              TEXT,
  stale             INTEGER NOT NULL DEFAULT 0 CHECK (stale IN (0,1)),
  updated_at        TEXT NOT NULL,
  PRIMARY KEY (target_id, asset_id)
) WITHOUT ROWID;
CREATE INDEX patches_blob ON patches(content_hash);
CREATE INDEX patches_asset ON patches(asset_id);   -- 资源被清除时删除它的修补
CREATE INDEX patches_run ON patches(run_id) WHERE run_id IS NOT NULL;

CREATE TABLE exports (
  export_id    TEXT PRIMARY KEY,             -- ULID
  run_id       TEXT NOT NULL REFERENCES compile_runs(run_id),
  target_id    TEXT NOT NULL,
  dataset_id   TEXT NOT NULL,
  job_id       TEXT,
  exporter     TEXT NOT NULL CHECK (exporter IN ('builtin:folder','builtin:jsonl')),
  params_json  TEXT NOT NULL,                -- 补全默认值的导出设置（契约 ExportSpec）
  path         TEXT NOT NULL,                -- 服务器上的绝对路径（zip 下载不产生导出记录）
  status       TEXT NOT NULL CHECK (status IN ('queued','running','done','failed','cancelled')),
  exported     INTEGER NOT NULL DEFAULT 0,
  skipped      INTEGER NOT NULL DEFAULT 0,
  created_at   TEXT NOT NULL,
  finished_at  TEXT
);
CREATE INDEX exports_created ON exports(created_at DESC, export_id DESC);
CREATE INDEX exports_dataset ON exports(dataset_id, created_at DESC, export_id DESC);
CREATE INDEX exports_run ON exports(run_id);
CREATE INDEX exports_target ON exports(target_id);   -- 删除目标时删除它的导出记录
CREATE INDEX exports_active ON exports(status) WHERE status IN ('queued', 'running');   -- 并发导出的检查
CREATE INDEX exports_job ON exports(job_id) WHERE job_id IS NOT NULL;

-- ---------- 设置（M2a） ----------
CREATE TABLE settings (
  key         TEXT PRIMARY KEY,
  value_json  TEXT NOT NULL
);

-- ---------- 远程提供方（M4） ----------
-- 凭据的明文不在数据库中（数据目录中的加密文件），这里只按名称引用
CREATE TABLE llm_providers (
  name             TEXT PRIMARY KEY,
  protocol         TEXT NOT NULL CHECK (protocol IN ('openai','anthropic')),
  base_url         TEXT NOT NULL,
  credential       TEXT,
  concurrency      INTEGER NOT NULL CHECK (concurrency BETWEEN 1 AND 32),
  timeout_seconds  INTEGER NOT NULL CHECK (timeout_seconds BETWEEN 10 AND 600),
  models_json      TEXT NOT NULL,           -- 已启用的模型（JSON 数组，按 key 升序）
  created_at       TEXT NOT NULL,
  updated_at       TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE region_providers (
  name             TEXT PRIMARY KEY,
  base_url         TEXT NOT NULL,
  credential       TEXT,
  concurrency      INTEGER NOT NULL CHECK (concurrency BETWEEN 1 AND 16),
  timeout_seconds  INTEGER NOT NULL CHECK (timeout_seconds BETWEEN 5 AND 600),
  max_image_edge   INTEGER NOT NULL CHECK (max_image_edge BETWEEN 256 AND 4096),
  created_at       TEXT NOT NULL,
  updated_at       TEXT NOT NULL
) WITHOUT ROWID;

-- ---------- 提示词预设（M4b） ----------
-- 只有用户预设；内置预设来自程序
CREATE TABLE prompt_presets (
  id          TEXT PRIMARY KEY,              -- ULID
  purpose     TEXT NOT NULL,                 -- 'acquire.description'
  name        TEXT NOT NULL,                 -- 同一用途中唯一（含内置预设的名称，由应用层检查）
  created_at  TEXT NOT NULL,
  updated_at  TEXT NOT NULL,                 -- 改名或保存新版本时更新
  UNIQUE (purpose, name)
) WITHOUT ROWID;
-- 删除预设时一并删除；版本不能单独删除
CREATE TABLE prompt_versions (
  preset_id    TEXT NOT NULL REFERENCES prompt_presets(id),
  n            INTEGER NOT NULL CHECK (n >= 1),  -- 从 1 起递增，不可变
  body         TEXT NOT NULL,                    -- 规范化之后的正文
  body_sha256  TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  PRIMARY KEY (preset_id, n)
) WITHOUT ROWID;

-- ---------- 调用记录（M4b） ----------
-- 每个资源的每个远程步骤只保留最近一次；资源被清除时一并删除，任务被移除不影响
CREATE TABLE annotation_calls (
  asset_id    TEXT NOT NULL REFERENCES assets(asset_id),
  step        TEXT NOT NULL CHECK (step IN ('region','description')),
  call_id     TEXT NOT NULL UNIQUE,          -- ULID，每次写入新生成
  job_id      TEXT NOT NULL,                 -- 不引用 jobs：任务被移除后记录保留
  item_key    TEXT NOT NULL,
  provider    TEXT NOT NULL,
  started_at  TEXT NOT NULL,
  status      TEXT NOT NULL CHECK (status IN ('ok','failed','cancelled')),
  summary     TEXT NOT NULL,                 -- 摘要（未压缩的 JSON），列表接口只读它
  body        BLOB NOT NULL,                 -- deflate 压缩的完整记录（JSON）
  PRIMARY KEY (asset_id, step)
);
-- 被替换的记录：(任务, 任务项, 步骤) 的记录被哪个任务的记录替换（之后再被替换时改为最新的）
CREATE TABLE annotation_call_replacements (
  job_id      TEXT NOT NULL,
  item_key    TEXT NOT NULL,
  step        TEXT NOT NULL,
  asset_id    TEXT NOT NULL REFERENCES assets(asset_id),
  replaced_by TEXT NOT NULL,
  PRIMARY KEY (job_id, item_key, step)
);
-- 替换时改写指向被替换任务的条目、清除资源时删除，都按资源与步骤查找
CREATE INDEX annotation_call_replacements_asset ON annotation_call_replacements (asset_id, step);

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

-- 资源库统计：按（资源状态, 审核状态, protected, 有待审提议, 有 open 问题）计数。每个资源恰好一行基准，所以
-- 基准行的插入、删除、状态变化与资源状态的变化覆盖全部情况；GET /api/library/stats 只读这张小表，与资源数无关。
-- 增减都用 upsert（减到没有的组合会留下负数而不是被忽略，测试中能发现）。
CREATE TABLE library_counts (
  status        TEXT NOT NULL,              -- assets.status
  review_state  TEXT NOT NULL,
  protected     INTEGER NOT NULL,
  pending       INTEGER NOT NULL,           -- pending_proposals > 0
  issues        INTEGER NOT NULL,           -- open_issues > 0
  n             INTEGER NOT NULL,
  PRIMARY KEY (status, review_state, protected, pending, issues)
) WITHOUT ROWID;
CREATE TRIGGER baselines_count_insert AFTER INSERT ON baselines BEGIN
  INSERT INTO library_counts (status, review_state, protected, pending, issues, n)
    SELECT a.status, NEW.review_state, NEW.protected, NEW.pending_proposals > 0, NEW.open_issues > 0, 1
    FROM assets a WHERE a.rid = NEW.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
END;
CREATE TRIGGER baselines_count_delete AFTER DELETE ON baselines BEGIN
  INSERT INTO library_counts (status, review_state, protected, pending, issues, n)
    SELECT a.status, OLD.review_state, OLD.protected, OLD.pending_proposals > 0, OLD.open_issues > 0, -1
    FROM assets a WHERE a.rid = OLD.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
END;
CREATE TRIGGER baselines_count_update AFTER UPDATE OF review_state, protected, pending_proposals, open_issues
  ON baselines
  WHEN OLD.review_state <> NEW.review_state OR OLD.protected <> NEW.protected
    OR (OLD.pending_proposals > 0) <> (NEW.pending_proposals > 0)
    OR (OLD.open_issues > 0) <> (NEW.open_issues > 0) BEGIN
  INSERT INTO library_counts (status, review_state, protected, pending, issues, n)
    SELECT a.status, OLD.review_state, OLD.protected, OLD.pending_proposals > 0, OLD.open_issues > 0, -1
    FROM assets a WHERE a.rid = OLD.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
  INSERT INTO library_counts (status, review_state, protected, pending, issues, n)
    SELECT a.status, NEW.review_state, NEW.protected, NEW.pending_proposals > 0, NEW.open_issues > 0, 1
    FROM assets a WHERE a.rid = NEW.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
END;
CREATE TRIGGER assets_count_status AFTER UPDATE OF status ON assets WHEN OLD.status <> NEW.status BEGIN
  INSERT INTO library_counts (status, review_state, protected, pending, issues, n)
    SELECT OLD.status, b.review_state, b.protected, b.pending_proposals > 0, b.open_issues > 0, -1
    FROM baselines b WHERE b.rid = OLD.rid
    ON CONFLICT DO UPDATE SET n = n + excluded.n;
  INSERT INTO library_counts (status, review_state, protected, pending, issues, n)
    SELECT NEW.status, b.review_state, b.protected, b.pending_proposals > 0, b.open_issues > 0, 1
    FROM baselines b WHERE b.rid = NEW.rid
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
    #[error("cannot start the background WAL checkpoint: {0}")]
    Checkpointer(std::io::Error),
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
    let n = crate::annotation::refresh_localizable(&conn)?;
    if n > 0 {
        tracing::info!(
            terms = n,
            "recomputed localizable terms for the current default rules"
        );
    }
    Ok(conn)
}

/// 启动时的一致性检查：每个资源恰好一行基准，统计表的总数等于资源数（资源库统计、分页的 total 与查询的
/// 内连接都依赖这一点）。`baselines.rid` 是主键且引用 `assets.rid`（外键始终开启），所以两边行数相等即
/// 一一对应；10 万资源约 3 ms。M2b 加上问题计数、等价组与抽检批次（[`check_issues`]、
/// [`check_equivalence_groups`]、[`check_batches`]）。不一致时（例如绕过存储层改过库）拒绝启动，不尝试修复。
fn check_baselines(conn: &Connection) -> Result<(), OpenError> {
    check_asset_rows(conn)?;
    check_issues(conn)?;
    check_equivalence_groups(conn)?;
    check_batches(conn)?;
    check_snapshots(conn)?;
    check_runs(conn)?;
    check_patched_outputs(conn)?;
    Ok(())
}

/// 每个快照的 member_count 与条目数一致、purged_count 与已清除的条目数一致。
///
/// 条目的 seq 从 0 起（CHECK）且在快照内唯一（主键），所以每个快照的条目数 ≤ MAX(seq) + 1；每个快照的
/// MAX(seq) + 1 都等于 member_count、且全部条目数等于 member_count 之和时，每个快照的条目数都等于 member_count。
/// 所以只需一次计数（SQLite 选最小的索引）与每个快照一次主键查找；已清除的条目沿部分索引计数。条目引用快照的外键
/// 保证没有孤立的条目。
fn check_snapshots(conn: &Connection) -> Result<(), OpenError> {
    let mut st = conn.prepare("SELECT snapshot_id, member_count, purged_count FROM snapshots")?;
    let snapshots: Vec<(i64, i64, i64)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut max_seq =
        conn.prepare("SELECT MAX(seq) FROM snapshot_entries WHERE snapshot_id = ?1")?;
    let mut purged = conn
        .prepare("SELECT COUNT(*) FROM snapshot_entries WHERE snapshot_id = ?1 AND purged = 1")?;
    let mut members_total = 0;
    for (id, members, purged_count) in snapshots {
        let max: Option<i64> = max_seq.query_row([id], |r| r.get(0))?;
        let entries = max.map_or(0, |m| m + 1);
        if entries != members {
            return Err(OpenError::Inconsistent(format!(
                "snapshot {id}: member_count {members} / entries up to seq {}",
                entries - 1
            )));
        }
        let actual: i64 = purged.query_row([id], |r| r.get(0))?;
        if actual != purged_count {
            return Err(OpenError::Inconsistent(format!(
                "snapshot {id}: purged_count {purged_count} / {actual} purged entries"
            )));
        }
        members_total += members;
    }
    let total: i64 = conn.query_row("SELECT COUNT(*) FROM snapshot_entries", [], |r| r.get(0))?;
    if total != members_total {
        return Err(OpenError::Inconsistent(format!(
            "snapshot entries: {total} rows, but the member_count of all snapshots is {members_total}"
        )));
    }
    Ok(())
}

/// 每个运行的统计（`stats_json`，在每一步的同一事务内增量维护）与产物的分组计数一致：ok、patched、各跳过原因、
/// 缓存命中、过期修补、警告（只计 ok 与 patched），以及「已处理 = 产物数 + 失败数」。
///
/// 沿索引 `outputs_tally`（按分组的列排序）流式分组：不必为 20 万行建临时 B 树，也不必把每行读到这里（两者都比它慢
/// 一个数量级以上）。
fn check_runs(conn: &Connection) -> Result<(), OpenError> {
    use descrit_domain::compile::SkipReason;
    use descrit_domain::{OutputStatus, OutputTally, PatchState, RunStats};
    let mut actual: HashMap<i64, (RunStats, u64)> = HashMap::new();
    {
        let mut st = conn.prepare(
            "SELECT run, status, skip_reason, patch, cache_hit, warnings, COUNT(*)
               FROM outputs INDEXED BY outputs_tally
              GROUP BY run, status, skip_reason, patch, cache_hit, warnings",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let bad = |what: &str| OpenError::Inconsistent(format!("outputs: invalid {what}"));
            let tally = OutputTally {
                status: OutputStatus::parse(&r.get::<_, String>(1)?)
                    .ok_or_else(|| bad("status"))?,
                skip_reason: r
                    .get::<_, Option<String>>(2)?
                    .map(|s| SkipReason::parse(&s).ok_or_else(|| bad("skip_reason")))
                    .transpose()?,
                patch: PatchState::parse(&r.get::<_, String>(3)?).ok_or_else(|| bad("patch"))?,
                cache_hit: r.get(4)?,
                warnings: r.get(5)?,
            };
            let n: i64 = r.get(6)?;
            let entry = actual.entry(r.get(0)?).or_default();
            entry.0.tally_n(&tally, n as u64);
            entry.1 += n as u64;
        }
    }
    let mut st = conn.prepare("SELECT rid, run_id, stats_json FROM compile_runs")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let rid: i64 = r.get(0)?;
        let run: String = r.get(1)?;
        let stored: RunStats = serde_json::from_str(&r.get::<_, String>(2)?).map_err(|e| {
            OpenError::Inconsistent(format!("compile run {run}: invalid stats_json ({e})"))
        })?;
        let (counted, outputs) = actual.remove(&rid).unwrap_or_default();
        let expected = RunStats {
            members: stored.members,
            processed: outputs + stored.failed,
            failed: stored.failed,
            ..counted
        };
        if stored != expected {
            return Err(OpenError::Inconsistent(format!(
                "compile run {run}: stats {stored:?} do not match its outputs {expected:?}"
            )));
        }
    }
    if let Some(rid) = actual.keys().next() {
        return Err(OpenError::Inconsistent(format!(
            "outputs of missing compile run {rid}"
        )));
    }
    Ok(())
}

/// 修补与产物：
/// - 每个 patch = applied 的产物有修补文本：patch = applied 与 patch_hash 非空、status = patched 互相等价由 CHECK
///   保证，这里沿部分索引 `outputs_patch_blob` 只读修补过的产物，核对 blob 存在。丢弃修补不改动已经应用了它的产物
///   （历史），所以核对的是修补的文本，不要求修补记录仍存在；
/// - 每个 patch = stale 的产物有对应的修补（丢弃修补时这些产物改为 none）：按运行沿索引 `outputs_patch` 只读过期的
///   产物，再按主键点查快照条目与修补。
fn check_patched_outputs(conn: &Connection) -> Result<(), OpenError> {
    let bad: Option<(i64, i64)> = conn
        .query_row(
            "SELECT o.run, o.seq FROM outputs o INDEXED BY outputs_patch_blob
              WHERE o.patch_hash IS NOT NULL
                AND NOT EXISTS (SELECT 1 FROM blobs b WHERE b.hash = o.patch_hash)
              LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((run, seq)) = bad {
        return Err(OpenError::Inconsistent(format!(
            "output {seq} of compile run {run} is patched but its patch text is missing"
        )));
    }
    let orphan: Option<(i64, i64)> = conn
        .query_row(
            "SELECT r.rid, o.seq FROM compile_runs r
               CROSS JOIN outputs o INDEXED BY outputs_patch ON o.run = r.rid AND o.patch = 'stale'
               CROSS JOIN snapshot_entries e ON e.snapshot_id = r.snapshot_id AND e.seq = o.seq
              WHERE NOT EXISTS (SELECT 1 FROM patches p WHERE p.target_id = r.target_id AND p.asset_id = e.asset_id)
              LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((run, seq)) = orphan {
        return Err(OpenError::Inconsistent(format!(
            "output {seq} of compile run {run} has a stale patch but the patch does not exist"
        )));
    }
    Ok(())
}

/// 抽检批次：
/// - 每个批次的计数列与成员行一致（excluded 另看脱离与资源状态，still_sampled 为 `baselines.review_batch_id`
///   指向它的基准数）——读取批次只读这些列；
/// - 同一资源至多是一个 open 批次的成员（资源所在的 open 批次由没有脱离的成员行与批次状态得出，加入时由触发器
///   检查）；
/// - 没有脱离的 pending 成员的资源存在（资源被清除时成员行脱离；否则同一个文件再导入后旧的成员关系会接到新资源上）。
///
/// 成员按主键分组扫描一遍；excluded 只为结论为 pending 的成员查一次资源；重复的 open 成员关系为每个 open 批次的
/// 成员在其它 open 批次中按主键点查；其余读部分索引。
fn check_batches(conn: &Connection) -> Result<(), OpenError> {
    let bad: Option<(String, String)> = conn
        .query_row(
            "WITH m AS (
               SELECT batch_id, COUNT(*) AS n, SUM(sampled) AS s,
                      SUM(verdict IS 'pending') AS p, SUM(verdict IS 'pass') AS ps,
                      SUM(verdict IS 'fixed') AS f,
                      SUM(CASE WHEN verdict IS 'pending' THEN purged = 1 OR NOT EXISTS
                            (SELECT 1 FROM assets a WHERE a.asset_id = x.asset_id AND a.status = 'active')
                          ELSE 0 END) AS ex,
                      SUM(promotion IS 'promoted' OR promotion IS 'revoked') AS pr,
                      SUM(promotion IS 'skipped') AS sk, SUM(promotion IS 'revoked') AS rv,
                      SUM(defect) AS d
                 FROM review_batch_members x GROUP BY batch_id),
             s AS (
               SELECT review_batch_id AS batch_id, COUNT(*) AS n FROM baselines
                WHERE review_batch_id IS NOT NULL GROUP BY review_batch_id)
             SELECT rb.batch_id,
                    printf('members %d/%d sampled %d/%d pending %d/%d pass %d/%d fixed %d/%d excluded %d/%d '
                           || 'promoted %d/%d skipped %d/%d revoked %d/%d still_sampled %d/%d defects %d/%d',
                      rb.member_count, COALESCE(m.n, 0), rb.sampled_count, COALESCE(m.s, 0),
                      rb.pending, COALESCE(m.p, 0), rb.pass, COALESCE(m.ps, 0), rb.fixed, COALESCE(m.f, 0),
                      rb.excluded, COALESCE(m.ex, 0), rb.promoted, COALESCE(m.pr, 0),
                      rb.skipped, COALESCE(m.sk, 0), rb.revoked_count, COALESCE(m.rv, 0),
                      rb.still_sampled, COALESCE(s.n, 0), rb.defects, COALESCE(m.d, 0))
               FROM review_batches rb
               LEFT JOIN m ON m.batch_id = rb.batch_id
               LEFT JOIN s ON s.batch_id = rb.batch_id
              WHERE rb.member_count <> COALESCE(m.n, 0) OR rb.sampled_count <> COALESCE(m.s, 0)
                 OR rb.pending <> COALESCE(m.p, 0) OR rb.pass <> COALESCE(m.ps, 0)
                 OR rb.fixed <> COALESCE(m.f, 0) OR rb.excluded <> COALESCE(m.ex, 0)
                 OR rb.promoted <> COALESCE(m.pr, 0) OR rb.skipped <> COALESCE(m.sk, 0)
                 OR rb.revoked_count <> COALESCE(m.rv, 0) OR rb.still_sampled <> COALESCE(s.n, 0)
                 OR rb.defects <> COALESCE(m.d, 0)
              LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((batch, detail)) = bad {
        return Err(OpenError::Inconsistent(format!(
            "review batch {batch}: counters do not match its members (stored/actual: {detail})"
        )));
    }
    let doubled: Option<String> = conn
        .query_row(
            "SELECT m.asset_id FROM review_batches rb
               JOIN review_batch_members m ON m.batch_id = rb.batch_id
               JOIN review_batches other ON other.status = 'open' AND other.batch_id > rb.batch_id
               JOIN review_batch_members dup ON dup.batch_id = other.batch_id AND dup.asset_id = m.asset_id
                AND dup.purged = 0
              WHERE rb.status = 'open' AND m.purged = 0 LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(asset) = doubled {
        return Err(OpenError::Inconsistent(format!(
            "asset {asset} is a member of more than one open review batch"
        )));
    }
    // 沿只含没有脱离的 pending 成员的部分索引
    let dangling: Option<(String, String)> = conn
        .query_row(
            "SELECT m.batch_id, m.asset_id FROM review_batch_members m
              WHERE m.verdict = 'pending' AND m.purged = 0
                AND NOT EXISTS (SELECT 1 FROM assets a WHERE a.asset_id = m.asset_id) LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((batch, asset)) = dangling {
        return Err(OpenError::Inconsistent(format!(
            "review batch {batch}: member {asset} no longer exists but is not detached"
        )));
    }
    // 决定时冻结的 excluded（schema 的 CHECK 在写入时保证，这里防的是绕过存储层的修改）
    let frozen: Option<String> = conn
        .query_row(
            "SELECT batch_id FROM review_batches
              WHERE (decided_at IS NULL) <> (decided_excluded IS NULL)
                 OR decided_excluded < 0 OR decided_excluded > pending LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(batch) = frozen {
        return Err(OpenError::Inconsistent(format!(
            "review batch {batch}: decided_excluded must be set exactly when the batch was decided \
             and must not exceed pending"
        )));
    }
    Ok(())
}

fn check_asset_rows(conn: &Connection) -> Result<(), OpenError> {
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

/// 问题的计数：
/// - `issue_counts` 与 `issues` 按（类型，状态）的分组计数一致（`/api/issues/stats` 只读前者）；
/// - `baselines.open_issues` 之和等于 open 的 pending_proposals 问题数，`library_counts` 中「有 open 问题」
///   一维的总数等于 `open_issues > 0` 的基准行数（`issue_count`、`has_issues`、`with_issues` 由它们得到）。
///
/// 分组计数沿 `issues_kind_status` 索引扫描，其余读部分索引与统计表。
fn check_issues(conn: &Connection) -> Result<(), OpenError> {
    let grouped: Vec<(String, String, i64)> = {
        let mut st = conn.prepare(
            "SELECT kind, status, COUNT(*) FROM issues INDEXED BY issues_kind_status
             GROUP BY kind, status ORDER BY kind, status",
        )?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let counted: Vec<(String, String, i64)> = {
        let mut st = conn.prepare(
            "SELECT kind, status, n FROM issue_counts WHERE n <> 0 ORDER BY kind, status",
        )?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    if grouped != counted {
        return Err(OpenError::Inconsistent(format!(
            "issue_counts {counted:?} do not match the issues {grouped:?}"
        )));
    }
    let (sum, open, with_rows, with_counted): (i64, i64, i64, i64) = conn.query_row(
        "SELECT (SELECT COALESCE(SUM(open_issues), 0) FROM baselines),
                (SELECT COUNT(*) FROM issues WHERE kind = 'pending_proposals' AND status = 'open'),
                (SELECT COUNT(*) FROM baselines WHERE open_issues > 0),
                (SELECT COALESCE(SUM(n), 0) FROM library_counts WHERE issues = 1)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if sum != open {
        return Err(OpenError::Inconsistent(format!(
            "baselines.open_issues sum to {sum}, but there are {open} open pending_proposals issues"
        )));
    }
    if with_rows != with_counted {
        return Err(OpenError::Inconsistent(format!(
            "{with_rows} baselines have open issues, library_counts says {with_counted}"
        )));
    }
    Ok(())
}

/// 每个等价组至少 2 个成员（少于 2 个时应用层删除该组）。成员按外键一定指向存在的组，所以「至少 2 个成员的
/// 组数」等于组数即可；沿 `equivalence_members_group` 索引扫描成员。
fn check_equivalence_groups(conn: &Connection) -> Result<(), OpenError> {
    let (groups, valid): (i64, i64) = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM equivalence_groups),
                (SELECT COUNT(*) FROM (SELECT group_id FROM equivalence_members
                                        GROUP BY group_id HAVING COUNT(*) >= 2))",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if groups != valid {
        return Err(OpenError::Inconsistent(format!(
            "{} of {groups} equivalence groups have fewer than 2 members",
            groups - valid
        )));
    }
    Ok(())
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

    /// schema 4 的约束与计数触发器（后续工作包依赖它们）。
    #[test]
    fn schema_4_constraints_and_counters() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_writer(&dir.path().join(DB_FILE)).unwrap();
        let ok = |sql: &str| {
            conn.execute_batch(sql)
                .unwrap_or_else(|e| panic!("{sql}: {e}"))
        };
        let fails = |sql: &str| assert!(conn.execute_batch(sql).is_err(), "should fail: {sql}");
        let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        ok(
            "INSERT INTO terms (term_id, name, near_key, category) VALUES
              (1, 'a', 'a', 'general'), (2, 'b', 'b', 'general'), (3, 'c', 'c', 'unknown')",
        );
        // 替代只在弃用时；镜像一对一、不指向自己
        fails("UPDATE terms SET replaced_by = 2 WHERE term_id = 1");
        ok("UPDATE terms SET deprecated = 1, replaced_by = 2 WHERE term_id = 1");
        fails("UPDATE terms SET mirror_of = 2 WHERE term_id = 2");
        ok("UPDATE terms SET mirror_of = 2 WHERE term_id = 3");
        fails("UPDATE terms SET mirror_of = 2 WHERE term_id = 1");
        fails("UPDATE terms SET entity_id = 'NOPE' WHERE term_id = 1");

        // 参考词库：来源与字段的对应、每个模型一个、名称唯一
        ok("INSERT INTO reference_vocabularies (vrid, vocabulary_id, name, origin_kind, model_id, enabled,
              priority, category_map_json, created_at, updated_at)
            VALUES (1, 'V1', 'wd', 'model', 'wd-test', 1, 0, '{}', 't', 't')");
        fails("INSERT INTO reference_vocabularies (vocabulary_id, name, origin_kind, model_id, enabled,
              priority, category_map_json, created_at, updated_at)
            VALUES ('V2', 'wd2', 'model', 'wd-test', 1, 1, '{}', 't', 't')");
        fails("INSERT INTO reference_vocabularies (vocabulary_id, name, origin_kind, enabled, priority,
              category_map_json, created_at, updated_at)
            VALUES ('V2', 'csv', 'file', 1, 1, '{}', 't', 't')");
        ok("INSERT INTO reference_vocabularies (vrid, vocabulary_id, name, origin_kind, format, enabled,
              priority, category_map_json, created_at, updated_at)
            VALUES (2, 'V2', 'csv', 'file', 'csv', 1, 1, '{}', 't', 't')");
        fails(
            "INSERT INTO reference_vocabularies (vocabulary_id, name, origin_kind, format, enabled,
              priority, category_map_json, created_at, updated_at)
            VALUES ('V3', 'csv', 'file', 'csv', 1, 2, '{}', 't', 't')",
        );
        ok(
            "INSERT INTO reference_terms (reference_term_id, vrid, name, near_key, source_category)
            VALUES (10, 1, 'long_hair', 'long_hair', '0'), (11, 2, 'long_hair', 'long_hair', '0'),
                   (12, 2, 'Blue Eyes', 'blue_eyes', '0')",
        );
        fails(
            "INSERT INTO reference_terms (vrid, name, near_key) VALUES (1, 'long_hair', 'long_hair')",
        );
        ok("DELETE FROM reference_terms WHERE reference_term_id = 12");
        // AUTOINCREMENT：删除最大的 ID 后不复用
        ok("INSERT INTO reference_terms (vrid, name, near_key) VALUES (2, 'x', 'x')");
        assert_eq!(n("SELECT MAX(reference_term_id) FROM reference_terms"), 13);

        // 等价成员：恰好一种成员；一个词条至多在一个组；每个参考词库在一组中至多一个成员
        ok("INSERT INTO equivalence_groups VALUES ('G1', 't', 't'), ('G2', 't', 't')");
        fails(
            "INSERT INTO equivalence_members (group_id, term_id, reference_term_id, vrid) VALUES ('G1', 1, 10, 1)",
        );
        fails("INSERT INTO equivalence_members (group_id, reference_term_id) VALUES ('G1', 10)");
        fails(
            "INSERT INTO equivalence_members (group_id, reference_term_id, vrid) VALUES ('G1', 10, 1)",
        );
        fails(
            "INSERT INTO equivalence_members (group_id, term_id, near_key) VALUES ('G1', 1, 'x')",
        );
        ok("INSERT INTO equivalence_members (group_id, term_id) VALUES ('G1', 1), ('G1', 2)");
        ok(
            "INSERT INTO equivalence_members (group_id, reference_term_id, vrid, near_key)
            VALUES ('G1', 10, 1, 'long_hair')",
        );
        fails("INSERT INTO equivalence_members (group_id, term_id) VALUES ('G2', 1)");
        ok(
            "INSERT INTO reference_terms (reference_term_id, vrid, name, near_key) VALUES (20, 1, 'y', 'y')",
        );
        fails(
            "INSERT INTO equivalence_members (group_id, reference_term_id, vrid, near_key)
            VALUES ('G1', 20, 1, 'y')",
        );
        // 被等价成员引用的参考词条不能直接删除（外键）
        fails("DELETE FROM reference_terms WHERE reference_term_id = 10");

        // 基准的批次列与问题计数：open 的 pending_proposals 问题维护 open_issues 与 library_counts
        ok("INSERT INTO assets (asset_id, kind, mime, byte_size, width, height, origin, imported_at)
              VALUES ('A', 'image', 'image/png', 1, 1, 1, 'imported', 't');
            INSERT INTO blobs VALUES ('h', '{}');
            INSERT INTO baselines (rid, asset_id, revision, review_state, content_hash)
              SELECT rid, asset_id, 1, 'verified', 'h' FROM assets");
        fails("UPDATE baselines SET review_batch_id = 'B' WHERE asset_id = 'A'");
        ok(
            "INSERT INTO issues (issue_id, kind, subject, status, current, created_at, updated_at)
            VALUES ('I1', 'pending_proposals', 'A', 'open', 1, 't', 't')",
        );
        fails(
            "INSERT INTO issues (issue_id, kind, subject, status, current, created_at, updated_at)
            VALUES ('I2', 'pending_proposals', 'A', 'open', 1, 't', 't')",
        );
        assert_eq!(n("SELECT open_issues FROM baselines"), 1);
        assert_eq!(n("SELECT n FROM library_counts WHERE issues = 1"), 1);
        assert_eq!(
            n("SELECT n FROM issue_counts WHERE kind = 'pending_proposals' AND status = 'open'"),
            1
        );
        fails("UPDATE issues SET status = 'resolved' WHERE issue_id = 'I1'");
        ok("UPDATE issues SET status = 'resolved', current = 0, resolved_by = 'system', closed_at = 't'
            WHERE issue_id = 'I1'");
        assert_eq!(n("SELECT open_issues FROM baselines"), 0);
        assert_eq!(
            n("SELECT COALESCE(SUM(n), 0) FROM library_counts WHERE issues = 1"),
            0
        );
        assert_eq!(n("SELECT n FROM issue_counts WHERE status = 'resolved'"), 1);
        assert_eq!(n("SELECT n FROM issue_counts WHERE status = 'open'"), 0);
        ok(
            "INSERT INTO issues (issue_id, kind, subject, status, current, created_at, updated_at)
            VALUES ('I2', 'pending_proposals', 'A', 'open', 1, 't', 't')",
        );
        ok("DELETE FROM issues");
        assert_eq!(n("SELECT open_issues FROM baselines"), 0);
        assert_eq!(n("SELECT COALESCE(SUM(n), 0) FROM issue_counts"), 0);

        // 修订动作与任务类型（契约 RevisionAction、JobKind）
        fails("INSERT INTO baseline_revisions (asset_id, revision, content_hash, review_state, action, actor,
              proposal_ids, tag_count, item_count, has_nl, created_at)
            VALUES ('A', 1, 'h', 'verified', 'batch_fail', 'human', '[]', 0, 0, 0, 't')");
        ok("INSERT INTO baseline_revisions (asset_id, revision, content_hash, review_state, action, actor,
              proposal_ids, tag_count, item_count, has_nl, created_at)
            VALUES ('A', 1, 'h', 'verified', 'term_unify', 'human', '[]', 0, 0, 0, 't')");
        for kind in ["review_promote", "review_revoke", "term_unify"] {
            ok(&format!(
                "INSERT INTO jobs (job_id, kind, params_json, resource_class, status, progress_json, created_at)
                 VALUES ('{kind}', '{kind}', '{{}}', 'cpu', 'queued', '{{}}', 't')"
            ));
        }
        fails("INSERT INTO jobs (job_id, kind, params_json, resource_class, status, progress_json, created_at)
               VALUES ('x', 'review_batch', '{}', 'cpu', 'queued', '{}', 't')");
    }

    /// 建一个库，用 `setup` 写入（触发器照常维护计数），再用 `corrupt` 绕过存储层破坏它；重新打开时拒绝启动，
    /// 错误信息含 `expect`。
    fn refuses_after(setup: &str, corrupt: &str, expect: &str) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE);
        {
            let conn = open_writer(&path).unwrap();
            conn.execute_batch(setup).unwrap();
        }
        drop(open_writer(&path).expect("consistent before the corruption"));
        Connection::open(&path)
            .unwrap()
            .execute_batch(corrupt)
            .unwrap();
        let err = open_writer(&path).unwrap_err();
        assert!(
            matches!(&err, OpenError::Inconsistent(m) if m.contains(expect)),
            "{err}"
        );
    }

    const ONE_OPEN_ISSUE: &str = "
        INSERT INTO assets (asset_id, kind, mime, byte_size, width, height, origin, imported_at)
          VALUES ('A', 'image', 'image/png', 1, 1, 1, 'imported', 't'),
                 ('B', 'image', 'image/png', 1, 1, 1, 'imported', 't');
        INSERT INTO blobs VALUES ('h', '{}');
        INSERT INTO baselines (rid, asset_id, revision, review_state, content_hash)
          SELECT rid, asset_id, 1, 'verified', 'h' FROM assets;
        INSERT INTO issues (issue_id, kind, subject, status, current, created_at, updated_at)
          VALUES ('I1', 'pending_proposals', 'A', 'open', 1, 't', 't');";

    /// issue_counts 与问题的分组计数不一致时拒绝启动。
    #[test]
    fn rejects_issue_counts_that_do_not_match() {
        refuses_after(
            ONE_OPEN_ISSUE,
            "UPDATE issue_counts SET n = n + 1",
            "issue_counts",
        );
        refuses_after(
            ONE_OPEN_ISSUE,
            "INSERT INTO issue_counts VALUES ('unknown_terms', 'dismissed', 1)",
            "issue_counts",
        );
    }

    /// baselines.open_issues 之和与 open 的 pending_proposals 问题数不一致时拒绝启动；统计表中「有 open
    /// 问题」一维的总数同样核对。
    #[test]
    fn rejects_open_issue_counters_that_do_not_match() {
        refuses_after(
            ONE_OPEN_ISSUE,
            "UPDATE baselines SET open_issues = 0 WHERE asset_id = 'A'",
            "open pending_proposals issues",
        );
        refuses_after(
            ONE_OPEN_ISSUE,
            "UPDATE baselines SET open_issues = 1 WHERE asset_id = 'B'",
            "open pending_proposals issues",
        );
        // 总数不变，只是挪到了另一维
        refuses_after(
            ONE_OPEN_ISSUE,
            "UPDATE library_counts SET n = n - 1 WHERE issues = 1;
             UPDATE library_counts SET n = n + 1 WHERE issues = 0",
            "library_counts says",
        );
    }

    /// 直接用 SQL 插入成员行之后补上插入时的计数（存储层的 `insert_batch_members` 在插入时一次性加上；之后的
    /// 变化由触发器维护）。
    const RECOUNT: &str = "
        UPDATE review_batches SET
          member_count = (SELECT COUNT(*) FROM review_batch_members m WHERE m.batch_id = review_batches.batch_id),
          sampled_count = (SELECT COUNT(*) FROM review_batch_members m
                            WHERE m.batch_id = review_batches.batch_id AND m.sampled = 1),
          pending = (SELECT COUNT(*) FROM review_batch_members m
                      WHERE m.batch_id = review_batches.batch_id AND m.verdict = 'pending'),
          pass = (SELECT COUNT(*) FROM review_batch_members m
                   WHERE m.batch_id = review_batches.batch_id AND m.verdict = 'pass'),
          fixed = (SELECT COUNT(*) FROM review_batch_members m
                    WHERE m.batch_id = review_batches.batch_id AND m.verdict = 'fixed'),
          excluded = (SELECT COUNT(*) FROM review_batch_members m
                       WHERE m.batch_id = review_batches.batch_id AND m.verdict = 'pending'
                         AND (m.purged = 1 OR NOT EXISTS (SELECT 1 FROM assets a WHERE a.asset_id = m.asset_id
                                                            AND a.status = 'active'))),
          promoted = (SELECT COUNT(*) FROM review_batch_members m
                       WHERE m.batch_id = review_batches.batch_id AND m.promotion IN ('promoted', 'revoked')),
          skipped = (SELECT COUNT(*) FROM review_batch_members m
                      WHERE m.batch_id = review_batches.batch_id AND m.promotion = 'skipped'),
          revoked_count = (SELECT COUNT(*) FROM review_batch_members m
                            WHERE m.batch_id = review_batches.batch_id AND m.promotion = 'revoked'),
          defects = (SELECT COUNT(*) FROM review_batch_members m
                      WHERE m.batch_id = review_batches.batch_id AND m.defect = 1);";

    /// 一个 open 批次：成员 A（抽中、pending）、B（未抽中），以及一个已通过的批次中被升为 sampled 的 C。
    fn two_batches() -> String {
        format!(
            "{TWO_BATCHES_ROWS} {RECOUNT} UPDATE assets SET status = 'trashed' WHERE asset_id = 'A';"
        )
    }

    const TWO_BATCHES_ROWS: &str = "
        INSERT INTO assets (asset_id, kind, mime, byte_size, width, height, origin, imported_at)
          VALUES ('A', 'image', 'image/png', 1, 1, 1, 'imported', 't'),
                 ('B', 'image', 'image/png', 1, 1, 1, 'imported', 't'),
                 ('C', 'image', 'image/png', 1, 1, 1, 'imported', 't');
        INSERT INTO blobs VALUES ('h', '{}');
        INSERT INTO baselines (rid, asset_id, revision, review_state, content_hash)
          SELECT rid, asset_id, 1, 'draft', 'h' FROM assets;
        INSERT INTO review_batches (batch_id, title, sample_rate, sample_seed, pass_threshold,
                                    defect_threshold, status, created_at, decided_at, decided_excluded)
          VALUES ('O', 'open', 0.5, 's', 0.9, 0.1, 'open', 't', NULL, NULL),
                 ('P', 'passed', 0.5, 's', 0.9, 0.1, 'passed', 't', 't', 0);
        INSERT INTO review_batch_members (batch_id, asset_id, entry_revision, entry_hash, entry_protected,
                                          sampled, sample_rank, verdict, promotion)
          VALUES ('O', 'A', 1, 'h', 0, 1, 0, 'pending', NULL),
                 ('O', 'B', 1, 'h', 0, 0, 1, NULL, NULL),
                 ('P', 'C', 1, 'h', 0, 0, 0, NULL, 'promoted');
        UPDATE baselines SET review_state = 'sampled', review_batch_id = 'P' WHERE asset_id = 'C';";

    /// 批次的计数列与成员行不一致时拒绝启动（每一列各破坏一次，含 excluded 与 still_sampled）。
    #[test]
    fn rejects_batch_counters_that_do_not_match_members() {
        for column in [
            "member_count",
            "sampled_count",
            "pending",
            "pass",
            "fixed",
            "excluded",
            "promoted",
            "skipped",
            "revoked_count",
            "still_sampled",
            "defects",
        ] {
            refuses_after(
                &two_batches(),
                &format!("UPDATE review_batches SET {column} = {column} + 1 WHERE batch_id = 'P'"),
                "counters do not match its members",
            );
        }
        // 计数正确、只是成员行被绕过触发器改掉
        refuses_after(
            &two_batches(),
            "DROP TRIGGER batch_members_update;
             UPDATE review_batch_members SET verdict = 'pass' WHERE asset_id = 'A'",
            "review batch O",
        );
    }

    /// 同一资源是两个 open 批次的成员时拒绝启动（绕过加入时的触发器）。
    #[test]
    fn rejects_assets_in_two_open_batches() {
        refuses_after(
            &two_batches(),
            &format!(
                "DROP TRIGGER batch_members_one_open;
                 INSERT INTO review_batches (batch_id, title, sample_rate, sample_seed, pass_threshold,
                                             defect_threshold, status, created_at)
                   VALUES ('O2', 'open 2', 0.5, 's', 0.9, 0.1, 'open', 't');
                 INSERT INTO review_batch_members (batch_id, asset_id, entry_revision, entry_hash,
                                                   entry_protected, sampled, sample_rank, verdict)
                   VALUES ('O2', 'B', 1, 'h', 0, 0, 0, NULL); {RECOUNT}"
            ),
            "more than one open review batch",
        );
        // 批次重新改为 open（批次只会离开 open）也会造成重复
        refuses_after(
            &two_batches(),
            &format!(
                "INSERT INTO review_batch_members (batch_id, asset_id, entry_revision, entry_hash,
                                                   entry_protected, sampled, sample_rank, verdict)
                   VALUES ('P', 'A', 1, 'h', 0, 0, 1, NULL);
                 UPDATE review_batches SET status = 'open' WHERE batch_id = 'P'; {RECOUNT}"
            ),
            "more than one open review batch",
        );
    }

    /// 资源被删除（清除）时它的成员行脱离（`assets_batch_members_delete`）：同一个 asset_id 再插入后，
    /// 脱离的行不占 open 批次的名额、不改变、仍计入 excluded，启动检查按同样的定义核对；绕过触发器删除资源（成员行
    /// 没有脱离）时拒绝启动。
    #[test]
    fn purged_assets_detach_their_members() {
        const PURGE_A: &str =
            "DELETE FROM baselines WHERE asset_id = 'A'; DELETE FROM assets WHERE asset_id = 'A';";
        const REIMPORT_A: &str = "
            INSERT INTO assets (asset_id, kind, mime, byte_size, width, height, origin, imported_at)
              VALUES ('A', 'image', 'image/png', 1, 1, 1, 'imported', 't');
            INSERT INTO baselines (rid, asset_id, revision, review_state, content_hash)
              SELECT rid, asset_id, 1, 'draft', 'h' FROM assets WHERE asset_id = 'A';";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE);
        let conn = open_writer(&path).unwrap();
        conn.execute_batch(&two_batches()).unwrap();
        // 再加一个抽中、pending、仍为 active 的成员 D
        conn.execute_batch(&format!(
            "INSERT INTO assets (asset_id, kind, mime, byte_size, width, height, origin, imported_at)
               VALUES ('D', 'image', 'image/png', 1, 1, 1, 'imported', 't');
             INSERT INTO baselines (rid, asset_id, revision, review_state, content_hash)
               SELECT rid, asset_id, 1, 'draft', 'h' FROM assets WHERE asset_id = 'D';
             INSERT INTO review_batch_members (batch_id, asset_id, entry_revision, entry_hash, entry_protected,
                                               sampled, sample_rank, verdict)
               VALUES ('O', 'D', 1, 'h', 0, 1, 2, 'pending'); {RECOUNT}"
        ))
        .unwrap();
        let state = |conn: &Connection, asset: &str| -> (i64, i64) {
            conn.query_row(
                "SELECT m.purged, rb.excluded FROM review_batch_members m
                   JOIN review_batches rb ON rb.batch_id = m.batch_id WHERE m.asset_id = ?1",
                [asset],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        assert_eq!(state(&conn, "A"), (0, 1), "A 在回收站中");
        conn.execute_batch(PURGE_A).unwrap();
        assert_eq!(state(&conn, "A"), (1, 1), "清除：脱离，excluded 不变");
        conn.execute_batch(
            "DELETE FROM baselines WHERE asset_id = 'D'; DELETE FROM assets WHERE asset_id = 'D'",
        )
        .unwrap();
        assert_eq!(
            state(&conn, "D"),
            (1, 2),
            "删除 active 的资源：先计入 excluded"
        );
        conn.execute_batch(REIMPORT_A).unwrap();
        conn.execute_batch(
            "UPDATE assets SET status = 'trashed' WHERE asset_id = 'A';
             UPDATE assets SET status = 'active' WHERE asset_id = 'A';",
        )
        .unwrap();
        assert_eq!(state(&conn, "A"), (1, 2), "进出回收站不改变脱离的行");
        for bad in [
            "UPDATE review_batch_members SET purged = 0 WHERE asset_id = 'A'",
            "UPDATE review_batch_members SET verdict = 'pass', verdict_revision = 2 WHERE asset_id = 'A'",
            "UPDATE review_batch_members SET entry_revision = 2 WHERE asset_id = 'A'",
            "UPDATE review_batch_members SET promotion = 'promoted', sampled = 0, verdict = NULL
              WHERE asset_id = 'A'",
            "INSERT INTO review_batches (batch_id, title, sample_rate, sample_seed, pass_threshold,
                                         defect_threshold, status, created_at)
               VALUES ('X', 'x', 0.5, 's', 0.9, 0.1, 'open', 't');
             INSERT INTO review_batch_members (batch_id, asset_id, entry_revision, entry_hash,
                                               entry_protected, sampled, sample_rank, verdict, purged)
               VALUES ('X', 'B', 1, 'h', 0, 0, 0, NULL, 1)",
        ] {
            conn.execute_batch("SAVEPOINT s").unwrap();
            assert!(conn.execute_batch(bad).is_err(), "{bad}");
            conn.execute_batch("ROLLBACK TO s; RELEASE s").unwrap();
        }
        // 再导入的 A 加入另一个 open 批次：O 中脱离的行不算成员关系
        conn.execute_batch(&format!(
            "INSERT INTO review_batches (batch_id, title, sample_rate, sample_seed, pass_threshold,
                                         defect_threshold, status, created_at)
               VALUES ('O2', 'open 2', 0.5, 's', 0.9, 0.1, 'open', 't');
             INSERT INTO review_batch_members (batch_id, asset_id, entry_revision, entry_hash,
                                               entry_protected, sampled, sample_rank, verdict)
               VALUES ('O2', 'A', 1, 'h', 0, 1, 0, 'pending'); {RECOUNT}"
        ))
        .unwrap();
        drop(conn);
        drop(open_writer(&path).expect("startup checks count detached rows as excluded"));

        // 绕过触发器删除资源：没有脱离的 pending 成员指向不存在的资源
        refuses_after(
            &two_batches(),
            &format!("DROP TRIGGER assets_batch_members_delete; {PURGE_A}"),
            "is not detached",
        );
        // 旧的定义（只看资源状态）在再导入之后算出 excluded = 0
        refuses_after(
            &format!("{} {PURGE_A} {REIMPORT_A}", two_batches()),
            "UPDATE review_batches SET excluded = 0 WHERE batch_id = 'O'",
            "excluded 0/1",
        );
    }

    /// 决定时冻结的 excluded（`decided_excluded`）恰好在已决定的批次上有值、且不超过 pending：绕过 CHECK 破坏后
    /// 拒绝启动。
    #[test]
    fn rejects_decided_excluded_out_of_place() {
        for corrupt in [
            "UPDATE review_batches SET decided_excluded = NULL WHERE batch_id = 'P'",
            "UPDATE review_batches SET decided_excluded = 0 WHERE batch_id = 'O'",
            "UPDATE review_batches SET decided_excluded = 1 WHERE batch_id = 'P'",
        ] {
            refuses_after(
                &two_batches(),
                &format!("PRAGMA ignore_check_constraints = ON; {corrupt}"),
                "decided_excluded",
            );
        }
        // CHECK 本身
        let dir = tempfile::tempdir().unwrap();
        let conn = open_writer(&dir.path().join(DB_FILE)).unwrap();
        conn.execute_batch(&two_batches()).unwrap();
        for bad in [
            "UPDATE review_batches SET decided_excluded = NULL WHERE batch_id = 'P'",
            "UPDATE review_batches SET decided_at = 't', decided_excluded = 2 WHERE batch_id = 'O'",
        ] {
            assert!(conn.execute_batch(bad).is_err(), "{bad}");
        }
    }

    /// 成员少于 2 个的等价组拒绝启动。
    #[test]
    fn rejects_equivalence_groups_with_fewer_than_two_members() {
        let setup = "
            INSERT INTO terms (term_id, name, near_key, category) VALUES
              (1, 'a', 'a', 'general'), (2, 'b', 'b', 'general');
            INSERT INTO equivalence_groups VALUES ('G1', 't', 't');
            INSERT INTO equivalence_members (group_id, term_id) VALUES ('G1', 1), ('G1', 2);";
        refuses_after(
            setup,
            "DELETE FROM equivalence_members WHERE term_id = 2",
            "fewer than 2",
        );
        refuses_after(
            setup,
            "INSERT INTO equivalence_groups VALUES ('G2', 't', 't')",
            "1 of 2 equivalence groups",
        );
    }

    /// 启动检查的耗时（10 万资源、10 万问题、1 万个等价组时 < 100 ms）。忽略的测试，用 release 运行：
    /// `cargo test --release -p descrit-store startup_checks_at_scale -- --ignored --nocapture`。
    #[test]
    #[ignore]
    fn startup_checks_at_scale() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE);
        {
            let conn = open_writer(&path).unwrap();
            conn.execute_batch(
                "BEGIN;
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100000)
                 INSERT INTO assets (asset_id, kind, mime, byte_size, width, height, origin, imported_at)
                   SELECT printf('%064x', i), 'image', 'image/png', 1, 1, 1, 'imported',
                          '2026-01-01T00:00:00.000Z' FROM n;
                 INSERT INTO blobs VALUES ('h', '{}');
                 INSERT INTO baselines (rid, asset_id, revision, review_state, content_hash)
                   SELECT rid, asset_id, 1, 'verified', 'h' FROM assets;
                 INSERT INTO issues (issue_id, kind, subject, status, current, resolved_by,
                                     created_at, updated_at, closed_at)
                   SELECT printf('%026d', rid), 'pending_proposals', asset_id,
                          CASE WHEN rid <= 9000 THEN 'open' ELSE 'resolved' END, rid <= 9000,
                          CASE WHEN rid <= 9000 THEN NULL ELSE 'system' END,
                          '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z',
                          CASE WHEN rid <= 9000 THEN NULL ELSE '2026-01-02T00:00:00.000Z' END
                     FROM assets;
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
                 INSERT INTO terms (term_id, name, near_key, category)
                   SELECT i, 't' || i, 't' || i, 'general' FROM n;
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 10000)
                 INSERT INTO equivalence_groups SELECT printf('G%025d', i), 't', 't' FROM n;
                 INSERT INTO equivalence_members (group_id, term_id)
                   SELECT printf('G%025d', (term_id + 1) / 2), term_id FROM terms;
                 -- 1 万个成员的 open 批次（抽中 2%）与 2 000 个升级过的成员
                 INSERT INTO review_batches (batch_id, title, sample_rate, sample_seed, pass_threshold,
                                             defect_threshold, status, created_at)
                   VALUES ('O', 'open', 0.02, 's', 0.9, 0.1, 'open', 't'),
                          ('P', 'passed', 0.02, 's', 0.9, 0.1, 'passed', 't');
                 UPDATE baselines SET review_state = 'draft' WHERE rid <= 12000;
                 INSERT INTO review_batch_members (batch_id, asset_id, entry_revision, entry_hash,
                                                   entry_protected, sampled, sample_rank, verdict)
                   SELECT 'O', asset_id, 1, 'h', 0, rid <= 200, rid, CASE WHEN rid <= 200 THEN 'pending' END
                     FROM assets WHERE rid <= 10000;
                 INSERT INTO review_batch_members (batch_id, asset_id, entry_revision, entry_hash,
                                                   entry_protected, sampled, sample_rank, verdict, promotion)
                   SELECT 'P', asset_id, 1, 'h', 0, 0, rid, NULL, 'promoted' FROM assets
                    WHERE rid > 10000 AND rid <= 12000;
                 UPDATE baselines SET review_state = 'sampled', review_batch_id = 'P'
                  WHERE rid > 10000 AND rid <= 12000;
                 COMMIT;",
            )
            .unwrap();
            conn.execute_batch(RECOUNT).unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        let mut times = Vec::new();
        for _ in 0..20 {
            let start = std::time::Instant::now();
            check_baselines(&conn).unwrap();
            times.push(start.elapsed());
        }
        times.sort();
        println!(
            "startup checks (100k assets, 100k issues, 10k groups, 12k batch members): min {:?}, median {:?}, max {:?}",
            times[0], times[10], times[19]
        );
        assert!(
            times[10] < std::time::Duration::from_millis(100),
            "{times:?}"
        );
    }

    /// 在已有的数据库上测量启动检查（`dev-seed --count 100000 --baselines --review --datasets`
    /// 写入、再有两次 10 万成员构建的库，例如 `perf_m3` 用 `DESCRIT_PERF_M3_KEEP` 保留的数据；要求 < 150 ms）。忽略的测试，用 release 运行：
    /// `DESCRIT_STARTUP_CHECK_DB=<data_dir>/descrit.sqlite cargo test --release -p descrit-store
    /// startup_checks_on_existing_db -- --ignored --nocapture`。只读（检查只读这些表）；没有设置时跳过。
    #[test]
    #[ignore]
    fn startup_checks_on_existing_db() {
        let Some(path) = std::env::var_os("DESCRIT_STARTUP_CHECK_DB") else {
            println!("DESCRIT_STARTUP_CHECK_DB is not set; skipped");
            return;
        };
        let conn = Connection::open_with_flags(
            Path::new(&path),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        println!(
            "{} assets, {} issues, {} equivalence groups, {} batch members, {} snapshot entries, {} outputs",
            count("SELECT COUNT(*) FROM assets"),
            count("SELECT COUNT(*) FROM issues"),
            count("SELECT COUNT(*) FROM equivalence_groups"),
            count("SELECT COUNT(*) FROM review_batch_members"),
            count("SELECT COUNT(*) FROM snapshot_entries"),
            count("SELECT COUNT(*) FROM outputs")
        );
        let mut times = Vec::new();
        for _ in 0..20 {
            let start = std::time::Instant::now();
            check_baselines(&conn).unwrap();
            times.push(start.elapsed());
        }
        times.sort();
        println!(
            "startup checks: min {:?}, median {:?}, p95 {:?}, max {:?}",
            times[0], times[10], times[18], times[19]
        );
        // 各项的中位数（找出慢的一项）
        type Check = fn(&Connection) -> Result<(), OpenError>;
        let parts: [(&str, Check); 7] = [
            ("asset rows", check_asset_rows),
            ("issues", check_issues),
            ("equivalence groups", check_equivalence_groups),
            ("batches", check_batches),
            ("snapshots", check_snapshots),
            ("runs", check_runs),
            ("patched outputs", check_patched_outputs),
        ];
        for (name, check) in parts {
            let mut t: Vec<_> = (0..11)
                .map(|_| {
                    let start = std::time::Instant::now();
                    check(&conn).unwrap();
                    start.elapsed()
                })
                .collect();
            t.sort();
            println!("  {name}: median {:?}", t[5]);
        }
        assert!(
            times[10] < std::time::Duration::from_millis(150),
            "{times:?}"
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

    /// 一个构建：两个资源的快照、一个运行（一个修补过的产物、一个跳过的产物）与相符的统计。
    const ONE_BUILD: &str = r#"
        INSERT INTO assets (asset_id, kind, mime, byte_size, width, height, origin, imported_at)
          VALUES ('A', 'image', 'image/png', 1, 1, 1, 'imported', 't'),
                 ('B', 'image', 'image/png', 1, 1, 1, 'imported', 't');
        INSERT INTO blobs VALUES ('h', '{}'), ('p', 'patched text');
        INSERT INTO baselines (rid, asset_id, revision, review_state, content_hash)
          SELECT rid, asset_id, 1, 'verified', 'h' FROM assets;
        INSERT INTO profiles VALUES ('P', 'p', 1, 't', 't');
        INSERT INTO profile_versions VALUES ('P', 1, '{}', 'c', 't');
        INSERT INTO datasets (dataset_id, name, status, created_at, updated_at) VALUES ('D', 'd', 'active', 't', 't');
        INSERT INTO dataset_members SELECT 1, rid FROM assets;
        INSERT INTO dataset_targets (target_id, dataset_id, name, profile_id, bindings_json, exporter,
                                     export_params_json, created_at, updated_at)
          VALUES ('T', 'D', 't', 'P', '{}', 'builtin:folder', '{}', 't', 't');
        INSERT INTO snapshots (snapshot_id, dataset_id, member_count, created_at) VALUES (1, 'D', 2, 't');
        INSERT INTO snapshot_entries (snapshot_id, seq, asset_id, revision, content_hash, review_state)
          VALUES (1, 0, 'A', 1, 'h', 'verified'), (1, 1, 'B', 1, 'h', 'verified');
        INSERT INTO builds VALUES ('B1', 'D', 1, NULL, NULL, 1, 't');
        INSERT INTO compile_runs (rid, run_id, build_id, target_id, snapshot_id, profile_id, profile_version,
                                  bindings_json, compiler_version, force, status, stats_json, created_at)
          VALUES (1, 'R', 'B1', 'T', 1, 'P', 1, '{}', '1', 0, 'done',
                  '{"members":2,"processed":2,"ok":0,"patched":1,"skipped":{"review_state":0,"rating":1,"missing_tags":0,"missing_nl":0,"missing_items":0,"empty_output":0},"failed":0,"cache_hits":1,"patch_stale":0,"warnings":{"unannotated":0,"unreviewed":1,"empty_content":0}}',
                  't');
        INSERT INTO output_cache VALUES ('f1', 'ok', NULL, 'x', 2, '{}', 't'), ('f2', 'skipped', 'rating', NULL, 0, '{}', 't');
        INSERT INTO outputs (run, seq, input_fingerprint, status, skip_reason, warnings, patch, patch_hash, cache_hit)
          VALUES (1, 0, 'f1', 'patched', NULL, 2, 'applied', 'p', 1), (1, 1, 'f2', 'skipped', 'rating', 0, 'none', NULL, 0);
        INSERT INTO patches VALUES ('T', 'A', 'R', 1, 'f1', 'p', NULL, 0, 't');"#;

    /// 快照的 member_count / purged_count 与条目不一致时拒绝启动。
    #[test]
    fn rejects_snapshot_counts_that_do_not_match() {
        refuses_after(
            ONE_BUILD,
            "UPDATE snapshots SET member_count = 3",
            "member_count",
        );
        refuses_after(
            ONE_BUILD,
            "UPDATE snapshots SET purged_count = 1",
            "purged_count",
        );
        refuses_after(
            ONE_BUILD,
            "DELETE FROM snapshot_entries WHERE seq = 1",
            "member_count",
        );
    }

    /// 运行的统计与产物的分组计数不一致时拒绝启动（每个计数各破坏一次）。
    #[test]
    fn rejects_run_stats_that_do_not_match_outputs() {
        for (from, to) in [
            (r#""patched":1"#, r#""patched":0"#),
            (r#""ok":0"#, r#""ok":1"#),
            (r#""rating":1"#, r#""rating":0"#),
            (r#""cache_hits":1"#, r#""cache_hits":0"#),
            (r#""patch_stale":0"#, r#""patch_stale":1"#),
            (r#""unreviewed":1"#, r#""unreviewed":0"#),
            (r#""processed":2"#, r#""processed":3"#),
        ] {
            refuses_after(
                ONE_BUILD,
                &format!(
                    "UPDATE compile_runs SET stats_json = replace(stats_json, '{from}', '{to}')"
                ),
                "do not match its outputs",
            );
        }
        refuses_after(
            ONE_BUILD,
            "UPDATE outputs SET cache_hit = 0 WHERE seq = 0",
            "do not match its outputs",
        );
    }

    /// 修补过的产物的修补文本不存在时拒绝启动（丢弃修补本身不改动已经应用了它的产物）。
    #[test]
    fn rejects_patched_outputs_without_patch_text() {
        refuses_after(
            ONE_BUILD,
            "PRAGMA foreign_keys = OFF; DELETE FROM patches; DELETE FROM blobs WHERE hash = 'p'",
            "patch text is missing",
        );
        // 修补记录被丢弃：产物保持历史，仍然一致
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE);
        {
            let conn = open_writer(&path).unwrap();
            conn.execute_batch(ONE_BUILD).unwrap();
            conn.execute_batch("DELETE FROM patches").unwrap();
        }
        drop(open_writer(&path).unwrap());
    }

    /// patch = stale 的产物没有对应的修补时拒绝启动（丢弃修补时这些产物改为 none）。
    #[test]
    fn rejects_stale_outputs_without_patch() {
        let stale = format!(
            "{ONE_BUILD};
             UPDATE compile_runs SET stats_json = replace(replace(replace(stats_json,
               '\"ok\":0', '\"ok\":1'), '\"patched\":1', '\"patched\":0'), '\"patch_stale\":0', '\"patch_stale\":1');
             UPDATE outputs SET status = 'ok', patch = 'stale', patch_hash = NULL WHERE seq = 0;
             UPDATE patches SET stale = 1, base_fingerprint = 'old';"
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE);
        {
            let conn = open_writer(&path).unwrap();
            conn.execute_batch(&stale).unwrap();
        }
        drop(open_writer(&path).unwrap());
        refuses_after(&stale, "DELETE FROM patches", "the patch does not exist");
    }

    /// 清除资源：快照条目标为 purged、purged_count 随之增加，成员行由存储层删除；启动检查通过；同一个 asset_id 再插入
    /// 也不接到旧条目上；修订 0 的冻结文档仍被引用（CHECK 与外键）。
    #[test]
    fn purged_assets_mark_their_snapshot_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE);
        {
            let conn = open_writer(&path).unwrap();
            conn.execute_batch(ONE_BUILD).unwrap();
            conn.execute_batch(
                "DELETE FROM dataset_members WHERE rid = (SELECT rid FROM assets WHERE asset_id = 'B');
                 DELETE FROM baselines WHERE asset_id = 'B';
                 DELETE FROM assets WHERE asset_id = 'B';
                 INSERT INTO assets (asset_id, kind, mime, byte_size, width, height, origin, imported_at)
                   VALUES ('B', 'image', 'image/png', 1, 1, 1, 'imported', 't');
                 INSERT INTO baselines (rid, asset_id, revision, review_state, content_hash)
                   SELECT rid, asset_id, 0, 'empty', 'h' FROM assets WHERE asset_id = 'B';",
            )
            .unwrap();
            let (purged, count): (i64, i64) = conn
                .query_row(
                    "SELECT (SELECT purged FROM snapshot_entries WHERE asset_id = 'B'),
                            (SELECT purged_count FROM snapshots)",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!((purged, count), (1, 1));
            // 资源行被删除之前必须先删除成员行（外键）
            conn.execute_batch("SAVEPOINT s").unwrap();
            assert!(
                conn.execute_batch(
                    "DELETE FROM baselines WHERE asset_id = 'A'; DELETE FROM assets WHERE asset_id = 'A'"
                )
                .is_err()
            );
            conn.execute_batch("ROLLBACK TO s; RELEASE s").unwrap();
        }
        drop(open_writer(&path).unwrap());
    }

    /// schema 5 的约束：产物的状态与修补的组合、缓存的跳过原因、一个构建中每个目标一次运行、资源状态不再有 purged。
    #[test]
    fn schema_5_constraints() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_writer(&dir.path().join(DB_FILE)).unwrap();
        conn.execute_batch(ONE_BUILD).unwrap();
        let fails = |sql: &str| assert!(conn.execute_batch(sql).is_err(), "should fail: {sql}");
        fails("UPDATE outputs SET patch = 'none' WHERE seq = 0");
        fails("UPDATE outputs SET patch_hash = NULL WHERE seq = 0");
        fails("UPDATE outputs SET patch = 'stale' WHERE seq = 1");
        fails("UPDATE outputs SET skip_reason = NULL WHERE seq = 1");
        fails("INSERT INTO output_cache VALUES ('f3', 'skipped', NULL, NULL, 0, '{}', 't')");
        fails("INSERT INTO output_cache VALUES ('f3', 'ok', NULL, NULL, 0, '{}', 't')");
        fails(
            "INSERT INTO compile_runs (run_id, build_id, target_id, snapshot_id, profile_id, profile_version,
               bindings_json, compiler_version, force, status, stats_json, created_at)
             VALUES ('R2', 'B1', 'T', 1, 'P', 1, '{}', '1', 0, 'queued', '{}', 't')",
        );
        fails("INSERT INTO builds VALUES ('B2', 'D', 1, NULL, NULL, 1, 't')");
        fails("UPDATE assets SET status = 'purged' WHERE asset_id = 'A'");
        fails("UPDATE datasets SET status = 'deleted'");
        fails("INSERT INTO jobs (job_id, kind, params_json, resource_class, status, progress_json, created_at)
               VALUES ('x', 'measure', '{}', 'cpu', 'queued', '{}', 't')");
        for kind in ["compile", "export"] {
            conn.execute_batch(&format!(
                "INSERT INTO jobs (job_id, kind, params_json, resource_class, status, progress_json, created_at)
                 VALUES ('{kind}', '{kind}', '{{}}', 'cpu', 'queued', '{{}}', 't')"
            ))
            .unwrap();
        }
    }
}
