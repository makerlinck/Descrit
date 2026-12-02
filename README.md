<div align="center">

<img src="docs/assets/readme-banner@2x.png" width="880" alt="Descrit — Describe it. Describe the right." />

$面向模型训练 / 微调数据的媒体管理与 Caption 编译器 —— 标注一次，按需生成多种格式。$

[核心体验](#核心体验) · [日常工作流](#日常工作流) · [快速开始](#快速开始) · [设计文档](docs/README.md)

</div>

[![License](https://img.shields.io/badge/License-Apache%202.0-blue.svg)](https://opensource.org/licenses/Apache-2.0)
<!-- [![Platforms](https://img.shields.io/badge/platforms-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-1f9d96?style=flat-square)](https://tauritavern.github.io/downloads/) -->
<!-- [![Release](https://img.shields.io/github/v/release/makerlinck/Descrit?style=flat-square&color=1f9d96)](https://github.com/makerlinck/Descrit/releases/latest) -->
<!-- [![Issues](https://img.shields.io/github/issues/makerlinck/Descrit?style=flat-square&logo=github)](https://github.com/makerlinck/Descrit/issues) -->

[![Rust](https://img.shields.io/badge/Rust-D34516?style=for-the-badge&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![React](https://img.shields.io/badge/React-20232A?style=for-the-badge&logo=react&logoColor=61DAFB)](https://reactjs.org/)
[![Node.js](https://img.shields.io/badge/Node.js-339933?style=for-the-badge&logo=nodedotjs&logoColor=white)](https://nodejs.org/)
[![Vue.js](https://img.shields.io/badge/Vue.js-35495E?style=for-the-badge&logo=vuedotjs&logoColor=4FC08D)](https://vuejs.org/)
---

## 从统一的底稿到多套 Caption

做训练集的人做最多的事：同一批图，训角色 LoRA 要一套 tag，做泛用数据集又要另一套；突然想加个触发词、去掉画师名，或者把 `long_hair` 统一改成 `long hair`，几百上千个 `.txt` 又得折腾一轮。更麻烦的是，手动改着改着，原始标注和不同版本的导出结果就对不上了。或是今天对于模型A做的标注不适用于模型B。

Descrit 的做法是：**把强能力模型标注/人工标注当成唯一基准，把不同训练目标的格式要求写成规则（编译配置），每次导出时自动编译出对应的 Caption。**

- **更亲和的体验（Asset Manager）**：Descrit会是很棒的助理，致力于减少枯燥的工作和人力的投入。其交互语言类似于主流的媒体管理器，发展方向围绕着能让你少点几次，多干些事。
- **底稿（Baseline）**：每张图一份经你确认的权威标注（词条、自然语言描述、带框选的区域条目、分级）。只要底稿不变，就不用推倒重来。且对于需要自然语言标注的任务处理，廉价模型、甚至不需要视觉模型的参与，一次标注即可有效降低训练集产出成本。
- **编译规则（Profile）**：决定“留下什么、删掉什么、怎么拼出来”——比如剔除画师/水印或角色专属词、加上触发词或分级标签、调整顺序、替换下划线或分隔符。
- **生成结果（Caption）**：按规则自动算出来的最终文本。想换格式？改规则、重新生成就行，权威底稿纹丝不动。
- **分享成果（Export & Import）**：借助Descrit，可以轻松地与团队/社区分享已经受验证的资源库、集合、训练集、预设、Trainee Ready的标注数据。


同一份底稿，一键切出两种训练集格式：

```jsonc
// 底稿（descrit.baseline.v1，节选）
{
  "tags": ["1girl", "alice_(hei)", "silver_hair", "long_hair", "red_dress", "rain", "signature"],
  "nl": "A girl with long silver hair in a red dress stands in the rain.",
  "items": [
    { "label": "object",    "terms": ["1girl", "alice_(hei)"] },
    { "label": "watermark", "terms": ["signature"] }
  ]
}

```

**导出目标 A · 「角色 LoRA · booru」**——去掉水印等无关项，在最前面加上触发词：

```text
alice_lora, 1girl, alice_(hei), silver_hair, long_hair, red_dress, rain

```

**导出目标 B · 「泛用数据集 · booru」**——去掉角色专属词，在末尾补上分级标签：

```text
1girl, silver_hair, long_hair, red_dress, rain, rating_safe

```

## 核心体验

* **改规则不重标，改过的图不白算**：每次生成都会记录输入状态，只对发生变化的图片重新计算，大数据集也能快速更新。
* **只删减、不脑补**：编译过程只会按规则裁剪内容或拼接你设定的格式词，不会擅自改写或编造底稿里没有的信息。
* **改完先看 Diff，个别微调不丢追踪**：调整规则时可以直接预览逐张改动对比；如果某张图的导出结果需要单独微调，也能打补丁，且一旦底稿或规则更新，系统会主动提醒你检查该补丁是否过时。
* **AI 提建议，人工做决定**：内置 WD14 /LLM调用自动打标/NL Caption只作为草稿或提议出现，不会偷偷覆盖你或团队已经确认过的心血。

## 日常工作流

1. **收图与整理**：支持从本地文件夹导入或浏览器直接上传，自动去重，并保留图片原始信息（如 PNG `parameters`、ComfyUI workflow、抓取来源等）。按标签、审核状态、分级、来源筛选或全文搜索，十万级图库也能保持顺滑。
2. **打标与框选**：在单图工作台里整理词条、写描述、画区域框（Grounding）。也可以先跑一遍本地 WD14 自动打标生成草稿，再人工精修。
3. **审核与抽检**：可以逐张确认，也可以对整批草稿做抽样检查，达标后整批升级状态；有冲突、生词或过期补丁的图片会集中进问题队列，方便逐个清零。
4. **多目标编译与预览**：为一个数据集配置多个导出目标（不同规则 + 参数 + 导出格式）。保存配置时可先看逐张对比效果，满意后再正式生成。
5. **一键导出**：支持导出为 `kohya sd-scripts` / `ai-toolkit` 所需的“图片 + 同名文本”目录结构，或 Hugging Face `imagefolder` 的 `metadata.jsonl`；可写到指定导出目录，也可直接在浏览器打包下载 `.zip`。

## 开发进度

| 阶段 | 包含能力 |
| --- | --- |
| **已可用（[M1–M3](CHANGELOG.md)）** | 图库管理、标注与审核（WD14 提议、抽检升级、词表与实体、问题队列）、多目标编译与预览（tags 格式全流程）、目录/ZIP 导出 |
| **规划中（M4–M9）** | 采集（视觉 LLM 描述、区域定位）、NL 编译与翻译、语义仪器与质量闭环、裁剪与派生、插件扩展、质量度量与近重复排查 |
| **桌面端（Tauri）** | 规划中；当前以 **本地服务 + 浏览器界面** 方式运行 |
| **** |
| **量化美学评分** | 北极星功能；使用权威评分模型作为使用者的辅助筛选手段 |
## 快速开始

目前提供 **本地服务端 + Web 界面** 的运行方式：在本机启动 Rust 服务后，用浏览器打开即可使用。

### 1. 启动服务

准备工作：安装 **Rust**（`rustup` 会根据 `rust-toolchain.toml` 自动匹配版本）与 **Node.js 22+**。

```bash
git clone https://github.com/makerlinck/Descrit
cd Descrit

# 构建前端界面
cd web && npm install && npm run build && cd ..

# 构建并启动本地服务
cargo build --release -p descrit-server
./target/release/descrit-server --data-dir ./data --web-dir ./web/dist
# Windows: .\target\release\descrit-server.exe --data-dir .\data --web-dir .\web\dist

```

启动后终端会输出带访问令牌的本地链接（形如 `http://127.0.0.1:8080/#token=…`），复制到浏览器打开即可。

> 提示：若需从本机指定目录直接导入图片，启动时加上 `--import-root <目录>` 授权；也可以直接在网页里上传。

### 2. 开启 WD14 本地自动打标（可选）

需要两样东西：ONNX Runtime 动态库与 WD14 标签模型。Descrit 不会自行联网下载，只在你确认后获取。

**一键获取（推荐）**：打开 设置 · 模型，在「可获取」列表中先获取 ONNX Runtime，再获取推荐的 `wd-vit-tagger-v3`（约 380 MB）。界面会先列出来源、版本、大小与安装位置供确认；下载按内置的哈希校验，中断后可以续传，完成后自动重新扫描，无需重启。

* **网络**：默认使用环境变量 `HTTPS_PROXY` / `HTTP_PROXY` / `NO_PROXY`（以及 Windows、macOS 的系统代理设置）；也可以在配置文件中设置 `[net] proxy = "http://127.0.0.1:7890"`（或 `"none"`）。也支持 SOCKS5 代理（`socks5://` 或 `socks5h://`，包括环境变量 `ALL_PROXY`）。
* **镜像**：Hugging Face 可以通过环境变量 `HF_ENDPOINT` 或配置 `[fetch] huggingface_endpoints = ["https://hf-mirror.com", "https://huggingface.co"]` 换用镜像，NuGet 同理用 `[fetch] nuget_sources`。镜像只能是 https 的公网域名（不能是 IP 地址或 localhost，否则启动时报配置错误；`HF_ENDPOINT` 是这类地址时被忽略）。解析到内网地址的域名会在下载时被拦截，所以内网镜像只能经代理使用。无论来源是哪个，内容都必须与内置的哈希一致才会安装。

**手动放置**（无需重启，放好后在设置里点「重新扫描」即可生效）：

1. **ONNX Runtime 动态库**（≥ 1.17）：下载 NuGet 包 [`Microsoft.ML.OnnxRuntime` 1.32.0](https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/1.32.0/microsoft.ml.onnxruntime.1.32.0.nupkg)（zip 格式），取出本平台的动态库放入 `<数据目录>/runtime/`（也可通过 `--onnxruntime` 或环境变量 `ORT_DYLIB_PATH` 指定路径）：

   | 平台 | 包内路径 | SHA-256 |
   | --- | --- | --- |
   | Windows x64 | `runtimes/win-x64/native/onnxruntime.dll` | `348c3d29d6995eee37e3451825eaddb7ea7400be3afda6ca2286b12bc775f042` |
   | Windows ARM64 | `runtimes/win-arm64/native/onnxruntime.dll` | `d9db6113549a3bd1eae55dbcb96bd95ee1f35c2823f39a42972664abab6517d2` |
   | Linux x64 | `runtimes/linux-x64/native/libonnxruntime.so` | `4213d6d8c42ac4754865849cb139d31fc39127db6a326babf90bbc81a6eb52fc` |
   | Linux ARM64 | `runtimes/linux-arm64/native/libonnxruntime.so` | `fd1db07c49cb1ad11370ef4393a405eef959fa9622fb5b2880f85d025757e719` |
   | macOS Apple Silicon | `runtimes/osx-arm64/native/libonnxruntime.dylib` | `21ff304871400e846a30c8a1165d15173add56598afb45f98227e2dfc716a497` |

2. **WD14 标签模型**（推荐 [`SmilingWolf/wd-vit-tagger-v3`](https://huggingface.co/SmilingWolf/wd-vit-tagger-v3)，Apache-2.0）：
下载 `model.onnx`（SHA-256: `35f23693620b668f4d53fd3c62bf65e40af739bc52c7eb0fbc49258b58d065b6`）与 `selected_tags.csv`（SHA-256: `298633d94d0031d2081c0893f29c82eab7f0df00b08483ba8f29d1e979441217`），放入 `<数据目录>/models/wd-vit-tagger-v3/`。首次使用时会自动加载为参考词库。

* **需要 GPU 加速**：改用 GPU 版 ONNX Runtime 动态库，使用 `cargo build --release -p descrit-server --features gpu` 编译，并在启动时加上 `--execution-provider cuda`。

模型目录、manifest 与推荐模型的细节见 [docs/05-architecture.md §6.1](docs/05-architecture.md#61-模型目录与-manifest)，自动获取的细节见 [§6.2](docs/05-architecture.md#62-自动获取)。

## 更多文档

| 说明 | 位置 |
| --- | --- |
| 产品定位、领域模型、编译器与路线规划 | [docs/README.md](docs/README.md) |
| 接口定义（OpenAPI） | [contracts/openapi.yaml](contracts/openapi.yaml) |
| 版本更新记录 | [CHANGELOG.md](CHANGELOG.md) |
| 贡献指南 | [CONTRIBUTING.md](CONTRIBUTING.md) |

## 开源协议

采用 [Apache-2.0](LICENSE) 协议开源。
