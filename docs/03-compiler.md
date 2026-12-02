# 03 · 编译器

编译把基准变成某种目标格式的 caption。它在内容上**只删不增**（I3），并且**可复现**（I4）。

## 1. 管线

```text
Build（Snapshot：asset, revision）  ×  Target（ProfileVersion + 参数绑定）
  │
  ① 准入        审核状态、分级、必需字段、规则插件 admit()                 确定性
  ② 删除集 D    词条规则、实体固有属性、条目标签、规则插件 select()          确定性
  ③ 结构删除    tags' = tags − D.terms；items' = items − D.items              确定性
  ④ NL 删除     nl' = LLM(nl, D 的表面形式)；仅当输出含 NL 且 D 涉及 NL     按指纹缓存
  ⑤ 检查        子集、删除已生效、未过度删除、长度比（都针对英文结果）          确定性
  ⑥ 翻译（可选） nl'' = LLM(nl', 目标语言)；仅当 profile 要求非英文输出时执行    按指纹缓存
  ⑦ 插入        profile 常量 + 元信息映射（分级、度量分档……）                 确定性
  ⑧ 渲染        排序、分隔符、下划线、模板、JSON 形状                          确定性
  ⑨ 修补        有修补且指纹一致时用修补；指纹不一致时开 patch_stale issue
  ⑩ 持久化      写 Output 与运行清单
```

除了第 ④、⑥ 步，所有步骤都是纯函数。这两步的结果按输入指纹缓存，因此重放同一次运行会得到相同的产物。

**分阶段实现**：M3 实现确定性的部分，即 ①②③⑦⑧⑨⑩，第 ⑤ 步中只有 C1 断言，输出格式只有 `tags`；第 ④ 步、C2–C6、第 ⑥ 步与 `nl` / `mixed` / `json` 格式随 M5 加入；规则插件的 `admit()` / `select()` 随 M8 加入；按度量的插入随 M9 加入。下文按完整设计描述，各处标出实现的里程碑。

## 1.1 消费对象：数据集

编译的消费对象是**数据集**（Dataset）。**数据集没有逐资源的标注覆写**：要改内容，只能去审核工作台改基准，或者修补编译产物。

```text
Dataset ──N:M── Asset               成员：数据集自己保存的资源列表
   ├──1:N── Target                  产出目标：profile + 参数绑定 + 导出器
   └──1:N── Build                   一次冻结：快照 + 每个目标至多一次编译运行
                 └── Build × Target = CompileRun ──1:N── Output
Target ──1:N── Patch                修补属于某个目标
```

- **成员**是数据集自己保存的资源 ID 列表。新建时从一个集合、当前筛选或当前选择取得（复制一次），之后直接加入或移除；来源集合之后被修改或删除都不影响数据集。集合只是管理资源的工具；
- 回收站中的成员留在列表中，但不进入新的构建，恢复后回来；资源被清除时从列表中移除；
- 一个数据集可以有多个目标，例如同一批图同时产出 booru tags 和英文 NL。"一次标注，多次复用"在这里直接可见；
- 构建按 #1、#2 递增、不复用，可以加标签。构建时冻结成员中 active 资源的基准修订；
- 一个构建中每个目标至多一次运行：后加的目标可以补编译到已有构建上（快照不变），同一个目标要重新编译就新建构建。这样每个构建的产物都对应唯一一次运行；
- 两次构建之间可以对比：成员增减、基准修订变化、产物变化、过期的修补。

```sql
CREATE TABLE datasets (
  dataset_id      TEXT PRIMARY KEY,
  name            TEXT NOT NULL UNIQUE,
  description     TEXT,
  status          TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','archived')),
  next_build_seq  INTEGER NOT NULL DEFAULT 1,
  created_at      TEXT NOT NULL,
  updated_at      TEXT NOT NULL
);
-- 成员表 dataset_members 与快照表见 01 §3.5

CREATE TABLE dataset_targets (
  target_id           TEXT PRIMARY KEY,
  dataset_id          TEXT NOT NULL REFERENCES datasets(dataset_id),
  name                TEXT NOT NULL,          -- 如 "booru"、"NL · zh"；数据集内唯一
  profile_id          TEXT NOT NULL REFERENCES profiles(profile_id),
  profile_version     INTEGER,                -- NULL 表示跟随最新版本
  bindings_json       TEXT NOT NULL DEFAULT '{}',   -- profile 参数取值，见 §2
  exporter            TEXT,                   -- 'builtin:folder' / 'builtin:jsonl'；'plugin:<id>@<ver>'（M8）
  export_params_json  TEXT,
  created_at          TEXT NOT NULL
);

CREATE TABLE builds (
  build_id     TEXT PRIMARY KEY,
  dataset_id   TEXT NOT NULL REFERENCES datasets(dataset_id),
  seq          INTEGER NOT NULL,              -- 数据集内递增
  label        TEXT,
  snapshot_id  TEXT NOT NULL REFERENCES snapshots(snapshot_id),
  note         TEXT,
  created_at   TEXT NOT NULL,
  UNIQUE (dataset_id, seq)
);
```

