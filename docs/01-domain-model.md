# 01 · 领域模型

## 1. 实体关系

```text
Asset ──1:1── Baseline ──1:N── BaselineRevision ──N:1── Blob（规范化文档，内容寻址）
  │              ├── baseline_terms ──N:1── Term ──N:1── Entity ──1:N── entity_intrinsics
  │              ├── baseline_items ──1:N── item_terms（Grounding）
  │              └── nl / rating
  ├──1:N── Source        来源记录
  ├──1:N── Proposal      提议（非权威）
  ├──1:N── Measurement   度量（非权威、可重算）
  └──N:M── Derivation    父子边（见 04）

Collection ──N:M── Asset
Dataset ──N:1── Collection（成员来源）
Dataset ──1:N── Target ──N:1── Profile ──1:N── ProfileVersion
Dataset ──1:N── Build ──1:1── Snapshot ── (asset_id, revision)*
CompileRun = Build × Target ──1:N── Output
Target ──1:N── Patch（按 asset × target）
```

数据分三类，规则各不相同：

| 类别 | 例子 | 权威 | 谁能改 |
| --- | --- | --- | --- |
| 基准 | 词条、NL、区域条目、分级 | 是 | 人工（草稿阶段允许自动填充，见 02） |
| 证据 | 来源记录、提议 | 否 | 导入与标注流程，只追加 |
| 度量 | 美学分、感知哈希、嵌入、清晰度 | 否 | 计算流程，可整体重算 |

## 2. 规范化基准文档

每个基准修订都存成一份完整的规范化 JSON（`descrit.baseline.v1`），按内容哈希存在 `blobs` 表里。下面各节的关系表是**当前修订的投影**，用于查询。

```json
{
  "schema": "descrit.baseline.v1",
  "reference_size": {"width": 1024, "height": 768},
  "bbox_coord_space": "abs_centralized",
  "bbox_format": "yxyx",
  "tags": ["1girl", "silver_hair", "red_dress", "standing", "rain"],
  "nl": "A girl with long silver hair in a red dress stands in the rain on a city street at night.",
  "rating": "general",
  "items": [
    {
      "id": "it_01",
      "label": "object",
      "text": "A girl with long silver hair wearing a red dress.",
      "bbox": [-300, -180, 384, 160],
      "entity": "char:alice",
      "terms": ["1girl", "silver_hair", "red_dress"]
    },
    {
      "id": "it_02",
      "label": "watermark",
      "text": "Artist signature in the lower-right corner.",
      "bbox": [300, 380, 360, 500],
      "attrs": {"method": "text", "content": "@artist"}
    }
  ]
}
```

规范化规则：

- `tags` 存词条名（原样，已解析别名），顺序即人工排序；提交的内容中既不是词条也不是别名的名称，提交时自动建为 `unknown` 分类的词条；
- `nl` 只存英文，这是唯一一份最精确的权威描述，其它语言由编译器翻译产出（03 §5.1）。写入时做语言检测：自动来源的非英文结果直接判为无效，人工编辑时给出提示；
- `items[].terms` 必须是 `tags` 的子集，这是 Grounding 的约束；
- `items[].id` 跨修订保持稳定，用于 diff、派生继承和修补定位；
- bbox 必须是有限数、正面积、落在 `reference_size` 内；
- `style` / `border` 这类全局条目使用整图 bbox；
- 内容为空（无 tags、无 NL、无 items、无 rating）的文档归一为"空基准"，状态为 `empty`。

## 3. 核心表

以下为 SQLite 方言。编译、派生、审核、任务、插件相关的表分别在 03、04、02、05、06 中定义。

### 3.1 资源与来源

