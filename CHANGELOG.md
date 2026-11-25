# Changelog

版本号遵循语义化版本（SemVer），从 0.1.0 开始计数。1.0.0 之前：minor 递增表示新功能或不兼容变更，patch 递增表示修正与补充；**正式发布前不写任何兼容适配**（数据库不写迁移、不读取旧格式、不保留旧接口），详见 `docs/README.md` §7。

Cargo workspace 建立后，版本号的唯一来源是根 `Cargo.toml` 的 `[workspace.package] version`，前端 `package.json` 与之保持一致。

## [0.1.0] - 2026-11-25

### 新增

- 许可：Apache-2.0（`LICENSE`，沿用远程仓库初始提交）。
- 品牌标志：采用「编译矩阵」方案（`design/brand/`）。
- 第一版视觉稿与 Logo 候选已归档（`design/archive/`），不约束后续设计。
- 设计稿底稿（`docs/`）：定位与不变量、领域模型、权威模型与审核、编译器、派生与版本控制、架构与技术栈、插件、界面与工作流、路线与 tagger-hub 数据导入。