## 2. Profile 结构

权威侧、删除规则、插入规则、输出格式**全部由用户配置**。系统提供预设，但预设只是一份可修改的配置，不与任何模型体系绑定。

```jsonc
{
  "schema": "descrit.profile.v1",
  // profile 的名称不在版本化的配置里：改名不产生新版本

  "params": {                              // 由数据集的目标绑定取值，见下文
    "trigger": {"type": "string", "required": false},   // 可选：未绑定或为空串时不插入
    "entity":  {"type": "entity", "required": true}
  },

  "admission": {
    "review_states": ["sampled", "verified"], // 准入的审核状态集合；可以包含 empty / draft / derived，产物带警告
    "ratings": ["general", "sensitive"],      // null 表示不限制
    "require": ["tags"]                       // 缺少的话跳过：tags | nl | items
  },

  "authority": "tags",                      // （M5）tags | nl：混合输出出现冲突时以哪一侧为准

  "delete": [                               // 每条规则可带 enabled（默认 true）与 label
    {"type": "category", "categories": ["artist"]},
    {"type": "entity_intrinsics", "entities": ["${entity}"], "include_identity": true},
    {"type": "terms", "terms": ["signature"], "expand_implied": true},
    {"type": "item_labels", "labels": ["censor", "watermark"], "with_grounded_terms": true},
    {"type": "plugin", "plugin": "my-rules", "rule": "drop_background"}   // （M8）
  ],

  "insert": [
    {"type": "constant", "tokens": ["${trigger}"], "position": "head"},
    {"type": "map", "field": "rating",
     "map": {"general": "rating_safe", "sensitive": "rating_questionable"}, "position": "tail"},
    {"type": "bucket", "field": "measurement:aesthetic",                 // （M9）
     "buckets": [[0.8, "masterpiece"], [0.6, "best_quality"]], "position": "head"}
  ],

  "render": {
    "format": "tags",                       // tags；nl | mixed | json（M5）
    "target_vocabulary": null,              // 输出命名基准：某个参考词库的 ID；null 表示用资源库词表的名称（见 §7）
    "tag_order": "baseline",                // baseline | category | shuffle
    "shuffle_seed": null,                   // 为 null 时取 target_id（各次构建相同）
    "underscore": "space",                  // keep | space：下划线转空格；verbatim 词条不转换
    "escape_parens": false,                 // true：把 ( ) 转义为 \( \)，避免被当成权重语法
    "separator": ", ",
    "template": null,                       // （M5）mixed 使用，如 "{head}, {tags}\n{nl}"
    "json_shape": null                      // （M5）json 使用，如 "moss.v1"
  },

  "nl_deletion": {                          // （M5）输出含 NL 时必填
    "provider": "llm:local-small",
    "prompt_version": "nl-delete.v1",
    "temperature": 0
  },

  "translation": null,                      // （M5）需要非英文 NL 输出时填写，例如：
                                            // {"target": "zh", "provider": "llm:local-small",
                                            //  "prompt_version": "nl-translate.v1", "temperature": 0}

  "checks": {                               // （M5）
    "min_length_ratio": 0.3,
    "conflict_check": false
  },
  "on_check_failure": "exclude"             // （M5）exclude | keep_with_issue
}
```

**参数**：profile 可以声明参数（`params`，类型为 `string` 或 `entity`），在规则里用 `${name}` 引用，取值由数据集目标的 `bindings_json` 提供。这样同一个 profile 就是可复用的模板，例如"角色 LoRA · booru"可以给不同角色的数据集使用，每个数据集只绑定自己的触发词和实体。

