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

## 1.1 消费对象：数据集

编译的消费对象是**数据集**（Dataset），相当于 tagger-hub 的项目，但有一个根本区别：**数据集没有逐资源的标注覆写**。要改内容，只能去审核工作台改基准，或者修补编译产物。

```text
Dataset ──N:1── Collection          成员来源（手动或智能集合）
   ├──1:N── Target                  产出目标：profile + 参数绑定 + 导出器
   └──1:N── Build                   一次冻结：快照 + 每个目标各一次编译运行
                 └── Build × Target = CompileRun ──1:N── Output
Target ──1:N── Patch                修补属于某个目标
```

- 一个数据集可以有多个目标，例如同一批图同时产出 booru tags 和英文 NL。"一次标注，多次复用"在这里直接可见；
- 构建按 #1、#2 递增，可以加标签。构建时冻结成员和基准修订，智能集合也在这时固定下来；
- 两次构建之间可以对比：成员增减、基准修订变化、产物变化、过期的修补。

```sql
CREATE TABLE datasets (
  dataset_id     TEXT PRIMARY KEY,
  name           TEXT NOT NULL,
  description    TEXT,
  collection_id  TEXT NOT NULL REFERENCES collections(collection_id),
  status         TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','archived')),
  created_at     TEXT NOT NULL
);

CREATE TABLE dataset_targets (
  target_id           TEXT PRIMARY KEY,
  dataset_id          TEXT NOT NULL REFERENCES datasets(dataset_id),
  name                TEXT NOT NULL,          -- 如 "booru"、"NL · zh"
  profile_id          TEXT NOT NULL REFERENCES profiles(profile_id),
  profile_version     INTEGER,                -- NULL 表示跟随最新版本
  bindings_json       TEXT NOT NULL DEFAULT '{}',   -- profile 参数取值，见 §2
  exporter            TEXT,                   -- 'builtin:folder' / 'plugin:<id>@<ver>'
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
  "name": "角色 LoRA · booru",

  "params": {                              // 由数据集的目标绑定取值，见下文
    "trigger": {"type": "string", "required": true},
    "entity":  {"type": "entity", "required": true}
  },

  "admission": {
    "min_review_state": "sampled",          // empty | draft | derived | sampled | verified
    "ratings": ["general", "sensitive"],
    "require": ["tags"]                     // 缺少的话跳过：tags | nl | items
  },

  "authority": "tags",                      // tags | nl：混合输出出现冲突时以哪一侧为准

  "delete": [
    {"type": "category", "categories": ["artist"]},
    {"type": "entity_intrinsics", "entities": ["${entity}"], "include_identity": true},
    {"type": "terms", "terms": ["signature"], "expand_implied": true},
    {"type": "item_labels", "labels": ["censor", "watermark"], "with_grounded_terms": true},
    {"type": "plugin", "plugin": "my-rules", "rule": "drop_background"}
  ],

  "insert": [
    {"type": "constant", "tokens": ["${trigger}"], "position": "head"},
    {"type": "map", "field": "rating",
     "map": {"general": "rating_safe", "sensitive": "rating_questionable"}, "position": "tail"},
    {"type": "bucket", "field": "measurement:aesthetic",
     "buckets": [[0.8, "masterpiece"], [0.6, "best_quality"]], "position": "head"}
  ],

  "render": {
    "format": "tags",                       // tags | nl | mixed | json
    "target_vocabulary": null,              // 输出命名基准：某个参考词库的 ID；null 表示用资源库词表的名称（见 §7）
    "tag_order": "baseline",                // baseline | category | shuffle
    "shuffle_seed": null,                   // 为 null 时由运行生成并记录
    "underscore": "space",                  // keep | space：下划线转空格；verbatim 词条不转换
    "escape_parens": false,                 // true：把 ( ) 转义为 \( \)，避免被当成权重语法
    "separator": ", ",
    "template": null,                       // mixed 使用，如 "{head}, {tags}\n{nl}"
    "json_shape": null                      // json 使用，如 "moss.v1"
  },

  "nl_deletion": {                          // 输出含 NL 时必填
    "provider": "llm:local-small",
    "prompt_version": "nl-delete.v1",
    "temperature": 0
  },

  "translation": null,                      // 需要非英文 NL 输出时填写，例如：
                                            // {"target": "zh", "provider": "llm:local-small",
                                            //  "prompt_version": "nl-translate.v1", "temperature": 0}

  "checks": {
    "min_length_ratio": 0.3,
    "conflict_check": false
  },
  "on_check_failure": "exclude"             // exclude | keep_with_issue
}
```

**参数**：profile 可以声明参数（`params`），在规则里用 `${name}` 引用，取值由数据集目标的 `bindings_json` 提供。这样同一个 profile 就是可复用的模板，例如"角色 LoRA · booru"可以给不同角色的数据集使用，每个数据集只绑定自己的触发词和实体。缺少必填参数的目标不能构建。

