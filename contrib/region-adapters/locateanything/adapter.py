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
"""Descrit 区域提供方协议 ``descrit.region.v1`` 的参考适配器：LocateAnything。

HTTP 服务、鉴权、请求校验与图像解码在共用的 ``../common/region_server.py`` 中（只用标准库）：

- ``GET /info``：协议、模型、revision、适配器版本、一次至多的查询数、图像长边上限；
- ``POST /locate``：一张 JPEG 图片与一组查询，每个查询独立定位，返回归一化的框与点。

本文件只有模型后端，可以替换：

- ``--backend stub``：确定性的桩，不需要 torch 与模型权重，用于协议自测与联调；
- ``--backend locateanything``：调用用户自行安装的 LocateAnything 推理代码与权重（延迟导入）。

LocateAnything 输出的坐标是 ``[0, 1000]`` 的整数（``<box><x1><y1><x2><y2></box>`` 为框，
``<box><x><y></box>`` 为点），适配器除以 1000 得到协议要求的归一化坐标。它不给出分数，
所以 ``score`` 恒为 null。协议的完整定义见 Descrit 仓库的 ``contracts/region-provider.yaml``。
"""

from __future__ import annotations

import argparse
import logging
import os
import re
import sys
from typing import Any, Dict, List, Optional, Sequence, Tuple

# 共用的协议层：../common/region_server.py（部署时复制整个 region-adapters 目录）
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), os.pardir, "common"))

import region_server  # noqa: E402
from region_server import (  # noqa: E402,F401 - jpeg_size 与 make_server 供 test_adapter 使用
    MAX_BOX_TEXT,
    TEXT_KINDS,
    ImageInput,
    QueryError,
    jpeg_size,
    make_server,
)

ADAPTER = "descrit-locateanything/0.1.0"

log = logging.getLogger("descrit-locateanything")


# --------------------------------------------------------------------------------------------
# 模型输出的解析
# --------------------------------------------------------------------------------------------

_BOX_BLOCK = re.compile(r"<box>(.*?)</box>", re.S)
_INT = re.compile(r"-?\d+")
#: 不是原文的特殊标记
_SPECIAL = re.compile(r"</?(?:box|null|c|ref|s)>|<\d+>|<\|[^|>]*\|>")
#: 表示没有找到的块内容（去掉空白、不区分大小写），如 ``<box>None</box>``
_NOT_FOUND = ("", "none", "null")

#: watermark 与 border 查询发给 ``ground_multi`` 的短语；term 与 custom 发查询文字
_PHRASES = {"watermark": "watermark or signature", "border": "image border or frame"}


def model_phrase(kind: str, text: str) -> Optional[str]:
    """实际发给模型的短语；text 查询调用 ``detect_text``，不发短语，为 None。"""
    if kind == "text":
        return None
    return _PHRASES.get(kind, text)


def parse_answer(answer: str, kind: str, query_text: str) -> Tuple[List[Dict[str, Any]], List[List[float]]]:
    """把模型的原始回答解析为（框, 点）。坐标从 ``[0, 1000]`` 的整数除以 1000。

    - 四个整数的 ``<box>`` 块是框 ``[x_min, y_min, x_max, y_max]``，两个整数的是点 ``[x, y]``；
    - 内容（去掉空白后）为 ``None``、``null`` 或为空的块表示没有找到，不产生框也不出错；
    - 有 ``<box>`` 而没有对应的 ``</box>``（输出被截断），或块中有整数但个数不是 2 或 4：``QueryError``；
    - watermark 与 text 查询：框之前紧邻的、不是特殊标记的文字当作该框的原文（模型给出了才有）。
      ``ground_multi`` 的回答以 ``<ref>发给模型的短语</ref>`` 开头，所以与发给模型的短语或查询文字相同
      （不区分大小写）的不算原文；``detect_text`` 不发短语，它的 ``<ref>`` 是识别出的原文。
      其它查询的 ``text`` 为 null。
    """
    if answer.count("<box>") != answer.count("</box>"):
        raise QueryError("model output is truncated (unbalanced <box> tags)")
    echoes = [query_text]
    phrase = model_phrase(kind, query_text)
    if phrase is not None:
        echoes.append(phrase)
    boxes: List[Dict[str, Any]] = []
    points: List[List[float]] = []
    last_end = 0
    for m in _BOX_BLOCK.finditer(answer):
        if m.group(1).strip().casefold() in _NOT_FOUND:
            last_end = m.end()
            continue
        numbers = [int(v) for v in _INT.findall(m.group(1))]
        if len(numbers) == 4:
            label = _label_before(answer[last_end : m.start()], echoes) if kind in TEXT_KINDS else None
            boxes.append({"box": [n / 1000.0 for n in numbers], "score": None, "text": label})
        elif len(numbers) == 2:
            points.append([n / 1000.0 for n in numbers])
        else:
            raise QueryError(f"cannot parse box block with {len(numbers)} numbers")
        last_end = m.end()
    return boxes, points


def _label_before(segment: str, echoes: Sequence[str]) -> Optional[str]:
    text = _SPECIAL.sub(" ", segment)
    text = " ".join(text.split())
    if not text or text.casefold() in {" ".join(e.split()).casefold() for e in echoes}:
        return None
    return text[:MAX_BOX_TEXT]


# --------------------------------------------------------------------------------------------
# 后端
# --------------------------------------------------------------------------------------------


class Backend(region_server.Backend):
    """一个后端：``run`` 对一张图片的一个查询返回模型的原始回答（``<box>`` 标记的文字），``parse`` 解析它。"""

    def run(self, image: ImageInput, kind: str, text: str) -> str:
        raise NotImplementedError

    def parse(
        self, output: str, image: ImageInput, kind: str, text: str
    ) -> Tuple[List[Dict[str, Any]], List[List[float]]]:
        return parse_answer(output, kind, text)


