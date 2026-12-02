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
"""适配器的协议自测：桩后端，只用标准库（不需要 torch、Pillow 与模型权重）。

运行：``python3 -m unittest -v test_adapter``（在本目录中）。
"""

from __future__ import annotations

import base64
import json
import logging
import threading
import unittest
import urllib.error
import urllib.request
from typing import Any, Dict, List, Optional, Tuple

import adapter

TIMEOUT = 10  # 每个请求的上限（秒）
TOKEN = "test-token-not-a-real-secret"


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


class Server:
    """在随机端口上运行的适配器（桩后端）。"""

    def __init__(self, token: Optional[str] = None, max_queries: int = 32, max_image_edge: int = 1536) -> None:
        cfg = adapter.Config(
            adapter.StubBackend(), max_queries=max_queries, max_image_edge=max_image_edge, token=token
        )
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
    """协议 LocateResponse 的结构：每个查询恰好一项、状态、框与点的形状、坐标在 [0, 1] 内。"""
    test.assertEqual(set(resp), {"model", "revision", "results"})
    test.assertIsInstance(resp["model"], str)
    test.assertEqual(sorted(r["id"] for r in resp["results"]), sorted(ids))
    for r in resp["results"]:
        test.assertIn(r["status"], ("ok", "empty", "error"))
        test.assertLessEqual(set(r), {"id", "status", "boxes", "points", "message"})
        test.assertLessEqual(len(r["boxes"]), max_boxes)
        if r["status"] != "ok":
            test.assertEqual(r["boxes"], [])
        else:
            test.assertTrue(r["boxes"] or r["points"])
        for b in r["boxes"]:
            test.assertEqual(set(b), {"box", "score", "text"})
            test.assertEqual(len(b["box"]), 4)
            test.assertIsNone(b["score"], "LocateAnything has no calibrated confidence")
            x0, y0, x1, y1 = b["box"]
            test.assertTrue(0 <= x0 < x1 <= 1 and 0 <= y0 < y1 <= 1, b["box"])
        for p in r["points"]:
            test.assertEqual(len(p), 2)
            test.assertTrue(all(0 <= v <= 1 for v in p))