```sql
-- 资源：内容不可变；title、status 属于管理字段，可以修改
CREATE TABLE assets (
  asset_id     TEXT PRIMARY KEY,            -- sha256(原始字节) hex
  kind         TEXT NOT NULL CHECK (kind IN ('image')),   -- v2 预留 'video'
  mime         TEXT NOT NULL,
  byte_size    INTEGER NOT NULL,
  width        INTEGER NOT NULL,            -- EXIF 方向校正后
  height       INTEGER NOT NULL,
  origin       TEXT NOT NULL CHECK (origin IN ('imported','derived')),
  status       TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','trashed','purged')),
  title        TEXT NOT NULL DEFAULT '',
  imported_at  TEXT NOT NULL,
  trashed_at   TEXT
);

-- 来源记录：去重合并后，一个资源可以有多个来源
CREATE TABLE sources (
  source_id    TEXT PRIMARY KEY,
  asset_id     TEXT NOT NULL REFERENCES assets(asset_id),
  importer     TEXT NOT NULL,               -- 'builtin:local' / 'builtin:upload' / 'plugin:<id>@<ver>'
  original_name TEXT NOT NULL,              -- 导入时的文件名或相对路径
  original_path TEXT,                       -- 服务器本地导入时的绝对路径
  site         TEXT,
  url          TEXT,                        -- 已脱敏（去掉签名参数和用户信息）
  external_id  TEXT,
  author       TEXT,
  license      TEXT,
  raw_json     TEXT,                        -- 原始元数据：PNG parameters、ComfyUI workflow、站点 API 响应
  fetched_at   TEXT NOT NULL
);
```

### 3.2 词表与实体

```sql
CREATE TABLE terms (
  term_id       INTEGER PRIMARY KEY,
  name          TEXT NOT NULL UNIQUE,       -- 原样保存，见下方「词条文本」
  category      TEXT NOT NULL CHECK (category IN
                ('general','character','copyright','artist','meta','unknown')),
  entity_id     TEXT REFERENCES entities(entity_id),   -- character/copyright/artist 词条指向实体
  traits        TEXT NOT NULL DEFAULT '',   -- 逗号分隔：framing（构图类）、directional（方向性）、quality（画质类）、verbatim（渲染时不做字符转换）
  mirror_of     INTEGER REFERENCES terms(term_id),     -- 左右镜像对，供翻转派生互换
  deprecated_by INTEGER REFERENCES terms(term_id)
);
CREATE TABLE term_aliases (
  alias    TEXT PRIMARY KEY,
  term_id  INTEGER NOT NULL REFERENCES terms(term_id)
);
CREATE TABLE term_surfaces (                -- 目标语言表面形式（可选维护），供翻译检查用（03 §5.1）
  term_id   INTEGER NOT NULL REFERENCES terms(term_id),
  language  TEXT NOT NULL,                  -- 'zh' / 'ja' ……
  surface   TEXT NOT NULL,                  -- 如 silver_hair → '银发'
  PRIMARY KEY (term_id, language, surface)
);
CREATE TABLE term_implications (            -- very_long_hair → long_hair
  term_id     INTEGER NOT NULL REFERENCES terms(term_id),
  implied_id  INTEGER NOT NULL REFERENCES terms(term_id),
  PRIMARY KEY (term_id, implied_id)
);

CREATE TABLE entities (
  entity_id  TEXT PRIMARY KEY,              -- 'char:alice'、'copy:xxx'、'artist:yyy'、'obj:windmill'
  kind       TEXT NOT NULL CHECK (kind IN ('character','copyright','artist','object')),
  name       TEXT NOT NULL,
  note       TEXT
);
-- 实体固有属性：编译时"删除某实体固有特征"的依据，是需要长期维护的资产
CREATE TABLE entity_intrinsics (
  entity_id  TEXT NOT NULL REFERENCES entities(entity_id) ON DELETE CASCADE,
  term_id    INTEGER NOT NULL REFERENCES terms(term_id),
  PRIMARY KEY (entity_id, term_id)
);
```

词条文本：

- 词条名按输入**原样**保存：接受任意英文与特殊字符（空格、下划线、`@`、`^`、括号等），只去掉首尾空白；不做下划线与空格的互相转换，也不改大小写。`@tag_a` 和 `@tag a` 是两个不同的词条；
- 词条名不得包含逗号（booru 格式以逗号分隔）与控制字符。用户输入的名称含逗号时直接拒绝；提供方与模型标签表给出的标签先清理：删除逗号，控制字符视为空白，连续空白合并为一个空格，去掉首尾空白，清理后为空的丢弃；
- 新建词条时，如果与已有词条只差大小写、或只差空格/下划线，提示用户选择：作为已有词条的别名，还是确实新建；
- 自动标注和导入来源的标签除上一条的清理外，同样原样保存。例如 WD14 的标签表本身用下划线，就按下划线保存；
- 面向具体模型的字符转换（下划线转空格、括号转义）只在编译渲染时进行（03 §7）。带 `verbatim` 特征的词条（如 `^_^`、`@tag_a`）在渲染时不做任何转换。

