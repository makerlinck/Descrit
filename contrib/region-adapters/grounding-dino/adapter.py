#!/usr/bin/env python3
# Copyright 2026 The Descrit Authors
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#     http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the License.
"""Descrit 区域提供方协议 ``descrit.region.v1`` 的参考适配器：Grounding DINO。

HTTP 服务、鉴权、请求校验与图像解码在共用的 ``../common/region_server.py`` 中（只用标准库）；
本文件只有模型后端，可以替换：

- ``--backend stub``：确定性的桩，不需要 torch 与模型权重，用于协议自测与联调；
- ``--backend grounding-dino``：Hugging Face transformers 的 Grounding DINO（``AutoProcessor`` 与
  ``AutoModelForZeroShotObjectDetection``，延迟导入；按 transformers 4.57.1 的接口编写）。

每个查询一次前向：文字提示由查询换算（``prompt_for``），后处理给出分数与像素坐标的框（xyxy），
适配器除以本次发送的图像的宽高、夹到 [0, 1]、丢掉退化的框，按分数降序。Grounding DINO 不读文字，
watermark 与 text 查询的框没有原文（``text`` 为 null）。协议的完整定义见 Descrit 仓库的
``contracts/region-provider.yaml``。
"""

from __future__ import annotations

import argparse
import logging
import math
import os
import sys
from typing import Any, List, Optional, Sequence, Tuple

# 共用的协议层：../common/region_server.py（部署时复制整个 region-adapters 目录）
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), os.pardir, "common"))

import region_server  # noqa: E402
from region_server import (  # noqa: E402,F401 - make_server 供 test_adapter 使用
    MAX_BOXES_LIMIT,
    Box,
    ImageInput,
    QueryError,
    make_server,
)

ADAPTER = "descrit-grounding-dino/0.1.0"
DEFAULT_MODEL = "IDEA-Research/grounding-dino-base"
DEFAULT_BOX_THRESHOLD = 0.35
#: 与处理器的默认长边（``size.longest_edge``）一致：更大的图像会被处理器缩小，发送它只浪费带宽
DEFAULT_MAX_IMAGE_EDGE = 1333
#: 同一查询中与分数更高的框 IoU 不小于它的框被丢弃（与 Descrit 对同一查询的框的处理一致）
DUPLICATE_IOU = 0.9

#: 固定查询的文字提示；term 与 custom 用查询文字（``prompt_for``）
PROMPTS = {"watermark": "watermark. signature.", "text": "text.", "border": "border. frame."}

log = logging.getLogger("descrit-grounding-dino")

#: 后处理的一个结果：（分数, [x_min, y_min, x_max, y_max]），像素坐标，相对于本次发送的图像
Detection = Tuple[float, Sequence[float]]


# --------------------------------------------------------------------------------------------
# 查询与结果的换算
# --------------------------------------------------------------------------------------------


def prompt_for(kind: str, text: str) -> str:
    """查询的文字提示：小写、以 ``.`` 结尾（Grounding DINO 以 ``.`` 分隔短语）。"""
    if kind in PROMPTS:
        return PROMPTS[kind]
    phrase = " ".join(text.lower().split()).rstrip(". ")
    if not phrase:
        raise QueryError("query text is empty after normalization")
    return phrase + "."


def _clamp(v: float) -> float:
    return min(max(v, 0.0), 1.0)


