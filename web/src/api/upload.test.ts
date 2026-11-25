// 上传导入的取消与失败：会话建立前后取消、批次之间取消、finish 失败时保留未上传的文件。
import { delay, HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { planUploadBatches, type UploadEntry } from "../lib/uploadBatches";
import { installMockDb, server } from "../mocks/node";
import { recordRequests } from "../test/renderApp";
import { installFetchXhr } from "../test/xhrOverFetch";
import type { ApiError } from "./types";
import { isAbortError, runUpload } from "./upload";

installFetchXhr();

function png(fill: number): Uint8Array<ArrayBuffer> {
  const b = new Uint8Array(400).fill(fill);
  b.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
  new DataView(b.buffer).setUint32(16, 32);
  new DataView(b.buffer).setUint32(20, 32);
  return b;
}

/** 6 个文件，每批 2 个，共 3 批 */
function sixFiles(): UploadEntry[] {
  return Array.from({ length: 6 }, (_, i) => ({
    file: new File([png(i + 1)], `f${i}.png`, { type: "image/png" }),
    path: `f${i}.png`,
  }));
}

const plan = () => planUploadBatches(sixFiles(), 2048);
const posts = (rec: ReturnType<typeof recordRequests>, re: RegExp) =>
  rec.requests.filter((r) => r.method === "POST" && re.test(r.path)).length;
const FILES = /\/api\/imports\/uploads\/[^/]+\/files$/;
const FINISH = /\/api\/imports\/uploads\/[^/]+\/finish$/;
const CANCEL = /\/api\/jobs\/[^/]+\/cancel$/;

describe("上传导入的取消", () => {
  it("计划为 3 批（测试前提）", () => {
    expect(plan().batches.map((b) => b.length)).toEqual([2, 2, 2]);
  });

  it("发出会话请求之前已取消：抛出 AbortError，不建立会话", async () => {
    installMockDb({ assetCount: 0, seedJobs: false });
    const rec = recordRequests();
    const controller = new AbortController();
    controller.abort();
    await expect(runUpload(plan(), null, controller.signal)).rejects.toSatisfy(isAbortError);
    rec.stop();
    expect(posts(rec, /\/api\/imports\/uploads$/)).toBe(0);
  });

  it("会话请求进行中取消：等会话建立后取消它的任务，不留下等待上传的任务", async () => {
    const db = installMockDb({ assetCount: 0, seedJobs: false });
    server.use(
      http.post("*/api/imports/uploads", async () => {
        await delay(200);
        return undefined;
      }),
    );
    const rec = recordRequests();
    const controller = new AbortController();
    const run = runUpload(plan(), null, controller.signal);
    setTimeout(() => controller.abort(), 20);
    const outcome = await run;
    rec.stop();
    expect(posts(rec, FILES)).toBe(0);
    expect(posts(rec, CANCEL)).toBe(1);
    expect(outcome.job.status).toBe("cancelled");
    expect(outcome.unsent).toHaveLength(6);
    expect(db.listJobs(["queued"], 10, null).items).toHaveLength(0);
  });

  it("finish 进行中取消：取消任务", async () => {
    const db = installMockDb({ assetCount: 0, seedJobs: false, itemDelayMs: 60_000 });
    const controller = new AbortController();
    server.use(
      http.post("*/api/imports/uploads/:session_id/finish", async () => {
        controller.abort();
        await delay(100);
        return undefined;
      }),
    );
    const rec = recordRequests();
    const outcome = await runUpload(plan(), null, controller.signal);
    rec.stop();
    expect(posts(rec, FILES)).toBe(3);
    expect(posts(rec, FINISH)).toBe(1);
    expect(posts(rec, CANCEL)).toBe(1);
    expect(outcome.error).toBeNull();
    expect(db.listJobs(["queued"], 10, null).items).toHaveLength(0);
  });

  it("批次之间取消：不再发送后续批次、取消任务，返回未发送的文件", async () => {
    installMockDb({ assetCount: 0, seedJobs: false });
    const rec = recordRequests();
    const controller = new AbortController();
    const outcome = await runUpload(plan(), null, controller.signal, {
      onProgress: (p) => {
        if (p.receivedFiles === 2) controller.abort();
      },
    });
    rec.stop();
    expect(posts(rec, FILES)).toBe(1);
    expect(posts(rec, CANCEL)).toBe(1);
    expect(posts(rec, FINISH)).toBe(0);
    expect(outcome.job.status).toBe("cancelled");
    expect(outcome.unsent.map((e) => e.path)).toEqual(["f2.png", "f3.png", "f4.png", "f5.png"]);
    expect(outcome.error).toBeNull();
  });

  it("finish 失败（会话已被取消，409）：返回错误与任务当前状态，保留未上传的文件", async () => {
    const db = installMockDb({ assetCount: 0, seedJobs: false });
    let filesCalls = 0;
    server.use(
      // 第 2 批过大被拒绝；之后 finish 时会话已被取消
      http.post("*/api/imports/uploads/:session_id/files", async () => {
        filesCalls += 1;
        if (filesCalls === 2) {
          return HttpResponse.json<ApiError>(
            { error: { code: "payload_too_large", message: "batch" } },
            { status: 413 },
          );
        }
        return undefined;
      }),
      http.post("*/api/imports/uploads/:session_id/finish", () => {
        for (const job of db.listJobs(null, 10, null).items) {
          if (job.status === "queued") db.cancelJob(job.job_id);
        }
        return HttpResponse.json<ApiError>(
          { error: { code: "conflict", message: "session already finished" } },
          { status: 409 },
        );
      }),
    );
    const outcome = await runUpload(plan(), null, new AbortController().signal);
    expect(outcome.error?.code).toBe("conflict");
    expect(outcome.job.status).toBe("cancelled");
    expect(outcome.unsent.map((e) => e.path)).toEqual(["f2.png", "f3.png", "f4.png", "f5.png"]);
  });
});
