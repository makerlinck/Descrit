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
Dataset ──N:M── Asset（dataset_members：数据集自己保存的成员，与集合无关）
Dataset ──1:N── Target ──N:1── Profile ──1:N── ProfileVersion
Dataset ──1:N── Build ──1:1── Snapshot ── (asset_id, revision, content_hash, review_state)*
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
  "tags": ["1girl", "long_hair", "silver_hair", "red_dress", "standing", "rain"],
  "nl": "A girl with long silver hair in a red dress stands in the rain on a city street at night.",
  "nl_links": [
    {"span": [12, 28], "terms": ["long_hair"], "item": null, "origin": "model"},
    {"span": [17, 28], "terms": ["silver_hair"], "item": null, "origin": "model"},
    {"span": [34, 43], "terms": ["red_dress"], "item": "it_01", "origin": "surface"}
  ],
  "rating": "general",
  "items": [
    {
      "id": "it_01",
      "label": "object",
      "text": "A girl with long silver hair wearing a red dress.",
      "content": null,
      "bbox": [-300, -180, 384, 160],
      "terms": ["1girl", "silver_hair", "red_dress"]
    },
    {
      "id": "it_02",
      "label": "watermark",
      "text": "Artist signature in the lower-right corner.",
      "content": "@artist",
      "bbox": [300, 380, 360, 500],
      "terms": []
    }
  ]
}
```

规范化规则：

- `tags` 存词条名（原样，已解析别名），顺序即人工排序；提交的内容中既不是词条也不是别名的名称，提交时自动建为 `unknown` 分类的词条；
- `nl` 只存英文，这是唯一一份最精确的权威描述，其它语言由编译器翻译产出（03 §5.1）。写入时做语言检测（§2.1）：自动来源的非英文结果直接判为无效，人工编辑时给出提示；
- `items[].terms` 必须是 `tags` 的子集，这是 Grounding 的约束；
- `items[].id` 跨修订保持稳定，用于 diff、派生继承和修补定位。人工新建的条目由客户端生成 id；区域提供方提出的条目由服务端按内容确定性地生成（§3.4），接受时沿用；
- `items[].label` 为 `object`（物体或人物）、`watermark`（水印或署名）、`censor`（遮挡）、`border`（边框）、`style`（风格）、`text`（画面中的其它文字，如招牌、对白、标题）；
- `items[].text` 是英文描述，可以为空；`items[].content` 是画面中文字的原文（任何语言，原样，≤500 字符），只用于 `watermark` 与 `text`，其它条目为 null。读出文字、判断它是不是署名、认定作者是三回事：原文是证据，放在 `content`；描述放在 `text`；
- 条目与实体的关联（如某个框是哪个角色）、按 label 的附加属性（如 border 的取值、style 的风格列表）以后再加，目前条目只有上面这些字段；
- bbox 必须是有限数、正面积、落在 `reference_size` 内；
- `style` / `border` 这类全局条目使用整图 bbox；
- `nl_links` 是 NL 中的片段与它所表达的词条、区域条目之间的链接（§2.2），必填，可以为空；
- 内容为空（无 tags、无 NL、无 items、无 rating）的文档归一为"空基准"，状态为 `empty`。

### 2.1 NL 语言检测

一个纯函数（`descrit-app` 的 `nl` 模块，不做 IO），`POST /api/nl/language`、`Baseline.nl_language` 与自动来源的校验共用同一实现。结果为 `english`、`not_english` 或 `undetermined`，依次判定：

1. 统计字母（`char::is_alphabetic`，汉字、假名等也算字母）。少于 4 个 → `undetermined`；
2. 非拉丁字母（U+0041–U+024F、U+1E00–U+1EFF 之外）占字母的比例 > 20% → `not_english`。这一步在长度检查之前，所以短的中文、日文也会被提示；
3. 字母少于 12 个 → `undetermined`；
4. 按非字母切词：撇号（`'`、`’`）算词的一部分，去掉词首尾的撇号，不区分大小写。词数少于 3 → `undetermined`；
5. 英语功能词占词数的比例 ≥ 15%，**并且其中至少有一个英语独有的功能词** → `english`：
   - 功能词是一份固定的 ASCII 词表：冠词与限定词（the、this、each……）、代词（he、she、they、his……）、介词（of、with、from、behind……）、连词（and、but、while……）、描述中常见的动词（are、has、wearing、holding、sitting……）；
   - a、an、in、on、is、to、her、for、by、over、under 在其它常见拉丁文字语言中也是高频词，计入比例，但只靠它们不判为英语；
   - 与其它语言高频词同形的词（die、am、was、so、do、no、as、me、i、or、per 等）不收；
