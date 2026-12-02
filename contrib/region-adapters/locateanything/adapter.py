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

独立的 HTTP 服务（只用标准库）：

- ``GET /info``：协议、模型、revision、适配器版本、一次至多的查询数、图像长边上限；
- ``POST /locate``：一张 JPEG 图片与一组查询，每个查询独立定位，返回归一化的框与点。

后端可以替换：

- ``--backend stub``：确定性的桩，不需要 torch 与模型权重，用于协议自测与联调；
- ``--backend locateanything``：调用用户自行安装的 LocateAnything 推理代码与权重（延迟导入）。

LocateAnything 输出的坐标是 ``[0, 1000]`` 的整数（``<box><x1><y1><x2><y2></box>`` 为框，
``<box><x><y></box>`` 为点），适配器除以 1000 得到协议要求的归一化坐标。它不给出校准过的置信度，
所以 ``score`` 恒为 null。协议的完整定义见 Descrit 仓库的 ``contracts/region-provider.yaml``。
"""

from __future__ import annotations

import argparse
import base64
import binascii
import hmac
import io
import json
import logging
import os
import re
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Dict, List, Optional, Sequence, Tuple

PROTOCOL = "descrit.region.v1"
ADAPTER = "descrit-locateanything/0.1.0"
QUERY_KINDS = ("term", "custom", "watermark", "text", "border")
TEXT_KINDS = ("watermark", "text")

#: 协议的上限
MAX_QUERIES_LIMIT = 256
MAX_QUERY_ID = 16
MAX_QUERY_TEXT = 200
MAX_BOXES_LIMIT = 16
#: 框中原文的上限（字符）；Descrit 同样截断到 500
MAX_BOX_TEXT = 500
#: error 查询的说明的上限（字符）
MAX_MESSAGE = 500

log = logging.getLogger("descrit-locateanything")


class RequestError(Exception):
    """请求不合法：返回 ``status``（400 或 413），响应体为 ``{"error": message}``。"""

    def __init__(self, status: int, message: str) -> None:
        super().__init__(message)
        self.status = status
        self.message = message


class QueryError(Exception):
    """一个查询处理失败（例如模型输出被截断或无法解析）：该查询的 status 为 error，其余查询照常。"""


# --------------------------------------------------------------------------------------------
# 模型输出的解析
# --------------------------------------------------------------------------------------------

_BOX_BLOCK = re.compile(r"<box>(.*?)</box>", re.S)
_INT = re.compile(r"-?\d+")
#: 不是原文的特殊标记
_SPECIAL = re.compile(r"</?(?:box|null|c|ref|s)>|<\d+>|<\|[^|>]*\|>")


def parse_answer(answer: str, kind: str, query_text: str) -> Tuple[List[Dict[str, Any]], List[List[float]]]:
    """把模型的原始回答解析为（框, 点）。坐标从 ``[0, 1000]`` 的整数除以 1000。

    - 四个整数的 ``<box>`` 块是框 ``[x_min, y_min, x_max, y_max]``，两个整数的是点 ``[x, y]``；
    - 有 ``<box>`` 而没有对应的 ``</box>``（输出被截断），或块中的整数个数不是 2 或 4：``QueryError``；
    - watermark 与 text 查询：框之前紧邻的、不是特殊标记的文字当作该框的原文（模型给出了才有），
      与查询文字相同（不区分大小写）的不算原文；其它查询的 ``text`` 为 null。
    """
    if answer.count("<box>") != answer.count("</box>"):
        raise QueryError("model output is truncated (unbalanced <box> tags)")
    boxes: List[Dict[str, Any]] = []
    points: List[List[float]] = []
    last_end = 0
    for m in _BOX_BLOCK.finditer(answer):
        numbers = [int(v) for v in _INT.findall(m.group(1))]
        if len(numbers) == 4:
            label = _label_before(answer[last_end : m.start()], query_text) if kind in TEXT_KINDS else None
            boxes.append({"box": [n / 1000.0 for n in numbers], "score": None, "text": label})
        elif len(numbers) == 2:
            points.append([n / 1000.0 for n in numbers])
        else:
            raise QueryError(f"cannot parse box block with {len(numbers)} numbers")
        last_end = m.end()
    return boxes, points


def _label_before(segment: str, query_text: str) -> Optional[str]:
    text = _SPECIAL.sub(" ", segment)
    text = " ".join(text.split())
    if not text or text.casefold() == query_text.strip().casefold():
        return None
    return text[:MAX_BOX_TEXT]


def dedupe_boxes(boxes: List[Dict[str, Any]], max_boxes: int) -> List[Dict[str, Any]]:
    """去掉完全相同的框，至多 ``max_boxes`` 个（按模型给出的顺序）。"""
    out: List[Dict[str, Any]] = []
    seen = set()
    for b in boxes:
        key = tuple(b["box"])
        if key in seen:
            continue
        seen.add(key)
        out.append(b)
        if len(out) >= max_boxes:
            break
    return out


# --------------------------------------------------------------------------------------------
# 图像
# --------------------------------------------------------------------------------------------


def jpeg_size(data: bytes) -> Tuple[int, int]:
    """从 JPEG 的 SOF 段读出（宽, 高），不解码像素。不是 JPEG 或找不到 SOF 时抛出 ValueError。"""
    if len(data) < 4 or data[0:2] != b"\xff\xd8":
        raise ValueError("not a JPEG (missing SOI marker)")
    i = 2
    n = len(data)
    while i + 4 <= n:
        if data[i] != 0xFF:
            raise ValueError("invalid JPEG marker")
        marker = data[i + 1]
        if marker == 0xFF:  # 填充
            i += 1
            continue
        if marker in (0xD8, 0x01) or 0xD0 <= marker <= 0xD7:
            i += 2
            continue
        if marker == 0xD9:
            break
        length = int.from_bytes(data[i + 2 : i + 4], "big")
        if length < 2 or i + 2 + length > n:
            raise ValueError("truncated JPEG segment")
        if marker in (0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF):
            if length < 7:
                raise ValueError("truncated SOF segment")
            height = int.from_bytes(data[i + 5 : i + 7], "big")
            width = int.from_bytes(data[i + 7 : i + 9], "big")
            return width, height
        if marker == 0xDA:  # 扫描数据开始之前必须已有 SOF
            break
        i += 2 + length
    raise ValueError("no SOF segment in JPEG")


class ImageInput:
    """一张请求中的图像：JPEG 字节与声明的尺寸（已与 JPEG 本身核对）。"""

    def __init__(self, data: bytes, width: int, height: int) -> None:
        self.data = data
        self.width = width
        self.height = height


# --------------------------------------------------------------------------------------------
# 后端
# --------------------------------------------------------------------------------------------


class Backend:
    """一个后端：对一张图片的一个查询返回模型的原始回答（``<box>`` 标记的文字）。"""

    model = "unknown"
    revision: Optional[str] = None

    def run(self, image: ImageInput, kind: str, text: str) -> str:
        raise NotImplementedError


class StubBackend(Backend):
    """确定性的桩：按查询文字的哈希生成 LocateAnything 格式的回答，不需要 torch 与模型。

    查询文字中的标记用于测试：``__error__`` 抛出异常；``__truncated__`` 给出被截断的回答；
    ``__empty__`` 没有结果；``__points__`` 只有点；``__many__`` 给出 20 个框；``__bad__`` 给出无法解析的块。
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
        self._from_pil = _pil_loader()
        self._worker = LocateAnythingWorker(model_path, device=device)
        self.model = "LocateAnything-3B"
        self.revision = revision or _revision_from_path(model_path)
        self._generation_mode = generation_mode
        self._max_new_tokens = max_new_tokens

    def run(self, image: ImageInput, kind: str, text: str) -> str:  # pragma: no cover - 需要模型
        img = self._from_pil(image.data)
        opts = {"generation_mode": self._generation_mode, "max_new_tokens": self._max_new_tokens, "verbose": False}
        w = self._worker
        if kind == "text":
            result = w.detect_text(img, **opts)
        elif kind == "watermark":
            result = w.ground_multi(img, "watermark or signature", **opts)
        elif kind == "border":
            result = w.ground_multi(img, "image border or frame", **opts)
        else:
            result = w.ground_multi(img, text, **opts)
        answer = result.get("answer") if isinstance(result, dict) else result
        if not isinstance(answer, str):
            raise QueryError("model returned no text answer")
        return answer


