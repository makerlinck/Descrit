# 契约

本目录是前后端之间的唯一约定。前后端并行开发时，双方都以这里为准，不以对方的实现为准。

| 文件 | 内容 |
| --- | --- |
| `openapi.yaml` | HTTP 接口、WebSocket 事件结构、错误格式（OpenAPI 3.1） |
| `region-provider.yaml` | 区域提供方协议 `descrit.region.v1`：Descrit 调用外部区域定位服务（适配器）的 HTTP 接口（OpenAPI 3.1） |

## 规则

1. **契约先行**：新增或修改接口，先改契约并合入 main，再写实现；
2. **只在 main 上改**：开发分支不得修改 `contracts/`。实现中发现契约有错或不够用时，向负责人报告，由负责人在 main 上修改后通知双方合并 main；
3. **1.0 前不保证兼容**：契约可以不兼容地修改，不保留旧字段、旧接口，也不做过渡期（见 `docs/README.md` §7）；
4. **校验**：每次修改后对两个文件分别运行 `uvx --from openapi-spec-validator openapi-spec-validator contracts/<文件>`。

## 双方如何使用

- **后端**：集成测试启动真实服务，调用各接口，用契约中的 schema 校验响应体（含错误响应）。响应里出现契约未声明的字段即为失败（schema 中普遍使用 `additionalProperties: false`）；
- **前端**：用 `openapi-typescript` 从契约生成类型（`web/src/api/schema.d.ts`，生成文件入库），用 `openapi-fetch` 调用；开发与测试中的 mock（MSW）也只返回符合契约的数据。

## 通用约定

