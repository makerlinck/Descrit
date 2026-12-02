# 06 · 插件

## 1. 原则

- 插件用 JS/TS 编写，运行在**核心**里（QuickJS），不在 webview 里。这样桌面和服务器两种形态行为完全一致，后台任务也不依赖窗口；
- 插件只做胶水逻辑：调用 API、解析站点数据、转换格式、表达规则。重计算放在核心（ort）或外部服务里；
- **插件不能写基准**（I6）。标注插件只能产出提议；编译规则插件只能返回删除集合；
- 内置功能（本地导入、WD14、文件夹导出、MOSS 导出）也实现同一套扩展点接口，这样插件接口从第一天起就有真实的使用者。

## 2. 插件包

```text
my-plugin/
  manifest.json
  dist/main.js        esbuild 打包成的单文件 ES module（npm 依赖必须是纯 JS）
```

```json
{
  "id": "danbooru",
  "version": "0.1.0",
  "api": "descrit.plugin.v1",
  "name": "Danbooru 导入",
  "contributes": {
    "importers":  [{"id": "posts", "title": "按标签搜索导入", "params_schema": {"type": "object"}}],
    "annotators": [],
    "rules":      [],
    "exporters":  []
  },
  "permissions": {
    "hosts": ["danbooru.donmai.us", "cdn.donmai.us"],
    "credentials": ["danbooru"]
  },
  "config_schema": {"type": "object", "properties": {"rate_limit_per_sec": {"type": "number", "default": 1}}},
  "limits": {"memory_mb": 64, "call_timeout_ms": 30000}
}
```

- 安装时按 `permissions` 请求用户授权；之后升级时如果权限有扩大，需要重新授权；
- 每个插件在溯源时记为 `plugin:<id>@<version>#<main.js 的 sha256>`；
- 升级插件会安装新版本，旧版本保留，用于溯源和复现；
- 1.0 前插件 API 不保证跨版本兼容，核心升级后插件需要按新 API 修改（见 README §7）；
- v1 只支持从本地目录或 zip 安装，不做插件市场。

## 3. 宿主 API

```ts
declare namespace descrit {
  /** 只允许访问 manifest.hosts 中的主机；经过 net_guard 检查 */
  function fetch(req: HttpRequest): Promise<HttpResponse>;

  /** 引用资源字节，由核心流式发送，不进入 JS 内存；可要求先缩放或转码 */
  function assetBody(assetId: string, opts?: { maxSide?: number; format?: "jpeg" | "png" | "webp" }): AssetBody;

  const log: { info(...a: unknown[]): void; warn(...a: unknown[]): void; error(...a: unknown[]): void };
  const progress: { report(done: number, total?: number, note?: string): void };
  /** 插件私有的键值存储，例如分页游标、站点会话状态 */
  const kv: { get(key: string): Promise<unknown>; set(key: string, value: unknown): Promise<void> };
  /** 用户按 config_schema 填写的配置，只读 */
  const config: Readonly<Record<string, unknown>>;

  /** 坐标换算辅助函数：转换到 abs_centralized + yxyx */
  const bbox: {
    fromNormalizedXYXY(b: [number, number, number, number], size: Size): BBox;
    fromPixelXYXY(b: [number, number, number, number], size: Size): BBox;
    fromNormalized1000YXYX(b: [number, number, number, number], size: Size): BBox;
  };
}

interface HttpRequest {
  url: string;
  method?: string;
  headers?: Record<string, string>;
  body?: string | Uint8Array | AssetBody | Multipart;
  /** 按名字引用凭据：核心按凭据定义注入请求头或查询参数，插件读不到明文 */
  credential?: string;
}
```

## 4. 扩展点