6. 否则交给 `whatlang`，只在 18 种常见的拉丁文字语言中判断（英、法、西、意、葡、加泰罗尼亚、罗马尼亚、德、荷、波、捷、斯洛伐克、克罗地亚、匈、芬、土、越、印尼）。瑞典语、丹麦语、挪威语不在其中，因为英文 tag 列表（`1girl, solo, long_hair, …`）常被判为这几种语言：
   - 结果为英语 → `english`；
   - 为其它语言且 `is_reliable()` → `not_english`；
   - 第一名不可靠时，从候选中去掉它的近亲语言（罗曼语族六种；德语与荷兰语；波兰语、捷克语与斯洛伐克语）再判断一次，仍是它且可靠 → `not_english`。近亲之间分不开，不影响「不是英语」的结论；
   - 其余 → `undetermined`。

人工提交非英文 NL 不拒绝，只由界面提示。

### 2.2 NL 的片段链接

`nl_links` 的每一条是 `{span, terms, item, origin}`：

- `span` 为 `[start, end)`，NL 中的半开区间，以 **UTF-16 码元**计（与浏览器中字符串的下标一致，编辑器可以直接使用选区的下标）；
- `terms` 是这个片段所表达的词条，`item` 是它所指的区域条目（或 null）；
- `origin`：`model`（描述模型给出、经对齐找到原文位置）、`surface`（按词条的表面形式在 NL 中匹配补上）、`human`（人工添加）。

校验（规范化时进行，违反时提交返回 400，并指出出错的链接）：

- `nl` 为 null 时 `nl_links` 必须为空；
- 规范化去掉 NL 开头的空白时，所有区间按去掉的长度前移；之后必须满足 `0 ≤ start < end ≤ NL 的 UTF-16 长度`，且不切开代理对；
- 每条至少有一个词条或一个条目；`terms` 按与 `tags` 相同的规则解析、去重之后至多 16 个，并且是 `tags` 的子集；`item` 必须是 `items` 中的 id；
- 区间互不相同（同一区间的链接合并为一条）；任意两条要么不相交，要么一条包含另一条，不允许部分交叉；
- 至多 300 条；规范化之后按 `(start 升序, end 降序)` 排序。

级联：自动动作改写 `tags` 或 `items` 时，链接随之调整。

- 自动填充整体替换 `tags` 或 `items` 之后：链接中已不在 `tags` 中的词条删去，指向已不存在条目的 `item` 置为 null，两者都空的链接删去；
- 「统一资源库中的词条记录」改写词条名时，链接中的名称一并改写。

这是「`tags` 替换后，条目中不再属于 `tags` 的关联词条一并去掉」（02 §4.2）的推广。人工提交不做级联：编辑器在保存前自己去掉失效的部分（编辑 NL 时，区间随插入与删除平移，与改动处相交的链接丢弃）。

链接只表达「这段文字说的是这个词条或这个区域」，不改变编译的输入：tags 格式的产物与指纹都不受它影响。链接到实体（`entity`）以后随实体删除时的处理一起加入。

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
  status       TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','trashed')),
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

booru 标签是默认用法：命名沿用 booru 的写法（下划线、`verbatim`），模型的标签表（booru 标签）在安装模型时登记为参考词库，默认启用并预置 booru 分类映射，新用户不需要任何设置。Descrit 只是不把词表硬绑定在某一种标签体系上，需要时可以导入自定义词库。词表分两层：

- **资源库词表**（`terms`）：用户建立的词条，以及基准中用到的词条，属于用户；分类用 Descrit 自己的分类集；
- **参考词库**（`reference_vocabularies`、`reference_terms`）：标签集，例如模型的标签表（默认）、图站标签导出、自定义列表。它们是参考，不是资源库词表：用于补全建议、新词条的分类、unknown 的判定、等价映射的目标，以及（M3）数据集目标的输出命名基准。