class ParseTests(unittest.TestCase):
    def test_boxes_and_points_are_divided_by_1000(self) -> None:
        boxes, points = adapter.parse_answer("cat<box><120><300><480><910></box><box><310><620></box>", "term", "cat")
        self.assertEqual(boxes, [{"box": [0.12, 0.3, 0.48, 0.91], "score": None, "text": None}])
        self.assertEqual(points, [[0.31, 0.62]])

    def test_text_queries_keep_the_label_as_the_original_text(self) -> None:
        boxes, _ = adapter.parse_answer("<null>@mira_draws<box><700><900><980><970></box>", "text", "text")
        self.assertEqual(boxes[0]["text"], "@mira_draws")
        # 与查询文字相同的标签不是原文；其它查询不带原文
        boxes, _ = adapter.parse_answer("watermark<box><1><2><3><4></box>", "watermark", "watermark")
        self.assertIsNone(boxes[0]["text"])
        boxes, _ = adapter.parse_answer("hat<box><1><2><3><4></box>", "custom", "red hat")
        self.assertIsNone(boxes[0]["text"])

    def test_truncated_and_malformed_answers_fail_the_query(self) -> None:
        with self.assertRaises(adapter.QueryError):
            adapter.parse_answer("cat<box><1><2><3>", "term", "cat")
        with self.assertRaises(adapter.QueryError):
            adapter.parse_answer("<box><1><2><3></box>", "term", "cat")
        self.assertEqual(adapter.parse_answer("<null>", "term", "cat"), ([], []))

    def test_box_none_means_nothing_found(self) -> None:
        # 模型没有找到目标时的真实回答：不产生框，也不是出错
        for answer, kind, text in (
            ("<ref>watermark or signature</ref><box>None</box><|im_end|>", "watermark", "watermark"),
            ("<ref>red umbrella</ref><box>None</box><|im_end|>", "term", "red umbrella"),
            ("<box> null </box>", "custom", "lamp"),
            ("<box></box>", "term", "cat"),
        ):
            with self.subTest(answer=answer):
                self.assertEqual(adapter.parse_answer(answer, kind, text), ([], []))
        # 之后的框照常解析，原文取两个块之间的文字
        answer = "<ref>sign</ref><box>None</box><ref>abCD</ref><box><1><2><3><4></box>"
        boxes, _ = adapter.parse_answer(answer, "text", "text")
        self.assertEqual(boxes, [{"box": [0.001, 0.002, 0.003, 0.004], "score": None, "text": "abCD"}])
        # 块内有数字但个数不是 2 或 4 时仍然出错
        with self.assertRaises(adapter.QueryError):
            adapter.parse_answer("<ref>cat</ref><box><1><2><3></box><|im_end|>", "term", "cat")

    def test_the_phrase_sent_to_the_model_is_not_the_original_text(self) -> None:
        # ground_multi 的回答以发给模型的短语开头；watermark 查询发的是 "watermark or signature"
        answer = "<ref>watermark or signature</ref><box><700><900><980><970></box><|im_end|>"
        boxes, _ = adapter.parse_answer(answer, "watermark", "watermark")
        self.assertEqual(boxes, [{"box": [0.7, 0.9, 0.98, 0.97], "score": None, "text": None}])
        answer = "<ref>Watermark or  Signature</ref><box><1><2><3><4></box>"
        boxes, _ = adapter.parse_answer(answer, "watermark", "watermark")
        self.assertIsNone(boxes[0]["text"])
        # detect_text 的 <ref> 是识别出的原文
        answer = (
            "<ref>测试文本</ref><box><100><120><400><180></box><ref>abCD</ref><box><500><600><700><650></box><|im_end|>"
        )
        boxes, _ = adapter.parse_answer(answer, "text", "text")
        self.assertEqual([b["text"] for b in boxes], ["测试文本", "abCD"])

    def test_jpeg_size(self) -> None:
        self.assertEqual(adapter.jpeg_size(fake_jpeg(1280, 960)), (1280, 960))
        for bad in (b"", b"\x89PNG\r\n", b"\xff\xd8\xff\xd9"):
            with self.assertRaises(ValueError):
                adapter.jpeg_size(bad)


