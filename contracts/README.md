# 契约

本目录是前后端之间的唯一约定。前后端并行开发时，双方都以这里为准，不以对方的实现为准。

| 文件 | 内容 |
| --- | --- |
| `openapi.yaml` | HTTP 接口、WebSocket 事件结构、错误格式（OpenAPI 3.1） |

## 规则

1. **契约先行**：新增或修改接口，先改契约并合入 main，再写实现；
2. **只在 main 上改**：开发分支不得修改 `contracts/`。实现中发现契约有错或不够用时，向负责人报告，由负责人在 main 上修改后通知双方合并 main；
3. **1.0 前不保证兼容**：契约可以不兼容地修改，不保留旧字段、旧接口，也不做过渡期（见 `docs/README.md` §7）；
4. **校验**：每次修改后运行 `uvx --from openapi-spec-validator openapi-spec-validator contracts/openapi.yaml`。

## 双方如何使用

- **后端**：集成测试启动真实服务，调用各接口，用契约中的 schema 校验响应体（含错误响应）。响应里出现契约未声明的字段即为失败（schema 中普遍使用 `additionalProperties: false`）；
- **前端**：用 `openapi-typescript` 从契约生成类型（`web/src/api/schema.d.ts`，生成文件入库），用 `openapi-fetch` 调用；开发与测试中的 mock（MSW）也只返回符合契约的数据。

## 通用约定

| 项 | 约定 |
| --- | --- |
| 路径 | 业务接口在 `/api/` 下，媒体文件在 `/media/` 下，其余路径由前端单页应用处理 |
| 鉴权 | 会话 cookie `descrit_session`（浏览器），或 `Authorization: Bearer <token>`（脚本）。`/api/health`、`POST /api/session` 与 `DELETE /api/session` 除外 |
| 启动 token | 服务启动时打印 `http://<host>:<port>/#token=<token>`；前端读取 URL 片段中的 token 换取会话，然后移除片段 |
| Host 校验 | 只接受 loopback 名称（`127.0.0.1`、`localhost`、`[::1]`）与配置中的 `allowed_hosts`，防止 DNS rebinding。校验失败时所有路由（含 `/api/health`、`/media`、静态文件）返回 403 `forbidden` |
| Host 校验的声明方式 | 这是全局规则，不在每个接口上重复声明 403；契约测试单独覆盖 |
| WebSocket Origin | `/api/events` 握手时校验 Origin：scheme、主机、端口都必须与服务自身来源一致，或主机在 `allowed_hosts` 中；否则返回 403（已在接口上声明） |
| 写请求来源 | 全局规则：除 GET / HEAD / OPTIONS 外的请求，带 `Origin` 时必须与服务自身来源完全一致（或主机在 `allowed_hosts` 中）；不带 `Origin` 但带 `Sec-Fetch-Site` 时，其值必须是 `same-origin` 或 `none`；两者都不带的请求（脚本）照常按鉴权处理。不满足时返回 403 `forbidden` |
| 未知路由与方法 | `/api/` 下不存在的路径返回 404 `not_found`；方法不允许返回 405，响应体为 Error（`invalid_request`）；所有错误响应都是 JSON 的 Error 结构 |
| 媒体过大 | 图片像素数或解码所需内存超过服务端上限时，导入项失败，错误码 `media_too_large`（与「格式不支持」的 `unsupported_media` 区分） |
| 非法路径参数 | `asset_id` 或 ULID 格式不合法时返回 404 `not_found` |
| ID | `asset_id` 为 SHA-256 小写十六进制；其它 ID 为 ULID |
| 时间 | RFC 3339 UTC，以 `Z` 结尾 |
| 分页 | 游标分页：请求带 `cursor`，响应返回 `next_cursor`（没有下一页时为 `null`） |
| 批量操作 | 统一使用 `Selection`：`ids`（显式列表）或 `filter`（当前筛选结果，可用 `except` 排除个别资源） |
| 错误 | `{"error": {"code", "message", "details?"}}`；`message` 面向开发者，界面文案由前端按 `code` 生成 |
| 界面文案 | 接口只返回数据与状态码，不返回给用户看的句子；任务结果等以结构化字段返回（如 `ImportResult`） |
| 实时事件 | `GET /api/events` 升级为 WebSocket，服务端推送 `Event`；断线重连后客户端重新拉取可见数据 |
