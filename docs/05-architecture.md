# 05 · 架构与技术栈

## 1. 选型

| 层 | 选型 | 说明 |
| --- | --- | --- |
| 核心 | Rust | 领域逻辑、存储、编译、任务调度全部在这里，可以无头运行 |
| 桌面壳 | Tauri v2 | 只负责窗口、原生对话框、系统拖放，不承载业务逻辑 |
| 服务器形态 | axum | 与桌面共用同一个核心 crate，作为兼容兜底和远程使用的加分项 |
| 前端 | React + TypeScript + Vite | TanStack Query 管数据，TanStack Virtual 做虚拟网格，SVG 叠加层编辑 bbox |
| 数据库 | SQLite（WAL）+ FTS5 | rusqlite：单写连接 + 读连接池；1.0 前只有一份当前 schema，不写迁移（见 README §7） |
| 向量检索 | sqlite-vec（可选） | 相似图检索、近重复检测 |
| 原生推理 | ort（ONNX Runtime） | WD14、嵌入模型；执行提供方在运行时选择 CUDA / DirectML / CoreML / CPU |
| LLM / VLM | HTTP 客户端 | OpenAI 兼容与 Anthropic 两种协议（Gemini 等走它们的 OpenAI 兼容端点）；本地服务或远程 API 由用户配置 |
| 区域定位 | HTTP 客户端 | 外部的区域提供方，协议 `descrit.region.v1`（`contracts/region-provider.yaml`）；模型由用户自己运行 |
| 插件 | rquickjs（QuickJS） | 见 06 |
| Python | 不内置 | 只作为外部 HTTP 服务，由插件适配 |

## 2. 分层与代码结构

采用**整洁架构的依赖规则**：依赖只能由外向内，领域层不依赖任何 IO。具体落地为**端口与适配器**，再加上**读写分离**。只取依赖规则，不搬整洁架构的样板：不给每个类型都配接口，不在各层之间重复映射同一份数据，也不写 interactor + presenter 这套固定结构。

### 2.1 分层

| 层 | crate | 职责 | 可以依赖 |
| --- | --- | --- | --- |
| 领域 | `descrit-domain` | 实体与值对象、不变量、审核状态机、编译的纯步骤（删除集、渲染、检查）、派生的仿射变换与继承算法 | 只依赖 std 和 serde、thiserror 这类基础库；不做 IO，不用 async |
| 应用 | `descrit-app` | 用例（提交基准、合入提议、抽检、派生、构建与编译、导入……）和**端口**（trait） | domain |
| 读侧 | `descrit-query` | 只读查询：资源库筛选、全文检索、计数与统计、各种列表；直接查 SQLite，返回视图数据 | domain（只用其中的类型） |
| 适配器 | `descrit-store` | SQLite 仓储（实现存储端口）、schema 初始化、CAS、缩略图 | app、domain |
| | `descrit-ml` | ort 推理：WD14、嵌入（实现标注端口、嵌入端口）；运行库与模型的自动获取 | app、domain、net |
| | `descrit-llm` | 远程推理：LLM 文本与视觉、区域定位（实现 `LlmClient`、`RegionClient`）；两者共用传输重试、每个提供方的并发上限、图像编码与凭据注入 | app、domain、net |
| | `descrit-plugins` | QuickJS 宿主：把插件包装成导入、标注、规则、导出端口 | app、domain |
| | `descrit-jobs` | 持久任务队列与调度器（实现任务端口，执行时调用用例） | app、domain |
| | `descrit-export` | 导出端口 `ExportSink` 的两种实现：写服务器目录（先写临时名再重命名）与 zip 流（M3） | app、domain |
| 基础库 | `descrit-net` | 出站 HTTP 客户端：rustls、代理、出站防护（§7）、续传下载、日志中的 URL 脱敏。不实现端口 | 不依赖任何内部 crate |
| 传输 | `descrit-api` | axum：HTTP / WebSocket 路由、鉴权、请求与响应结构 | app、query |
| 组合根 | `descrit-runtime` | 读取配置，创建适配器，装配用例；被两个宿主共用 | 以上全部 |
| 宿主 | `descrit-server` | 二进制：runtime + api，监听配置的地址 | runtime、api |
| | `descrit-desktop` | Tauri 壳：在进程内启动 runtime + api（随机端口 + token） | runtime、api |

```text
descrit-server / descrit-desktop
        │
        ├──▶ descrit-runtime ──▶ store · ml · llm · plugins · jobs · export ──┐
        │                                                         ▼
        └──▶ descrit-api ──────────────────────▶ descrit-app ──▶ descrit-domain
                    └──────────▶ descrit-query ────────────────────┘
```

其它目录：`web/` 是前端，`plugins-sdk/` 是插件的 TypeScript 类型定义与示例。

### 2.2 规则

1. **依赖只能向内**：由 Cargo 的依赖图在编译期强制执行；上表「可以依赖」一列由 `crates/descrit-server/tests/architecture.rs` 检查（新增 crate 时先在其中登记）。适配器之间互不依赖，只有组合根知道具体用的是哪个适配器。基础库（`descrit-net`）不依赖任何内部 crate、不实现端口，适配器之间要共用的基础设施放在这里；
2. **写走用例，读走查询**：所有写操作都经过 `descrit-app` 的用例；界面上的读操作（网格、筛选、统计、全文检索）由 `descrit-query` 直接查 SQLite，只读，不构造领域对象。复杂筛选不硬塞进仓储接口；
3. **端口按能力切分，让不变量在类型层面成立**：
   - 标注提供方（包括插件）只拿得到 `ProposalSink`，没有写基准的能力（I1、I6）；
   - 写基准只有 `BaselineCommitter` 一个入口，由审核相关的用例使用；
   - 远程推理只通过 `LlmClient`、`RegionClient` 两个端口：端口只传消息与图像，不认识「描述」「删除」这些用途，提示词、解析、对齐与门槛都在 domain 与 app 中。采集（画面描述）不缓存输出；编译中的非确定步骤（NL 删除、翻译）复用 `LlmClient::chat`，结果经缓存端口持久化（I4）；
4. **时间与 ID 也是端口**（`Clock`、`IdGen`）：测试和编译重放可以得到确定的结果；
5. **事务**：用例通过存储端口的事务句柄完成一次写入，一个用例对应一个事务；不引入通用仓储或工作单元框架；
6. **不做的样板**：领域类型可以直接序列化；只有 HTTP 的数据形状确实和领域类型不同时，才在 `descrit-api` 里写单独的结构。

### 2.3 主要端口

| 类别 | 端口 |
| --- | --- |
| 存储 | 资源、基准（含 `BaselineCommitter`）、提议（`ProposalSink`）、词表与实体、集合与快照、数据集与构建、产物缓存、事务句柄 |
| 内容 | `Cas`（读写原始字节）、`Thumbnailer`、`ImageDecoder`（`decode` 给本地推理；`decode_scaled` 按 EXIF 校正、只缩小到给定长边，给远程提供方） |
| 外部能力 | `Annotator`、`Importer`、`ExportSink`（导出布局是 domain 的纯函数，端口只负责把文件写到目录或 zip 流）、`RuleEngine`、`LlmClient`（对话与列出模型）、`RegionClient`（`/info` 与 `locate`）、`Secrets`（凭据的读写，只写不读出到接口）、`Embedder` |
| 运行 | `JobQueue`、`EventBus`（推送前端）、`Clock`、`IdGen` |

