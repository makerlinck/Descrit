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
"""Grounding DINO 适配器的自测，只用标准库（不需要 torch、transformers、Pillow 与模型权重）：

- 查询到文字提示的换算、后处理结果到协议的框的换算（用伪造的后处理结果）；
- 桩后端的协议自测。

运行：``python3 -m unittest -v test_adapter``（在本目录中）。
"""

from __future__ import annotations

import base64
import contextlib
import io
import json
import logging
import threading
import unittest
import urllib.error
import urllib.request
from typing import Any, Dict, List, Optional, Sequence, Tuple

import adapter

TIMEOUT = 10  # 每个请求的上限（秒）
TOKEN = "test-token-not-a-real-secret"
LOGGER = "descrit-grounding-dino"


def fake_jpeg(width: int, height: int) -> bytes:
    """只有 SOI、SOF0 与 EOI 的 JPEG 头（桩后端不解码像素，只核对尺寸）。"""
    sof = bytes([0xFF, 0xC0, 0x00, 0x11, 0x08]) + height.to_bytes(2, "big") + width.to_bytes(2, "big")
    sof += bytes([0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01])
    return b"\xff\xd8" + sof + b"\xff\xd9"


def locate_body(
    queries: List[Dict[str, str]],
    width: int = 640,
    height: int = 480,
    max_boxes: int = 4,
    data: Optional[bytes] = None,
) -> Dict[str, Any]:
    jpeg = fake_jpeg(width, height) if data is None else data
    return {
        "protocol": "descrit.region.v1",
        "image": {
            "media_type": "image/jpeg",
            "data": base64.b64encode(jpeg).decode("ascii"),
            "width": width,
            "height": height,
        },
        "queries": queries,
        "max_boxes_per_query": max_boxes,
    }


def q(qid: str, text: str, kind: str = "term") -> Dict[str, str]:
    return {"id": qid, "text": text, "kind": kind}


def quiet() -> None:
    logging.getLogger(LOGGER).setLevel(logging.CRITICAL)