- `${name}` 只能作为数组中的一整个元素出现，类型必须与位置相符：`constant.tokens` 中为 `string` 参数，`entity_intrinsics.entities` 中为 `entity` 参数；
- 缺少必填参数的目标不能构建；必填的 `string` 参数不能为空串；
- 可选的 `string` 参数未绑定或为空串时，它所在的 token 不输出（例如没有触发词）。

**准入**：

- `review_states` 是准入的审核状态集合（draft 与 derived 没有先后，所以不用"最低状态"）。默认为 `sampled` 与 `verified`；可以包含 `empty`、`draft`、`derived`，用于特殊情况下编译未标注或未审核的图：这些资源照常编译，产物带警告（`empty` 为"未标注"，`draft` / `derived` 为"未审核"）并单独计数；
- `require` 含 `tags` 时，产物必须有内容词条：基准没有词条的跳过，删除之后没有内容词条的也跳过（`empty_output`，插入的 token 不算内容）；不含 `tags` 时照常输出（可能只有插入的 token，也可能为空），产物带"无内容"警告。

每次保存 profile 的配置都生成一个新的不可变版本（配置与当前版本相同时不产生）。系统提供预设（「booru tags · 通用」「角色 LoRA · booru」），从预设新建得到普通的 profile，之后可以任意修改：

```sql
CREATE TABLE profiles (
  profile_id       TEXT PRIMARY KEY,
  name             TEXT NOT NULL UNIQUE,    -- 改名不产生版本
  current_version  INTEGER NOT NULL,
  created_at       TEXT NOT NULL,
  updated_at       TEXT NOT NULL
);
CREATE TABLE profile_versions (
  profile_id   TEXT NOT NULL REFERENCES profiles(profile_id),
  version      INTEGER NOT NULL,
  config_json  TEXT NOT NULL,
  config_hash  TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  PRIMARY KEY (profile_id, version)
);
```

## 3. 删除规则

| 类型 | 语义 | 选项 |
| --- | --- | --- |
| `category` | 删除指定分类的全部词条 | — |
| `entity_intrinsics` | 删除指定实体的固有属性词条；`entities: "present"` 表示画面中出现的所有实体：身份词条（按等价类）出现在基准 tags 中的实体 | `include_identity`：连实体本身的身份词条一起删 |
| `terms` | 删除列出的词条：名称先按名称与别名解析为资源库词条，命中与之同一等价类的全部词条；无法解析的名称不命中 | `expand_implied`（默认 true）：同时删除蕴含它的更具体词条（按等价类计算），例如删 `long_hair` 时连带删 `very_long_hair` |
| `item_labels` | 删除指定类型（`object`、`watermark`、`censor`、`border`、`style`、`text`）的区域条目 | `with_grounded_terms`：同时删除只关联在被删条目上的词条：关联到的条目全部在删除集的条目中（所有 `item_labels` 规则的并集），且至少一个由本规则删除；没有关联到任何条目的词条不删 |
| `plugin`（M8） | 调用规则插件的 `select()`，返回要删除的词条和条目 id | 插件必须是纯函数，见 06 |

删除集 D 由启用的各条规则的结果取并集。插件不能返回文本，因此"只删不增"在结构上就得到保证。区域条目上的 `entity` 目前不存储，`present` 只按 tags 判定；以后条目带上实体时可以改为按条目判定。

## 4. NL 删除（M5）

只有当输出包含 NL、并且 D 中有内容可能出现在 NL 里时，才调用 LLM。

**输入契约**（`nl-delete.v1`）：

```json
{
  "nl": "A girl with long silver hair in a red dress stands in the rain ...",
  "remove": [
    {"kind": "term", "name": "silver_hair", "surface": ["silver hair"]},
    {"kind": "term", "name": "long_hair",   "surface": ["long hair"]},
    {"kind": "entity", "name": "Alice"}
  ],
  "keep": ["red dress", "rain"]
}
```

**输出**：只返回 `{"nl": "..."}`。要求删去 `remove` 中的内容，保留 `keep` 中的内容，句子保持通顺，不允许加入任何新信息。

- `surface` 由词条名本身、它的下划线/空格互换形式和英文别名组成；只用于在 NL 中匹配，不改变词条；
- `keep` 是没被删除、并且确实出现在原 NL 中的词条表面形式，用来防止删多；
- 模型可以很小，也不需要视觉能力。temperature 固定为 0，结果按指纹缓存。

