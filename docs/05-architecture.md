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

## 2. 代码结构

```text
descrit/
  crates/
    descrit-domain    领域类型、规范化、校验、坐标与仿射变换（纯逻辑，不做 IO）
    descrit-store     SQLite 仓储与 schema 初始化、CAS、缩略图缓存
    descrit-compile   编译管线：确定性步骤、NL 删除调用、检查
    descrit-jobs      持久任务队列、调度、资源类
    descrit-ml        ort 推理：WD14、嵌入；模型注册表
    descrit-llm       LLM 协议客户端与提供方指纹
    descrit-plugins   QuickJS 宿主、权限、插件包管理
    descrit-core      组装以上模块，对外提供应用服务 API
    descrit-server    axum：HTTP + WebSocket
    descrit-desktop   Tauri 壳：进程内加载核心，监听本地端口
  web/               前端
  plugins-sdk/       插件 TypeScript 类型定义与示例
```

依赖方向：`domain` ← `store` / `compile` / `ml` / `llm` / `plugins` ← `jobs` ← `core` ← `server` / `desktop`。`domain` 不依赖任何 IO crate。

## 3. 进程模型

```text
┌───────────── 前端（同一份 Web 代码）─────────────┐
│  Tauri webview（桌面）     │   浏览器（服务器形态） │
└──────────────┬───────────────────────────────────┘
               │ HTTP + WebSocket；缩略图与原图走 HTTP（支持 Range）
┌──────────────▼───────────────────────────────────┐
│ descrit-core（桌面：Tauri 进程内；服务器：独立进程）  │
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
  cache/thumbs/<sha256>_<size>.webp
  exports/<export_id>/
  models/<model_id>/manifest.json, model.onnx, tags.csv
  plugins/<plugin_id>@<version>/manifest.json, main.js
```

- **导入**：v1 统一复制进 CAS，保证资源不可变。后续可以在同一文件系统上改用硬链接；
- **导出**：优先使用硬链接，跨文件系统时退回复制；
- **编译产物与基准文档**存在 `blobs` 表里，不单独落盘；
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

- **模型注册表**：每个模型目录带一份 `manifest.json`，内容包括 id、任务类型、文件及其 sha256、标签表、输入尺寸、默认阈值；
- **WD14**：预处理沿用 tagger-hub `ml/tagger.py` 的做法（白底补成正方形、缩放到 448、BGR），实现在 `descrit-ml` 中，作为内置的标注提供方；
- **ONNX Runtime**：使用 `load-dynamic` 动态加载运行库，GPU 版本和 CPU 版本可以替换，不需要重新编译应用；
- **LLM 提供方配置**：base_url、协议、模型、凭据引用、并发数、超时；
- **LLM 用途**：VLM 标注（产出英文提议）、NL 删除与翻译（纯文本小模型即可）、可选的一致性检查；
- **提供方指纹**：模型 id + 服务端返回的模型 digest（能拿到时）+ prompt 版本 + 参数，用于编译缓存（03 §8）。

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
