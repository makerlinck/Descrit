# Grounding DINO 区域提供方适配器

Descrit 的区域提供方是实现 `descrit.region.v1` 协议（Descrit 仓库的 `contracts/region-provider.yaml`）的外部 HTTP 服务。
本目录是用 [Grounding DINO](https://github.com/IDEA-Research/GroundingDINO)（IDEA Research 的开放词汇目标检测模型）实现这个协议的**参考适配器**，
通过 Hugging Face transformers 加载 [`IDEA-Research/grounding-dino-base`](https://huggingface.co/IDEA-Research/grounding-dino-base)：

- `adapter.py`：Grounding DINO 的后端（torch、transformers 与权重由你自己安装）；
- `../common/region_server.py`：与模型无关的协议层（HTTP 服务、鉴权、请求校验、图像解码），只用 Python 标准库，与其它区域适配器共用；
- `test_adapter.py`：只用标准库的自测：桩后端的协议自测，以及用伪造的后处理结果测试坐标换算、阈值、排序与上限；
- `requirements.txt`：真实后端需要的包。

`adapter.py` 从同级的 `../common/` 导入协议层，部署时复制整个 `region-adapters/` 目录。

`contrib/` 中的内容不属于 Descrit 的任何构建产物，**不随发行版分发**。适配器是独立的进程，Descrit 只通过 HTTP 调用它；**模型权重由你自己下载**。

## 与 LocateAnything 适配器的分工

- **Grounding DINO**：开放词汇的目标检测，物体的框准，每个框带分数。适合词条（`term`）与自定义（`custom`）查询；
- **Grounding DINO 不读文字**：水印与文字查询只给出位置，框的原文（`text`）一律为 null。**要读出原文请用 LocateAnything 适配器**（`../locateanything/`），它擅长文字的框选与读取。

两个适配器可以同时运行（用不同的端口），在 Descrit 中配置为两个区域提供方，按任务选用。

## 运行

### 桩后端（联调与自测）

```bash
python3 adapter.py --backend stub --port 8001
python3 -m unittest -v test_adapter      # 自测
```

桩后端按文字提示的哈希返回确定的框与分数，模型名为 `GroundingDINO-stub`。

### Grounding DINO

1. 按本机的 CUDA 版本安装 torch 与 torchvision，再 `pip install -r requirements.txt`；
2. 下载权重 `IDEA-Research/grounding-dino-base`（先阅读下面的许可）到本地目录；也可以直接传 Hugging Face id，首次启动时 transformers 会把权重下载到你的 Hugging Face 缓存；
3. 启动：

```bash
export DESCRIT_REGION_TOKEN='<随便生成的一段长随机串>'   # 可选：设置后要求 Bearer 鉴权
python3 adapter.py --backend grounding-dino \
  --model /path/to/grounding-dino-base \
  --host 127.0.0.1 --port 8001
```

参数：

| 参数 | 默认 | 说明 |
| --- | --- | --- |
| `--host` / `--port` | `127.0.0.1` / `8000` | 监听地址。只在本机使用时保持 `127.0.0.1`；与 LocateAnything 同时运行时用不同的端口 |
| `--backend` | `grounding-dino` | `grounding-dino` 或 `stub` |
| `--model` | `IDEA-Research/grounding-dino-base` | 权重：Hugging Face 的 id 或本地目录 |
| `--device` | `cuda` | torch 的设备，如 `cuda`、`cuda:1`、`cpu` |
| `--revision` | 快照目录名的前 12 位 | `/info` 报告的 revision（只用于报告，不决定加载哪个版本）。`--model` 是 Hugging Face 缓存的快照目录（`.../snapshots/<提交哈希>`）时自动取得，否则为 null，建议显式指定。换了权重时应当随之改变：Descrit 用 `<模型>@<revision>` 识别同一模型，被拒绝过的框不再提出 |
| `--box-threshold` | `0.35` | 只保留分数大于它的框 |
| `--max-queries` | `32` | `/info` 的 max_queries：一次 locate 至多接受的查询数 |
| `--max-image-edge` | `1333` | `/info` 的 max_image_edge：能接受的图像长边。与处理器的默认长边一致（处理器把图像缩放到短边 800、长边不超过 1333），更大的图像只浪费带宽 |
| `--token-env` | `DESCRIT_REGION_TOKEN` | 存放 Bearer token 的环境变量；没有设置或为空时不鉴权 |

`/info` 报告的模型名取 `--model` 的最后一段（Hugging Face 缓存的快照目录取仓库名），默认为 `grounding-dino-base`。

**与 transformers 的对接按 4.57.1 编写**：`AutoProcessor` 与 `AutoModelForZeroShotObjectDetection`，后处理调用
`processor.post_process_grounded_object_detection(outputs, input_ids, threshold=..., target_sizes=[(高, 宽)])`。
这个方法的参数名在不同版本中变过（更早的版本中 `threshold` 叫 `box_threshold`），升级 transformers 时请核对 `adapter.py` 中的 `GroundingDinoBackend`。

## 在 Descrit 中配置

设置 · 区域提供方 → 新建：

- **base_url**：`http://127.0.0.1:8001`（Descrit 在其后拼接 `/info`、`/locate`）；
- **凭据**：设置了 `DESCRIT_REGION_TOKEN` 时，在「凭据」中新建一个值相同的凭据并选中它，Descrit 以 `Authorization: Bearer <凭据>` 发送；
- **并发数**：单卡上的模型一次只处理一个查询（适配器内部串行），并发数 1–2 即可；
- 保存后点「测试」：Descrit 依次请求 `/info` 与一次 `/locate`（64×64 的测试图）。

## 适配器做什么

| 查询（kind） | 文字提示 | 结果 |
| --- | --- | --- |
| `term`、`custom` | 查询文字，小写、以 `.` 结尾（如 `red umbrella.`） | 框与分数 |
| `watermark` | `watermark. signature.` | 框与分数；原文 `text` 为 null |
| `text` | `text.` | 框与分数；原文 `text` 为 null |
| `border` | `border. frame.` | 框与分数（Descrit 只判断有没有边框） |

- 每个查询各做一次前向（同一张图像对每个查询各编码一次），推理在一把锁内串行执行，单卡上同一时间只推理一个查询；推理在 `torch.inference_mode()` 中进行；
- 坐标：后处理以本次发送的图像的（高, 宽）为 `target_sizes`，得到像素坐标的 `[x_min, y_min, x_max, y_max]`；适配器除以图像的宽高，夹到 [0, 1]，丢掉坐标不是有限数或夹取后面积为 0 的框。
  原点在左上角，x 向右、y 向下。Descrit 发送的图像已按 EXIF 校正、合成到白底、只缩小不裁剪，适配器不再旋转或裁剪；
- `score`：后处理给出的框的分数（框与文字提示中各 token 匹配的 sigmoid 概率的最大值），在 [0, 1] 内，越高越可信；只保留大于 `--box-threshold` 的框。
  分数没有校准，不能与其它模型（如 LocateAnything）的分数比较；Descrit 只在审核界面显示它，不据此筛选或自动接受；
- 每个查询的框按分数降序；与分数更高的框 IoU ≥ 0.9 的框丢弃（Descrit 对同一查询也这样处理，在适配器中先做，免得几乎相同的框占满上限），再取前 `max_boxes_per_query` 个；
- 不给出点（`points` 为空）；没有找到时为 `empty`；模型出错的查询返回 `status: error` 并带说明，其余查询照常；
- 请求不合法时 400，图像超过 `--max-image-edge` 或过大时 413，鉴权失败时 401；
- 日志只记录请求行与状态，不记录请求头（Authorization 的值不进日志）。

## 适合与不适合的查询

- **适合**：看得见、有边界的物体、部件与服饰，用简短的名词短语，如 `cat`、`red umbrella`、`school uniform`、`hand`。物体的框通常比 LocateAnything 准；
- **可用但有局限**：
  - `watermark`：能框出水印或署名的位置，但读不出文字（原文为 null）；淡的、半透明的水印可能找不到；
  - `text`：能框出画面中的文字区域，同样没有原文；
  - `border`：`border. frame.` 也可能匹配画面中的画框、窗框等物体，而不只是图像的边框；
- **不适合**：
  - 需要原文的水印与文字：用 LocateAnything；
  - 抽象的、不对应画面区域的词条，如画风、情绪、构图（`watercolor`、`sad`、`from above`）；
  - 依赖关系、动作、否定或数量的长句（如 `girl not holding umbrella`、`three cats`）：模型只按名词短语匹配，结果不可靠。

## 后续：多个查询合成一次前向

Grounding DINO 的文字提示可以同时包含多个短语（如 `cat. red umbrella. watermark.`），一次前向检测全部短语，图像只编码一次，查询多时快很多。
适配器目前**每个查询各做一次前向**，先保证正确。合成时要注意：

- **框归属哪个短语会出错**：后处理按超过文字阈值（`text_threshold`）的 token 取出每个框的短语标签。短语共享 token 时（如 `hat` 与 `red hat`、`umbrella` 与 `red umbrella`），
  一个框可能被标成另一个短语，或得到跨短语拼接的标签，框就归到错误的查询；可靠的做法是自己按每个短语的 token 区间归属，而不是解析解码出的标签；
- 同一提示中的短语共用检测查询，相互包含的概念（如 `cat` 与 `animal`）会争抢同一批框，分数也与单独查询时不完全相同，阈值需要重新调整；
- 文字长度有上限（模型的 `max_text_len` 为 256 个 token），查询多时要分批；
- 那时再加文字阈值的参数。现在每次前向只有一个查询，不需要短语标签：transformers 4.57.1 的后处理只用 `text_threshold` 取出短语标签、不用它筛选框，所以适配器不提供这个参数。

## 许可

撰写时核对了以下来源（以你下载时的说明为准）：

- **本目录的脚本**：Apache-2.0，与 Descrit 相同（见各文件头）。
- **Grounding DINO 的代码**：原始实现 [IDEA-Research/GroundingDINO](https://github.com/IDEA-Research/GroundingDINO) 的许可为
  [Apache-2.0](https://github.com/IDEA-Research/GroundingDINO/blob/main/LICENSE)（Copyright 2023 - present, IDEA Research）。
  本适配器使用的是 transformers 中的实现（`transformers/models/grounding_dino`），同样是 Apache-2.0（The HuggingFace Inc. team）。
  适配器不复制它们的代码，只在运行时导入 transformers。
- **`IDEA-Research/grounding-dino-base` 的权重**：[模型卡](https://huggingface.co/IDEA-Research/grounding-dino-base)的元数据声明许可为 `apache-2.0`；
  权重仓库中没有单独的许可文件，模型卡也没有写其它使用限制。原始仓库的 README 对检查点没有另外的许可说明。
- 权重由你自己下载（或由 transformers 在首次启动时下载到你的缓存），许可的责任由你自己承担。Descrit 不分发、不下载这些权重；适配器作为独立进程通过 HTTP 被调用。
- 依赖的第三方包（torch、torchvision、transformers、Pillow 等）各有自己的许可。