def _pil_loader():  # pragma: no cover - 需要 Pillow
    try:
        from PIL import Image
    except ImportError as e:
        raise SystemExit(f"Pillow is required for the locateanything backend: {e}")

    def load(data: bytes):
        img = Image.open(io.BytesIO(data))
        img.load()
        return img.convert("RGB")

    return load


def _revision_from_path(path: str) -> Optional[str]:
    """Hugging Face 缓存的快照目录名（提交哈希）的前 12 位；不是这种路径时为 None。"""
    parts = os.path.normpath(path).split(os.sep)
    if len(parts) >= 2 and parts[-2] == "snapshots" and re.fullmatch(r"[0-9a-f]{40}", parts[-1]):
        return parts[-1][:12]
    return None


# --------------------------------------------------------------------------------------------
# 协议
# --------------------------------------------------------------------------------------------


class Config:
    def __init__(
        self,
        backend: Backend,
        max_queries: int = 32,
        max_image_edge: Optional[int] = 1536,
        max_image_bytes: int = 8 << 20,
        max_body_bytes: int = 16 << 20,
        token: Optional[str] = None,
    ) -> None:
        self.backend = backend
        self.max_queries = max_queries
        self.max_image_edge = max_image_edge
        self.max_image_bytes = max_image_bytes
        self.max_body_bytes = max_body_bytes
        self.token = token
        # 模型通常不能并发推理：同一时间只处理一个查询
        self.lock = threading.Lock()

    def info(self) -> Dict[str, Any]:
        return {
            "protocol": PROTOCOL,
            "model": self.backend.model,
            "revision": self.backend.revision,
            "adapter": ADAPTER,
            "max_queries": self.max_queries,
            "max_image_edge": self.max_image_edge,
        }