class Server:
    """在随机端口上运行的适配器（默认用桩后端）。"""

    def __init__(
        self, token: Optional[str] = None, backend: Optional[adapter.Backend] = None, max_image_edge: int = 1333
    ) -> None:
        cfg = adapter.Config(backend or adapter.StubBackend(), max_image_edge=max_image_edge, token=token)
        self.httpd = adapter.make_server(cfg, "127.0.0.1", 0)
        self.base = f"http://127.0.0.1:{self.httpd.server_address[1]}"
        self.thread = threading.Thread(target=self.httpd.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        self.thread.start()

    def close(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()
        self.thread.join(timeout=TIMEOUT)

    def request(
        self, method: str, path: str, body: Any = None, token: Optional[str] = None, raw: Optional[bytes] = None
    ) -> Tuple[int, Any]:
        data = raw if raw is not None else (None if body is None else json.dumps(body).encode("utf-8"))
        req = urllib.request.Request(self.base + path, data=data, method=method)
        if data is not None:
            req.add_header("Content-Type", "application/json")
        if token is not None:
            req.add_header("Authorization", f"Bearer {token}")
        try:
            with urllib.request.urlopen(req, timeout=TIMEOUT) as resp:
                return resp.status, json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as e:
            with e:
                return e.code, json.loads(e.read().decode("utf-8"))


def check_info(test: unittest.TestCase, info: Dict[str, Any]) -> None:
    """协议 Info 的必填字段与类型。"""
    test.assertEqual(set(info), {"protocol", "model", "revision", "adapter", "max_queries", "max_image_edge"})
    test.assertEqual(info["protocol"], "descrit.region.v1")
    test.assertIsInstance(info["model"], str)
    test.assertTrue(1 <= len(info["model"]) <= 200)
    test.assertTrue(info["revision"] is None or isinstance(info["revision"], str))
    test.assertTrue(info["adapter"] is None or isinstance(info["adapter"], str))
    test.assertIsInstance(info["max_queries"], int)
    test.assertTrue(1 <= info["max_queries"] <= 256)
    test.assertTrue(info["max_image_edge"] is None or info["max_image_edge"] >= 64)


def check_locate(test: unittest.TestCase, resp: Dict[str, Any], ids: List[str], max_boxes: int) -> None:
    """协议 LocateResponse 的结构；Grounding DINO 的框都有 [0, 1] 内的分数、按分数降序、没有原文、没有点。"""
    test.assertEqual(set(resp), {"model", "revision", "results"})
    test.assertIsInstance(resp["model"], str)
    test.assertEqual(sorted(r["id"] for r in resp["results"]), sorted(ids))
    for r in resp["results"]:
        test.assertIn(r["status"], ("ok", "empty", "error"))
        test.assertLessEqual(set(r), {"id", "status", "boxes", "points", "message"})
        test.assertLessEqual(len(r["boxes"]), max_boxes)
        test.assertEqual(r["points"], [])
        test.assertEqual(r["status"] == "ok", bool(r["boxes"]))
        for b in r["boxes"]:
            test.assertEqual(set(b), {"box", "score", "text"})
            test.assertEqual(len(b["box"]), 4)
            test.assertIsInstance(b["score"], float)
            test.assertTrue(0 <= b["score"] <= 1, b["score"])
            test.assertIsNone(b["text"], "Grounding DINO does not read text")
            x0, y0, x1, y1 = b["box"]
            test.assertTrue(0 <= x0 < x1 <= 1 and 0 <= y0 < y1 <= 1, b["box"])
        scores = [b["score"] for b in r["boxes"]]
        test.assertEqual(scores, sorted(scores, reverse=True))


class FakeBackend(adapter.Backend):
    """返回预先给定的后处理结果（像素坐标），记录收到的文字提示。"""

    model = "GroundingDINO-fake"

    def __init__(self, detections: Sequence[adapter.Detection], box_threshold: float = 0.35) -> None:
        super().__init__(box_threshold)
        self.detections = list(detections)
        self.prompts: List[str] = []

    def detect(self, image: adapter.ImageInput, prompt: str) -> List[adapter.Detection]:
        self.prompts.append(prompt)
        return list(self.detections)


def run_locate(
    backend: adapter.Backend, queries: List[Dict[str, str]], max_boxes: int = 4
) -> Dict[str, Dict[str, Any]]:
    """不经 HTTP 调用共用层的 locate（640×480 的图像），按 id 返回结果。"""
    cfg = adapter.Config(backend, max_image_edge=1333)
    image = adapter.ImageInput(fake_jpeg(640, 480), 640, 480)
    resp = adapter.region_server.locate(cfg, image, queries, max_boxes)
    return {r["id"]: r for r in resp["results"]}


class PromptTests(unittest.TestCase):
    def test_term_and_custom_queries_are_lowercased_and_end_with_a_dot(self) -> None:
        self.assertEqual(adapter.prompt_for("term", "Red  Umbrella"), "red umbrella.")
        self.assertEqual(adapter.prompt_for("custom", "  a cat. "), "a cat.")
        self.assertEqual(adapter.prompt_for("custom", "school uniform..."), "school uniform.")
        with self.assertRaises(adapter.QueryError):
            adapter.prompt_for("custom", " . ")

    def test_fixed_queries(self) -> None:
        self.assertEqual(adapter.prompt_for("watermark", "watermark"), "watermark. signature.")
        self.assertEqual(adapter.prompt_for("text", "text"), "text.")
        self.assertEqual(adapter.prompt_for("border", "border"), "border. frame.")

    def test_model_name(self) -> None:
        self.assertEqual(adapter.model_name("IDEA-Research/grounding-dino-base"), "grounding-dino-base")
        snapshot = "/cache/hub/models--IDEA-Research--grounding-dino-tiny/snapshots/" + "a" * 40
        self.assertEqual(adapter.model_name(snapshot), "grounding-dino-tiny")
        self.assertEqual(adapter.model_name("/models/my-dino/"), "my-dino")


class ConversionTests(unittest.TestCase):
    """伪造的后处理结果（不依赖 torch）：坐标换算、阈值、排序与上限、空结果、原文。"""

    def setUp(self) -> None:
        quiet()

    def test_pixel_boxes_are_divided_by_the_sent_image_size(self) -> None:
        boxes = adapter.to_boxes([(0.8, [64, 48, 320, 240])], 640, 480, 0.35)
        self.assertEqual(boxes, [{"box": [0.1, 0.1, 0.5, 0.5], "score": 0.8, "text": None}])

    def test_boxes_are_clamped_and_degenerate_boxes_dropped(self) -> None:
        self.assertEqual(adapter.to_boxes([(0.9, [-32, -10, 700, 500])], 640, 480, 0.35)[0]["box"], [0, 0, 1, 1])
        for xyxy in (
            [100, 0, 100, 480],  # 宽为 0
            [0, 300, 640, 200],  # y_max < y_min
            [700, 10, 800, 20],  # 整个在图像之外：夹取后宽为 0
            [float("nan"), 0, 10, 10],
            [0, 0, float("inf"), 10],
        ):
            with self.subTest(xyxy=xyxy):
                self.assertEqual(adapter.to_boxes([(0.9, xyxy)], 640, 480, 0.35), [])

    def test_only_scores_above_the_box_threshold_are_kept(self) -> None:
        detections = [(0.35, [0, 0, 64, 48]), (0.3501, [64, 0, 128, 48]), (0.2, [128, 0, 192, 48])]
        self.assertEqual([b["score"] for b in adapter.to_boxes(detections, 640, 480, 0.35)], [0.3501])
        self.assertEqual(adapter.to_boxes(detections, 640, 480, 0.5), [])
        self.assertEqual(len(adapter.to_boxes(detections, 640, 480, 0.1)), 3)
        self.assertEqual(adapter.to_boxes([(1.2, [0, 0, 64, 48])], 640, 480, 0.35)[0]["score"], 1.0)
        self.assertEqual(adapter.to_boxes([(float("nan"), [0, 0, 64, 48])], 640, 480, 0.35), [])

    def test_boxes_are_sorted_by_score_and_capped_per_query(self) -> None:
        detections = [
            (0.40, [0, 0, 64, 48]),
            (0.90, [100, 100, 200, 200]),
            (0.89, [101, 100, 200, 201]),  # 与 0.90 的框几乎相同（IoU ≥ 0.9）：丢弃
            (0.70, [300, 300, 400, 400]),
            (0.55, [500, 10, 600, 90]),
            (0.30, [10, 400, 60, 470]),  # 低于阈值
        ]
        backend = FakeBackend(detections)
        results = run_locate(backend, [q("q1", "cat"), q("q2", "dog")], max_boxes=3)
        self.assertEqual(results["q1"]["status"], "ok")
        self.assertEqual([b["score"] for b in results["q1"]["boxes"]], [0.9, 0.7, 0.55])
        self.assertEqual(results["q1"]["boxes"][0]["box"], [0.15625, 0.208333, 0.3125, 0.416667])
        self.assertEqual(len(adapter.to_boxes(detections, 640, 480, 0.35)), 4)
        self.assertEqual(backend.prompts, ["cat.", "dog."], "one forward per query")

    def test_no_detection_above_the_threshold_is_empty(self) -> None:
        for detections in ([], [(0.2, [0, 0, 64, 48])], [(0.9, [100, 0, 100, 480])]):
            with self.subTest(detections=detections):
                result = run_locate(FakeBackend(detections), [q("q1", "cat")])["q1"]
                self.assertEqual(result["status"], "empty")
                self.assertEqual(result["boxes"], [])

    def test_watermark_and_text_boxes_have_no_original_text(self) -> None:
        backend = FakeBackend([(0.6, [500, 400, 630, 470])])
        queries = [q("w", "watermark", "watermark"), q("t", "text", "text"), q("b", "border", "border")]
        results = run_locate(backend, queries)
        for qid in ("w", "t", "b"):
            self.assertEqual(results[qid]["status"], "ok", qid)
            self.assertEqual(results[qid]["boxes"][0]["score"], 0.6)
            self.assertIsNone(results[qid]["boxes"][0]["text"], qid)
        self.assertEqual(backend.prompts, ["watermark. signature.", "text.", "border. frame."])

    def test_a_failing_query_does_not_affect_the_others(self) -> None:
        results = run_locate(FakeBackend([(0.6, [0, 0, 64, 48])]), [q("q1", "..."), q("q2", "cat")])
        self.assertEqual(results["q1"]["status"], "error")
        self.assertTrue(results["q1"]["message"])
        self.assertEqual(results["q2"]["status"], "ok")


class ArgumentTests(unittest.TestCase):
    def test_defaults(self) -> None:
        args = adapter.parse_args([])
        self.assertEqual(args.backend, "grounding-dino")
        self.assertEqual(args.model, "IDEA-Research/grounding-dino-base")
        self.assertEqual(args.device, "cuda")
        self.assertIsNone(args.revision)
        self.assertEqual(args.box_threshold, 0.35)
        self.assertEqual(args.max_image_edge, 1333)
        self.assertEqual(args.max_queries, 32)
        self.assertEqual((args.host, args.port), ("127.0.0.1", 8000))

    def test_invalid_arguments(self) -> None:
        for argv in (
            ["--box-threshold", "1"],
            ["--box-threshold", "-0.1"],
            ["--box-threshold", "nan"],
            ["--text-threshold", "0.25"],  # 没有这个参数
            ["--max-queries", "0"],
            ["--max-image-edge", "32"],
        ):
            with self.subTest(argv=argv), contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit):
                    adapter.parse_args(argv)


class ProtocolTests(unittest.TestCase):
    def setUp(self) -> None:
        quiet()
        self.server = Server()

    def tearDown(self) -> None:
        self.server.close()

    def test_info(self) -> None:
        status, info = self.server.request("GET", "/info")
        self.assertEqual(status, 200)
        check_info(self, info)
        self.assertEqual(info["adapter"], adapter.ADAPTER)
        self.assertEqual(info["model"], adapter.StubBackend.model)
        self.assertEqual((info["max_queries"], info["max_image_edge"]), (32, 1333))

    def test_locate_maps_every_query(self) -> None:
        queries = [
            q("q1", "red umbrella"),
            q("q2", "watermark", "watermark"),
            q("q3", "text", "text"),
            q("q4", "border", "border"),
            q("q5", "lamp __empty__", "custom"),
            q("q6", "lamp __low__", "custom"),
            q("q7", "frame __outside__"),
        ]
        status, resp = self.server.request("POST", "/locate", locate_body(queries))
        self.assertEqual(status, 200, resp)
        check_locate(self, resp, [x["id"] for x in queries], 4)
        by_id = {r["id"]: r for r in resp["results"]}
        for qid in ("q1", "q2", "q3", "q4", "q7"):
            self.assertEqual(by_id[qid]["status"], "ok", qid)
            self.assertEqual(len(by_id[qid]["boxes"]), 1, qid)
        self.assertEqual(by_id["q5"]["status"], "empty")
        self.assertEqual(by_id["q6"]["status"], "empty")
        self.assertEqual(by_id["q7"]["boxes"][0]["box"], [0, 0, 1, 1])
        self.assertEqual(resp["model"], adapter.StubBackend.model)

    def test_boxes_are_sorted_and_capped_per_query(self) -> None:
        status, resp = self.server.request("POST", "/locate", locate_body([q("a", "chairs __many__")], max_boxes=3))
        self.assertEqual(status, 200)
        check_locate(self, resp, ["a"], 3)
        self.assertEqual(len(resp["results"][0]["boxes"]), 3)

    def test_a_failing_query_does_not_affect_the_others(self) -> None:
        queries = [q("q1", "cat __error__"), q("q2", "cat __degenerate__"), q("q3", "cat")]
        status, resp = self.server.request("POST", "/locate", locate_body(queries))
        self.assertEqual(status, 200)
        check_locate(self, resp, ["q1", "q2", "q3"], 4)
        by_id = {r["id"]: r for r in resp["results"]}
        self.assertEqual(by_id["q1"]["status"], "error")
        self.assertTrue(by_id["q1"]["message"])
        self.assertEqual(by_id["q2"]["status"], "empty")
        self.assertEqual(by_id["q3"]["status"], "ok")

    def test_invalid_requests(self) -> None:
        good = locate_body([q("q1", "cat")])
        cases = {
            "protocol": dict(good, protocol="descrit.region.v2"),
            "not jpeg": locate_body([q("q1", "cat")], data=b"\x89PNG\r\n\x1a\n"),
            "size mismatch": dict(good, image=dict(good["image"], width=641)),
            "kind": dict(good, queries=[q("a", "x", "object")]),
            "max_boxes": dict(good, max_boxes_per_query=17),
            "too many queries": dict(good, queries=[q(f"q{i}", "x") for i in range(33)]),
        }
        for name, body in cases.items():
            with self.subTest(name):
                status, resp = self.server.request("POST", "/locate", body)
                self.assertEqual(status, 400, resp)
                self.assertIn("error", resp)
        self.assertEqual(self.server.request("POST", "/locate", raw=b"{not json")[0], 400)
        # 长边超过 1333
        too_large = locate_body([q("q1", "cat")], width=1334, height=100)
        self.assertEqual(self.server.request("POST", "/locate", too_large)[0], 413)
        self.assertEqual(self.server.request("GET", "/nope")[0], 404)


class AuthTests(unittest.TestCase):
    def setUp(self) -> None:
        self.logs: List[str] = []
        handler = logging.Handler()
        handler.emit = lambda record: self.logs.append(record.getMessage())  # type: ignore[method-assign]
        self.handler = handler
        logger = logging.getLogger(LOGGER)
        logger.addHandler(handler)
        logger.setLevel(logging.DEBUG)
        logger.propagate = False
        self.server = Server(token=TOKEN)

    def tearDown(self) -> None:
        self.server.close()
        logger = logging.getLogger(LOGGER)
        logger.removeHandler(self.handler)
        logger.setLevel(logging.NOTSET)
        logger.propagate = True

    def test_bearer_token_is_required_on_both_endpoints(self) -> None:
        body = locate_body([q("q1", "cat")])
        for token in (None, "wrong"):
            with self.subTest(token=token):
                self.assertEqual(self.server.request("GET", "/info", token=token)[0], 401)
                self.assertEqual(self.server.request("POST", "/locate", body, token=token)[0], 401)
        status, info = self.server.request("GET", "/info", token=TOKEN)
        self.assertEqual(status, 200)
        check_info(self, info)
        status, resp = self.server.request("POST", "/locate", body, token=TOKEN)
        self.assertEqual(status, 200)
        check_locate(self, resp, ["q1"], 4)
        self.assertTrue(self.logs, "requests are logged")
        self.assertFalse([line for line in self.logs if TOKEN in line or "wrong" in line], self.logs)


if __name__ == "__main__":
    unittest.main()
