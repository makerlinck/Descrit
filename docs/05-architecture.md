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
| LLM / VLM | HTTP 客户端 | OpenAI 兼容协议为主，另支持 Anthropic、Gemini；本地服务或远程 API 由用户配置 |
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
| | `descrit-llm` | LLM HTTP 客户端（实现文本端口、视觉端口） | app、domain、net |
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
   - 编译中的非确定步骤（NL 删除、翻译）通过 `LlmText` 端口调用，结果经缓存端口持久化（I4）；
4. **时间与 ID 也是端口**（`Clock`、`IdGen`）：测试和编译重放可以得到确定的结果；
5. **事务**：用例通过存储端口的事务句柄完成一次写入，一个用例对应一个事务；不引入通用仓储或工作单元框架；
6. **不做的样板**：领域类型可以直接序列化；只有 HTTP 的数据形状确实和领域类型不同时，才在 `descrit-api` 里写单独的结构。

### 2.3 主要端口

| 类别 | 端口 |
| --- | --- |
| 存储 | 资源、基准（含 `BaselineCommitter`）、提议（`ProposalSink`）、词表与实体、集合与快照、数据集与构建、产物缓存、事务句柄 |
| 内容 | `Cas`（读写原始字节）、`Thumbnailer` |
| 外部能力 | `Annotator`、`Importer`、`ExportSink`（导出布局是 domain 的纯函数，端口只负责把文件写到目录或 zip 流）、`RuleEngine`、`LlmText`、`Embedder` |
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
│ 站点 / 外部模型服务   │   │ LLM / VLM 服务               │
│ （插件适配，含 Python）│   │ llama.cpp / Ollama / vLLM / API │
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
  runtime/                        ONNX Runtime 动态库（用户放置，见 §6）
  plugins/<plugin_id>@<version>/manifest.json, main.js
```

- **导入**：v1 统一复制进 CAS，保证资源不可变。后续可以在同一文件系统上改用硬链接；
- **导出**：图片一律**复制**，不用硬链接：编辑导出的文件不能改动 CAS（I5）。服务器目录导出只写到导出根目录之内（`<data>/exports/` 与配置的 `export_roots`），目标目录必须不存在或为空；也可以以 zip 流式下载，不在服务器上落盘；
- **编译产物、修补与基准文档**存在 `blobs` 表里，不单独落盘；
- **备份**：SQLite 在线备份 API + CAS 目录。CAS 只追加，适合用 rsync 做增量备份；
- **数据交换**：只有一种格式，即基准包（JSONL 格式的基准与来源，可选附带资源文件），用于在实例之间搬运数据。1.0 前只保证同一版本之间可用。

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

- **资源类并发上限**：`gpu` 为 1，模型常驻、按 LRU 卸载；`cpu` 为核数 − 1；`net` 按目标主机限速；`llm` 按提供方配置的并发数；
- **取消**：核心任务每处理完一项就检查一次取消标记；插件靠 QuickJS 中断处理器；正在进行的出站 HTTP 直接中止；
- **崩溃恢复**：重启时把 `running` 状态的任务改回 `queued`。由于 `job_items` 逐项记录，而写基准又经过 revision 校验，重跑不会重复写入；
- **实时事件**：任务进度、基准变更、新开 issue 都通过 WebSocket 推送给前端。

## 6. 推理与 LLM

- **模型注册表**：每个模型目录可以带一份 `manifest.json`，内容包括任务类型、文件及其 sha256、标签表、默认阈值、来源与许可；没有 manifest 的目录按 WD14 的默认布局与阈值推断。输入尺寸以模型本身为准。目前不自动下载模型，由用户放置（§6.1）；
- **WD14**：预处理与 SmilingWolf 的推理代码逐值一致（白底补成正方形、缩放到模型的输入尺寸、BGR，见 §6.1），实现在 `descrit-ml` 中，作为内置的标注提供方；
- **ONNX Runtime**：使用 `load-dynamic` 动态加载运行库，GPU 版本和 CPU 版本可以替换，不需要重新编译应用；构建期不下载、不链接原生库。
  - 动态库按配置、`ORT_DYLIB_PATH`、`<data>/runtime/`、可执行文件所在目录的顺序查找，只按绝对路径加载，不用系统搜索路径（Windows 的 System32 自带旧版 `onnxruntime.dll`）；
  - 找不到或无法加载时，服务照常运行，只是推理不可用；
  - CUDA / DirectML / CoreML 执行提供方放在非默认的 `gpu` 编译特性后面，默认构建只有 CPU；
- **LLM 提供方配置**：base_url、协议、模型、凭据引用、并发数、超时；
- **LLM 用途**：VLM 标注（产出英文提议）、NL 删除与翻译（纯文本小模型即可）、可选的一致性检查；
- **提供方指纹**：模型 id + 服务端返回的模型 digest（能拿到时）+ prompt 版本 + 参数，用于编译缓存（03 §8）。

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
  - 把 `model.onnx`（378 536 310 字节，sha256 `35f23693620b668f4d53fd3c62bf65e40af739bc52c7eb0fbc49258b58d065b6`）与 `selected_tags.csv` 放进 `<data>/models/wd-vit-tagger-v3/`，不需要 manifest；
  - 选它的理由：ViT-B 的体量（约 9 500 万参数），在 CPU 上速度与质量的折中较好；同系列的 `wd-swinv2-tagger-v3`、`wd-eva02-large-tagger-v3` 同样能用，后者在 CPU 上慢得多。
- **不自动下载**：下载需要 HTTPS 客户端与 TLS 依赖，还需要出站防护（§7），所以运行库与模型目前由用户手动放置（见 README「开启 WD14 本地自动打标」）。
- **测试**：仓库与测试中不包含模型文件。需要真实模型的测试默认跳过，设置 `DESCRIT_TEST_MODEL_DIR`（模型目录）与 `ORT_DYLIB_PATH` 后才运行。

## 7. 安全

- **访问控制**：桌面形态使用每次启动随机生成的 token；服务器形态使用配置的 token。所有 API 都校验 token，防止本机其它网页通过 DNS rebinding 访问；
- **出站请求防护**：沿用 tagger-hub `net_guard` 的思路：默认拦截私网与 loopback 地址（明确允许的除外），校验重定向，限制响应大小和下载时长；
- **凭据**：桌面形态存系统钥匙串（keyring crate），服务器形态存加密文件。插件只能按名字引用凭据，由核心注入请求，插件读不到明文；
- **日志**：不记录密钥，URL 先脱敏再记录。

## 8. 平台验证（M0 的准入条件）

正式开发前，需要先在 WebView2、WKWebView、WebKitGTK 三个平台上分别完成：

- 10 万张缩略图虚拟网格的滚动性能测试；
- 大图缩放与 bbox 叠加层的交互测试；
- （为 v2 视频预研）常见编码视频的播放测试。

如果 WebKitGTK 的表现不可接受，Linux 用户默认改用服务器形态 + 浏览器。