| 项 | 约定 |
| --- | --- |
| 路径 | 业务接口在 `/api/` 下，媒体文件在 `/media/` 下，其余路径由前端单页应用处理 |
| 鉴权 | 会话 cookie `descrit_session`（浏览器），或 `Authorization: Bearer <token>`（脚本）。`/api/health`、`POST /api/session` 与 `DELETE /api/session` 除外 |
| 会话过期 | 会话空闲（自最近一次通过会话鉴权的 HTTP 请求起）超过 `session_idle_minutes`（默认 720，即 12 小时）后失效，之后的请求返回 401；该会话已建立的 WebSocket 连接在失效后 60 秒内被服务端关闭，客户端重连时握手返回 401。Bearer token 不受影响 |
| 启动 token | 服务启动时打印 `http://<host>:<port>/#token=<token>`；前端读取 URL 片段中的 token 换取会话，然后移除片段 |
| Host 校验 | 只接受 loopback 名称（`127.0.0.1`、`localhost`、`[::1]`）与配置中的 `allowed_hosts`，防止 DNS rebinding。校验失败时所有路由（含 `/api/health`、`/media`、静态文件）返回 403 `forbidden` |
| Host 校验的声明方式 | 这是全局规则，不在每个接口上重复声明 403；契约测试单独覆盖 |
| WebSocket Origin | `/api/events` 握手时校验 Origin：scheme、主机、端口都必须与服务自身来源一致，或主机在 `allowed_hosts` 中；否则返回 403（已在接口上声明） |
| 写请求来源 | 全局规则：除 GET / HEAD / OPTIONS 外的请求，带 `Origin` 时必须与服务自身来源完全一致（或主机在 `allowed_hosts` 中）；不带 `Origin` 但带 `Sec-Fetch-Site` 时，其值必须是 `same-origin` 或 `none`；两者都不带的请求（脚本）照常按鉴权处理。不满足时返回 403 `forbidden` |
| 未知路由与方法 | `/api/` 下不存在的路径返回 404 `not_found`；方法不允许返回 405，响应体为 Error（`invalid_request`）；所有错误响应都是 JSON 的 Error 结构 |
| 媒体过大 | 图片像素数或解码所需内存超过服务端上限时，导入项失败，错误码 `media_too_large`（与「格式不支持」的 `unsupported_media` 区分） |
| 非法路径参数 | `asset_id`、ULID、`term_id`、`model_id`、`revision`、profile 的 `version` 格式不合法时返回 404 `not_found` |
| ID | `asset_id` 为 SHA-256 小写十六进制；`term_id`、`reference_term_id` 为正整数（词条量大、被大量引用，用整数）；`model_id` 为模型目录名；其它 ID（含 `entity_id`、`batch_id`、`issue_id`、`vocabulary_id`、`group_id`、`profile_id`、`dataset_id`、`target_id`、`build_id`、`run_id`、`export_id`、`call_id`，以及用户的提示词预设 `preset_id`）为 ULID；内置提示词预设的 id 为 `builtin:<用途>`；profile 的 `version` 为正整数 |
| 时间 | RFC 3339 UTC，以 `Z` 结尾 |
| 分页 | 游标分页：请求带 `cursor`，响应返回 `next_cursor`（没有下一页时为 `null`） |
| 批量操作 | 资源统一使用 `Selection`（含数据集成员的加入与移除）：`ids`（显式列表）或 `filter`（当前筛选结果，可用 `except` 排除个别资源）。问题使用同样形状的 `IssueSelection`：`ids` 或按类型与状态的 `filter`。批量动作只作用于可以转换的对象，返回实际改变的数量（`CountResult`） |
| 长操作 | 改动可能涉及成千上万个基准的写操作以任务执行，接口立即返回：「统一资源库中的词条记录」返回 `Job`（202）；抽检批次的决定与撤销返回批次本身，升级与撤销的进度见 `ReviewBatch.job_id` 指向的任务；新建构建同步冻结快照并返回 `Build`（201），每个目标的编译进度见 `CompileRun.job_id`（compile 任务），补编译同样；导出到服务器目录返回 `ExportRecord`（202），进度见 `ExportRecord.job_id`（export 任务）。服务重启后任务续跑，逐项写入，重复执行不会产生重复的修订、产物或导出文件 |
| 错误 | `{"error": {"code", "message", "details?"}}`；`message` 面向开发者，界面文案由前端按 `code` 生成。需要供界面使用的 `details` 字段在 `ErrorCode` 的说明中逐个列出（如 `revision_conflict` 的 `details.current_revision`），其余 `details` 只供调试 |
| 界面文案 | 接口只返回数据与状态码，不返回给用户看的句子；任务结果等以结构化字段返回（如 `ImportResult`） |
| 实时事件 | `GET /api/events` 升级为 WebSocket，服务端推送 `Event`；断线重连后客户端重新拉取可见数据。带 ID 列表的事件（`assets.changed`、`baseline.changed`、`proposals.changed`）超过 1000 项时发送空数组，表示整体刷新；任务中产生的这类事件按批合并，同一任务至多每秒一条 |
| 乐观锁 | 基准写入带 `expected_revision`（从未提交过的资源为 0）。与当前修订不一致时返回 409 `revision_conflict`，不做任何修改；客户端保留本地草稿，由用户选择重新载入或基于最新修订再次提交。保存 profile 的新版本同样带 `expected_version`，不一致时 409 `revision_conflict`（`details.current_revision` 为当前版本） |
| 词条名 | 原样保存与比较：只去掉首尾空白，不转换空格与下划线、不改大小写（`TermName`）。「近似重复」（只差大小写或空格/下划线）由 `POST /api/terms/resolve` 报告数据，是否作为别名由界面询问用户；接口不替用户决定 |
| 资源库词表与参考词库 | booru 标签是默认用法：模型的标签表（booru 标签）自动登记为参考词库，默认启用并预置 booru 分类映射，命名沿用 booru 的写法（下划线、verbatim）。Descrit 只是不硬绑定某一种标签体系：`/api/terms` 是资源库词表（用户建立的与基准中用到的词条）；标签集（模型标签表、图站导出、自定义列表）是参考词库（`/api/reference-vocabularies`、`/api/reference-terms`），可以同时启用多个，按用户排定的顺序决定同名时的分类。参考词库从不批量并入资源库词表：词条只在被使用（提交、自动填充）或由用户新建时进入资源库。分类以 Descrit 自己的 `TermCategory` 为准，参考词库的来源分类通过 `category_map` 映射过来。**有效分类**：已启用参考词库中按 priority 取第一个既未映射为 exclude、也不是 unknown 的分类，没有时为 unknown；补全建议的去重、新词条的分类与 unknown 词条的补全都按这条规则 |
| 等价关系 | 两个指同一个东西的词条（资源库或参考词条）记录为等价（`/api/equivalences`）：对称、可传递，每个参考词库在一组中至多一个成员；只是词表层面的记录，不改动基准、可以撤销。改写基准只在用户执行「统一资源库中的词条记录」时发生 |
| 词条与参考词条的 ID | `term_id`、`reference_term_id` 为正整数；`reference_term_id` 在所属参考词库中按名称稳定（参考词库更新时，仍存在的名称保留 ID） |
| 同步的推理 | `POST /api/models/{model_id}/test` 同步执行，首次加载模型可能需要数秒；客户端不设短于 120 秒的超时。批量推理一律走任务（`POST /api/annotate`） |
| 同步的远程调用 | 列出 LLM 端点上的模型（`POST /api/llm/providers/models`）与测试 LLM 模型、区域提供方（`POST /api/llm/providers/test`、`POST /api/region/providers/test`）同步调用外部服务，可以用于尚未保存的配置；外部一侧的失败返回 200 与结构化的错误类别，不用 HTTP 错误码表达。客户端的超时不短于请求中 `timeout_seconds × 2 + 30` 秒。批量的远程调用一律走任务 |
| 凭据只写 | 凭据（API key 等）经 `PUT /api/credentials/{name}` 写入，之后任何接口都不返回明文，只返回名称、引用方与更新时间；提供方只按名称引用凭据，由服务端取出明文注入请求，明文不经过浏览器的读取路径。日志与错误信息中不出现明文。前端只在输入框的状态中持有明文，不放进请求缓存、URL 与日志 |
| 外部协议 | `region-provider.yaml` 是 Descrit 与外部服务之间的协议，不是前后端契约：服务端是用户运行的适配器，Descrit 是客户端。修改同样只在 main 上进行；不兼容的修改换新的协议标识（`descrit.region.v2`），不在原标识下改变含义，因为适配器与 Descrit 分别发布。Descrit 的契约测试用 mock 适配器覆盖它，CI 不连接真实的模型服务 |
| 自动获取 | 运行库与模型只在用户确认后经 `POST /api/models/catalog/{item_id}/fetch` 下载（fetch 任务），服务端从不自动下载。清单随 Descrit 版本固定（版本、revision、SHA-256），只认内置的哈希，镜像与代理不影响校验；运行库安装到托管目录、加载前再次核对，模型安装为带 manifest 的模型目录。安装位置已被占用时不覆盖 |
| 问题的生命周期 | 自动问题（`pending_proposals`、`unknown_terms`、`batch_defects`、`patch_stale`）在条件出现时由服务端打开，条件消失时自动解决（`resolved_by: system`）；手动问题（`batch_failed`）只能手动解决。忽略（dismissed）的问题在条件消失后保持 dismissed，条件再次出现时开一个新的问题。同一对象同一类型同时至多有一个 open 或 dismissed 且条件仍在的问题 |
| 下载原图 | `GET /media/originals/{asset_id}?download=true` 另带 `Content-Disposition: attachment`，文件名由资源标题与扩展名生成（见接口说明）；供拖出导出与下载按钮使用 |
| 编译配置 | profile 的配置（`ProfileConfig`，`descrit.profile.v1`）只含已实现的取值，其余按不合法处理（400，`details.pointer` 指向出错的字段）；每次保存生成不可变的版本，相同配置不产生新版本；名称不在版本化的配置中。预设（`/api/profiles/presets`）只是新建时的模板 |
| 数据集成员 | 数据集自己保存成员的资源 ID，与集合没有关联：新建时取 `selection` 结果中的 active 资源（复制一次），之后用 `members/add`、`members/remove` 增删。回收站中的成员留在列表中但不进入新的构建，清除时从列表中移除 |
| 构建与产物 | 构建冻结成员与基准修订（快照），每个目标在一个构建中至多一次运行；产物按输入指纹缓存，跨构建与数据集共享，同一指纹得到同一产物（I4）。修补属于目标，作用于写入时的运行与之后的运行；指纹变化后产物用编译结果并打开 `patch_stale` 问题 |
| 导出位置 | 服务器目录导出只能写到导出根目录之内（`/api/exports/roots`：`<数据目录>/exports` 与服务器配置 `export_roots`），目标目录必须不存在或为空，不覆盖已有文件，否则 403 `path_not_allowed` / 409；图片原样复制，不用硬链接。zip 下载（`/api/runs/{run_id}/export.zip`）为流式生成，不在服务器上落盘，不产生导出记录 |