### 2.4 测试分层

- domain：纯单元测试，包括状态机、删除集、检查、仿射变换；
- app：用端口的内存实现测试用例；
- 适配器与 query：用真实的 SQLite 内存库测试；
- api：少量端到端测试，覆盖主要流程。

## 3. 进程模型

```text
┌───────────── 前端（同一份 Web 代码）─────────────┐
│  Tauri webview（桌面）     │   浏览器（服务器形态） │
└──────────────┬───────────────────────────────────┘
               │ HTTP + WebSocket；缩略图与原图走 HTTP（支持 Range）
┌──────────────▼───────────────────────────────────┐
│ runtime + api（桌面：Tauri 进程内；服务器：独立进程）│
│  应用服务 · SQLite · CAS · 任务调度 · 编译 · ort      │
│  QuickJS 插件宿主（每个插件独立运行时）               │
└───────┬───────────────────────────┬──────────────┘
        │ 出站 HTTP（经 net_guard）  │ 出站 HTTP
┌───────▼─────────────┐   ┌─────────▼──────────────────┐
│ 站点 / 外部模型服务   │   │ LLM 与区域提供方              │
│ （插件适配，含 Python）│   │ llama.cpp / vLLM / API / 区域适配器 │
└─────────────────────┘   └────────────────────────────┘
```

- **桌面形态**：Tauri 启动时在进程内初始化核心，监听 `127.0.0.1` 的随机端口，并生成本次启动专用的随机 token 注入 webview。Tauri IPC 只用于原生能力：文件对话框、在资源管理器中打开、系统拖放；
- **服务器形态**：`descrit-server` 独立运行。监听非 loopback 地址时必须配置不少于 32 字符的 token，TLS 由反向代理负责；
- **本地路径导入**：桌面形态直接读取本地路径；服务器形态只能读取配置中允许的根目录，或者通过浏览器上传；
- **HTTP 统一**：前端在两种形态下走同一套 HTTP API，避免维护两套调用路径。

## 4. 存储

```text
<data>/
  descrit.sqlite (+ -wal, -shm)
  cas/ab/cd/<sha256>              原始字节，只读
  cache/thumbs/<sha256>_<size>.jpg
  exports/                        默认的导出根目录（另可在服务器配置 export_roots 中列出）
  models/<model_id>/model.onnx, selected_tags.csv[, manifest.json]
  models/.descrit-staging/<job_id>/   获取模型时的下载中间文件（§6.2）
  runtime/                        ONNX Runtime 动态库（用户放置，见 §6）
  runtime/managed/<版本目录>/       自动获取安装的 ONNX Runtime（§6.2）
  runtime/managed/.staging/<job_id>/  获取运行库时的下载中间文件
  plugins/<plugin_id>@<version>/manifest.json, main.js
  secrets.bin                     加密的凭据（§7）
  secret.key                      自动生成的凭据密钥（没有用环境变量或配置提供密钥时，§7）
```

- **导入**：v1 统一复制进 CAS，保证资源不可变。后续可以在同一文件系统上改用硬链接；
- **导出**：图片一律**复制**，不用硬链接：编辑导出的文件不能改动 CAS（I5）。服务器目录导出只写到导出根目录之内（`<data>/exports/` 与配置的 `export_roots`），目标目录必须不存在或为空；也可以以 zip 流式下载，不在服务器上落盘；
- **编译产物、修补与基准文档**存在 `blobs` 表里，不单独落盘；
- **备份**：SQLite 在线备份 API + CAS 目录。CAS 只追加，适合用 rsync 做增量备份；凭据另需备份 `secrets.bin` 与它的密钥（`secret.key`，或环境变量、配置项提供的密钥）。只恢复数据库时提供方引用的凭据不存在，提交或执行用到它的标注时报告 `credential_missing`；
- **数据交换**：只有一种格式，即基准包（JSONL 格式的基准与来源，可选附带资源文件），用于在实例之间搬运数据。1.0 前只保证同一版本之间可用；
- **schema 版本**：数据库的 `PRAGMA user_version`，当前为 8（M4：词条的可定位、区域条目的 `text` 标签与原文、LLM 与区域提供方的配置表；M4b：提示词预设与版本、标注任务的调用记录，见 §6.4、§6.5）。版本不一致时拒绝启动；1.0 前不写迁移，需要重建数据目录；
- **凭据**：`secrets.bin` 与 `secret.key` 见 §7，不进 SQLite。

## 5. 任务系统

```sql
CREATE TABLE jobs (
  job_id           TEXT PRIMARY KEY,
  kind             TEXT NOT NULL,           -- import / annotate / compile / derive / export / measure ……
  params_json      TEXT NOT NULL,
  resource_class   TEXT NOT NULL CHECK (resource_class IN ('cpu','gpu','net','llm')),
  status           TEXT NOT NULL CHECK (status IN ('queued','running','done','failed','cancelled')),
  progress_json    TEXT,
  error            TEXT,
  idempotency_key  TEXT UNIQUE,
  created_at       TEXT NOT NULL,
  started_at       TEXT,
  finished_at      TEXT
);
CREATE TABLE job_items (                    -- 批量任务的逐项状态，支持断点续跑
  job_id    TEXT NOT NULL REFERENCES jobs(job_id),
  item_key  TEXT NOT NULL,
  status    TEXT NOT NULL CHECK (status IN ('pending','done','failed','skipped')),
  error     TEXT,
  PRIMARY KEY (job_id, item_key)
);
```

- **资源类并发上限**：`gpu` 为 1，模型常驻、按 LRU 卸载；`cpu` 为核数 − 1；`net` 为 2（自动获取，§6.2；只有区域定位的标注任务）；`llm` 为 2（含画面描述的标注任务）。
  槽位限制的是同时执行的任务数；发往远程提供方的请求数另由每个提供方的并发上限控制（§6.3）。各资源类分别排队（任务的 `queue_position` 是在同类排队任务中的位置）；
- **标注任务**：资源类按其中的 run 决定：有画面描述时为 `llm`，否则有区域定位时为 `net`，否则按执行提供方为 `gpu` 或 `cpu`。同一时间只有一个标注任务在执行（预取与运行上下文是单例），所以很长的 LLM 任务会让新的 WD14 任务排队。清空回收站与一切任务互斥：它在排队时，之后提交的导入、编译等任务也排在它后面，所以很长的 LLM 任务会经由排队的清空回收站间接挡住这些任务；
- **取消**：核心任务每处理完一项就检查一次取消标记；插件靠 QuickJS 中断处理器；正在进行的出站 HTTP 直接中止（下载每收到一块检查一次；远程推理的在途请求在 1 秒内中止，这些项不写入结果）；
- **关闭**：正在进行的下载与远程请求被中止（不等完成），任务保持 `running`，下次启动续跑；
- **崩溃恢复**：重启时把 `running` 状态的任务改回 `queued`。由于 `job_items` 逐项记录，而写基准又经过 revision 校验，重跑不会重复写入；
- **实时事件**：任务进度、基准变更、新开 issue 都通过 WebSocket 推送给前端。

