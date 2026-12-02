# 02 · 权威模型与审核

复用价值来自**人工校对过的基准**。本文规定基准在什么状态下、可以被谁、以什么方式改变。

## 1. 审核状态

| 状态 | 含义 | 自动流程能否直接写基准 | 编译默认准入 |
| --- | --- | --- | --- |
| `empty` | 无内容 | 能，写入后变为 `draft` | 否（可放宽，产物带「未标注」警告） |
| `draft` | 自动生成，尚未审核 | `protected=0` 时可以覆盖；`protected=1` 时只能写提议 | 否（可放宽，产物带「未审核」警告） |
| `derived` | 由父基准经变换继承而来，尚未审核 | 只允许父基准更新触发的重新派生 | 否（可放宽，产物带「未审核」警告） |
| `sampled` | 所在批次抽检通过，本张未逐一确认 | 否，只能写提议 | 是 |
| `verified` | 逐张人工确认 | 否，只能写提议 | 是 |

`sampled` 和 `verified` 都算权威，区别在于可信度来源：前者靠批次统计，后者靠逐张确认。资源库和编译结果里都要能区分这两者。

「编译默认准入」是预设 profile 的取值。profile 用准入状态的集合 `review_states` 表达（03 §2），默认为 `sampled` 与 `verified`；特殊情况下可以把 `empty`、`draft`、`derived` 也加进去，这些资源照常编译，产物带警告并单独计数。

## 2. 状态转换

```text
             auto_fill                         verify（人工）
   empty ─────────────▶ draft ─────────────────────────────────▶ verified
                         │  ▲                                    ▲   │
                         │  └── auto_fill（仅 protected=0）       │   └── edit（人工，修订 +1）
                         │                                       │
                         │ batch_pass（未被抽中的成员）           │ verify（逐张确认）
                         ▼                                       │
                      sampled ───────────────────────────────────┘
                         │
                         │ batch_revoke（批次撤销）
                         ▼
                       draft

   derive ──▶ derived ──── verify ────▶ verified
                │  ▲
                └──┘ rederive（父基准修订变化）

   任意状态 ── clear（人工）──▶ empty（修订 +1）
   任意状态 ── revert（人工）──▶ 回到所选修订的内容，状态 verified（修订 +1）
```

## 3. 人工动作

| 动作 | 结果 |
| --- | --- |
| **保存并确认**（默认） | 状态变为 `verified`，修订 +1 |
| **保存为草稿** | 状态变为 `draft`，设置 `protected=1`：之后的自动结果只进提议，不再覆盖。任何状态都可以存为草稿，包括把 `verified` 人工降级 |
| **合入提议** | 在审核界面逐条接受或拒绝提议内容，然后按上面两种方式之一保存（见 §4「逐条处理」） |
| **回退** | 用历史修订的内容生成一个新修订，原有历史不变；状态为 `verified` |
| **清空** | 修订 +1，状态变为 `empty` |

- 已经 `verified` 的基准仍然可以人工编辑（修订 +1，状态不变）。之前用旧修订编译出的产物会因为指纹变化而失效，见 03；
- 任何动作在内容为空时，结果状态都是 `empty`；
- 内容、状态与 `protected` 都没有变化的保存不产生新修订；
- `protected` 只对 `draft` 有意义，离开 `draft` 时清除。

### 3.1 词表动作与权威

词表动作由人发起，但可能涉及很多基准。规则是：**词表的判断记在词表里，不替人改基准；只有用户明确要求整理时才改写，而且只改拼写、不改含义**。

| 动作 | 对基准的影响 |
| --- | --- |
| **记录等价**（两个词条指同一个东西，可以跨词库） | 不改动任何基准；可以撤销。筛选与搜索把同组的资源库词条视为同一个；编译（M3）时换成目标命名中的等价词条，没有时保持原样（docs/01「等价」） |
| **统一资源库中的词条记录**（可选的整理工具） | 用户选定等价组中的代表词条、看过预览后执行：基准中同组的其它资源库词条改为代表词条，各产生一个修订（action `term_unify`，actor `human`）；审核状态与 `protected` 都不变，`verified` / `sampled` 也不降级；不算抽检批次的事后缺陷。编译不依赖它 |
| **弃用**（以后别用，可以指定替代词条） | 不改动任何基准与提议；自动补全不再列出；提供方输出与编译时有替代就换成替代，没有就保持原样（不丢弃）；人在审核时可以一键替换 |
| 导入、启用、排序参考词库，修改分类映射 | 不改动基准；只会把分类为 `unknown` 的资源库词条补上分类 |
| 改分类、特征、别名、蕴含、镜像 | 不改动基准内容（分类与特征影响编译，属于词表本身的变化） |