```sql
CREATE TABLE terms (                        -- 资源库词表
  term_id       INTEGER PRIMARY KEY,
  name          TEXT NOT NULL UNIQUE,       -- 原样保存，见下方「词条文本」
  category      TEXT NOT NULL CHECK (category IN
                ('general','character','copyright','artist','meta','unknown')),
  entity_id     TEXT REFERENCES entities(entity_id),   -- 身份词条指向实体（kind 与分类对应，见下方「实体」）
  traits        TEXT NOT NULL DEFAULT '',   -- 逗号分隔：framing（构图类）、directional（方向性）、quality（画质类）、verbatim（渲染时不做字符转换）
  mirror_of     INTEGER REFERENCES terms(term_id),     -- 左右镜像对，供翻转派生互换（对称维护）
  deprecated    INTEGER NOT NULL DEFAULT 0,            -- 已弃用：不再推荐使用，已有基准不变
  replaced_by   INTEGER REFERENCES terms(term_id),     -- 弃用后的替代词条（可选）
  localizable        INTEGER NOT NULL DEFAULT 0,       -- 可定位（有效值），见下方「可定位」
  localizable_manual INTEGER NOT NULL DEFAULT 0        -- 可定位是否由人设置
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
  entity_id  TEXT PRIMARY KEY,              -- ULID；名称可以随时修改
  kind       TEXT NOT NULL CHECK (kind IN ('character','copyright','artist','object')),
  name       TEXT NOT NULL,                 -- 同一 kind 内唯一
  note       TEXT,
  UNIQUE (kind, name)
);
-- 实体固有属性：编译时"删除某实体固有特征"的依据，是需要长期维护的资产
CREATE TABLE entity_intrinsics (
  entity_id  TEXT NOT NULL REFERENCES entities(entity_id) ON DELETE CASCADE,
  term_id    INTEGER NOT NULL REFERENCES terms(term_id),
  PRIMARY KEY (entity_id, term_id)
);

-- 参考词库：外部标签集，可以导入多个、同时启用
CREATE TABLE reference_vocabularies (
  vocabulary_id  TEXT PRIMARY KEY,            -- ULID
  name           TEXT NOT NULL UNIQUE,
  origin_kind    TEXT NOT NULL CHECK (origin_kind IN ('model','file')),  -- 模型标签表（自动登记）或导入的文件
  model_id       TEXT,
  enabled        INTEGER NOT NULL DEFAULT 1,
  priority       INTEGER NOT NULL,            -- 用户排定的顺序：同名而分类不同时取优先的
  category_map   TEXT NOT NULL                -- JSON：来源分类 → Descrit 分类或 exclude
);
CREATE TABLE reference_terms (
  reference_term_id  INTEGER PRIMARY KEY,    -- 在参考词库中按名称稳定
  vocabulary_id      TEXT NOT NULL REFERENCES reference_vocabularies(vocabulary_id) ON DELETE CASCADE,
  name               TEXT NOT NULL,          -- 按提供方的规则清理后的名称
  source_category    TEXT NOT NULL,          -- 来源中的分类，原样保存（不依赖任何图站的编号）
  count              INTEGER,
  UNIQUE (vocabulary_id, name)
);

-- 等价：指同一个东西的词条（资源库词条或参考词条）组成一组
CREATE TABLE equivalence_groups (
  group_id  TEXT PRIMARY KEY                -- ULID
);
CREATE TABLE equivalence_members (
  group_id           TEXT NOT NULL REFERENCES equivalence_groups(group_id) ON DELETE CASCADE,
  term_id            INTEGER UNIQUE REFERENCES terms(term_id),
  reference_term_id  INTEGER UNIQUE REFERENCES reference_terms(reference_term_id) ON DELETE CASCADE,
  vocabulary_id      TEXT,                  -- 参考成员所属的参考词库；每个参考词库在一组中至多一个成员
  CHECK ((term_id IS NULL) <> (reference_term_id IS NULL))
);
```

词条文本：

- 词条名按输入**原样**保存：接受任意英文与特殊字符（空格、下划线、`@`、`^`、括号等），只去掉首尾空白；不做下划线与空格的互相转换，也不改大小写。`@tag_a` 和 `@tag a` 是两个不同的词条；
- 词条名不得包含逗号（booru 格式以逗号分隔）与控制字符。用户输入的名称含逗号时直接拒绝；提供方与参考词库给出的标签先清理：删除逗号，控制字符视为空白，连续空白合并为一个空格，去掉首尾空白，清理后为空的丢弃；
- 新建词条时，如果与已有词条只差大小写、或只差空格/下划线，提示用户选择：作为已有词条的别名，还是确实新建；
- 自动标注和导入来源的标签除上一条的清理外，同样原样保存。例如 WD14 的标签表本身用下划线，就按下划线保存；
- 面向具体模型的字符转换（下划线转空格、括号转义）只在编译渲染时进行（03 §7）。带 `verbatim` 特征的词条（如 `^_^`、`@tag_a`）在渲染时不做任何转换。

