// @vitest-environment node
// 上传分批的上限按真实的 multipart 请求体验证，不依赖实现内部的开销估计：
// 用应用发送时同样的 FormData（batchFormData），由 Node 的 fetch 实现（undici）按规范编码后计算长度。
// 各浏览器的分隔线长度不同（RFC 2046 规定最长 70 个字符），按最长分隔线换算。
import { describe, expect, it } from "vitest";
import { batchFormData } from "../api/upload";
import { planUploadBatches, type UploadEntry } from "./uploadBatches";

const MAX_BOUNDARY = 70;

async function multipartBytes(batch: readonly UploadEntry[]): Promise<number> {
  const res = new Response(batchFormData(batch));
  const body = await res.arrayBuffer();
  const boundary = /boundary=([^;]+)/.exec(res.headers.get("content-type") ?? "")?.[1] ?? "";
  expect(boundary.length).toBeGreaterThan(0);
  // 每个部分前一条分隔线，末尾一条结束分隔线
  return body.byteLength + (MAX_BOUNDARY - boundary.length) * (batch.length + 1);
}

function entry(path: string, size: number, type = "image/png"): UploadEntry {
  const name = path.split("/").pop() ?? path;
  return { file: new File([new Uint8Array(size)], name, { type }), path };
}

/** 确定性的伪随机数 */
function rng(seed: number) {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
}

describe("上传分批：真实请求体不超过上限", () => {
  it("随机大小、含中文与长路径的文件，每批编码后的长度不超过上限", async () => {
    const r = rng(42);
    const names = [
      "a.png",
      "雨夜/街景_0412.png",
      "very/long/nested/path/to/some/image_with_name.jpeg",
      "x",
    ];
    for (const max of [2048, 5000, 64 * 1024]) {
      const entries = Array.from({ length: 60 }, (_, i) =>
        entry(
          `${i}-${names[i % names.length]}`,
          Math.floor(r() * max * 0.6) + 1,
          i % 3 ? "image/png" : "",
        ),
      );
      const plan = planUploadBatches(entries, max);
      expect(plan.batches.length).toBeGreaterThan(1);
      for (const batch of plan.batches) {
        expect(await multipartBytes(batch)).toBeLessThanOrEqual(max);
      }
    }
  });

  it("刚好放得下的单个文件，编码后不超过上限", async () => {
    const max = 4096;
    for (const name of ["x.png", "雨夜/街景.png"]) {
      let lo = 1;
      let hi = max;
      while (lo < hi) {
        const mid = Math.ceil((lo + hi) / 2);
        if (planUploadBatches([entry(name, mid)], max).oversized.length === 0) lo = mid;
        else hi = mid - 1;
      }
      expect(await multipartBytes([entry(name, lo)])).toBeLessThanOrEqual(max);
    }
  });
});