```ts
/** 导入源：产出候选，由核心负责下载、哈希、去重、写来源记录 */
export interface Importer {
  discover(params: unknown, ctx: Ctx): AsyncIterable<ImportCandidate>;
}
/**
 * 不同图站携带的元信息不同（标签分类、分级、画师、来源链接、评分、原始哈希……），
 * 由每个站点的**适配器**统一转换成下面的候选结构：内置常见站点的适配器，其余由插件提供。
 * 核心只认这个结构，不认识任何具体站点。
 */
interface ImportCandidate {
  download: { url: string; headers?: Record<string, string>; credential?: string };
  source: { site?: string; url?: string; externalId?: string; author?: string; license?: string; raw?: unknown };
  /** 来源自带的元信息，作为 provider = source:<id> 的提议 */
  proposals?: { tags?: string[]; rating?: Rating; nl?: string };
}

/** 标注提供方：只能返回提议，核心负责校验（解析别名、校验 bbox、检测 NL 语言，非英文无效）后写入 proposals 表 */
export interface Annotator {
  kinds: Array<"tags" | "nl" | "items" | "rating">;
  annotate(asset: AssetView, ctx: Ctx): Promise<ProposalSet>;
}
interface AssetView { id: string; width: number; height: number; baseline: BaselineView | null }

/** 编译规则：必须是纯函数，只能返回要删除的 id；没有网络和 kv 权限 */
export interface Rule {
  admit?(b: BaselineView, ctx: RuleCtx): boolean;
  select(b: BaselineView, ctx: RuleCtx): { terms?: string[]; items?: string[] };
}

/** 导出器：把编译产物写成目标布局；文件操作被限制在导出目录内 */
export interface Exporter {
  export(run: RunView, out: OutputDir, ctx: Ctx): Promise<void>;
}
interface OutputDir {
  writeText(path: string, text: string): Promise<void>;
  /** 核心负责复制资源文件（不用硬链接，I5），字节不经过 JS */
  placeAsset(path: string, assetId: string): Promise<void>;
}
```

各扩展点的权限边界：

| 扩展点 | 网络 | kv | 能读到什么 | 能产出什么 |
| --- | --- | --- | --- | --- |
| Importer | manifest 中的主机 | 有 | 参数、配置 | 导入候选（含提议） |
| Annotator | manifest 中的主机 | 有 | 资源元数据、只读基准、资源字节引用 | 提议 |
| Rule | 无 | 无 | 只读基准、规则参数 | 删除 id 集合、是否准入 |
| Exporter | 无 | 无 | 编译产物、只读基准与来源 | 导出目录内的文件 |

规则插件之所以必须是纯函数，是因为它的结果会进入编译指纹（03 §8）。一旦依赖网络或内部状态，编译就无法复现。

## 5. 执行模型

- 每个插件拥有独立的 QuickJS 运行时，在任务线程池中执行；
- 内存上限和单次调用超时来自 `limits`，由 `set_memory_limit` 和中断处理器强制执行；
- 宿主的异步调用（fetch、kv）桥接到 tokio；
- 失败按单项隔离：批量任务中某一项抛错，只影响这一项在 `job_items` 中的状态，不会让整个任务失败。

## 6. 外部模型服务与 Python

SAM、Grounding DINO、各类 VLM 这样需要 Python 生态的模型，由用户自己运行成 HTTP 服务，Descrit 通过 Annotator 插件去调用。Descrit 本体**不安装也不管理** Python 环境。以后可以另外发布一个可选的官方模型服务包，但它独立于 Descrit 本体发布。

两类常见的外部模型不需要插件：

- **视觉 LLM**：按 OpenAI 兼容或 Anthropic 协议直接调用（本地服务或远程 API），见 05 §6；
- **开放词汇的定位与文字识别模型**：用户把模型包成实现区域提供方协议 `descrit.region.v1`（`contracts/region-provider.yaml`）的 HTTP 服务，在设置中添加为区域提供方。

## 7. 设置界面

v1 不允许插件注入界面组件。插件的配置界面由核心根据 `config_schema`（JSON Schema）自动渲染成表单；导入参数表单由 `params_schema` 渲染。

## 8. 内置实现

| 扩展点 | 内置实现 |
| --- | --- |
| Importer | 本地目录（支持递归和 sidecar 文本文件）、URL 列表 |
| Annotator | WD14（原生 ort）；视觉 LLM 的画面描述（OpenAI 兼容与 Anthropic 协议，提示词随 Descrit 版本固定）；区域提供方（`descrit.region.v1` 协议） |
| Exporter | 文件夹（图片 + 同名 caption 文件，形式随产物格式）、JSONL（M3）。MOSS JSON 是输出格式（`json_shape: moss.v1`，M5），由文件夹导出器写成同名 `.json`，不是单独的导出器 |