## 4. 提议的流转

### 4.1 导入时由人指定的内容

导入工作台（docs/07 S6）中：

- **收集标签**是人在导入时做出的判断，直接写进基准：状态为 `draft`，并设置 `protected`。之后的自动标注只会产生提议，不会覆盖它们；
- **来源标签**（图站等渠道自带的标签与分级）按本次导入的设置处理：写进基准（与收集标签相同）、作为提议（provider = `source:<site>`）或忽略。图站渠道默认写进基准，因为图站的标签一般是权威信息；
- 同一资源已有基准时：
  - 写进基准的内容按词条并集合入，并产生一次新修订；
  - 状态为 `verified` / `sampled` 的基准不会被导入降级，新增内容改为提议。

### 4.2 自动标注的提议

```text
提供方运行（WD14 / 区域提供方 / 视觉 LLM / 来源元信息 / 插件）
        │
        ├── 基准为 empty，或 draft 且 protected=0
        │       → 直接填入（提议 status=applied，action=auto_fill，修订 +1）
        │
        └── 其它状态
                → 提议 status=pending，在审核界面以 diff 形式展示
```

**自动填充来源**在设置中按类型配置，每种类型只能指定一个主来源，其它提供方的结果一律作为待审提议：

| 类型 | 候选 | 默认 |
| --- | --- | --- |
| tags | `builtin:wd14`（阈值 0.35 / 角色词 0.85），或信任来源站点的 tags | `builtin:wd14` |
| nl | LLM 提供方下某个启用的模型（`llm:<提供方>/<模型 key>`） | 无 |
| items | 某个区域提供方（`region:<名称>`） | 无 |
| rating | `builtin:wd14` | `builtin:wd14` |

LLM 只能作为 nl 的主来源：它对词条的意见（分歧，见下）永远是待审的提议，体现「词条以专门的 tagger 为准」。

同一提供方对同一资源、同一类型产生新结果时，旧的待审提议标记为 `superseded`。「同一提供方」按提供方 id（如 `builtin:wd14`）判断，不区分模型版本；LLM 提供方下的每个启用的模型各是一个提供方 id，所以不同模型的提议互不替代。提供方的名称与模型 key 创建后不能修改，替代与自动填充因此保持稳定。

**直接填入**：一次运行中，同一资源所有可以直接填入的类型合并为一个 `auto_fill` 修订（完整采集中 WD14、区域提供方与 LLM 的结果也在同一个修订里）；该类型的内容整体替换为提供方的结果（tags 替换后，条目中不再属于 tags 的关联词条一并去掉，NL 的片段链接按 01 §2.2 级联）。

**NL 的门槛**：LLM 写的画面描述没有确定性的仪器检查，自动填入 nl 另有两个条件，其余一律进入待审：

- 只填入**空白的** NL：基准的 nl 为 null；已有的 NL 从不被替换；
- 通过最低门槛（设置中可以调整，默认值在括号中）：NL 判为英文（01 §2.1，`undetermined` 不通过）；长度在 40–4000 字符之间；丢弃的链接（找不到原文位置、引用无法解析、与其它链接交叉）占模型给出的链接的比例不超过 0.25；显著参考词条（参考词条中的角色与可定位词条，前 16 个）至少有 0.5 出现在某条链接里。

门槛的结果总会计算并随提议保存，审核时逐项显示。它只决定直接填入还是待审，不是质量评分。

**区域条目**：区域提供方作为 items 的主来源时，与其它类型一样只对 `empty` 或未保护的 `draft` 整体替换 items，其余待审。