## 5. 检查（C1 在 M3，C2–C6 在 M5）

| 编号 | 检查 | 方法 | 防的是什么 |
| --- | --- | --- | --- |
| C1 | 结构子集 | `tags' ⊆ tags`、`items' ⊆ items`（构造上已保证，这里再断言一次） | 实现错误 |
| C2 | NL 不新增 | 输出的实词词元 ⊆ 输入的实词词元 ∪ 功能词表（英文词形还原） | 模型编造 |
| C3 | 删除已生效 | D 中各项的表面形式不再出现在输出里 | 删漏 |
| C4 | 未过度删除 | `keep` 中的表面形式仍然出现在输出里 | 删多 |
| C5 | 长度比 | 输出长度 / 输入长度 ≥ `min_length_ratio`，不满足只发警告 | 异常截断 |
| C6 | 冲突（可选） | LLM 判断 tags 与 NL 是否矛盾 | 混合输出自相矛盾 |

M3 的确定性编译只有 C1：它在构造上已经成立，断言失败说明是实现错误，该资源记为失败的任务项，不开问题。

C2–C4 都基于字符串匹配，只能拦住明显的问题。原文如果用了同义改写（比如用 "silvery locks" 指银发），这些检查就会漏掉。所以预览 diff 和修补是必需的配套，而不是可选功能。

检查失败时按 `on_check_failure` 处理：`exclude` 不输出该资源；`keep_with_issue` 照常输出，同时开 `compile_check_failed` issue（M5）。

### 5.1 翻译（M5）

基准 NL 只存英文。需要其它语言时，由编译器在删除和检查之后翻译。翻译是编译中唯一不属于"删除"的 LLM 步骤：它只改变表达语言，不改变内容。为了让检查仍然有效：

- C1–C5 全部针对**英文中间结果**，通过之后才进入翻译；
- 译文只做两项检查：
  - **T1 长度比**：译文与英文中间结果的长度比落在该语言对的合理区间内；
  - **T2 词条对照**：对于在 `term_surfaces` 中维护了目标语言表面形式的词条，`keep` 中的应当出现，D 中的不应出现；
- 翻译比删除更难验证，因此预览和产物详情要并排显示英文中间结果和译文；
- 修补针对最终译文；英文中间结果记录在 `trace_json` 中。

## 6. 权威侧与混合输出（M5）

`render.format = "mixed"` 时，tags 和 NL 会出现在同一条 caption 里。如果开启了 C6 冲突检查：

- `authority = "tags"`：把 NL 中与 tags 冲突的片段加入删除集，再走一次 NL 删除；
- `authority = "nl"`：删除与 NL 冲突的词条；
- 冲突的处理方式同样只有删除，不做替换。

未开启 C6 时，`authority` 只用来标注产物以哪一侧为准，供审阅参考。

## 7. 插入与渲染

插入规则只有三种来源。插入的 token 在产物追踪中单独记录，不参与子集检查，并且按 profile 中的写法原样输出，不做下划线转换或括号转义：

- `constant`：profile 中写死的 token，或参数的取值，例如触发词；可选参数未绑定或为空串时不输出；
- `map`：由基准字段（如分级）按映射表转成 token；没有分级时不插入；
- `bucket`（M9）：由度量值按区间分档转成 token。度量不是权威数据，引用它的值会进入指纹。

渲染：

- `tag_order`：`baseline` 按人工排序；`category` 按 character → copyright → artist → general → meta → unknown，同类保持基准顺序；`shuffle` 按 `sha256(seed ‖ "\n" ‖ asset_id ‖ "\n" ‖ 输出名)` 的十六进制升序排列（是确定的排序，不用伪随机数生成器，任何实现都能复现）。插入的 token 不参与排序：开头的在最前，结尾的在最后；`shuffle_seed` 为 null 时取目标的 `target_id`，同一目标各次构建的顺序相同，缓存与修补不会因为重新构建而失效。训练器通常自己会打乱词序，预设都不使用 `shuffle`；
- **命名基准**（`target_vocabulary`，可选；M3 实现）：渲染前，已弃用的词条先换成替代词条（沿替代链，没有替代时保持原样），再换成它所在等价组中该参考词库的成员（docs/01「等价」），没有时保持原样，不丢弃。转换在删除集之后、字符转换之前进行。转换结果作为该资源的词条事实进入指纹（§8），不使用参考词库的版本：导入的参考词库没有版本号，记录或移除等价也不改变任何参考词库；
- **字符转换**：`underscore`、`escape_parens` 只作用于渲染输出，基准里的词条保持原样；带 `verbatim` 特征的词条与插入的 token 不做任何转换。转换后如果两项变成相同文本（如 `a_b` 与 `a b`），渲染时只保留第一个，并记录在追踪中；插入的 token 也参与去重（开头的插入排在最前，所以与内容词条相同时保留插入的那个）；
- `json`（M5）：由 `json_shape` 指定结构。例如 `moss.v1` 输出 `caption.short/medium/long` + `watermark[]` + `borders[]`，其中 short/medium 由 LLM 从 long 压缩得到，压缩结果只做 C2 检查，不做 C4。