def _iou(a: Sequence[float], b: Sequence[float]) -> float:
    iw = min(a[2], b[2]) - max(a[0], b[0])
    ih = min(a[3], b[3]) - max(a[1], b[1])
    if iw <= 0 or ih <= 0:
        return 0.0
    inter = iw * ih
    union = (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - inter
    return inter / union if union > 0 else 0.0


def to_boxes(detections: Sequence[Detection], width: int, height: int, box_threshold: float) -> List[Box]:
    """把后处理的结果换算为协议的框，按分数降序。

    - 只保留分数大于 ``box_threshold`` 的（与后处理的 ``scores > threshold`` 一致）；分数夹到 [0, 1]；
    - 像素坐标除以本次发送的图像的宽高，夹到 [0, 1]；坐标不是有限数、夹取后 ``x_max <= x_min`` 或
      ``y_max <= y_min`` 的框丢弃；
    - 与分数更高的框 IoU 不小于 ``DUPLICATE_IOU`` 的框丢弃，免得几乎相同的框占满每个查询的上限；
      至多 ``MAX_BOXES_LIMIT`` 个（协议的每查询上限），本次请求的上限由共用层截取；
    - Grounding DINO 不读文字：``text`` 一律为 null。
    """
    candidates: List[Tuple[float, List[float]]] = []
    for score, xyxy in detections:
        score = float(score)
        coords = [float(v) for v in xyxy]
        if len(coords) != 4:
            raise QueryError(f"post-processing returned a box with {len(coords)} coordinates")
        if not math.isfinite(score) or score <= box_threshold or not all(math.isfinite(v) for v in coords):
            continue
        x0, y0, x1, y1 = coords
        box = [round(_clamp(v), 6) for v in (x0 / width, y0 / height, x1 / width, y1 / height)]
        if box[2] <= box[0] or box[3] <= box[1]:
            continue
        candidates.append((_clamp(score), box))
    candidates.sort(key=lambda c: c[0], reverse=True)  # 稳定排序：同分的保持模型给出的顺序

    kept: List[Box] = []
    for score, box in candidates:
        if any(_iou(box, k["box"]) >= DUPLICATE_IOU for k in kept):
            continue
        kept.append({"box": box, "score": round(score, 4), "text": None})
        if len(kept) >= MAX_BOXES_LIMIT:
            break
    return kept


# --------------------------------------------------------------------------------------------
# 后端
# --------------------------------------------------------------------------------------------


class Backend(region_server.Backend):
    """Grounding DINO 的后端：``detect`` 对一个文字提示给出后处理的结果（像素坐标），``parse`` 换算为协议的框。"""

    def __init__(self, box_threshold: float = DEFAULT_BOX_THRESHOLD) -> None:
        self.box_threshold = box_threshold

    def detect(self, image: ImageInput, prompt: str) -> List[Detection]:
        raise NotImplementedError

    def run(self, image: ImageInput, kind: str, text: str) -> List[Detection]:
        return self.detect(image, prompt_for(kind, text))

    def parse(self, output: List[Detection], image: ImageInput, kind: str, text: str) -> Tuple[List[Box], List[Any]]:
        return to_boxes(output, image.width, image.height, self.box_threshold), []


class StubBackend(Backend):
    """确定性的桩：按文字提示的哈希给出形如后处理输出的结果（像素坐标），不需要 torch 与模型。

    查询文字中的标记用于测试：``__error__`` 抛出异常；``__empty__`` 没有结果；``__many__`` 给出 20 个分数不同的框；
    ``__low__`` 的分数都不超过阈值；``__outside__`` 的框超出图像（夹取）；``__degenerate__`` 的框面积为 0（丢弃）。
    """

    model = "GroundingDINO-stub"
    revision = "stub"

    def detect(self, image: ImageInput, prompt: str) -> List[Detection]:
        w, h = image.width, image.height
        if "__error__" in prompt:
            raise RuntimeError("stub failure")
        if "__empty__" in prompt:
            return []
        if "__low__" in prompt:
            return [(self.box_threshold, [0, 0, w / 2, h / 2]), (self.box_threshold / 2, [w / 2, 0, w, h / 2])]
        if "__outside__" in prompt:
            return [(0.9, [-0.25 * w, -10.0, 1.5 * w, h + 10.0])]
        if "__degenerate__" in prompt:
            return [(0.9, [w / 2, 0, w / 2, h]), (0.8, [0, h / 3, w, h / 3])]
        count = 20 if "__many__" in prompt else 1
        seed = sum(prompt.encode("utf-8")) % 400
        out: List[Detection] = []
        for k in range(count):
            fx = ((seed + 37 * k) % 500) / 1000
            fy = ((seed * 3 + 53 * k) % 500) / 1000
            score = 0.4 + ((seed + 7 * k) % 59) / 100
            out.append((score, [fx * w, fy * h, (fx + 0.4) * w, (fy + 0.3) * h]))
        return out


class GroundingDinoBackend(Backend):
    """Hugging Face transformers 的 Grounding DINO，按 transformers 4.57.1 的接口编写：

    ``AutoProcessor.from_pretrained``、``AutoModelForZeroShotObjectDetection.from_pretrained``，
    ``processor(images=..., text=..., return_tensors="pt")``，以及
    ``processor.post_process_grounded_object_detection(outputs, input_ids, threshold=...,
    target_sizes=[(height, width)])``，返回每张图一个含 ``scores`` 与 ``boxes``（像素 xyxy）的字典。
    更早的版本中 ``threshold`` 叫 ``box_threshold``；升级 transformers 时请核对这个类。
    后处理的 ``text_threshold`` 只用于从 token 中取出每个框的短语标签；每次前向只有一个查询、不使用标签，所以不传（取默认值）。
    """

    def __init__(
        self, model_path: str, device: str, revision: Optional[str], box_threshold: float
    ) -> None:
        super().__init__(box_threshold)
        try:
            import torch
            from transformers import AutoModelForZeroShotObjectDetection, AutoProcessor
        except ImportError as e:  # pragma: no cover - 取决于用户的环境
            raise SystemExit(
                f"cannot import torch and transformers: {e}. Install torch for your CUDA version, "
                "then pip install -r requirements.txt."
            )
        self._torch = torch
        self._from_jpeg = region_server.pil_loader("grounding-dino")
        self._processor = AutoProcessor.from_pretrained(model_path)
        self._model = AutoModelForZeroShotObjectDetection.from_pretrained(model_path).to(device).eval()
        self._device = device
        self.model = model_name(model_path)
        self.revision = revision or region_server.revision_from_path(model_path)

    def detect(self, image: ImageInput, prompt: str) -> List[Detection]:  # pragma: no cover - 需要模型
        img = self._from_jpeg(image.data)
        with self._torch.inference_mode():
            inputs = self._processor(images=img, text=prompt, return_tensors="pt").to(self._device)
            outputs = self._model(**inputs)
            results = self._processor.post_process_grounded_object_detection(
                outputs,
                inputs.input_ids,
                threshold=self.box_threshold,
                target_sizes=[(image.height, image.width)],
            )
        result = results[0]
        return list(zip(result["scores"].tolist(), result["boxes"].tolist()))


def model_name(path: str) -> str:
    """``/info`` 报告的模型名称：Hugging Face id 或目录的最后一段；Hugging Face 缓存的快照目录取仓库名。"""
    parts = [p for p in os.path.normpath(path).split(os.sep) if p]
    if len(parts) >= 3 and parts[-2] == "snapshots" and parts[-3].startswith("models--"):
        name = parts[-3].split("--")[-1]
    else:
        name = parts[-1] if parts else ""
    return (name or "grounding-dino")[:200]


# --------------------------------------------------------------------------------------------
# 命令行
# --------------------------------------------------------------------------------------------


class Config(region_server.Config):
    adapter = ADAPTER
    server_version = "descrit-grounding-dino/0.1"
    logger = log


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description="Descrit region provider (descrit.region.v1) for Grounding DINO")
    region_server.add_listen_arguments(p)
    p.add_argument("--backend", choices=("stub", "grounding-dino"), default="grounding-dino")
    p.add_argument("--model", default=DEFAULT_MODEL, help="weights: Hugging Face id or local directory")
    p.add_argument("--device", default="cuda", help="torch device (default cuda)")
    p.add_argument("--revision", help="reported model revision (default: snapshot hash from the model path)")
    p.add_argument(
        "--box-threshold",
        type=float,
        default=DEFAULT_BOX_THRESHOLD,
        help=f"keep boxes whose score is above this (default {DEFAULT_BOX_THRESHOLD})",
    )
    region_server.add_limit_arguments(p, max_image_edge=DEFAULT_MAX_IMAGE_EDGE)
    args = p.parse_args(argv)
    region_server.check_limit_arguments(p, args)
    if not 0.0 <= args.box_threshold < 1.0:
        p.error("--box-threshold must be in [0, 1)")
    return args


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = parse_args(argv)
    region_server.setup_logging()
    if args.backend == "stub":
        backend: Backend = StubBackend(args.box_threshold)
    else:
        backend = GroundingDinoBackend(args.model, args.device, args.revision, args.box_threshold)
    token = region_server.token_from_env(args.token_env)
    cfg = Config(backend, max_queries=args.max_queries, max_image_edge=args.max_image_edge, token=token)
    return region_server.serve(cfg, args.host, args.port, args.backend)


if __name__ == "__main__":
    sys.exit(main())

