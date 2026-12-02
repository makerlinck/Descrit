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
"""Descrit 区域提供方协议 ``descrit.region.v1`` 的共用协议层，只用标准库。

各适配器（``../locateanything``、``../grounding-dino``）只实现模型后端；与模型无关的部分都在这里：

- HTTP 服务：``GET /info``、``POST /locate``，Bearer 鉴权（常数时间比较），日志只记请求行与状态；
- 请求校验：不合法时 400，图像过大时 413，鉴权失败时 401；
- 图像：base64 解码、从 JPEG 头读出并核对尺寸，以及真实后端用的 Pillow 解码；
- 逐查询的结果：``ok`` / ``empty`` / ``error``，单个查询出错不影响其它查询；框去掉完全相同的，每个查询至多
  ``max_boxes_per_query`` 个；
- 命令行的共用参数（监听地址、``/info`` 的限制、存放 token 的环境变量）与 ``serve``。

后端（``Backend``）分两步：``run`` 在推理锁内对一个查询执行模型（单卡上同一时间只推理一个查询），
``parse`` 在锁外把模型的输出换算为协议的框与点。适配器用 ``Config`` 的子类设置自己的名称与日志器。

适配器这样导入本模块（部署时复制整个 ``region-adapters`` 目录即可）::

    sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), os.pardir, "common"))
    import region_server

协议的完整定义见 Descrit 仓库的 ``contracts/region-provider.yaml``。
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
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Callable, Dict, List, Optional, Sequence, Tuple

PROTOCOL = "descrit.region.v1"
QUERY_KINDS = ("term", "custom", "watermark", "text", "border")
#: 框可以带原文（``text``）的查询
TEXT_KINDS = ("watermark", "text")

#: 协议的上限
MAX_QUERIES_LIMIT = 256
MAX_QUERY_ID = 16
MAX_QUERY_TEXT = 200
MAX_BOXES_LIMIT = 16
MIN_IMAGE_EDGE = 64
#: 框中原文的上限（字符）；Descrit 同样截断到 500
MAX_BOX_TEXT = 500
#: error 查询的说明的上限（字符）
MAX_MESSAGE = 500

#: 一个框：``{"box": [x_min, y_min, x_max, y_max], "score": float | None, "text": str | None}``，归一化坐标
Box = Dict[str, Any]
#: 一个点：``[x, y]``，归一化坐标
Point = List[float]


class RequestError(Exception):
    """请求不合法：返回 ``status``（400 或 413），响应体为 ``{"error": message}``。"""

    def __init__(self, status: int, message: str) -> None:
        super().__init__(message)
        self.status = status
        self.message = message


class QueryError(Exception):
    """一个查询处理失败（例如模型输出被截断或无法解析）：该查询的 status 为 error，其余查询照常。"""


def dedupe_boxes(boxes: List[Box], max_boxes: int) -> List[Box]:
    """去掉完全相同的框，至多 ``max_boxes`` 个（按后端给出的顺序）。"""
    out: List[Box] = []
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


def pil_loader(backend_name: str) -> Callable[[bytes], Any]:  # pragma: no cover - 需要 Pillow
    """返回把 JPEG 字节解码为 RGB 的 ``PIL.Image`` 的函数。没有安装 Pillow 时退出并说明哪个后端需要它。"""
    try:
        from PIL import Image
    except ImportError as e:
        raise SystemExit(f"Pillow is required for the {backend_name} backend: {e}")

    def load(data: bytes):
        img = Image.open(io.BytesIO(data))
        img.load()
        return img.convert("RGB")

    return load


def revision_from_path(path: str) -> Optional[str]:
    """Hugging Face 缓存的快照目录名（提交哈希）的前 12 位；不是这种路径时为 None。"""
    parts = os.path.normpath(path).split(os.sep)
    if len(parts) >= 2 and parts[-2] == "snapshots" and re.fullmatch(r"[0-9a-f]{40}", parts[-1]):
        return parts[-1][:12]
    return None


# --------------------------------------------------------------------------------------------
# 后端与配置
# --------------------------------------------------------------------------------------------


class Backend:
    """一个模型后端。``model`` 与 ``revision`` 是 ``/info`` 与 ``/locate`` 报告的模型与权重版本。

    - ``run``：在推理锁内对一个查询执行模型，返回模型的原始输出（任意类型）；
    - ``parse``：在锁外把 ``run`` 的输出换算为（框, 点），坐标相对于本次发送的图像归一化到 [0, 1]。

    任何一步抛出异常，这个查询的 status 为 error（异常的说明作为 message），其余查询照常。
    """

    model = "unknown"
    revision: Optional[str] = None

    def run(self, image: ImageInput, kind: str, text: str) -> Any:
        raise NotImplementedError

    def parse(self, output: Any, image: ImageInput, kind: str, text: str) -> Tuple[List[Box], List[Point]]:
        raise NotImplementedError


class Config:
    """后端与 ``/info`` 的限制。各适配器用子类设置下面三个类属性。"""

    #: ``/info`` 的 adapter：适配器的名称与版本
    adapter: Optional[str] = None
    #: HTTP 响应的 Server 头
    server_version = "descrit-region-adapter"
    #: 请求行与失败的查询记在这里
    logger = logging.getLogger("descrit-region")

    def __init__(
        self,
        backend: Backend,
        max_queries: int = 32,
        max_image_edge: Optional[int] = None,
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
            "adapter": self.adapter,
            "max_queries": self.max_queries,
            "max_image_edge": self.max_image_edge,
        }


# --------------------------------------------------------------------------------------------
# 协议
# --------------------------------------------------------------------------------------------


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
                output = cfg.backend.run(image, q["kind"], q["text"])
            boxes, points = cfg.backend.parse(output, image, q["kind"], q["text"])
            boxes = dedupe_boxes(boxes, max_boxes)
            status = "ok" if boxes or points else "empty"
            results.append({"id": q["id"], "status": status, "boxes": boxes, "points": points, "message": None})
        except Exception as e:  # noqa: BLE001 - 单个查询的任何失败都只影响它自己
            message = str(e) or type(e).__name__
            cfg.logger.warning("query %s (%s) failed: %s", q["id"], q["kind"], message)
            results.append(
                {"id": q["id"], "status": "error", "boxes": [], "points": [], "message": message[:MAX_MESSAGE]}
            )
    return {"model": cfg.backend.model, "revision": cfg.backend.revision, "results": results}


# --------------------------------------------------------------------------------------------
# HTTP
# --------------------------------------------------------------------------------------------


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    cfg: Config  # 由 make_server 设置

    def log_message(self, format: str, *args: Any) -> None:  # noqa: A002 - 基类的参数名
        # 只记录请求行与状态（基类不会记录请求头；Authorization 的值不进日志）
        self.cfg.logger.info("%s %s", self.address_string(), format % args)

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
    handler = type("BoundHandler", (Handler,), {"cfg": cfg, "server_version": cfg.server_version})
    server = ThreadingHTTPServer((host, port), handler)
    server.daemon_threads = True
    return server


# --------------------------------------------------------------------------------------------
# 命令行
# --------------------------------------------------------------------------------------------


def add_listen_arguments(p: argparse.ArgumentParser) -> None:
    """监听地址：``--host``、``--port``。"""
    p.add_argument("--host", default="127.0.0.1", help="listen address (default 127.0.0.1)")
    p.add_argument("--port", type=int, default=8000)


def add_limit_arguments(p: argparse.ArgumentParser, max_image_edge: int, max_queries: int = 32) -> None:
    """``/info`` 的限制与鉴权：``--max-queries``、``--max-image-edge``、``--token-env``。"""
    p.add_argument("--max-queries", type=int, default=max_queries)
    p.add_argument("--max-image-edge", type=int, default=max_image_edge)
    p.add_argument(
        "--token-env",
        default="DESCRIT_REGION_TOKEN",
        help="environment variable holding the bearer token; unset or empty disables authentication",
    )


def check_limit_arguments(p: argparse.ArgumentParser, args: argparse.Namespace) -> None:
    if not 1 <= args.max_queries <= MAX_QUERIES_LIMIT:
        p.error(f"--max-queries must be in 1..{MAX_QUERIES_LIMIT}")
    if args.max_image_edge < MIN_IMAGE_EDGE:
        p.error(f"--max-image-edge must be at least {MIN_IMAGE_EDGE}")


def setup_logging() -> None:
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")


def token_from_env(name: str) -> Optional[str]:
    """环境变量中的 Bearer token；没有设置或为空时为 None（不鉴权）。"""
    return os.environ.get(name) or None


def serve(cfg: Config, host: str, port: int, backend_name: str) -> int:
    """在 ``host:port`` 上运行，直到 Ctrl-C。"""
    server = make_server(cfg, host, port)
    cfg.logger.info(
        "listening on http://%s:%d (backend %s, model %s, auth %s)",
        host,
        server.server_address[1],
        backend_name,
        cfg.backend.model,
        "on" if cfg.token else "off",
    )
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0