### 5.1 远程提供方的任务

LLM 与区域提供方（§6.3）的调用都在标注任务中，由调度器的工作线程同步阻塞地调用端口（`descrit-net` 是阻塞接口、自带运行时，app 中不引入 async）。

- **批**：只有 WD14 的任务逐项处理，带预取。含远程步骤的任务一次处理一批资源，批大小为 2 × 最小的提供方并发数，限制在 2–16：
  1. 一个短的读事务取出这一批的媒体、基准快照与参考所需的词条信息；
  2. 不碰数据库：本线程依次跑 WD14，然后每个资源一个线程，依次为解码、区域定位、构造参考、画面描述（必要时追问修复一次）、解析、对齐与补链、门槛的输入；
  3. 每个资源一个写事务：重读基准与设置，按类型决定直接填入还是提议，合并为一个 `auto_fill` 修订，任务项结果在同一个事务中提交；
- **一项之内全有或全无**：任何一步失败，这个资源整体失败，什么都不写（WD14 的结果也不写），错误信息写明失败的是哪一步；重试时整项重做，去重使重做不产生重复的提议；
- **传输重试**：连接错误、超时与可重试的状态（OpenAI 兼容为 408、429、500、502、503、504，Anthropic 为 408、429、500、502、503、504、529，区域为 429、500、502、503、504）至多重试 2 次，间隔 1 秒、4 秒，遵从 `Retry-After`（上限 30 秒）；Anthropic 另外遵从响应头 `x-should-retry`（为 `true` 时重试、为 `false` 时不重试，优先于状态码）；401、403 为鉴权失败，404 为不存在，其余 4xx 为拒绝，都不重试。每个请求的首字节、读取空闲与总时长都取提供方的超时，响应体至多 4 MiB；
- **并发**：每个提供方一个先进先出的信号量，许可数为它的并发数，该提供方的全部任务共用；修改并发数从下一次执行标注任务起生效（新任务，或重试、重启后续跑的任务），正在执行的任务沿用开始时的配置；获取模型列表与测试不经过信号量。暂不做每分钟请求数的限流，靠并发数与 429；
- **熔断**（按任务、按提供方计）：

| 条件 | 结果 |
| --- | --- |
| 连续 5 项无法连接、超时或 5xx（已经过传输重试） | 任务整体失败，`llm_unavailable` 或 `region_unavailable`；在途请求取消，这些项保持 pending |
| 1 次鉴权失败或 404 | 同上，立即触发 |
| 连续 10 项输出无效（修复之后仍然无效） | 任务整体失败，`provider_output_invalid`（多半是模型或结构化输出的配置不对） |
| 模型拒绝回答，或其它 4xx | 只有该项失败（`provider_refused`，不可重试），不计入 |

  「连续」按该提供方各项完成的顺序计：一项不可用使输出无效的计数清零，一项输出无效使不可用的计数清零，成功、拒绝等其它结果使两种计数都清零；被中止的项（取消、熔断）不计入。

- **取消与重试**：取消时在途请求在 1 秒内中止，这些项不写结果（只留下调用记录）；被取消的标注任务可以重试，继续处理剩下的项（远程调用要花时间和费用，不必重新选择资源再跑）；
- **幂等**：一个资源的结果、提议与修订在同一个写事务中提交；进程在收到回复之后、提交之前退出时，这次调用作废，续跑时重新调用（至少调用一次，至多写入一次）。提供方的配置与凭据、区域提供方的 `/info`、区域运行规划查询与判定相关查询所用的词表关系（等价类与蕴含）、画面描述所用的提示词（§6.4）在每次开始执行时读取，重试与重启续跑时重新读取；
- **调用记录**：每个资源的区域与描述步骤各留一条最近一次的调用记录（含失败与取消），与这一项的结果在同一个写事务中或紧随其后写入（§6.5）；
- **不缓存**：LLM 与区域提供方的输出不缓存：采集是取样，缓存会让「重跑」得到同一个样本。编译中 NL 删除的缓存是另一回事（03 §8）。

## 6. 推理与 LLM

- **模型注册表**：每个模型目录可以带一份 `manifest.json`，内容包括任务类型、文件及其 sha256、标签表、默认阈值、来源与许可；没有 manifest 的目录按 WD14 的默认布局与阈值推断。输入尺寸以模型本身为准。模型由用户放置（§6.1），或在用户确认后按内置清单自动获取（§6.2）；
- **WD14**：预处理与 SmilingWolf 的推理代码逐值一致（白底补成正方形、缩放到模型的输入尺寸、BGR，见 §6.1），实现在 `descrit-ml` 中，作为内置的标注提供方；
- **ONNX Runtime**：使用 `load-dynamic` 动态加载运行库，GPU 版本和 CPU 版本可以替换，不需要重新编译应用；构建期不下载、不链接原生库。
  - 动态库按以下顺序查找，第一个存在的普通文件生效；只按绝对路径加载，不用系统搜索路径（Windows 的 System32 自带旧版 `onnxruntime.dll`）：
    1. 配置 `ml.onnxruntime`（或 `--onnxruntime`）；
    2. 环境变量 `ORT_DYLIB_PATH`；
    3. `<data>/runtime/` 下的平台默认文件名（用户放置）；
    4. 托管的运行库 `<data>/runtime/managed/<版本目录>/`（自动获取安装的，§6.2）：**加载前**计算 SHA-256，与内置清单不符或无法读取时记一条警告、跳过，继续往下；
    5. 可执行文件所在目录下的同名文件。

    找到的文件加载失败（不是可用的动态库、版本过低等）时：显式指定的来源（1、2）报告失败，不再往下找——用户指定了它，悄悄换用别的会掩盖配置错误；隐式的来源（3、4、5）在进程状态没有被固定时（ort 只在加载成功后固定全局状态）记一条警告，继续试下一个来源，全部失败时报告第一个失败。托管运行库的判断（存在、是普通文件、哈希一致）跟随符号链接，扫描时的清单状态与查找用同一个判断；
  - `GET /api/models` 的 `runtime.origin` 为生效的那一项（`configured`、`env`、`data_dir`、`managed`、`exe_dir`），`runtime.verified` 只对核对通过的托管运行库为 true；
  - 运行库在进程内只加载一次（ort 的全局状态；Windows 上已加载的动态库被锁定，不能替换或删除）：已加载的运行库在进程内不会更换，新安装的托管运行库只在运行库仍不可用时立即生效（重新扫描时），否则在下次启动时生效；
  - 找不到或无法加载时，服务照常运行，只是推理不可用；
  - CUDA / DirectML / CoreML 执行提供方放在非默认的 `gpu` 编译特性后面，默认构建只有 CPU；