**阈值**：tagger 的阈值只在标注时使用，低于阈值的标签不进入提议，也不保存完整的概率分布；编译时不再按阈值筛选。因此 WD14 只提「加入」，不提「删除」。

**逐条处理**：提议相对于生成时的基准拆成条目，每个条目单独接受或拒绝（各类条目见 01 §3.4）：tags 的「加入 X」与「删除 Y」、rating 的「设为 Z」、nl 的「设为这段 NL」、items 的「加入这个区域条目」。

- 接受就是把条目写进基准内容；人工保存（确认或存草稿）时，被新内容满足的待审条目记为接受，界面上显式拒绝的条目随这次保存记为拒绝，其余保持待审；
- NL 接受之后常常还要改几个词，改过的 NL 不再等于条目的内容，所以保存时可以显式地把 nl 条目记为接受；
- 也可以不保存基准、直接拒绝条目；
- 回退与清空使该资源的全部待审提议变为 `superseded`；
- 同一提供方、同一模型版本、同一参数再次运行时，已经被拒绝的条目不再提出；结果与仍在待审的提议相同时不新建提议。NL 条目按内容的哈希识别，区域条目按确定性的 id 识别（01 §3.4），所以重跑时被拒绝过的相同 NL、相同位置的框不会再出现。LLM 与区域提供方的输出不缓存：采集是取样，重跑就是重新采样。

**分歧**：LLM 写描述时，可以指出参考词条中与画面明显矛盾的，附一句理由。词条在写入后的基准 tags 中时，产生该 LLM 名下的 tags 提议，条目是「删除 Y」（没有置信度，带理由），永远不会自动填入；其余（例如本次 WD14 还在待审的词条）只随 NL 提议显示。

NL 提议必须是英文。核心会对提供方返回的 NL 做语言检测：LLM 返回非英文时追问一次，仍然不是英文则这张图片失败，不产生提议。

## 5. 抽检批次

```sql
CREATE TABLE review_batches (
  batch_id        TEXT PRIMARY KEY,
  title           TEXT NOT NULL,
  sample_rate     REAL NOT NULL CHECK (sample_rate > 0 AND sample_rate <= 1),
  sample_seed     TEXT NOT NULL,
  pass_threshold  REAL NOT NULL,            -- 合格率阈值，如 0.95
  defect_threshold REAL NOT NULL,           -- 事后缺陷率阈值，默认 max(1 − pass_threshold, 0.01)
  status          TEXT NOT NULL CHECK (status IN ('open','passed','failed','cancelled','revoked')),
  created_at      TEXT NOT NULL,
  decided_at      TEXT
);
CREATE TABLE review_batch_members (
  batch_id   TEXT NOT NULL REFERENCES review_batches(batch_id),
  asset_id   TEXT NOT NULL,
  entry_revision  INTEGER NOT NULL,         -- 入批时的修订（统一词条记录会更新它）
  entry_protected INTEGER NOT NULL,         -- 入批时是否为 protected 的草稿；撤销时恢复
  sampled    INTEGER NOT NULL CHECK (sampled IN (0,1)),
  verdict    TEXT CHECK (verdict IN ('pending','pass','fixed')),   -- 仅抽中成员有结论
  PRIMARY KEY (batch_id, asset_id)
);
```

规则：

1. 只有 active、`draft` 或 `derived` 状态、且不在其它 open 批次中的资源可以入批；
2. 按 `sample_seed` 确定性地均匀抽样：成员按 `sha256(seed ‖ asset_id)` 排序，取前 `ceil(成员数 × 抽样率)` 个（至少 1 个）。按提供方或来源分层留待以后；
3. 抽中的资源逐张审核，结论由内容推出：确认时内容与入批时相同记为 `pass`，不同（修改后确认，或被清空）记为 `fixed`。确认后都是 `verified`；存草稿不记结论；
4. 合格率 = `pass / 抽中数`（抽中、尚无结论而已移入回收站的不计）。全部抽中项都有结论，或者全部通过也达不到阈值时，可以由人**决定**：
   - 达到阈值时批次通过：未被抽中、修订自入批以来没变过、状态仍为 `draft` / `derived` 的成员升为 `sampled`（action `batch_pass`），期间被改过的成员不受影响；
   - 否则批次失败：未抽中的成员不变，同时开一个 `batch_failed` issue，提示调整提供方配置后重跑；