词表约定：

- 质量词、分级 token（`masterpiece`、`score_9`、`rating_safe`……）**不进词表**，它们由 profile 的插入规则产生（I2、I3）；
- 能从度量推出的 meta 词条（`highres`、`absurdres`）同样不进基准；
- 词条进入资源库词表只有两种方式：用户新建，或被基准用到（人工提交、接受提议、自动填充）。外部标签集从不批量并入资源库词表；
- 新词条的分类取自参考词库：接受提议或自动填充时取该提供方的参考词库，其它情况按用户排定的顺序取第一个已启用、含有同名词条的参考词库；参考词库的来源分类通过它的分类映射换成 Descrit 的分类（映射为 exclude 的不算）；
- 一个名称既不在资源库词表中、也不在任何已启用的参考词库（提供方输出时为它自己的参考词库）中，新建时分类为 `unknown`，审核时高亮显示；之后导入或启用的参考词库含有同名词条时，`unknown` 改为映射后的分类（只改 unknown，不改已有分类）；
- 模型自带的标签表（如 WD14 的 `selected_tags.csv`，即 booru 标签）在安装模型时自动登记为参考词库，默认启用、预置 booru 分类映射，**不并入资源库词表**（取代 M2a 的「首次标注时导入」）；导入的文件默认同样按 booru 分类预设映射，可以改；
- 基准中的名称始终是资源库词表中的词条名：词条不会被删除，也不提供改名。

等价：

- 一个词条指一个客观的东西或概念。指同一个东西的两个词条**等价**（一对一），跨词库同样成立：参考词库 A 的某个词条与参考词库 B 的某个词条一一对应，它们就是同一个；
- 等价组是对称、可传递的：记录 a ≡ b 会把两者所在的组合并。每个参考词库在一组中至多一个成员；资源库词条在一组中可以有多个（资源库里已有的重复写法）；
- 等价只来自显式记录：同名的资源库词条与参考词条不自动视为等价；
- 记录等价只是词表层面的操作：**不改写基准**，可以随时撤销；
- 与别名的区别：别名是同一个词条的另一种输入写法，不是词条；等价连接的是两个各自存在的词条；
- 与蕴含的关系：蕴含按等价类计算，X 蕴含 Y 视为 X 所在的类蕴含 Y 所在的类；
- 筛选与搜索像对待别名一样，把同组的资源库词条视为同一个；
- 编译（M3）时，数据集目标可以选一个参考词库作为输出命名基准：词条换成组中该参考词库的成员，没有时保持原样；
- 「统一资源库中的词条记录」是可选的整理工具：由用户发起、先预览，把基准中同组的其它资源库词条改写为选定的代表词条（只改拼写，审核状态不变，见 02 §3.1）。编译不依赖它。

弃用：

- 弃用表示「以后别用」，可以指定替代词条；不改动任何基准，自动补全不再列出；
- 提供方输出与编译（M3）时，有替代就换成替代，没有就保持原样（不丢弃）；人在审核时可以一键替换。

实体：

- 实体的 kind 决定它的身份词条的分类：character ↔ character、copyright ↔ copyright、artist ↔ artist、object ↔ general。一个词条至多是一个实体的身份词条；
- 固有属性可以是任意分类的词条，但不能是本实体的身份词条。

可定位：

- 词条指的是画面中能框出来的东西时为**可定位**。区域提供方的「可定位词条」查询、画面描述的参考词条（以及要求覆盖的显著词条）都按它筛选，查询时直接按这一列，不在 SQL 中重现规则；
- 默认规则（带版本号）：`character` 为是；`general` 在名称去掉末尾的 `_(限定词)` 之后，最后一个词在内置的英文**对象中心词表**中、且没有 framing、directional、quality 特征时为是；其它分类为否。对象中心词表约 300 个词，覆盖服装、配饰、物品、动物、载具、食物、武器、家具、植物、建筑等，不收身体部位与发色、瞳色这类属性词：`red_umbrella`、`school_uniform` 为是，`long_hair`、`smile`、`looking_at_viewer` 为否；
- 新建词条、或分类与特征改变时，对非人工设置的词条重算；规则的版本变化后（记在设置的 `localizable_rules_version` 中），启动时重算全部非人工设置的词条；
- 人可以逐个设为是或否（`localizable_manual = 1`，之后不随默认规则变化），也可以回到默认。