- **远程提供方**：LLM 提供方与区域提供方的配置、协议与图像传输见 §6.3，任务中的调用见 §5.1；
- **LLM 用途**：画面描述（看图写英文 NL 与片段链接，M4）、NL 删除与翻译（纯文本小模型即可，M5）、可选的一致性检查；
- **远程提供方的指纹**：`provider_version` 为 `<模型>@<revision>`：LLM 的 revision 由用户填写（如快照日期），区域提供方的由 `/info` 报告，没有时为 `-`。远程服务一般拿不到权重的哈希，换了权重而没有改 revision 时指纹不变。`params_hash` 是提示词（固定部分的版本与正文的 SHA-256，§6.4）、结构化输出方式、图像长边、最大输出 token、参考或查询的配置的规范化 JSON 的 SHA-256；资源自己的输入（tags、items）不进 `params_hash`。用于提议的去重，以及编译缓存（03 §8）。

### 6.1 模型目录与 manifest

- **目录**：`<models_dir>/<model_id>/`，`models_dir` 默认为 `<data>/models`。`model_id` 必须符合 `^[a-z0-9][a-z0-9._-]{0,63}$`，否则不注册（日志记一条）；符号链接的模型目录（含 Windows 的 junction）跳过。
- **扫描**：启动时扫描一次，`POST /api/models/rescan` 重新扫描。扫描只读 manifest 和标签表，不读模型文件内容。还没加载的模型在使用时会重新检查文件的大小与修改时间，有变化就重新扫描该目录；运行库仍不可用时，重新扫描也会重新查找运行库，放好动态库后不必重启。
- **manifest**（可选，`manifest.json`，`descrit.model.v1`）：

```json
{
  "schema": "descrit.model.v1",
  "name": "WD ViT Tagger v3",
  "task": "tagger",
  "architecture": "wd14",
  "files": {
    "model": { "path": "model.onnx", "sha256": "35f23693620b668f4d53fd3c62bf65e40af739bc52c7eb0fbc49258b58d065b6" },
    "tags":  { "path": "selected_tags.csv" }
  },
  "thresholds": { "general": 0.35, "character": 0.85 },
  "verbatim": "wd14-kaomoji",
  "source": { "url": "https://huggingface.co/SmilingWolf/wd-vit-tagger-v3", "revision": "7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f", "license": "apache-2.0" }
}
```

- **manifest 的解析**是严格的：
  - `schema`、`task`、`architecture` 必填，其余可选；`verbatim` 取 `"wd14-kaomoji"` 或 `"none"`；
  - 文件路径必须是 `/` 分隔的相对路径，不得含 `.`、`..`、`\`、`:`；解析到模型目录之外（例如指向目录外的符号链接）或不是普通文件时为 `file_rejected`；
  - 大小上限：manifest 1 MiB，标签表 64 MiB，模型 2 GiB。
- **没有 manifest 时**按 WD14 的默认值推断（`manifest: inferred`）：
  - 文件为 `model.onnx` 与 `selected_tags.csv`，阈值 general 0.35、character 0.85，使用 WD14 的颜文字名单；
  - name 取目录名，不校验 sha256。
- **sha256**：
  - 首次加载会话时计算。模型文件一次读入内存，校验后直接从内存创建会话，避免校验与加载之间文件被替换；
  - manifest 中写了 sha256 就校验，不符时为 `checksum_mismatch`；
  - `provider_version = <model_id>@<sha256 前 12 位>`。
- **标签表**：
  - CSV 表头为 `tag_id,name,category,count`；`category` 为 0（general）、4（character）、9（rating）；
  - 名称先清理再使用：删除逗号，控制字符视为空白，连续空白合并为一个空格，去掉首尾空白；清理后为空的行忽略；
  - rating 行必须正好是 `general`、`sensitive`、`questionable`、`explicit` 四个（顺序不限），直接映射为同名的 Descrit 分级，否则为 `tags_invalid`。
- **会话**：
  - 输入名、输出名和输入形状从会话中读取；
  - 输入为 NHWC、float32，高与宽相等时即为 `input_size`，不相等为 `load_failed`；
  - batch 固定为 1；
  - 输出长度必须等于标签表行数，否则为 `load_failed`。
- **预处理**与 SmilingWolf 的推理代码（wd-tagger Space 的 `prepare_image`，Pillow + numpy）逐值一致：
  1. 透明区域按 alpha 合成到白底；
  2. 以长边为边长补成正方形，白色填充，原图居中（偏移向下取整）；
  3. 边长不等于 `input_size` 时，按 Pillow BICUBIC 的定点算法缩放（`image` crate 的 CatmullRom 在锐利边缘处与 Pillow 相差可达 20，所以不用它）；
  4. 转为 BGR、float32，取值 0–255，不做归一化；形状 `[1, size, size, 3]`。
- **输出与阈值**：
  - 分数按标签表顺序排列（模型输出已是 sigmoid 概率）；rating 取四项中分数最高的；
  - 默认阈值为 general 0.35、character 0.85（SmilingWolf 推理 Space 的默认值，02 §4），每次运行可以覆盖；
  - 高于阈值的标签按别名解析、去重后至多保留 500 个，超出时保留置信度最高的，顺序不变。
- **测试推理**（`POST /api/models/{model_id}/test`）：
  - 不给 `asset_id` 时，用内置的 448×448 合成图（中性灰底加一个色块，只用来证明加载与推理可用）；
  - 返回加载耗时、推理耗时、执行提供方，以及高于默认阈值的前 50 个标签与 rating。
- **推荐模型** `SmilingWolf/wd-vit-tagger-v3`（Apache-2.0，revision `7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f`）：
  - 可以在 设置 · 模型 中一键获取（§6.2）；手动放置时把 `model.onnx`（378 536 310 字节，sha256 `35f23693620b668f4d53fd3c62bf65e40af739bc52c7eb0fbc49258b58d065b6`）与 `selected_tags.csv` 放进 `<data>/models/wd-vit-tagger-v3/`，不需要 manifest；
  - 选它的理由：ViT-B 的体量（约 9 500 万参数），在 CPU 上速度与质量的折中较好；同系列的 `wd-swinv2-tagger-v3`、`wd-eva02-large-tagger-v3` 同样能用，后者在 CPU 上慢得多。
- **自动获取**：服务端从不自动下载；运行库与模型可以由用户手动放置（见 README「开启 WD14 本地自动打标」），也可以在用户确认后按内置清单获取（§6.2）。
- **测试**：仓库与测试中不包含模型文件。需要真实模型的测试默认跳过，设置 `DESCRIT_TEST_MODEL_DIR`（模型目录）与 `ORT_DYLIB_PATH` 后才运行；真实下载的测试默认跳过，设置 `DESCRIT_TEST_REAL_FETCH=1` 后才运行（§6.2）。

### 6.2 自动获取

只有 `POST /api/models/catalog/{item_id}/fetch` 会下载，界面在调用前向用户确认来源、版本、大小与安装位置。

- **内置清单**（`descrit-ml` 的 `catalog`）：随 Descrit 版本固定版本、revision、大小与哈希，不跟随上游的最新版，`GET /api/models` 的 `catalog` 列出本平台的项：
  - 运行库 `onnxruntime-cpu`：NuGet 包 `Microsoft.ML.OnnxRuntime` 1.32.0（CPU 版，MIT），整个包下载后核对包的 SHA-512（与 nuget.org 的 `packageHash` 一致），再取出本平台的 `runtimes/<rid>/native/<文件名>` 并核对 SHA-256。清单覆盖 linux-x64、linux-arm64、win-x64、win-arm64、osx-arm64；其它平台没有运行库项；
  - 模型：SmilingWolf 的 `wd-vit-tagger-v3`（推荐）、`wd-swinv2-tagger-v3`、`wd-eva02-large-tagger-v3`（Apache-2.0），固定 revision，`model.onnx` 与 `selected_tags.csv` 都核对 SHA-256。
- **来源**：运行库为 NuGet v3 flat container（`<根地址>/microsoft.ml.onnxruntime/1.32.0/microsoft.ml.onnxruntime.1.32.0.nupkg`），模型为 Hugging Face 端点（`<端点>/SmilingWolf/<id>/resolve/<revision>/<文件>`，会重定向到 CDN）。按配置的顺序依次尝试（请求给出 `source` 时先试它），某个来源失败（网络、长度或哈希不符）就换下一个。只认内置的哈希，所以任何镜像都不会让未经核对的内容被安装。

```toml
[net]
# 不设置：用环境变量 HTTPS_PROXY / HTTP_PROXY / ALL_PROXY / NO_PROXY（及 Windows、macOS 的系统代理设置）；"none"：不用代理
# 代理可以是 http://、https://、socks5://（本机解析目标）或 socks5h://（由代理解析目标）
proxy = "http://127.0.0.1:7890"