### 7.1 导出

导出把一次运行中 `ok` 与已修补的产物连同原图写出（M3：`builtin:folder`、`builtin:jsonl`；插件导出器 M8）：

- 文件名用资源 ID（唯一、跨构建稳定）；图片原样**复制**，不用硬链接，编辑导出的文件不能改动 CAS（I5）；
- caption 文件的形式**随产物格式**：文本格式（`tags`，以后的 `nl`、`mixed`）写文本文件，扩展名默认 `.txt`（可选 `.caption`）；结构化格式（M5 的 `json`，如 `moss.v1` 的带 bbox 的 caption）写 `<asset_id>.json`；
- `builtin:folder`：`<目录>/[<子目录>/]<asset_id>.<图片扩展名>` 与同名 caption 文件；子目录名由用户填写（例如 kohya 的 `10_name`），核心不解释它；
- `builtin:jsonl`：图片加 `metadata.jsonl`，每行 `{"file_name", "text"}`（Hugging Face imagefolder 的形状）；结构化格式的产物以对象写入该行（M5）；
- 写到服务器上的导出根目录之内（目标目录必须不存在或为空），或以 zip 流式下载（不在服务器上落盘，不记入导出记录）；资源已被清除的产物跳过。

## 8. 指纹、缓存与运行

```text
input_fingerprint = sha256(canonical_json({
  compiler:  COMPILER_VERSION,                  管线语义改变时递增
  profile:   profile 配置的语义投影的哈希（不含规则名、参数说明、未启用的规则，非 shuffle 时不含 shuffle_seed）,
  bindings:  规范化的参数绑定,
  run_facts: 规则中的词条名与绑定实体按当前词表解析的结果,
  review:    审核状态在准入中的作用（excluded / unannotated / unreviewed / reviewed）,
  asset:     tag_order = shuffle 时为 asset_id，否则为 null,
  content:   冻结修订的 content_hash,
  facts:     文档中每个名称 → 它的词条事实,
  seed:      resolved_seed,
  （M5）nl_deletion 提供方指纹（模型 id + 文件或 digest 哈希 + prompt_version + 参数）、translation 提供方指纹与目标语言,
  （M8）被引用规则插件的哈希,（M9）被引用度量的值哈希
}))
```

**词条事实**：基准文档中只有名称。编译任务每次开始执行（首次与续跑）时读取一次词表，得到每个词条的分类、`verbatim` 特征、等价类、按等价类计算的蕴含闭包、作为哪个实体的身份词条、是哪些实体的固有属性、弃用的替代、命名基准下的输出名。每个资源的指纹只包含它用到的那部分事实（并且只含配置的规则与渲染会读到的字段）：编译实际读到的词表信息变了，指纹就变；词表中与本资源无关的变化不影响缓存。被准入跳过的资源只读到准入所需的部分，它的指纹只含配置的准入部分、审核状态的作用、content_hash 与 compiler_version。审核状态不在基准文档中，但决定准入与警告，按它在准入中的作用进入指纹；shuffle 的排序键含 asset_id，所以只在这时 asset_id 进入指纹。