def _is_int(v: Any) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


def parse_locate(body: Any, cfg: Config) -> Tuple[ImageInput, List[Dict[str, str]], int]:
    """校验 ``POST /locate`` 的请求体。不合法时抛出 ``RequestError``（400，图像过大为 413）。"""
    if not isinstance(body, dict):
        raise RequestError(400, "request body must be a JSON object")
    if body.get("protocol") != PROTOCOL:
        raise RequestError(400, f"protocol must be {PROTOCOL}")
    image = body.get("image")
    if not isinstance(image, dict):
        raise RequestError(400, "image must be an object")
    if image.get("media_type") != "image/jpeg":
        raise RequestError(400, "image.media_type must be image/jpeg")
    width, height, data = image.get("width"), image.get("height"), image.get("data")
    if not (_is_int(width) and width >= 1 and _is_int(height) and height >= 1):
        raise RequestError(400, "image.width and image.height must be positive integers")
    if not isinstance(data, str):
        raise RequestError(400, "image.data must be a base64 string")
    if len(data) > (cfg.max_image_bytes * 4) // 3 + 4:
        raise RequestError(413, "image is too large")
    try:
        raw = base64.b64decode(data, validate=True)
    except (binascii.Error, ValueError):
        raise RequestError(400, "image.data is not valid base64")
    if len(raw) > cfg.max_image_bytes:
        raise RequestError(413, "image is too large")
    try:
        actual = jpeg_size(raw)
    except ValueError as e:
        raise RequestError(400, f"image.data is not a JPEG: {e}")
    if actual != (width, height):
        raise RequestError(400, f"image is {actual[0]}x{actual[1]}, not {width}x{height} as declared")
    if cfg.max_image_edge is not None and max(width, height) > cfg.max_image_edge:
        raise RequestError(413, f"image edge exceeds {cfg.max_image_edge}")

    queries = body.get("queries")
    if not isinstance(queries, list) or not queries:
        raise RequestError(400, "queries must be a non-empty array")
    if len(queries) > min(cfg.max_queries, MAX_QUERIES_LIMIT):
        raise RequestError(400, f"at most {cfg.max_queries} queries")
    seen = set()
    parsed: List[Dict[str, str]] = []
    for i, q in enumerate(queries):
        if not isinstance(q, dict):
            raise RequestError(400, f"queries[{i}] must be an object")
        qid, text, kind = q.get("id"), q.get("text"), q.get("kind")
        if not isinstance(qid, str) or not 1 <= len(qid) <= MAX_QUERY_ID:
            raise RequestError(400, f"queries[{i}].id must be a string of 1..{MAX_QUERY_ID} characters")
        if qid in seen:
            raise RequestError(400, f"queries[{i}].id is duplicated")
        seen.add(qid)
        if not isinstance(text, str) or not 1 <= len(text) <= MAX_QUERY_TEXT:
            raise RequestError(400, f"queries[{i}].text must be a string of 1..{MAX_QUERY_TEXT} characters")
        if kind not in QUERY_KINDS:
            raise RequestError(400, f"queries[{i}].kind must be one of {', '.join(QUERY_KINDS)}")
        parsed.append({"id": qid, "text": text, "kind": kind})
    max_boxes = body.get("max_boxes_per_query")
    if not (_is_int(max_boxes) and 1 <= max_boxes <= MAX_BOXES_LIMIT):
        raise RequestError(400, f"max_boxes_per_query must be an integer in 1..{MAX_BOXES_LIMIT}")
    return ImageInput(raw, width, height), parsed, max_boxes