[fetch]
# NuGet v3 flat container 的根地址，按顺序尝试；默认只有官方
nuget_sources = ["https://api.nuget.org/v3-flatcontainer"]
# Hugging Face 端点，按顺序尝试；默认只有官方。环境变量 HF_ENDPOINT 设置时排在最前（去重）
huggingface_endpoints = ["https://huggingface.co"]
```

  来源必须是 https，不带凭据、查询串与片段，主机不能是字面 IP 或 `localhost`（与下载时的 `PublicHttps` 一致，它们一定会被拦截），列表不能为空，否则启动时报配置错误；`HF_ENDPOINT` 不合法（含这类地址）时记一条警告后忽略（它也被其它工具使用）。解析到内网地址的域名在启动时看不出来，下载时被出站防护拦截：**内网镜像只能经代理使用**（经代理时由代理解析目标，见 §7）。出站 HTTP 客户端无法创建时（例如系统的根证书无法读取）服务照常运行，只是获取总是失败。
- **任务**：以 fetch 任务执行（resource_class 为 `net`，并发 2），任务项为要下载的文件，进度按字节计（`done` 为已在本地的字节数，含续传前已有的部分；`total` 为清单中的总字节数）；`eta_seconds` 按最近 10 秒的下载速率估计，超过 10 秒没有收到新数据（停滞）时为 null。同一清单项至多一个排队中或进行中的任务（在创建与重试的事务中检查）。
  - 全部来源都失败时任务 failed：至少一个来源下载到的内容与内置哈希不符为 `checksum_mismatch`，否则为 `network_error`；执行时安装位置已被占用为 `conflict`；本地写入失败为 `internal`；
  - 取消：立即中止下载（每收到一块检查一次），删除该任务的 staging，不可重试；
  - 失败：保留 staging，重试时从已下载的部分续传（HTTP `Range`；服务器不支持时从头下载）。续传得到的文件哈希不符时（前半段可能来自另一个来源），先从头再下载一次同一来源；
  - 关闭服务：中止正在下载的块，任务保持 running，下次启动续跑并从 `.part` 续传；启动时删除不属于排队中、进行中或失败的获取任务的 staging；托管目录中的其它版本只在当前版本已安装（哈希一致）时删除。已知限制：几个数据目录共用同一个 `models_dir`（配置 `ml.models_dir` 指向同一处）时，一个数据目录启动时会把另一个数据目录的活动任务的模型 staging 当作无主的删掉（那个任务已下载的部分丢失，进行中时可能失败，重试后从头下载）；
  - 已与清单一致时（托管的动态库哈希一致、模型目录为 installed）直接完成，不下载、不删除也不替换：双击产生的第二个任务、放置之后记为完成之前被终止的续跑都走这里；
  - 放置之后先重新扫描（与 `POST /api/models/rescan` 相同），再把任务记为完成，推送 `job.updated` 与 `settings.changed`：在扫描反映新的安装之前任务一直是活动的，同一清单项的新请求得到 409（`details.job_id`），之后得到 409（`details.state`），不会出现两次获取；
  - 任务的 `result`（版本、最后一个文件实际使用的来源、经网络下载的字节数、安装位置）只在完成（done）时给出，失败与取消时为 null；下载的字节数只计最后一次执行（不含续传前已有的部分，重试与重启后的续跑重新计数）。
- **staging 与放置**：下载的中间文件放在每个任务自己的 staging 目录中（与安装位置在同一文件系统，可以重命名）。放置只用「目标不存在时重命名」：Windows 上重命名不能替换已有的目录，已加载的动态库也不能删除，所以从不依赖替换，删除旧内容失败时只记日志。
  - 运行库：包下载为 `<data>/runtime/managed/.staging/<job_id>/package.nupkg.part`，核对 SHA-512 后用 zip 读出本平台的条目（解压后的大小不能超过清单中的大小），写到 staging 中并核对 SHA-256；原有的托管目录（damaged）先删除（不符的动态库不会被加载，所以没有被锁定），再把新目录重命名为 `<data>/runtime/managed/onnxruntime-1.32.0-cpu/`；最后尽力删除托管目录中的其它版本（例如 Windows 上仍被加载的旧版本会删除失败，启动时再试）；
  - 模型：逐个文件下载为 `<models_dir>/.descrit-staging/<job_id>/model/<文件>.part`，核对 SHA-256 后改名（续跑时重新计算已核对的文件的哈希，一致才复用）；全部完成后写 `manifest.json`（`files.model` 与 `files.tags` 都带 sha256，阈值 0.35 / 0.85，`verbatim: wd14-kaomoji`，`source` 为上游页面、revision 与许可，不随所选镜像变化），再重命名为 `<models_dir>/<model_id>`。目标是 damaged 的模型目录时，先把原目录移到 staging 中，放入新的之后再删除；目标被别的内容占用时任务失败（`conflict`），下载的部分保留。
- **状态**（扫描时计算；排队中或进行中的任务叠加为 `fetching`）：
  - 运行库：托管目录不存在为 `not_installed`；动态库的 SHA-256 与清单一致为 `installed`；不一致或缺失为 `damaged`；
  - 模型：安装位置不存在为 `not_installed`；是模型目录、`manifest.json` 中 `files.model.sha256` 等于清单中的值（manifest 不合法时也尽量读出这个值）时，模型为 `files_missing`、`file_rejected`、`manifest_invalid`、`tags_invalid` 或 `checksum_mismatch` 为 `damaged`，否则为 `installed`；其余（手动放置的模型目录、符号链接、文件）为 `present`，不覆盖，不能获取。
- **出站防护**见 §7。真实下载的测试默认跳过：设置 `DESCRIT_TEST_REAL_FETCH=1` 时获取真实的运行库与 `wd-vit-tagger-v3`（可以用 `HF_ENDPOINT` 与代理环境变量），之后测试推理。

### 6.3 远程提供方

在设置中配置，保存在数据库中（凭据只按名称引用，明文在 §7 的加密文件中）：

```sql
CREATE TABLE llm_providers (
  name         TEXT PRIMARY KEY,          -- 创建后不能改：它是标注提供方 id 的一部分
  config_json  TEXT NOT NULL,             -- 协议、base_url、凭据名、并发数、超时、已启用的模型及其参数
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL
);
CREATE TABLE region_providers (
  name         TEXT PRIMARY KEY,
  config_json  TEXT NOT NULL,             -- base_url、凭据名、并发数、超时、图像长边
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL
);
```

- **LLM 提供方**是一个端点：协议（`openai` 或 `anthropic`）、base_url、凭据、并发数（1–32，默认 2）、超时（10–600 秒，默认 120）。其下是**已启用的模型**（至多 64 个，只保存启用的），每个模型有上游的模型 id、模型 key（提供方内唯一，创建后不能改；省略时由模型 id 推导）与自己的参数：结构化输出方式（`json_schema`、`json_object`、`none`）、最大输出 token（默认 4096）、图像长边（默认 1568，高分辨率模型可以调到 2576）、revision。
  - 每个启用的模型是一个标注提供方 `llm:<提供方>/<模型 key>`：自动填充、提议的替代与去重都按它，不同模型的提议互不替代；
  - 同一提供方的模型共用连接参数、凭据与并发上限（服务的限流通常按端点或 key 计）；
  - 设置中可以列出端点上的模型（同步调用，不保存）再勾选启用，端点不支持列出时手动添加；每个模型可以单独测试（带内置测试图的一次请求，报告图像输入与 JSON 输出是否可用）；
- **区域提供方**：base_url、凭据、并发数（1–16，默认 2）、超时（5–600 秒，默认 60）、图像长边（默认 1280）。一个端点一个模型，由服务自己在 `/info` 中报告；标注提供方为 `region:<名称>`；
- base_url 按 `ConfiguredEndpoint` 访问（§7）：可以是 http、loopback 与私网地址。被自动填充引用的提供方与模型不能删除，被提供方引用的凭据不能删除。

**两种 LLM 协议**：

| | OpenAI 兼容 | Anthropic |
| --- | --- | --- |
| 端点 | `POST {base}/chat/completions`、`GET {base}/models` | `POST {base}/v1/messages`、`GET {base}/v1/models`（base 不含 `/v1`） |
| 鉴权 | `Authorization: Bearer <凭据>`；没有凭据时不发 | `x-api-key: <凭据>`，`anthropic-version` 为代码中的常量 |
| 图像 | `image_url` 块，data URL，不发 `detail` | `image` 块（base64），图像在文字之前 |
| 结构化输出 | `json_schema` → `response_format` 的 json_schema（strict）；`json_object` → `{type: json_object}`；`none` 不发 | `json_schema` → 结构化输出；`none` 只靠提示词；不支持 `json_object`（保存时 400） |
| 长度 | `max_tokens`，不流式 | `max_tokens`（必填） |
| 不发送 | `temperature`、`seed`、`top_p` | `temperature`、`top_p`、`top_k`、assistant 预填（新版本 API 与新模型会拒绝） |
| 截断 / 拒绝 | `finish_reason = length` / `message.refusal` 非空或 `finish_reason = content_filter` | `stop_reason = max_tokens` / `stop_reason = refusal` |
| 内容 | `choices[0].message.content` | 拼接所有 `text` 块（thinking 块不参与解析，只记入调用记录，§6.5） |

两边共用一份输出 schema，写成两者都接受的子集：每个对象写 `additionalProperties: false`，不用长度与数值约束，解析之后再校验。回复的解析是宽容的（去掉开头的 think 块与代码围栏，取第一个 `{` 到最后一个 `}`，未知字段忽略）；无效时追问修复一次。system 消息由可编辑的预设正文与固定的输出约定组成，版本规则见 §6.4。

**画面描述**：模型看图写英文描述（内置预设要求 1–4 句、至多 120 词，用户预设可以改变这些要求，§6.4）；随图以文字给出参考词条（角色、可定位、其它一般词条，按勾选与数量上限）与参考区域（基准与本次区域定位的条目，坐标为相对于发送图像的 0–1000 整数），要求提到它们时沿用给出的写法，并对每个这样的短语给出 `{text, terms, region}`。Descrit 在 NL 中确定性地对齐这些短语，得到 `nl_links`（01 §2.2）：按返回顺序单调查找原文（原样 → 逐字符简单小写 → 空白规范化），引用按名称或别名解析，交叉的丢弃；再按词条的表面形式补上模型没有标出的链接（`origin: surface`）。丢弃的数量是自动填入门槛的输入（02 §4.2）。

**区域协议** `descrit.region.v1`（完整定义见 `contracts/region-provider.yaml`）：`GET /info` 报告协议、模型、revision 与一次至多的查询数；`POST /locate` 带一张图片与一组查询（固定查询 watermark、text、border，自定义查询，本资源的可定位词条，按这个顺序截断到 `max_queries`），返回每个查询的状态、框（相对于发送图像归一化的 `[x_min, y_min, x_max, y_max]`）、点与识别出的文字。每张图片只调用一次 `locate`。框按原图尺寸换算为基准坐标（abs_centralized，yxyx）：`[y_min·H − H/2, x_min·W − W/2, y_max·H − H/2, x_max·W − W/2]`，保留两位小数；越界、退化与过小的框丢弃并计数；同一查询中 IoU ≥ 0.9 的框只留第一个；同一等价类或表面形式相同的可定位词条（传递地）合并为一个查询；运行参数 `merge_related` 开启时，来自「一个比另一个泛」的两个词条查询（经由词表的蕴含，或查询文字只多出开头的颜色修饰词）、IoU ≥ `overlap_iou`（默认 0.8）的框按连通分量合并到分量中唯一最具体的查询，没有唯一最具体者的分量与重叠的兄弟查询只标记、不合并（兄弟可以一起并入比两者都具体的查询；规则见契约 `RegionRun`）；合并之前的跨查询重叠对记入 `ItemsSignals.overlap_pairs` 供评估；合并的条目位于分量中最先出现的框的位置，每张图片至多 64 个条目（按这个顺序截去，并入被截去条目的框计为丢弃）。分数可以为 null：不伪造置信度。

**图像传输**：

1. 每个资源只解码一次（`ImageDecoder::decode_scaled`：按 EXIF 校正，只缩小，长边取本任务各远程 run 的图像长边上限的最大值），区域与描述共用，各步再缩小到自己的上限；不同资源之间不缓存。WD14 仍走原来的路径，结果与单独运行时完全一致；
2. 透明区域合成到白底，编码为 JPEG：先用质量 90；超过 3.5 MiB（base64 后约 4.7 MB，低于常见网关 5 MB 的单图上限）时依次改用 80、70；仍然超过时每次把长边乘以 0.8 再编码；
3. 实际发送的宽、高与字节数记进提议，图像的清单与 sha256 记进调用记录（§6.5）。内存上限约为批大小 × 长边² × 4 字节（批 16、长边 2576 时约 420 MB）。

### 6.4 提示词

画面描述的 system 消息由两部分依次连接而成：

```text
system = 预设的正文 + "\n" + 输出约定
```

- **预设的正文**：用户可以编辑（设置 · LLM 提示词）。内置预设的正文是描述的要求：客观地描述看得见的内容、句数与字数、不猜作者与出处、参考的 JSON 是什么、提到参考时沿用给出的写法、参考不必都提到；
- **输出约定**：由 Descrit 固定附加，只读：为表达参考的短语给出链接，与画面明显矛盾的参考词条写进分歧，只回复给定形状的 JSON 对象。界面在正文下方灰显它，让用户看到完整的 system 消息；
- **其余都不可编辑**：user 消息（图像，然后是 `References:` 与参考的 JSON）的格式、输出 schema、回复的解析规则与参考的选择规则；
- **修复轮的追问**与预设无关：回复被截断或 NL 过长时只要求写短一些（keep it shorter），不写死字数，因为预设可以要求更长的描述。

用内置预设组装出的 system 消息与原来的 `desc.v1` 逐字相同，由金样测试保证。组装是 domain 中的纯函数：快照中的正文加上固定的输出约定。

**版本**：

- 固定部分（输出约定、user 消息的格式、修复轮的追问、输出 schema、解析与参考的选择规则）带版本号 `prompt_version`，现在为 `desc.v2`，任何一项改变都换新的版本号；
- 正文以 SHA-256 标识，按规范化之后的 UTF-8 计算（换行统一为 LF，去掉首尾空白）；
- `params_hash` 中的提示词为 `{prompt_version, prompt_sha256}`：只看正文的内容，不看预设的 id、名称与版本号。改名不改变参数，内容相同即参数相同，「已拒绝的不再提出」（02 §4.2）照常按内容生效。

**预设与版本**：

- 预设按**用途**分组，以便以后扩展。目前只有 `acquire.description`（采集中的画面描述）；以后用到 LLM 的功能各自新增一种用途，各有自己的内置预设、输出约定与 `prompt_version`；
- **内置预设**：每种用途一个，id 为 `builtin:<用途>`，名称为「默认」，只读，不存进数据库。正文来自程序，只有版本 1；升级 Descrit 时正文可能改变，版本号不变而 sha256 随之变化；
- **用户预设**：id 为 ULID；名称 1–64 个字符，同一用途中唯一（含内置预设的名称）；正文 1–8000 个字符。版本从 1 起递增、不可变；保存的正文与最新版本完全相同时不产生新版本。可以改名、删除（连同全部版本），版本不能单独删除；
- 「从内置预设开始」由前端完成：读取内置正文，作为新的用户预设的初始内容，不需要专门的复制接口。

**引用与生效**：

- 运行标注时，画面描述的 run 带可选的 `prompt: {preset, version}`：version 为整数（固定某一版）或 null（跟随最新）；省略时用内置预设。提交时校验预设与版本存在，不存在时返回 400；
- **每次开始执行**（首次、重试、重启后续跑）时解析为具体的版本与正文，记入本次执行的快照，规则与提供方的配置相同（§5.1）；正在执行的任务不受预设的修改与删除影响。开始执行时预设已被删除：任务整体失败，错误码为 `prompt_not_found`，不可重试（预设的 id 不会再出现，需要重新运行标注并选择其它预设）；
- **记录**：nl 提议的运行记录中记 `{preset, version, sha256}`，接口以 `NlProposal.prompt` 返回，并补上预设现在的名称（预设已删除时为 null，界面改为显示哈希的前 8 位）；调用记录（§6.5）中有完整的 system 消息与正文的长度。

```sql
CREATE TABLE prompt_presets (                -- 只有用户预设；内置预设来自程序
  id          TEXT PRIMARY KEY,              -- ULID
  purpose     TEXT NOT NULL,                 -- 'acquire.description'
  name        TEXT NOT NULL,                 -- 同一用途中唯一（含内置预设的名称）
  created_at  TEXT NOT NULL,
  updated_at  TEXT NOT NULL,                 -- 改名或保存新版本时更新
  UNIQUE (purpose, name)
);
CREATE TABLE prompt_versions (               -- 删除预设时一并删除；版本不能单独删除
  preset_id    TEXT NOT NULL REFERENCES prompt_presets(id),
  n            INTEGER NOT NULL,             -- 从 1 起递增，不可变
  body         TEXT NOT NULL,                -- 规范化之后的正文
  body_sha256  TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  PRIMARY KEY (preset_id, n)
);
```

### 6.5 调用记录

标注任务中，每个资源的每个远程步骤（区域定位 `region`、画面描述 `description`）保存一条调用记录：当时实际发出了什么、收到了什么，用于排查提示词、模型与适配器的问题。WD14 是本地推理，没有调用记录。

- **摘要**：任务与任务项、提供方、`provider_version`、`params_hash`、开始与结束时间、结果（ok / failed / cancelled，失败时带任务项的错误），以及这一步产生的提议（审核面板据此从提议找到它的记录）；
- **每次 HTTP 尝试**按时间顺序列出，包括传输重试（§5.1）与描述的修复轮，类型分别为 initial / retry / repair：
  - **请求**：方法与 URL（base_url 加路径，不含凭据）；请求体与发出的字节逐一对应，只是每张图像的数据所在的 JSON 字符串整个换成占位 `{"$image": <序号>}`（OpenAI 兼容为 `image_url.url` 的整个 data URL，Anthropic 为 `source.data`，区域提供方为 `image.data`）。另有发送图像的清单：序号、media_type、宽高、字节数、sha256 与长边上限；同一张图像在多次尝试中重复发送时只列一次。**不记录请求头**，凭据不出现在记录的任何地方；
  - **回复**：HTTP 状态或传输错误的说明、耗时、回复体原文（按 UTF-8 宽容解码）；
  - **提取**（只用于 LLM，便于查看）：正文（OpenAI 兼容取 `choices[0].message.content`，Anthropic 取全部 text 块）、思考链（OpenAI 兼容服务的 `reasoning_content` 或 `reasoning`，Anthropic 的 thinking 块）、结束原因、用量，以及解析的结论（可用、拒绝，或无效的原因，如 `not_json`、`truncated`）。正文中内联的 `<think>…</think>` 由前端高亮，后端不改原文；
- **提示词**：描述步骤另记所用的预设、版本、正文的 sha256 与长度，界面据此在 system 消息中分开正文与输出约定；
- **上限**：每次的回复体、提取出的正文与思考链各至多 256 KiB，超出时截断并标记；整条记录（未压缩的 JSON）至多 2 MiB，超出时从最早的尝试起依次截短回复体，仍然超出时再截短思考链，并标记。存储时用 deflate 压缩（工作区已有的 flate2）；
- **保留**：每个资源的每一步只保留最近一次，任何任务重新运行这一步都整条替换。资源被清除时一并删除，任务被移除不影响。任务视图中某一项的记录已被之后的运行覆盖时，接口给出新记录所属的任务，界面提示「已被之后的运行覆盖」；
- **端口**：`LlmClient::chat` 与 `RegionClient::locate` 无论成功还是失败，都交回本次调用的尝试记录，由 `descrit-llm` 的传输层逐次收集（图像也在这里换成占位）。端口仍然不认识用途；
- **写入**：每项每步发出第一个 HTTP 请求之后，在这一步结束时（含失败与取消）写入，与这一项写提议在同一个写事务中，或紧随其后的短事务；不让写事务跨越网络调用（§5.1），压缩在事务之外完成。这一项整体失败、什么结果都不写时，调用记录照常写入；一个请求都没有发出就结束的不写入，也不替换已有的记录；
- **替换的追踪**：新记录替换旧记录时，在 `annotation_call_replacements` 中记下被替换的 (任务, 任务项, 步骤) 与替换它的任务，任务页据此精确显示「已被之后的运行覆盖」，不依赖任务的创建时间；
- **摘要不解压**：列表接口需要的摘要字段单独存成一小段未压缩的 JSON，只有读取完整记录时才解压正文；
- **发送的图像不存本体**：记录中保存生成它的预处理参数（解码时的长边、这一步的长边上限；方向取自原图的 EXIF），查看时用资源的原图按同样的步骤（§6.3 的图像传输：EXIF 校正、两次只缩小、白底合成与 JPEG 编码）重新生成，再与记录的 sha256 比对；不一致时照常返回图像并在响应头中标明，界面提示「与当时发送的不一致」。这样不占存储，也能直观看到方向、缩放等问题。

```sql
CREATE TABLE annotation_calls (
  asset_id    TEXT NOT NULL REFERENCES assets(asset_id),   -- 资源被清除时一并删除
  step        TEXT NOT NULL CHECK (step IN ('region','description')),
  call_id     TEXT NOT NULL UNIQUE,          -- ULID，每次写入新生成
  job_id      TEXT NOT NULL,                 -- 不引用 jobs：任务被移除后记录保留
  item_key    TEXT NOT NULL,
  provider    TEXT NOT NULL,
  started_at  TEXT NOT NULL,
  status      TEXT NOT NULL CHECK (status IN ('ok','failed','cancelled')),
  summary     TEXT NOT NULL,                 -- 摘要（未压缩的 JSON），列表接口只读它
  body        BLOB NOT NULL,                 -- 压缩后的完整记录（JSON）
  PRIMARY KEY (asset_id, step)               -- 每个资源每一步只保留最近一次
);