每次保存 profile 都生成一个新的不可变版本：

```sql
CREATE TABLE profiles (
  profile_id       TEXT PRIMARY KEY,
  name             TEXT NOT NULL,
  current_version  INTEGER NOT NULL,
  created_at       TEXT NOT NULL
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
| `entity_intrinsics` | 删除指定实体的固有属性词条；`entities: "present"` 表示画面中出现的所有实体 | `include_identity`：连实体本身的身份词条一起删 |
| `terms` | 删除列出的词条（先解析别名） | `expand_implied`（默认 true）：同时删除蕴含它的更具体词条，例如删 `long_hair` 时连带删 `very_long_hair` |
| `item_labels` | 删除指定类型的区域条目 | `with_grounded_terms`：同时删除只关联在这些条目上的词条 |
| `plugin` | 调用规则插件的 `select()`，返回要删除的词条和条目 id | 插件必须是纯函数，见 06 |

删除集 D 由各条规则的结果取并集。插件不能返回文本，因此"只删不增"在结构上就得到保证。

## 4. NL 删除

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

## 5. 检查

| 编号 | 检查 | 方法 | 防的是什么 |
| --- | --- | --- | --- |
| C1 | 结构子集 | `tags' ⊆ tags`、`items' ⊆ items`（构造上已保证，这里再断言一次） | 实现错误 |
| C2 | NL 不新增 | 输出的实词词元 ⊆ 输入的实词词元 ∪ 功能词表（英文词形还原） | 模型编造 |
| C3 | 删除已生效 | D 中各项的表面形式不再出现在输出里 | 删漏 |
| C4 | 未过度删除 | `keep` 中的表面形式仍然出现在输出里 | 删多 |
| C5 | 长度比 | 输出长度 / 输入长度 ≥ `min_length_ratio`，不满足只发警告 | 异常截断 |
| C6 | 冲突（可选） | LLM 判断 tags 与 NL 是否矛盾 | 混合输出自相矛盾 |

C2–C4 都基于字符串匹配，只能拦住明显的问题。原文如果用了同义改写（比如用 "silvery locks" 指银发），这些检查就会漏掉。所以预览 diff 和修补是必需的配套，而不是可选功能。

检查失败时按 `on_check_failure` 处理：`exclude` 不输出该资源；`keep_with_issue` 照常输出，同时开 `compile_check_failed` issue。

### 5.1 翻译

基准 NL 只存英文。需要其它语言时，由编译器在删除和检查之后翻译。翻译是编译中唯一不属于"删除"的 LLM 步骤：它只改变表达语言，不改变内容。为了让检查仍然有效：

- C1–C5 全部针对**英文中间结果**，通过之后才进入翻译；
- 译文只做两项检查：
  - **T1 长度比**：译文与英文中间结果的长度比落在该语言对的合理区间内；
  - **T2 词条对照**：对于在 `term_surfaces` 中维护了目标语言表面形式的词条，`keep` 中的应当出现，D 中的不应出现；
- 翻译比删除更难验证，因此预览和产物详情要并排显示英文中间结果和译文；
- 修补针对最终译文；英文中间结果记录在 `trace_json` 中。

## 6. 权威侧与混合输出

`render.format = "mixed"` 时，tags 和 NL 会出现在同一条 caption 里。如果开启了 C6 冲突检查：

- `authority = "tags"`：把 NL 中与 tags 冲突的片段加入删除集，再走一次 NL 删除；
- `authority = "nl"`：删除与 NL 冲突的词条；
- 冲突的处理方式同样只有删除，不做替换。

未开启 C6 时，`authority` 只用来标注产物以哪一侧为准，供审阅参考。

## 7. 插入与渲染

插入规则只有三种来源。插入的 token 在产物追踪中单独记录，不参与子集检查，并且按 profile 中的写法原样输出，不做下划线转换或括号转义：

- `constant`：profile 中写死的 token，例如触发词；
- `map`：由基准字段（如分级）按映射表转成 token；
- `bucket`：由度量值按区间分档转成 token。度量不是权威数据，引用它的值会进入指纹。

渲染：

- `tag_order`：`baseline` 按人工排序；`category` 按 character → copyright → artist → general → meta；`shuffle` 用 `sha256(seed | asset_id)` 作为种子打乱。插在开头的 token 不参与打乱；
- **命名基准**（`target_vocabulary`，可选；M2b 只建立数据，M3 实现）：渲染前，每个词条换成它所在等价组中该参考词库的成员（docs/01「等价」），没有时保持原样，不丢弃；已弃用的词条先换成替代词条，没有替代时保持原样。转换在删除集之后、字符转换之前进行，参考词库的版本（标签表哈希或导入时间）进入指纹；
- **字符转换**：`underscore`、`escape_parens` 只作用于渲染输出，基准里的词条保持原样；带 `verbatim` 特征的词条不做任何转换。转换后如果两个词条变成相同文本（如 `a_b` 与 `a b`），渲染时去重，并记录在追踪中；
- `json`：由 `json_shape` 指定结构。例如 `moss.v1` 输出 `caption.short/medium/long` + `watermark[]` + `borders[]`，其中 short/medium 由 LLM 从 long 压缩得到，压缩结果只做 C2 检查，不做 C4。

## 8. 指纹、缓存与运行

```text
input_fingerprint = sha256(
  baseline.content_hash,
  profile_version.config_hash,
  参数绑定（bindings）的哈希,
  compiler_version,
  被引用实体的固有属性集合哈希、被引用词表片段哈希,
  被引用度量的值哈希,
  nl_deletion 提供方指纹（模型 id + 文件或 digest 哈希 + prompt_version + 参数）,
  translation 提供方指纹与目标语言（启用时）,
  被引用规则插件的哈希
)
```

```sql
CREATE TABLE compile_runs (
  run_id            TEXT PRIMARY KEY,
  build_id          TEXT NOT NULL REFERENCES builds(build_id),
  target_id         TEXT NOT NULL REFERENCES dataset_targets(target_id),
  snapshot_id       TEXT NOT NULL REFERENCES snapshots(snapshot_id),
  profile_id        TEXT NOT NULL,
  profile_version   INTEGER NOT NULL,
  bindings_json     TEXT NOT NULL,        -- 本次使用的参数绑定
  compiler_version  TEXT NOT NULL,
  resolved_seed     TEXT,
  status            TEXT NOT NULL CHECK (status IN ('queued','running','done','failed','cancelled')),
  stats_json        TEXT,                 -- 准入/跳过/缓存命中/检查失败/修补数
  created_at        TEXT NOT NULL,
  finished_at       TEXT
);

