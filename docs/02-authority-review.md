# 02 · 权威模型与审核

复用价值来自**人工校对过的基准**。本文规定基准在什么状态下、可以被谁、以什么方式改变。

## 1. 审核状态

| 状态 | 含义 | 自动流程能否直接写基准 | 编译默认准入 |
| --- | --- | --- | --- |
| `empty` | 无内容 | 能，写入后变为 `draft` | 否 |
| `draft` | 自动生成，尚未审核 | `protected=0` 时可以覆盖；`protected=1` 时只能写提议 | 否（profile 可放宽，产物带警告） |
| `derived` | 由父基准经变换继承而来，尚未审核 | 只允许父基准更新触发的重新派生 | 否（可放宽） |
| `sampled` | 所在批次抽检通过，本张未逐一确认 | 否，只能写提议 | 是 |
| `verified` | 逐张人工确认 | 否，只能写提议 | 是 |

`sampled` 和 `verified` 都算权威，区别在于可信度来源：前者靠批次统计，后者靠逐张确认。资源库和编译结果里都要能区分这两者。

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
                         │ batch_fail / 批次撤销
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
提供方运行（WD14 / VLM / Grounding / 来源元信息 / 插件）
        │
        ├── 基准为 empty，或 draft 且 protected=0
        │       → 直接填入（提议 status=applied，action=auto_fill，修订 +1）
        │
        └── 其它状态
                → 提议 status=pending，在审核界面以 diff 形式展示
```

**自动填充来源**在设置中按类型配置，每种类型只能指定一个主来源，其它提供方的结果一律作为待审提议：

| 类型 | 示例配置 |
| --- | --- |
| tags | `builtin:wd14`（阈值 0.35 / 角色词 0.85），或信任来源站点的 tags |
| nl | 某个 VLM 提供方 |
| items | 某个 Grounding 提供方 |
| rating | `builtin:wd14` |

同一提供方对同一资源、同一类型产生新结果时，旧的待审提议标记为 `superseded`。「同一提供方」按提供方 id（如 `builtin:wd14`）判断，不区分模型版本。

**直接填入**：一次运行中，同一资源所有可以直接填入的类型合并为一个 `auto_fill` 修订；该类型的内容整体替换为提供方的结果（tags 替换后，条目中不再属于 tags 的关联词条一并去掉）。

**阈值**：tagger 的阈值只在标注时使用，低于阈值的标签不进入提议，也不保存完整的概率分布；编译时不再按阈值筛选。因此 WD14 只提「加入」，不提「删除」。

**逐条处理**：提议相对于生成时的基准拆成条目（tags 的「加入 X」、rating 的「设为 Z」；条目结构也允许以后的提供方提「删除 Y」），每个条目单独接受或拒绝：

- 接受就是把条目写进基准内容；人工保存（确认或存草稿）时，被新内容满足的待审条目记为接受，界面上显式拒绝的条目随这次保存记为拒绝，其余保持待审；
- 也可以不保存基准、直接拒绝条目；
- 回退与清空使该资源的全部待审提议变为 `superseded`；
- 同一提供方、同一模型版本、同一参数再次运行时，已经被拒绝的条目不再提出；结果与仍在待审的提议相同时不新建提议。

NL 提议必须是英文。核心会对提供方返回的 NL 做语言检测，非英文结果判为无效，不会自动填入。

## 5. 抽检批次

```sql
CREATE TABLE review_batches (
  batch_id        TEXT PRIMARY KEY,
  title           TEXT NOT NULL,
  sample_rate     REAL NOT NULL CHECK (sample_rate > 0 AND sample_rate <= 1),
  sample_seed     TEXT NOT NULL,
  pass_threshold  REAL NOT NULL,            -- 合格率阈值，如 0.95
  status          TEXT NOT NULL CHECK (status IN ('open','passed','failed','cancelled')),
  created_at      TEXT NOT NULL,
  decided_at      TEXT
);
CREATE TABLE review_batch_members (
  batch_id   TEXT NOT NULL REFERENCES review_batches(batch_id),
  asset_id   TEXT NOT NULL,
  revision   INTEGER NOT NULL,              -- 入批时的修订
  sampled    INTEGER NOT NULL CHECK (sampled IN (0,1)),
  verdict    TEXT CHECK (verdict IN ('pass','fixed')),   -- 仅抽中成员有结果
  PRIMARY KEY (batch_id, asset_id)
);
```

规则：

1. 只有 `draft` 和 `derived` 状态的资源可以入批；
2. 按 `sample_seed` 均匀抽样，可选按提供方或来源分层；
3. 抽中的资源逐张审核：无需修改记为 `pass`，修改后确认记为 `fixed`。两种情况都会变为 `verified`；
4. 合格率 = `pass / 抽中数`。达到阈值时批次通过，未被抽中、且修订自入批以来没变过的成员升为 `sampled`；期间被改过的成员不受影响；
5. 未达阈值时批次失败，未抽中的成员保持 `draft`，同时开一个 `batch_failed` issue，提示调整提供方配置后重跑；
6. **事后缺陷回溯**：某个 `sampled` 资源后来被人工修正时，记为该批次的一次事后缺陷。事后缺陷率超过阈值时，开 issue 建议撤销批次，撤销后成员回到 `draft`。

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

## 7. 一致性检查（可选）

tags 和 NL 都是权威内容，但可能互相矛盾，例如 NL 写红裙、tags 写 `blue_dress`。

- 审核界面并排展示 tags 和 NL，人工校对时一次改完；
- 可以选择开启 LLM 一致性检查：结果作为 `conflict` issue，不会自动修改基准；
- 混合格式的编译中，冲突按 profile 指定的权威侧处理，见 03 §6。