class ProtocolTests(unittest.TestCase):
    def setUp(self) -> None:
        logging.getLogger("descrit-locateanything").setLevel(logging.CRITICAL)
        self.server = Server()

    def tearDown(self) -> None:
        self.server.close()

    def test_info(self) -> None:
        status, info = self.server.request("GET", "/info")
        self.assertEqual(status, 200)
        check_info(self, info)
        self.assertEqual(info["adapter"], adapter.ADAPTER)
        self.assertEqual(info["max_queries"], 32)

    def test_locate_maps_every_query(self) -> None:
        queries = [
            q("q1", "red umbrella"),
            q("q2", "watermark", "watermark"),
            q("q3", "text", "text"),
            q("q4", "border", "border"),
            q("q5", "lamp __empty__", "custom"),
            q("q6", "dog __points__", "custom"),
        ]
        status, resp = self.server.request("POST", "/locate", locate_body(queries))
        self.assertEqual(status, 200, resp)
        check_locate(self, resp, [x["id"] for x in queries], 4)
        by_id = {r["id"]: r for r in resp["results"]}
        self.assertEqual(by_id["q1"]["status"], "ok")
        self.assertEqual(len(by_id["q1"]["boxes"]), 1)
        self.assertIsNone(by_id["q1"]["boxes"][0]["text"], "only watermark and text queries carry text")
        self.assertEqual(by_id["q2"]["boxes"][0]["text"], "@stub_text")
        self.assertEqual(by_id["q3"]["boxes"][0]["text"], "@stub_text")
        self.assertEqual(by_id["q5"]["status"], "empty")
        self.assertEqual(by_id["q5"]["boxes"], [])
        self.assertEqual(by_id["q6"]["status"], "ok")
        self.assertEqual(by_id["q6"]["boxes"], [])
        self.assertEqual(by_id["q6"]["points"], [[0.25, 0.75], [0.5, 0.5]])
        self.assertEqual(resp["model"], adapter.StubBackend.model)

    def test_boxes_are_capped_per_query(self) -> None:
        status, resp = self.server.request("POST", "/locate", locate_body([q("a", "chairs __many__")], max_boxes=3))
        self.assertEqual(status, 200)
        check_locate(self, resp, ["a"], 3)
        self.assertEqual(len(resp["results"][0]["boxes"]), 3)

    def test_a_failing_query_does_not_affect_the_others(self) -> None:
        queries = [
            q("q1", "cat __error__"),
            q("q2", "cat __truncated__"),
            q("q3", "cat __bad__"),
            q("q4", "cat"),
        ]
        status, resp = self.server.request("POST", "/locate", locate_body(queries))
        self.assertEqual(status, 200)
        check_locate(self, resp, ["q1", "q2", "q3", "q4"], 4)
        by_id = {r["id"]: r for r in resp["results"]}
        for qid in ("q1", "q2", "q3"):
            self.assertEqual(by_id[qid]["status"], "error", qid)
            self.assertTrue(by_id[qid]["message"])
        self.assertEqual(by_id["q4"]["status"], "ok")

    def test_nothing_found_is_empty(self) -> None:
        queries = [q("q1", "lamp __none__"), q("q2", "watermark __none__", "watermark")]
        status, resp = self.server.request("POST", "/locate", locate_body(queries))
        self.assertEqual(status, 200)
        check_locate(self, resp, ["q1", "q2"], 4)
        self.assertEqual([r["status"] for r in resp["results"]], ["empty", "empty"])

    def test_invalid_requests_are_400(self) -> None:
        good = locate_body([q("q1", "cat")])
        cases = {
            "protocol": dict(good, protocol="descrit.region.v2"),
            "media_type": dict(good, image=dict(good["image"], media_type="image/png")),
            "base64": dict(good, image=dict(good["image"], data="not base64!")),
            "not jpeg": locate_body([q("q1", "cat")], data=b"\x89PNG\r\n\x1a\n"),
            "size mismatch": dict(good, image=dict(good["image"], width=641)),
            "no queries": dict(good, queries=[]),
            "duplicate id": dict(good, queries=[q("a", "x"), q("a", "y")]),
            "long id": dict(good, queries=[q("q" * 17, "x")]),
            "empty text": dict(good, queries=[q("a", "")]),
            "kind": dict(good, queries=[q("a", "x", "object")]),
            "max_boxes": dict(good, max_boxes_per_query=17),
            "bool max_boxes": dict(good, max_boxes_per_query=True),
            "too many queries": dict(good, queries=[q(f"q{i}", "x") for i in range(33)]),
        }
        for name, body in cases.items():
            with self.subTest(name):
                status, resp = self.server.request("POST", "/locate", body)
                self.assertEqual(status, 400, resp)
                self.assertIn("error", resp)
        status, _ = self.server.request("POST", "/locate", raw=b"{not json")
        self.assertEqual(status, 400)

    def test_large_images_are_413(self) -> None:
        status, _ = self.server.request("POST", "/locate", locate_body([q("q1", "cat")], width=2000, height=100))
        self.assertEqual(status, 413)

    def test_unknown_paths(self) -> None:
        self.assertEqual(self.server.request("GET", "/nope")[0], 404)
        self.assertEqual(self.server.request("GET", "/locate")[0], 405)


class AuthTests(unittest.TestCase):
    def setUp(self) -> None:
        self.logs: List[str] = []
        handler = logging.Handler()
        handler.emit = lambda record: self.logs.append(record.getMessage())  # type: ignore[method-assign]
        self.handler = handler
        logger = logging.getLogger("descrit-locateanything")
        logger.addHandler(handler)
        logger.setLevel(logging.DEBUG)
        logger.propagate = False
        self.server = Server(token=TOKEN)

    def tearDown(self) -> None:
        self.server.close()
        logger = logging.getLogger("descrit-locateanything")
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