### 3.3 基准

```sql
CREATE TABLE baselines (
  asset_id        TEXT PRIMARY KEY REFERENCES assets(asset_id),
  revision        INTEGER NOT NULL,          -- 单调递增，清空也递增，不会复用
  review_state    TEXT NOT NULL CHECK (review_state IN
                  ('empty','draft','derived','sampled','verified')),
  protected       INTEGER NOT NULL DEFAULT 0 CHECK (protected IN (0,1)),  -- draft 被人工保存过
  review_batch_id TEXT REFERENCES review_batches(batch_id),              -- sampled 时指向使它升级的批次
  open_batch_id   TEXT REFERENCES review_batches(batch_id),              -- 所在的 open 批次（同一时间至多一个）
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
  asset_id    TEXT NOT NULL REFERENCES baselines(asset_id),
  item_id     TEXT NOT NULL,
  position    INTEGER NOT NULL,             -- 在文档中的顺序
  label       TEXT NOT NULL CHECK (label IN ('object','watermark','censor','border','style','text')),
  text        TEXT NOT NULL,                -- 英文描述
  content     TEXT,                         -- 文字的原文，只用于 watermark 与 text
  bbox        TEXT NOT NULL,                -- JSON [y_min, x_min, y_max, x_max]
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
                ('auto_fill','edit','verify','save_draft','batch_pass','batch_revoke',
                 'term_unify','derive','rederive','revert','clear')),
  actor         TEXT NOT NULL,              -- 'human'、提供方 id 或 'batch:<batch_id>'
  proposal_ids  TEXT,                       -- JSON：本次合入的提议
  created_at    TEXT NOT NULL,
  PRIMARY KEY (asset_id, revision)
);

CREATE TABLE blobs (                        -- 内容寻址：基准文档、编译产物与修补的文本
  hash  TEXT PRIMARY KEY,                   -- sha256(规范化 JSON 或文本)
  body  TEXT NOT NULL
);
-- 回收：不再被 baselines、baseline_revisions、snapshot_entries、output_cache、outputs、patches 引用的 blob 删除

CREATE VIRTUAL TABLE baseline_fts USING fts5(
  asset_id UNINDEXED, nl, items_text,
  tokenize = 'porter unicode61'             -- 基准文本只有英文，使用词干化分词
);
```

`nl_links` 不建投影表，只存在基准文档里（读取基准本来就读文档）。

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
  provider      TEXT NOT NULL,              -- 'builtin:wd14' / 'llm:<提供方>/<模型 key>' / 'region:<提供方>' / 'plugin:<id>' / 'source:<source_id>'；替代按 (asset_id, provider, kind)
  provider_version TEXT NOT NULL,           -- 'wd-vit-tagger-v3@<模型sha 前 12 位>' / '<模型>@<revision 或 ->' / '<ver>#<hash>'
  params_hash   TEXT NOT NULL,              -- 阈值、提示词（固定部分的版本与正文的哈希）、查询配置等
  kind          TEXT NOT NULL CHECK (kind IN ('tags','nl','items','rating')),
  payload_json  TEXT NOT NULL,              -- 提供方输出与运行元数据：tags 带置信度；nl 与 items 带信号、发送的图像尺寸、用量与耗时；nl 另带所用的提示词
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

各类提议的条目：

| 类型 | 提供方 | 条目 | 「满足」（人工保存时记为接受） |
| --- | --- | --- | --- |
| `tags` | WD14 | `add:<tag>`，带置信度 | tag 在基准 tags 中 |
| `tags` | LLM | `remove:<tag>`：与画面矛盾的参考词条，置信度为 null，带理由 | tag 不在基准 tags 中 |
| `rating` | WD14 | 一个 `set`，带置信度 | 基准 rating 等于该值 |
| `nl` | LLM | 一个 `set:<NL 的 SHA-256 前 16 位十六进制>`，内容为 NL 与它的链接 | 基准 NL 等于条目的 NL；或保存时显式接受（接受之后又编辑过） |
| `items` | 区域提供方 | 每个区域一个 `add:<item_id>`，内容为完整的条目，另带查询与分数（模型给出的分数，不要求校准、只用于显示；不给分数时为 null） | 基准 items 中有这个 id（接受后调整过 bbox 也算） |