CREATE TABLE annotation_call_replacements (
  job_id         TEXT NOT NULL,              -- 被替换的记录所属的任务与任务项
  item_key       TEXT NOT NULL,
  step           TEXT NOT NULL,
  asset_id       TEXT NOT NULL REFERENCES assets(asset_id),
  replaced_by    TEXT NOT NULL,              -- 替换它的记录所属的任务（之后再被替换时改为最新的）
  PRIMARY KEY (job_id, item_key, step)
);
CREATE INDEX annotation_call_replacements_asset ON annotation_call_replacements (asset_id, step);
```

## 7. 安全

- **访问控制**：桌面形态使用每次启动随机生成的 token；服务器形态使用配置的 token。所有 API 都校验 token，防止本机其它网页通过 DNS rebinding 访问；
- **出站请求防护**（`descrit-net`，所有出站 HTTP 都经过它）：每个请求带一个策略：
  - `PublicHttps`（下载公开内容，如 §6.2 的获取）：只允许 https；目标为字面 IP 或 `localhost` 时拒绝；域名经自定义解析器解析，过滤掉非公网地址（loopback、私网、链路本地、CGNAT、`192.0.0.0/24`、文档地址 `2001:db8::/32`、唯一本地、组播、未指定、IPv4 映射与转换的 IPv6、本地使用的 NAT64 等）后**只连接剩下的地址**（不是先检查再让 HTTP 库自己解析，防 DNS rebinding）；重定向至多 5 次，每一跳按同一策略重新检查。基准测试网段 `198.18.0.0/15` 不拦截：Clash 等代理软件的 fake-ip 模式把域名解析到这个网段再由本机透明代理接管，拦截它会让这类环境中的下载全部失败，而它不会路由到内网服务；
  - `ConfiguredEndpoint`（用户配置的服务端点：LLM 提供方与区域提供方，可以是本地或内网的服务）：只允许这个 origin（可以是 http、loopback、私网），仍拦截链路本地（含云元数据地址）、组播与未指定地址，不跟随跨 origin 的重定向；
  - 经代理的请求由代理解析目标，只能检查主机名与字面 IP；`socks5://` 代理由本机解析目标，同样经上面的解析器过滤；代理本身的地址不受过滤；
  - 响应体长度以预期的长度为上限（超出立即中止，不写入超出的部分）；连接超时 15 秒，读空闲超时 60 秒；
  - TLS 只用 rustls（加密后端为 ring），根证书来自操作系统的信任库，不用 OpenSSL / native-tls；
  - 测试中的本地 http 服务器只能经 Rust 的测试接口放行，没有对应的配置项；