词表约定：

- 质量词、分级 token（`masterpiece`、`score_9`、`rating_safe`……）**不进词表**，它们由 profile 的插入规则产生（I2、I3）；
- 能从度量推出的 meta 词条（`highres`、`absurdres`）同样不进基准；
- 自动标注给出的词表外标签记为 `unknown` 分类，进入审核时高亮显示；
- 模型自带的标签表（如 WD14 的 `selected_tags.csv`）在模型第一次用于标注任务时（处理任何资源之前）自动导入词表，按标签表的分类建词条；已有的同名 `unknown` 词条改为标签表的分类，其它已有名称不改动。导入之前，提供方给出的词表外标签照旧记为 `unknown`。

### 3.3 基准

```sql
CREATE TABLE baselines (
  asset_id        TEXT PRIMARY KEY REFERENCES assets(asset_id),
  revision        INTEGER NOT NULL,          -- 单调递增，清空也递增，不会复用
  review_state    TEXT NOT NULL CHECK (review_state IN
                  ('empty','draft','derived','sampled','verified')),
  protected       INTEGER NOT NULL DEFAULT 0 CHECK (protected IN (0,1)),  -- draft 被人工保存过
  review_batch_id TEXT REFERENCES review_batches(batch_id),              -- sampled 时指向批次
  nl              TEXT,                      -- 只存英文
  rating          TEXT CHECK (rating IN ('general','sensitive','questionable','explicit')),
  content_hash    TEXT NOT NULL REFERENCES blobs(hash),
  updated_at      TEXT NOT NULL
);

CREATE TABLE baseline_terms (
  asset_id  TEXT NOT NULL REFERENCES baselines(asset_id),
  term_id   INTEGER NOT NULL REFERENCES terms(term_id),
  position  INTEGER NOT NULL,
  PRIMARY KEY (asset_id, term_id)
);

CREATE TABLE baseline_items (
  item_id     TEXT NOT NULL,
  asset_id    TEXT NOT NULL REFERENCES baselines(asset_id),
  label       TEXT NOT NULL CHECK (label IN ('object','watermark','censor','border','style')),
  text        TEXT NOT NULL,
  bbox        TEXT NOT NULL,                -- JSON [y_min, x_min, y_max, x_max]
  entity_id   TEXT REFERENCES entities(entity_id),
  attrs_json  TEXT,                         -- watermark.method/content、border.value、style.styles 等
  PRIMARY KEY (asset_id, item_id)
);

CREATE TABLE item_terms (                   -- Grounding：词条落到区域
  asset_id  TEXT NOT NULL,
  item_id   TEXT NOT NULL,
  term_id   INTEGER NOT NULL REFERENCES terms(term_id),
  PRIMARY KEY (asset_id, item_id, term_id)
);

-- 修订历史：每个修订指向一份完整文档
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
  proposal_ids  TEXT,                       -- JSON：本次合入的提议
  created_at    TEXT NOT NULL,
  PRIMARY KEY (asset_id, revision)
);

CREATE TABLE blobs (                        -- 内容寻址：基准文档、编译产物
  hash  TEXT PRIMARY KEY,                   -- sha256(规范化 JSON 或文本)
  body  TEXT NOT NULL
);

CREATE VIRTUAL TABLE baseline_fts USING fts5(
  asset_id UNINDEXED, nl, items_text,
  tokenize = 'porter unicode61'             -- 基准文本只有英文，使用词干化分词
);
```

所有基准写入都只能经过一个服务入口：

```text
baseline.commit(asset_id, expected_revision, change, action, actor) -> new_revision
```

- `expected_revision` 不匹配时返回 409，前端保留草稿；
- 同一事务内完成：写 blob、写修订、更新投影表和 FTS、按需开 issue；
- 权限检查（谁能在什么状态下写）也在这里做，见 02。

### 3.4 提议与度量