- 区域条目的 id 是确定性的：`"it_" + base36(sha256(provider_version | label | 查询文字 | 按 1/200 量化的 bbox))` 的前 12 位，与基准中内容不同的条目同名时追加序号重新生成。同一模型与参数再次运行时，被拒绝过的框得到同一个 id，所以不再提出；
- NL 与区域条目的提议中，链接与条目的词条可以不在当前基准中（例如同一次运行中仍在待审的词条）；接受时按草稿中的 tags 与 items 过滤；
- `nl` 与 `items` 提议的 payload 还带信号：丢弃的链接数、门槛的逐项结果、没有定位到的词条、丢弃的框等，只用于显示与是否自动填入的判断（02 §4.2）；
- `nl` 提议的 payload 另记所用的提示词：预设、版本与正文的 SHA-256（05 §6.4）。预设之后被修改或删除，这条记录不变；每次调用的完整请求与回复只保留最近一次，在调用记录中（05 §6.5），不在提议里。

### 3.5 集合、数据集成员与快照

集合是管理资源的工具。数据集（03 §1.1）自己保存成员：新建时从一个集合、当前筛选或当前选择取得资源 ID（复制一次），之后直接加入或移除，来源集合之后被修改或删除都不影响数据集。快照属于数据集的构建，冻结当时成员中 active 资源的基准修订。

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

CREATE TABLE dataset_members (
  dataset_id  TEXT NOT NULL REFERENCES datasets(dataset_id),
  asset_id    TEXT NOT NULL REFERENCES assets(asset_id),  -- 资源被清除时删除成员行（与集合成员相同）
  added_at    TEXT NOT NULL,
  PRIMARY KEY (dataset_id, asset_id)
);

CREATE TABLE snapshots (
  snapshot_id    TEXT PRIMARY KEY,
  dataset_id     TEXT NOT NULL REFERENCES datasets(dataset_id),
  member_count   INTEGER NOT NULL,
  created_at     TEXT NOT NULL
);
CREATE TABLE snapshot_entries (
  snapshot_id   TEXT NOT NULL REFERENCES snapshots(snapshot_id),
  asset_id      TEXT NOT NULL,              -- 资源被清除后条目保留，所以不加外键
  revision      INTEGER NOT NULL,           -- 冻结的基准修订
  content_hash  TEXT NOT NULL REFERENCES blobs(hash),  -- 该修订的文档
  review_state  TEXT NOT NULL,              -- 冻结时的审核状态
  purged        INTEGER NOT NULL DEFAULT 0 CHECK (purged IN (0,1)),  -- 资源已被清除（条目脱离资源）
  PRIMARY KEY (snapshot_id, asset_id)
);
```

## 4. 查询能力

资源库筛选需要支持以下条件的任意组合：

- 词条：包含 / 排除，按蕴含关系展开（搜 `long_hair` 也命中 `very_long_hair`）；
- 审核状态、是否 protected、所属抽检批次；
- 分级、来源站点、导入时间、是否派生；
- 区域条目：是否有某类条目（按关联的实体筛选随条目与实体的关联一起加入）；
- NL 与条目文本全文检索（FTS5）；
- 度量区间，例如美学分大于 0.7；
- 是否有未处理的 issue、是否有待审提议；
- 所属集合、所属数据集（M3）；
- 有无词条、NL、区域条目、分级（M3，数据集准入漏斗的跳转用）。

筛选条件统一用 `query_json` 表示，供智能集合保存；从当前筛选新建数据集时，用同一种条件取得成员。

## 5. 删除

删除只有三步，不做多阶段协议：

1. **移入回收站**：`status = 'trashed'`，基准和证据全部保留，随时可以恢复；
2. **清空回收站**：删除 CAS 文件、缩略图和证据；
3. 被已有快照引用的资源，清空时资源行照常删除（也从数据集成员中移除）；它的快照条目标为已清除（`purged`），冻结修订的文档、编译产物与修补保留。引用它的编译运行会显示"资源文件已清除"，产物仍然可读，导出时跳过。同一个文件之后再导入得到的资源不接到旧的快照条目上（与抽检批次的成员相同）。