- **凭据**：两种形态都存在加密文件 `<data>/secrets.bin` 中（权限 0600；版本字节 + nonce + ChaCha20-Poly1305 加密的 JSON；先写临时文件、fsync，再重命名，Unix 上随后 fsync 所在目录），不进 SQLite；系统钥匙串以后再加。Windows 上不单独设置 ACL，文件继承所在目录的权限，数据目录应只有当前用户能访问；
  - 密钥按优先级取自：环境变量 `DESCRIT_SECRET_KEY`（base64 编码的 32 字节）；配置项 `secret_key_file`；自动生成的 `<data>/secret.key`（0600）。用自动生成的密钥时启动记一条警告：密钥与数据在同一目录，服务器形态建议用前两种；Unix 上已有的 `secret.key` 或 `secret_key_file` 的权限宽于 0600（组或其他用户有任何权限）时，启动也记一条警告；
  - 无法解密时拒绝启动，给出明确的错误（与 schema 版本不一致时相同）：静默丢弃会丢掉其它凭据；
  - 只写：接口不返回明文，日志与错误信息中不出现。提供方与插件都只能按名字引用凭据，由核心注入请求，读不到明文；
- **日志**：不记录密钥；URL 先脱敏再记录（去掉 userinfo、查询串与片段，例如 CDN 重定向地址中的签名参数），代理 URL 中的凭据同样不记录。

## 8. 平台验证（M0 的准入条件）

正式开发前，需要先在 WebView2、WKWebView、WebKitGTK 三个平台上分别完成：

- 10 万张缩略图虚拟网格的滚动性能测试；
- 大图缩放与 bbox 叠加层的交互测试；
- （为 v2 视频预研）常见编码视频的播放测试。

如果 WebKitGTK 的表现不可接受，Linux 用户默认改用服务器形态 + 浏览器。