CREATE TABLE outputs (
  run_id             TEXT NOT NULL REFERENCES compile_runs(run_id),
  asset_id           TEXT NOT NULL,
  input_fingerprint  TEXT NOT NULL,
  status             TEXT NOT NULL CHECK (status IN ('ok','skipped','check_failed','patched')),
  skip_reason        TEXT,
  content_hash       TEXT REFERENCES blobs(hash),
  trace_json         TEXT,                -- 删除集、英文中间结果、插入 token、检查结果、是否命中缓存
  PRIMARY KEY (run_id, asset_id)
);

CREATE TABLE output_cache (
  input_fingerprint  TEXT PRIMARY KEY,
  content_hash       TEXT NOT NULL REFERENCES blobs(hash),
  trace_json         TEXT NOT NULL,
  created_at         TEXT NOT NULL
);

CREATE TABLE patches (
  asset_id          TEXT NOT NULL,
  target_id         TEXT NOT NULL REFERENCES dataset_targets(target_id),
  base_fingerprint  TEXT NOT NULL,        -- 修补时的输入指纹
  content_hash      TEXT NOT NULL REFERENCES blobs(hash),
  note              TEXT,
  updated_at        TEXT NOT NULL,
  PRIMARY KEY (asset_id, target_id)
);

CREATE TABLE exports (
  export_id    TEXT PRIMARY KEY,
  run_id       TEXT NOT NULL REFERENCES compile_runs(run_id),
  exporter     TEXT NOT NULL,             -- 含插件版本与哈希
  params_json  TEXT,
  path         TEXT NOT NULL,
  status       TEXT NOT NULL CHECK (status IN ('queued','running','done','failed')),
  created_at   TEXT NOT NULL
);
```

- **缓存**：指纹相同就直接复用产物，不同的运行之间也共享；"强制重编译"会跳过缓存；
- **修补**按 `asset × target` 存放，属于某个数据集的某个目标；profile 升版本或参数绑定改变后，修补仍然存在。一旦指纹变化，修补就标记为过期并开 `patch_stale` issue。用户可以选择：沿用修补并更新基线指纹（rebase），或者丢弃修补；
- 修补是唯一允许人工写入任意文本的地方。它是显式的人工动作，单独计数。

## 9. 预览与指标

- **预览**：对某个目标（profile + 参数绑定）在数据集成员中抽样（默认 50 张）试编译，不创建构建，结果进缓存。逐张展示 diff：被删的内容标红删除线，插入的 token 标绿，保留的内容为中性色；
- **运行指标**：准入率、跳过原因分布、检查失败率、缓存命中率；
- **核心指标：修补率**（按目标和 profile 统计），即需要人工修补的产物占比。它直接衡量"一次标注，多次复用"是否成立。