def locate(cfg: Config, image: ImageInput, queries: Sequence[Dict[str, str]], max_boxes: int) -> Dict[str, Any]:
    """对每个查询独立地定位；单个查询出错不影响其它查询。"""
    results = []
    for q in queries:
        try:
            with cfg.lock:
                answer = cfg.backend.run(image, q["kind"], q["text"])
            boxes, points = parse_answer(answer, q["kind"], q["text"])
            boxes = dedupe_boxes(boxes, max_boxes)
            status = "ok" if boxes or points else "empty"
            results.append({"id": q["id"], "status": status, "boxes": boxes, "points": points, "message": None})
        except Exception as e:  # noqa: BLE001 - 单个查询的任何失败都只影响它自己
            message = str(e) or type(e).__name__
            log.warning("query %s (%s) failed: %s", q["id"], q["kind"], message)
            results.append(
                {"id": q["id"], "status": "error", "boxes": [], "points": [], "message": message[:MAX_MESSAGE]}
            )
    return {"model": cfg.backend.model, "revision": cfg.backend.revision, "results": results}


# --------------------------------------------------------------------------------------------
# HTTP
# --------------------------------------------------------------------------------------------


class Handler(BaseHTTPRequestHandler):
    server_version = "descrit-locateanything/0.1"
    protocol_version = "HTTP/1.1"
    cfg: Config  # 由 make_server 设置

    def log_message(self, format: str, *args: Any) -> None:  # noqa: A002 - 基类的参数名
        # 只记录请求行与状态（基类不会记录请求头；Authorization 的值不进日志）
        log.info("%s %s", self.address_string(), format % args)

    def _send_json(self, status: int, payload: Dict[str, Any]) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _authorized(self) -> bool:
        token = self.cfg.token
        if not token:
            return True
        header = self.headers.get("Authorization", "")
        scheme, _, value = header.partition(" ")
        if scheme.lower() != "bearer":
            return False
        return hmac.compare_digest(value.strip().encode("utf-8"), token.encode("utf-8"))

    def _drain(self) -> None:
        """读掉（并丢弃）请求体，保持连接可以复用。"""
        length = self.headers.get("Content-Length")
        if length and length.isdigit():
            remaining = int(length)
            while remaining > 0:
                chunk = self.rfile.read(min(remaining, 1 << 16))
                if not chunk:
                    break
                remaining -= len(chunk)

    def do_GET(self) -> None:  # noqa: N802 - 基类的方法名
        if self.path != "/info":
            self._send_json(404 if self.path != "/locate" else 405, {"error": "not found"})
            return
        if not self._authorized():
            self._send_json(401, {"error": "unauthorized"})
            return
        self._send_json(200, self.cfg.info())

    def do_POST(self) -> None:  # noqa: N802 - 基类的方法名
        if self.path != "/locate":
            self._drain()
            self._send_json(404 if self.path != "/info" else 405, {"error": "not found"})
            return
        if not self._authorized():
            self._drain()
            self._send_json(401, {"error": "unauthorized"})
            return
        length = self.headers.get("Content-Length")
        if length is None or not length.isdigit():
            self.close_connection = True
            self._send_json(411, {"error": "Content-Length is required"})
            return
        if int(length) > self.cfg.max_body_bytes:
            self.close_connection = True
            self._send_json(413, {"error": "request body is too large"})
            return
        raw = self.rfile.read(int(length))
        try:
            body = json.loads(raw.decode("utf-8"))
            image, queries, max_boxes = parse_locate(body, self.cfg)
        except RequestError as e:
            self._send_json(e.status, {"error": e.message})
            return
        except (UnicodeDecodeError, ValueError):
            self._send_json(400, {"error": "request body is not valid JSON"})
            return
        self._send_json(200, locate(self.cfg, image, queries, max_boxes))