```sql
CREATE TABLE compile_runs (
  run_id            TEXT PRIMARY KEY,
  build_id          TEXT NOT NULL REFERENCES builds(build_id),
  target_id         TEXT NOT NULL REFERENCES dataset_targets(target_id),
  job_id            TEXT,                 -- 执行它的 compile 任务
  snapshot_id       TEXT NOT NULL REFERENCES snapshots(snapshot_id),
  profile_id        TEXT NOT NULL,
  profile_version   INTEGER NOT NULL,
  bindings_json     TEXT NOT NULL,        -- 本次使用的参数绑定
  compiler_version  TEXT NOT NULL,
  resolved_seed     TEXT,
  status            TEXT NOT NULL CHECK (status IN ('queued','running','done','failed','cancelled')),
  stats_json        TEXT,                 -- 准入/跳过（按原因）/警告/缓存命中/修补/过期修补/失败数
  created_at        TEXT NOT NULL,
  finished_at       TEXT,
  UNIQUE (build_id, target_id)            -- 一个构建中每个目标至多一次运行
);

CREATE TABLE output_cache (
  input_fingerprint  TEXT PRIMARY KEY,
  status             TEXT NOT NULL CHECK (status IN ('ok','skipped')),
  skip_reason        TEXT,
  content_hash       TEXT REFERENCES blobs(hash),
  trace_json         TEXT NOT NULL,       -- 删除集、插入 token、警告；（M5）英文中间结果、检查结果
  created_at         TEXT NOT NULL
);

CREATE TABLE outputs (
  run_id             TEXT NOT NULL REFERENCES compile_runs(run_id),
  asset_id           TEXT NOT NULL,
  seq                INTEGER NOT NULL,    -- 快照内的顺序
  input_fingerprint  TEXT NOT NULL REFERENCES output_cache(input_fingerprint),  -- 追踪从缓存读，只存一份
  status             TEXT NOT NULL CHECK (status IN ('ok','skipped','patched')),  -- （M5）加 check_failed
  content_hash       TEXT REFERENCES blobs(hash),  -- 最终文本：编译结果或修补
  patch              TEXT NOT NULL DEFAULT 'none' CHECK (patch IN ('none','applied','stale')),
  PRIMARY KEY (run_id, asset_id)
);

CREATE TABLE patches (
  asset_id          TEXT NOT NULL,
  target_id         TEXT NOT NULL REFERENCES dataset_targets(target_id),
  run_id            TEXT NOT NULL,        -- 写入或 rebase 时所基于的运行
  base_fingerprint  TEXT NOT NULL,        -- 修补时的输入指纹
  content_hash      TEXT NOT NULL REFERENCES blobs(hash),
  note              TEXT,
  updated_at        TEXT NOT NULL,
  PRIMARY KEY (asset_id, target_id)
);

CREATE TABLE exports (
  export_id    TEXT PRIMARY KEY,
  run_id       TEXT NOT NULL REFERENCES compile_runs(run_id),
  target_id    TEXT NOT NULL,
  job_id       TEXT,
  exporter     TEXT NOT NULL,             -- builtin:folder / builtin:jsonl；（M8）含插件版本与哈希
  params_json  TEXT,
  path         TEXT NOT NULL,             -- 服务器上的绝对路径（zip 下载不产生导出记录）
  status       TEXT NOT NULL CHECK (status IN ('queued','running','done','failed')),
  created_at   TEXT NOT NULL
);
```

- **缓存**：指纹相同就直接复用产物，不同的运行之间也共享；"强制重编译"跳过缓存读取，仍写入缓存；
- **修补**按 `asset × target` 存放，属于某个数据集的某个目标；profile 升版本或参数绑定改变后，修补仍然存在。修补作用于写入时那次运行与之后的运行，更早的构建不变；
- 之后的运行中指纹等于修补的基线指纹时，产物为修补文本；指纹变化时，产物用新的编译结果，修补标记为过期并开 `patch_stale` issue。用户可以选择：沿用修补并把基线指纹更新为新的指纹（rebase），或者丢弃修补；
- 修补是唯一允许人工写入任意文本的地方。它是显式的人工动作，单独计数。

## 9. 预览与指标

- **预览**：对某个目标（profile + 参数绑定）在数据集当前成员中确定性抽样（按 `sha256(seed ‖ asset_id)` 升序取前若干个，默认 50 张）试编译，不创建构建，结果进缓存。可以用尚未保存的 profile 配置，在编辑器里边改边看。逐张展示 diff：被删的内容标红删除线，插入的 token 标绿，保留的内容为中性色；
- **运行指标**：准入率、跳过原因分布、警告数、缓存命中率；（M5）检查失败率；
- **核心指标：修补率**（按目标和 profile 统计），即需要人工修补的产物占比：运行中已修补的产物 / （正常 + 已修补的产物）。它直接衡量"一次标注，多次复用"是否成立。