class StubBackend(Backend):
    """确定性的桩：按查询文字的哈希生成 LocateAnything 格式的回答，不需要 torch 与模型。

    查询文字中的标记用于测试：``__error__`` 抛出异常；``__truncated__`` 给出被截断的回答；
    ``__empty__`` 与 ``__none__``（``<box>None</box>``）没有结果；``__points__`` 只有点；``__many__`` 给出 20 个框；
    ``__bad__`` 给出无法解析的块。
    text 与 watermark 查询的框前带一段原文（``@stub_text``）。
    """

    model = "LocateAnything-stub"
    revision = "stub"

    def run(self, image: ImageInput, kind: str, text: str) -> str:
        if "__error__" in text:
            raise RuntimeError("stub failure")
        if "__truncated__" in text:
            return "object<box><100><200><300>"
        if "__empty__" in text:
            return "<null>"
        if "__none__" in text:
            return f"<ref>{text}</ref><box>None</box><|im_end|>"
        if "__bad__" in text:
            return "<box><1><2><3></box>"
        if "__points__" in text:
            return "<box><250><750></box><box><500><500></box>"
        count = 20 if "__many__" in text else 1
        seed = sum(text.encode("utf-8")) % 400
        parts = []
        for k in range(count):
            x0 = (seed + 10 * k) % 500
            y0 = (seed * 3 + 7 * k) % 500
            label = "@stub_text" if kind in TEXT_KINDS else text
            parts.append(f"{label}<box><{x0}><{y0}><{x0 + 400}><{y0 + 300}></box>")
        return "".join(parts)


class LocateAnythingBackend(Backend):
    """调用上游的 ``LocateAnythingWorker``（NVlabs/Eagle 仓库 ``Embodied/locateanything_worker.py``）。

    上游代码与权重由用户自行安装，本适配器不复制它们：``--upstream-dir`` 指向上游仓库的 ``Embodied``
    目录（或已经能 ``import locateanything_worker``），``--model`` 指向权重（Hugging Face 的
    ``nvidia/LocateAnything-3B`` 或本地目录）。

    与上游的对接按其公开的接口编写（``LocateAnythingWorker(model_path, device=...)``、``ground_multi``、
    ``detect_text``、``ground_text`` 等返回 ``{"answer": ...}``）；上游接口变化时只需修改这个类。
    请按自己安装的上游版本核对。
    """

    def __init__(
        self,
        model_path: str,
        device: str,
        upstream_dir: Optional[str],
        revision: Optional[str],
        generation_mode: str,
        max_new_tokens: int,
    ) -> None:
        if upstream_dir:
            sys.path.insert(0, os.path.abspath(upstream_dir))
        try:
            import torch  # noqa: F401  (上游依赖；在这里给出清楚的错误)
            from locateanything_worker import LocateAnythingWorker  # type: ignore
        except ImportError as e:  # pragma: no cover - 取决于用户的环境
            raise SystemExit(
                "cannot import the LocateAnything inference code: "
                f"{e}. Install the upstream requirements (see requirements.txt) and pass "
                "--upstream-dir pointing to the Embodied directory of the NVlabs/Eagle repository."
            )
        self._from_pil = region_server.pil_loader("locateanything")
        self._worker = LocateAnythingWorker(model_path, device=device)
        self.model = "LocateAnything-3B"
        self.revision = revision or region_server.revision_from_path(model_path)
        self._generation_mode = generation_mode
        self._max_new_tokens = max_new_tokens

    def run(self, image: ImageInput, kind: str, text: str) -> str:  # pragma: no cover - 需要模型
        img = self._from_pil(image.data)
        opts = {"generation_mode": self._generation_mode, "max_new_tokens": self._max_new_tokens, "verbose": False}
        w = self._worker
        if kind == "text":
            result = w.detect_text(img, **opts)
        else:
            result = w.ground_multi(img, model_phrase(kind, text), **opts)
        answer = result.get("answer") if isinstance(result, dict) else result
        if not isinstance(answer, str):
            raise QueryError("model returned no text answer")
        return answer


class Config(region_server.Config):
    adapter = ADAPTER
    server_version = "descrit-locateanything/0.1"
    logger = log


def main(argv: Optional[Sequence[str]] = None) -> int:
    p = argparse.ArgumentParser(description="Descrit region provider (descrit.region.v1) for LocateAnything")
    region_server.add_listen_arguments(p)
    p.add_argument("--backend", choices=("stub", "locateanything"), default="locateanything")
    p.add_argument("--model", default="nvidia/LocateAnything-3B", help="weights: Hugging Face id or local directory")
    p.add_argument("--upstream-dir", help="the Embodied directory of the NVlabs/Eagle repository")
    p.add_argument("--device", default="cuda")
    p.add_argument("--revision", help="reported model revision (default: snapshot hash from the model path)")
    p.add_argument("--generation-mode", choices=("fast", "slow", "hybrid"), default="hybrid")
    p.add_argument("--max-new-tokens", type=int, default=2048)
    region_server.add_limit_arguments(p, max_image_edge=1536)
    args = p.parse_args(argv)
    region_server.setup_logging()
    region_server.check_limit_arguments(p, args)

    if args.backend == "stub":
        backend: Backend = StubBackend()
    else:
        backend = LocateAnythingBackend(
            args.model, args.device, args.upstream_dir, args.revision, args.generation_mode, args.max_new_tokens
        )
    token = region_server.token_from_env(args.token_env)
    cfg = Config(backend, max_queries=args.max_queries, max_image_edge=args.max_image_edge, token=token)
    return region_server.serve(cfg, args.host, args.port, args.backend)


if __name__ == "__main__":
    sys.exit(main())