```sql
CREATE TABLE proposals (
  proposal_id   TEXT PRIMARY KEY,
  asset_id      TEXT NOT NULL REFERENCES assets(asset_id),
  provider      TEXT NOT NULL,              -- 'builtin:wd14' / 'plugin:<id>' / 'source:<source_id>'；替代按 (asset_id, provider, kind)
  provider_version TEXT NOT NULL,           -- 'wd-vit-tagger-v3@<模型sha 前 12 位>' / '<ver>#<hash>'
  params_hash   TEXT NOT NULL,              -- 阈值、prompt 版本等
  kind          TEXT NOT NULL CHECK (kind IN ('tags','nl','items','rating')),
  payload_json  TEXT NOT NULL,              -- 提供方输出：tags 带置信度；items 带 bbox
  entries_json  TEXT NOT NULL,              -- 相对 base_revision 的条目（add / remove / set ……），各自带处理结果
  open_entries  INTEGER NOT NULL,           -- 尚未处理的条目数
  base_revision INTEGER,                    -- 生成时对应的基准修订
  status        TEXT NOT NULL DEFAULT 'pending' CHECK (status IN
                ('pending','applied','accepted','rejected','superseded')),
  created_at    TEXT NOT NULL
);

CREATE TABLE measurements (
  asset_id    TEXT NOT NULL REFERENCES assets(asset_id),
  metric      TEXT NOT NULL,                -- 'aesthetic' / 'phash' / 'sharpness' ……
  provider    TEXT NOT NULL,
  value_json  TEXT NOT NULL,
  created_at  TEXT NOT NULL,
  PRIMARY KEY (asset_id, metric, provider)
);
-- 嵌入向量：可选的 sqlite-vec 虚表，见 05
```

提议按**条目**处理（例如单个词条的加入或删除），每个条目的结果为 open / accepted / rejected / applied，规则见 02 §4。提议状态由条目推出：还有未处理的条目为 `pending`；全部处理完、至少接受一条为 `accepted`，否则为 `rejected`。`applied` 表示被自动填入了草稿；`superseded` 表示同一提供方、同一类型的新结果替代了它，或基准被回退、清空。

### 3.5 集合与快照

```sql
CREATE TABLE collections (
  collection_id  TEXT PRIMARY KEY,
  name           TEXT NOT NULL,
  kind           TEXT NOT NULL CHECK (kind IN ('manual','smart')),
  parent_id      TEXT REFERENCES collections(collection_id) ON DELETE CASCADE,  -- 嵌套；删除父集合时一并删除
  query_json     TEXT,                      -- smart：保存的筛选条件
  created_at     TEXT NOT NULL
);
CREATE TABLE collection_members (
  collection_id  TEXT NOT NULL REFERENCES collections(collection_id) ON DELETE CASCADE,
  asset_id       TEXT NOT NULL REFERENCES assets(asset_id),
  added_at       TEXT NOT NULL,
  PRIMARY KEY (collection_id, asset_id)
);

CREATE TABLE snapshots (
  snapshot_id    TEXT PRIMARY KEY,
  collection_id  TEXT REFERENCES collections(collection_id),
  query_json     TEXT,                      -- 冻结时的筛选条件，仅作记录
  created_at     TEXT NOT NULL
);
CREATE TABLE snapshot_entries (
  snapshot_id  TEXT NOT NULL REFERENCES snapshots(snapshot_id),
  asset_id     TEXT NOT NULL,
  revision     INTEGER NOT NULL,            -- 冻结的基准修订
  PRIMARY KEY (snapshot_id, asset_id)
);
```

## 4. 查询能力

资源库筛选需要支持以下条件的任意组合：

- 词条：包含 / 排除，按蕴含关系展开（搜 `long_hair` 也命中 `very_long_hair`）；
- 审核状态、是否 protected、所属抽检批次；
- 分级、来源站点、导入时间、是否派生；
- 区域条目：是否有某类条目，是否关联某个实体；
- NL 与条目文本全文检索（FTS5）；
- 度量区间，例如美学分大于 0.7；
- 是否有未处理的 issue、是否有待审提议；
- 所属集合。

筛选条件统一用 `query_json` 表示，既供智能集合保存，也供快照记录。

## 5. 删除

删除只有三步，不做多阶段协议：

1. **移入回收站**：`status = 'trashed'`，基准和证据全部保留，随时可以恢复；
2. **清空回收站**：删除 CAS 文件、缩略图和证据；
3. 被已有快照引用的资源，在清空时只删文件，元数据行保留并标记为 `purged`。引用它的编译运行会显示"资源文件已清除"，但产物仍然可读。
