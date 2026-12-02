# 开发约定

## 工具链

| 工具 | 版本 | 说明 |
| --- | --- | --- |
| Rust | 1.100.0 | 由 `rust-toolchain.toml` 固定，组件 rustfmt、clippy |
| Node.js | 24 LTS | npm 管理依赖，`package-lock.json` 入库 |
| C 工具链 | Linux：build-essential、pkg-config；Windows：MSVC 编译器 + Windows SDK | rusqlite 打包编译 SQLite 与链接需要 |

### 平台

- **Linux（WSL）**：主要开发与验证环境，每次提交都必须在这里通过全部检查命令；
- **Windows**：用 MSVC 工具链（`x86_64-pc-windows-msvc`）验证。安装 Visual Studio Build Tools 2022 的「使用 C++ 的桌面开发」工作负载（含 MSVC 与 Windows SDK）；
- **代码必须跨平台**：
  - 只在 Unix 上可用的能力（符号链接、命名管道、`O_NOFOLLOW`、目录 fsync、Unix 信号等）用 `cfg` 隔离，并提供 Windows 下的等价实现或明确的降级；
  - 依赖这类能力的测试在 Windows 上跳过，并注明原因；
  - 路径一律用 `Path`/`PathBuf` 处理，比较前统一规范化（注意 Windows 的 `\\?\` 前缀）；
  - npm 脚本不得依赖 Unix shell 语法（`rm -rf`、`VAR=x cmd` 等），需要时用 Node 脚本或跨平台工具；
- 仓库通过 `.gitattributes` 统一使用 LF 换行。

## 目录

```text
Cargo.toml            Cargo workspace（版本号唯一来源：[workspace.package] version）
rust-toolchain.toml
crates/               Rust crates，分层与依赖规则见 docs/05-architecture.md §2
web/                  前端（React + TypeScript + Vite）
contracts/            前后端契约与外部协议，规则见 contracts/README.md
docs/                 设计文档
design/               品牌与视觉稿
contrib/              参考适配器等附带内容（区域提供方的适配器在 contrib/region-adapters/）
```

`contrib/` 中的内容不属于任何构建产物，**不随发行版分发**：它们是独立的进程或脚本，各自写明依赖与许可（例如适配的模型权重可能有自己的许可限制），由用户自行安装与运行。

区域提供方的参考适配器（`descrit.region.v1`，见 `contracts/region-provider.yaml`）每个模型一个目录：`locateanything/`、`grounding-dino/`。
与模型无关的协议层（HTTP 服务、鉴权、请求校验、图像解码、逐查询的结果）在 `common/region_server.py`，只用标准库，部署时复制整个 `region-adapters/` 目录。
新增适配器时复用它、只实现模型后端，附带只用标准库的自测（桩后端的协议自测），并加入 CI 的 contrib 任务。

## 检查命令

以下检查都必须在提交前通过：

```bash
# 契约
uvx --from openapi-spec-validator openapi-spec-validator contracts/openapi.yaml
uvx --from openapi-spec-validator openapi-spec-validator contracts/region-provider.yaml

# 后端（--locked：Cargo.lock 必须已与各 Cargo.toml 同步并入库）
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace

# 前端（在 web/ 下）
npm ci
npm run gen:api      # 由契约生成类型；生成结果与入库文件不一致视为失败
npm run check        # biome 检查 + tsc --noEmit
npm test             # vitest
npm run build

# contrib 的区域适配器（在 contrib/region-adapters/ 的每个适配器目录下；只用标准库，不安装依赖、不下载权重、不运行模型）
python3 -m py_compile adapter.py test_adapter.py
python3 -m unittest -v test_adapter
```

GitHub Actions（`.github/workflows/ci.yml`）在推送到 `main` 与每个 PR 上运行同样的检查：契约校验、后端在 Linux / Windows（MSVC）/ macOS 三个平台、前端与 contrib 的区域适配器在 Linux。

## 规则

1. **契约先行**：接口以 `contracts/openapi.yaml` 为准；开发分支不改契约，问题报告给负责人；
2. **依赖规则**：Rust crate 的依赖只能向内，写走用例、读走查询（docs/05 §2.2）；
3. **1.0 前不写兼容适配**：不写迁移脚本、不读取旧格式、不保留旧接口（docs/README.md §7）。数据库 schema 只有一份当前版本，开发中改了 schema 就删库重建；
4. **界面不放教学性提示**：界面只显示数据、状态、标签和操作（docs/07 §1）；
5. **界面文案集中管理**：前端所有用户可见文字放在 `web/src/i18n/` 中，组件里不写字面量文案；
6. **错误处理**：库 crate 用 `thiserror` 定义错误；`anyhow` 只用于二进制入口和测试；
7. **日志**：后端统一用 `tracing`；不记录 token、cookie 与凭据；
8. **依赖**：引入计划中没有列出的大型依赖（框架级、原生库绑定）前，先在提交说明中写明理由；
9. **测试**：
   - domain 写纯单元测试；app 用端口的内存实现测试；store 与 query 用 SQLite 内存库测试；
   - api 的集成测试用契约 schema 校验响应；
   - 前端的组件测试使用 MSW，mock 数据必须符合契约；
   - **LLM 与区域提供方只用 mock 测试**：测试与 CI 不连接任何真实的 LLM 或区域服务，也不下载或运行这类模型。后端用 `descrit-llm` 的 mock 服务（监听 127.0.0.1，走与生产相同的 HTTP 路径），前端用 MSW；真实提供方的联调由人在本机进行。

## Git 流程

- `main` 只由负责人合并，合并前必须通过评审；
- 开发分支命名为 `feat/<里程碑>-<范围>`，例如 `feat/m1-backend`；
- 提交信息使用 Conventional Commits，描述用中文，例如 `feat(store): 资源与来源仓储`；
- **main 保持线性历史**：开发分支评审通过后，由负责人变基到 main，按单元（模块）压缩为若干提交，再快进合入，不产生合并提交；
- 开发分支同步 main 时用变基（rebase），不用 merge；
- 不对 `main` 做 force push。

## 完成标准（每个开发分支）

- 计划中列出的验收项全部满足；
- 上面的检查命令全部通过；
- 与契约一致：后端有契约校验测试，前端类型由契约生成。