5. open 的批次可以取消，已记录的结论不变；
6. **事后缺陷回溯**：某个 `sampled` 资源后来被人工修改内容时，记为该批次的一次事后缺陷（每个资源至多一次；只确认不修改、统一词条记录都不算）。缺陷数 ≥ 3 且缺陷率超过 `defect_threshold` 时开 `batch_defects` issue，建议撤销批次；
7. **撤销**通过的批次：当前仍因它处于 `sampled` 的成员回到 `draft`（action `batch_revoke`），`protected` 恢复为入批时的值，避免自动填充覆盖原来的人工内容。

## 6. 问题队列

```sql
CREATE TABLE issues (
  issue_id     TEXT PRIMARY KEY,
  asset_id     TEXT,
  kind         TEXT NOT NULL CHECK (kind IN (
               'pending_proposals',     -- 权威基准上有待审提议
               'unknown_terms',         -- 基准或提议中有词表外标签
               'conflict',              -- tags 与 NL 不一致（可选检查）
               'parent_updated',        -- 父基准修订了，已审核的子图需要决定是否重新派生
               'compile_check_failed',  -- 编译检查未通过
               'patch_stale',           -- 修补对应的输入已变化
               'batch_failed',
               'batch_defects',         -- 事后缺陷超过阈值
               'quality_recheck')),     -- resize/convert 子图删掉了画质类词条，待确认（见 04 §2.1）
  ref_json     TEXT,                    -- 关联对象：proposal / run / patch / batch / parent revision
  status       TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','resolved','dismissed')),
  created_at   TEXT NOT NULL,
  resolved_at  TEXT
);
```

问题队列是审核工作的入口之一。另一个入口是按审核状态筛选资源库。

生命周期：

- **自动问题**在条件出现时打开，条件消失时自动解决；**手动问题**只能由人标为已解决；
- 人可以**忽略**任何 open 的问题。忽略后条件消失，问题保持 dismissed；条件再次出现时开一个新问题；
- 同一对象、同一类型同时至多有一个「open，或 dismissed 而条件仍在」的问题。

M2b 实现的类型：

| 类型 | 对象 | 条件 | 解决 |
| --- | --- | --- | --- |
| `pending_proposals` | 资源 | active，状态为 `verified` / `sampled`，且有待审提议（草稿上的提议是正常工作，不开问题） | 自动 |
| `unknown_terms` | 资源库词条 | 分类为 `unknown` 且被基准使用（每个词条一个问题，修正在词表中做一次） | 自动（改分类、参考词库补上分类，或不再使用） |
| `batch_failed` | 批次 | 批次未通过 | 手动 |
| `batch_defects` | 批次 | 事后缺陷超过阈值 | 撤销批次时自动解决，否则手动忽略 |

M3 实现的类型：

| 类型 | 对象 | 条件 | 解决 |
| --- | --- | --- | --- |
| `patch_stale` | 修补（目标 × 资源） | 修补存在，且该目标最近一次编译了该资源的运行中，输入指纹不等于修补的基线指纹（03 §8） | 自动（沿用修补并更新基线指纹，或丢弃修补；删除目标、构建或数据集后条件消失） |

其余类型随对应的里程碑实现：`compile_check_failed`、`conflict`（M5：C2–C5 检查与 C6 冲突检查随 NL 删除加入；M3 的确定性编译只有 C1 断言，失败说明是实现错误，记为失败的任务项），`parent_updated`、`quality_recheck`（M7）。

## 7. 一致性检查（可选）

tags 和 NL 都是权威内容，但可能互相矛盾，例如 NL 写红裙、tags 写 `blue_dress`。

- 审核界面并排展示 tags 和 NL，人工校对时一次改完；
- 可以选择开启 LLM 一致性检查：结果作为 `conflict` issue，不会自动修改基准；
- 混合格式的编译中，冲突按 profile 指定的权威侧处理，见 03 §6。
