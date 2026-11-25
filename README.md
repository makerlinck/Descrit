# Descrit

面向标注数据的工作台 / 管理器：媒体管理器 + Caption 编译器。

每个媒体维护一套经人工校对的权威基准，再按不同的编译配置，把基准编译成不同格式的 caption，实现一次标注、多次复用。

设计稿见 [docs/README.md](docs/README.md)。

## 标注

内置的 WD14 标注提供方在本机推理，需要手动放置两样东西（Descrit 不自动下载）：

1. **ONNX Runtime 动态库**（CPU 版即可，版本不低于 1.17）：
   - 官方发布：Linux 为 `onnxruntime-linux-x64-<ver>.tgz` 中的 `lib/libonnxruntime.so.<ver>`，Windows 为 `onnxruntime-win-x64-<ver>.zip` 中的 `lib/onnxruntime.dll`；NuGet 包 `Microsoft.ML.OnnxRuntime` 的 `runtimes/<平台>/native/` 下是同样的文件；
   - 放到 `<数据目录>/runtime/`，并改名为 `libonnxruntime.so`（Linux）、`onnxruntime.dll`（Windows）或 `libonnxruntime.dylib`（macOS）；也可以用配置 `ml.onnxruntime`、命令行 `--onnxruntime` 或环境变量 `ORT_DYLIB_PATH` 指定绝对路径；
   - 查找顺序：配置 → `ORT_DYLIB_PATH` → `<数据目录>/runtime/` → 可执行文件所在目录。不使用系统搜索路径（Windows 的 System32 自带一个旧版 `onnxruntime.dll`）；
   - 找不到时服务照常启动，设置 · 模型显示 `runtime_missing`；放好后点「重新扫描」即可，不需要重启；
   - 需要 GPU 时换成 GPU 版的运行库，并使用带 `gpu` 特性的构建（`cargo build --release -p descrit-server --features gpu`），配置 `execution_providers = ["cuda", "cpu"]`。
2. **推荐模型** [`SmilingWolf/wd-vit-tagger-v3`](https://huggingface.co/SmilingWolf/wd-vit-tagger-v3)（Apache-2.0），revision `7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f`：
   - 下载 `model.onnx`（378 536 310 字节，sha256 `35f23693620b668f4d53fd3c62bf65e40af739bc52c7eb0fbc49258b58d065b6`）与 `selected_tags.csv`（sha256 `298633d94d0031d2081c0893f29c82eab7f0df00b08483ba8f29d1e979441217`），放进 `<数据目录>/models/wd-vit-tagger-v3/`；
   - 可以不写 manifest（按 WD14 的默认值推断）；想固定版本就写一份 `manifest.json`（`descrit.model.v1`，格式见 `docs/plans/M2a-annotation.md` §3.5.6），其中的 sha256 在首次加载时校验；
   - 不需要手动导入词表：第一次运行标注时，模型的标签表自动导入；
   - **模型目录中的文件必须是真实文件或硬链接**：服务只读取模型目录之内的文件，指向目录之外的符号链接会被拒绝，设置 · 模型显示 `file_rejected`。这样目录中的一个链接不会让服务读取、解析目录外的任意文件。指向同一模型目录内的符号链接可以；想和其它位置共用同一份大文件，用硬链接（同一文件系统上 `ln 源 目标`，Windows 为 `mklink /H 目标 源`）或直接复制。模型目录本身是符号链接（或 junction）时跳过不注册；`models_dir` 本身可以是符号链接。运行库不受这条限制：它由配置或固定位置按绝对路径指定，是明确要加载的代码。

配置文件中的相关项（命令行同名参数优先）：

```toml
session_idle_minutes = 720            # 会话空闲过期，5..=43200

[ml]
models_dir = "/srv/descrit/models"    # 默认 <数据目录>/models
onnxruntime = "/opt/ort/lib/libonnxruntime.so.1.22.0"
execution_providers = ["cpu"]         # 没有 gpu 特性时只认 cpu
intra_threads = 0                     # 0 表示由 ONNX Runtime 决定
model_idle_unload_minutes = 10
```

许可：Apache-2.0，见 [LICENSE](LICENSE)。