def make_server(cfg: Config, host: str = "127.0.0.1", port: int = 8000) -> ThreadingHTTPServer:
    handler = type("BoundHandler", (Handler,), {"cfg": cfg})
    server = ThreadingHTTPServer((host, port), handler)
    server.daemon_threads = True
    return server


def main(argv: Optional[Sequence[str]] = None) -> int:
    p = argparse.ArgumentParser(description="Descrit region provider (descrit.region.v1) for LocateAnything")
    p.add_argument("--host", default="127.0.0.1", help="listen address (default 127.0.0.1)")
    p.add_argument("--port", type=int, default=8000)
    p.add_argument("--backend", choices=("stub", "locateanything"), default="locateanything")
    p.add_argument("--model", default="nvidia/LocateAnything-3B", help="weights: Hugging Face id or local directory")
    p.add_argument("--upstream-dir", help="the Embodied directory of the NVlabs/Eagle repository")
    p.add_argument("--device", default="cuda")
    p.add_argument("--revision", help="reported model revision (default: snapshot hash from the model path)")
    p.add_argument("--generation-mode", choices=("fast", "slow", "hybrid"), default="hybrid")
    p.add_argument("--max-new-tokens", type=int, default=2048)
    p.add_argument("--max-queries", type=int, default=32)
    p.add_argument("--max-image-edge", type=int, default=1536)
    p.add_argument(
        "--token-env",
        default="DESCRIT_REGION_TOKEN",
        help="environment variable holding the bearer token; unset or empty disables authentication",
    )
    args = p.parse_args(argv)
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
    if not 1 <= args.max_queries <= MAX_QUERIES_LIMIT:
        p.error(f"--max-queries must be in 1..{MAX_QUERIES_LIMIT}")
    if args.max_image_edge < 64:
        p.error("--max-image-edge must be at least 64")

    if args.backend == "stub":
        backend: Backend = StubBackend()
    else:
        backend = LocateAnythingBackend(
            args.model, args.device, args.upstream_dir, args.revision, args.generation_mode, args.max_new_tokens
        )
    token = os.environ.get(args.token_env) or None
    cfg = Config(backend, max_queries=args.max_queries, max_image_edge=args.max_image_edge, token=token)
    server = make_server(cfg, args.host, args.port)
    log.info(
        "listening on http://%s:%d (backend %s, model %s, auth %s)",
        args.host,
        server.server_address[1],
        args.backend,
        backend.model,
        "on" if token else "off",
    )
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
