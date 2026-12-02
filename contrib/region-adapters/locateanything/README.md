# LocateAnything 区域提供方适配器

Descrit 的区域提供方是实现 `descrit.region.v1` 协议（Descrit 仓库的 `contracts/region-provider.yaml`）的外部 HTTP 服务。
本目录是用 [LocateAnything](https://huggingface.co/nvidia/LocateAnything-3B)（NVIDIA 的开放词汇定位模型）实现这个协议的**参考适配器**：

- `adapter.py`：LocateAnything 的后端（推理代码与权重由你自己安装）；
- `../common/region_server.py`：与模型无关的协议层（HTTP 服务、鉴权、请求校验、图像解码），只用 Python 标准库，与其它区域适配器共用；
- `test_adapter.py`：用确定性的桩后端测试协议，不需要 torch、Pillow 与模型；
- `requirements.txt`：真实后端需要的包。

`adapter.py` 从同级的 `../common/` 导入协议层，部署时复制整个 `region-adapters/` 目录。

`contrib/` 中的内容不属于 Descrit 的任何构建产物，**不随发行版分发**。适配器是独立的进程，Descrit 只通过 HTTP 调用它。

## 运行

### 桩后端（联调与自测）

```bash
python3 adapter.py --backend stub --port 8000
python3 -m unittest -v test_adapter      # 协议自测
```

桩后端按查询文字的哈希返回确定的框，模型名为 `LocateAnything-stub`。

### LocateAnything

1. 取得上游的推理代码：[NVlabs/Eagle](https://github.com/NVlabs/Eagle) 仓库的 `Embodied` 目录（其中的 `locateanything_worker.py` 提供 `LocateAnythingWorker`）；
2. 按本机的 CUDA 版本安装 torch 与 torchvision，再 `pip install -r requirements.txt`（版本以上游的要求为准）；
3. 下载权重 `nvidia/LocateAnything-3B`（先阅读下面的许可）；
4. 启动：

```bash
export DESCRIT_REGION_TOKEN='<随便生成的一段长随机串>'   # 可选：设置后要求 Bearer 鉴权
python3 adapter.py --backend locateanything \
  --upstream-dir /path/to/Eagle/Embodied \
  --model /path/to/LocateAnything-3B \
  --host 127.0.0.1 --port 8000
```

常用参数：

| 参数 | 默认 | 说明 |
| --- | --- | --- |
| `--host` / `--port` | `127.0.0.1` / `8000` | 监听地址。只在本机使用时保持 `127.0.0.1` |
| `--model` | `nvidia/LocateAnything-3B` | 权重：Hugging Face 的 id 或本地目录 |
| `--upstream-dir` | 无 | 上游 `Embodied` 目录（已经能 `import locateanything_worker` 时可以省略） |
| `--device` | `cuda` | 传给上游的设备 |
| `--revision` | 快照目录名的前 12 位 | `/info` 报告的 revision。换了权重时应当随之改变：Descrit 用 `<模型>@<revision>` 识别同一模型，被拒绝过的框不再提出 |
| `--generation-mode` | `hybrid` | 上游的生成方式：`fast`、`slow`、`hybrid` |
| `--max-new-tokens` | `2048` | 每个查询的生成长度上限；输出被截断的查询返回 `status: error` |
| `--max-queries` | `32` | `/info` 的 max_queries：一次 locate 至多接受的查询数 |
| `--max-image-edge` | `1536` | `/info` 的 max_image_edge：能接受的图像长边，Descrit 发送的图像不会超过它 |
| `--token-env` | `DESCRIT_REGION_TOKEN` | 存放 Bearer token 的环境变量；没有设置或为空时不鉴权 |

**与上游的对接需要按你安装的版本核对**：`adapter.py` 中的 `LocateAnythingBackend` 按撰写时上游公开的接口编写：
`LocateAnythingWorker(model_path, device=...)`，`ground_multi(image, phrase)`、`detect_text(image)` 返回带 `answer` 的字典，
回答中的 `<box><x1><y1><x2><y2></box>` 是框、`<box><x><y></box>` 是点，坐标为 `[0, 1000]` 的整数。上游接口变化时只需改这个类。

## 在 Descrit 中配置

设置 · 区域提供方 → 新建：

- **base_url**：`http://127.0.0.1:8000`（Descrit 在其后拼接 `/info`、`/locate`）；
- **凭据**：设置了 `DESCRIT_REGION_TOKEN` 时，在「凭据」中新建一个值相同的凭据并选中它，Descrit 以 `Authorization: Bearer <凭据>` 发送；
- **并发数**：单卡上的模型一次只处理一个查询（适配器内部串行），并发数 1–2 即可；
- 保存后点「测试」：Descrit 依次请求 `/info` 与一次 `/locate`（64×64 的测试图）。

## 适配器做什么

| 查询（kind） | 调用 | 结果 |
| --- | --- | --- |
| `term`、`custom` | `ground_multi(image, 查询文字)` | 框（与点） |
| `watermark` | `ground_multi(image, "watermark or signature")` | 框；框前的标签文字作为原文 `text`（模型给出时） |
| `text` | `detect_text(image)` | 框；同上 |
| `border` | `ground_multi(image, "image border or frame")` | 框（Descrit 只判断有没有边框） |

- 坐标：上游的 `[0, 1000]` 整数除以 1000，得到协议要求的、相对于本次发送的图像归一化的 `[x_min, y_min, x_max, y_max]`；原点在左上角，x 向右、y 向下。
  Descrit 发送的图像已按 EXIF 校正、合成到白底、只缩小不裁剪，适配器不再旋转或裁剪；
- 点与框分开输出，点不转成框；
- `score` 恒为 null：LocateAnything 不给出分数，不伪造；
- 原文：上游公开的接口与模型卡**没有说明会给出识别出的文字**（文字查询只返回位置）。适配器只把框前紧邻的标签文字当作原文，没有时为 null。
  `ground_multi` 的回答以 `<ref>发给模型的短语</ref>` 开头，与发给模型的短语（如 `watermark or signature`）或查询文字相同（不区分大小写）的标签不算原文；
  `detect_text` 不发短语，它的 `<ref>` 是识别出的文字，例如 `<ref>测试文本</ref><box>…</box><ref>abCD</ref><box>…</box>` 得到原文 `测试文本` 与 `abCD`；
- 每个查询独立处理：输出被截断（`<box>` 没有闭合）或无法解析（块中的整数个数不是 2 或 4）的查询返回 `status: error` 并带说明，其余查询照常；
  没有找到时为 `empty`，包括模型回答 `<box>None</box>`（块的内容为 `None`、`null` 或为空）；
- 每个查询至多 `max_boxes_per_query` 个框（按模型给出的顺序，去掉完全相同的框）；
- 请求不合法时 400，图像超过 `--max-image-edge` 或过大时 413，鉴权失败时 401；
- 日志只记录请求行与状态，不记录请求头（Authorization 的值不进日志）。

## 许可

- **本目录的脚本**：Apache-2.0，与 Descrit 相同（见各文件头）。
- **LocateAnything 的代码**（NVlabs/Eagle 仓库）：仓库说明代码见其 `LICENSE`（Apache-2.0），模型见 `LICENSE_MODEL`。
  其中 `Embodied/locateanything_worker.py` 带 NVIDIA 的专有版权声明（未经许可不得复制、分发）。**不要把上游的文件复制进本目录或 Descrit 仓库**，
  适配器只在运行时从你指定的目录导入它们。
- **LocateAnything-3B 的权重**：适用 [NVIDIA License](https://huggingface.co/nvidia/LocateAnything-3B/blob/main/LICENSE)。
  其第 3.3 节（Use Limitation）规定作品及其派生作品只能非商业地使用，即只用于研究或评估（NVIDIA 及其关联公司除外）；
  模型卡同样写明只用于非商业用途、不允许商业使用。
- 权重由你自己下载，许可的责任由你自己承担。Descrit 不分发、不下载这些权重；适配器作为独立进程通过 HTTP 被调用。
- 依赖的第三方包（torch、transformers 等）各有自己的许可。
