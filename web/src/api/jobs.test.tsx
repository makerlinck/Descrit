// 任务队列的数据：进行中任务不被大量已结束任务挤掉；事件就地更新列表、不触发重新拉取；
// 晚到的列表响应不会把已结束的任务退回 running；任务相关的失效节流。
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderHook, waitFor } from "@testing-library/react";
import { delay, HttpResponse, http } from "msw";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { installMockDb, server } from "../mocks/node";
import { recordRequests } from "../test/renderApp";
import { connectEvents } from "./events";
import { RECENT_FINISHED_LIMIT, useJobItems, useQueueJobs } from "./hooks";
import type { Job, JobPage, JobStatus } from "./types";

class FakeSocket {
  static last: FakeSocket | null = null;
  onopen: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((m: { data: string }) => void) | null = null;
  constructor(readonly url: string) {
    FakeSocket.last = this;
  }
  close() {}
  push(job: Job) {
    this.onmessage?.({ data: JSON.stringify({ type: "job.updated", job }) });
  }
}

function job(id: number, status: JobStatus, created: string): Job {
  const finished = status === "done" || status === "failed" || status === "cancelled";
  return {
    job_id: `01JOB${String(id).padStart(21, "0")}`,
    kind: "import",
    subject: `/srv/descrit/import/j${id}`,
    status,
    resource_class: "cpu",
    progress: { done: finished ? 2 : 1, failed: 0, skipped: 0, total: 2 },
    queue_position: null,
    eta_seconds: null,
    error: null,
    first_item_error: null,
    result: finished ? { kind: "import", added: 2, duplicates: 0, failed: 0 } : null,
    created_at: created,
    started_at: created,
    finished_at: finished ? created : null,
    retryable: status === "failed",
  };
}

/** 按契约过滤、排序、分页的 GET /api/jobs，数据来自 fixture */
function jobsHandler(fixture: () => Job[], wait = 0) {
  return http.get("*/api/jobs", async ({ request }) => {
    if (wait) await delay(wait);
    const url = new URL(request.url);
    const status = url.searchParams.getAll("status");
    const withFailed = url.searchParams.get("with_failed_items") === "true";
    const limit = Number(url.searchParams.get("limit") ?? 100);
    const offset = Number(url.searchParams.get("cursor") ?? 0);
    const all = fixture()
      .filter((j) => status.length === 0 || status.includes(j.status))
      .filter((j) => !withFailed || j.progress.failed > 0)
      .sort((a, b) => (a.created_at < b.created_at ? 1 : -1));
    const items = all.slice(offset, offset + limit);
    const next = offset + limit < all.length ? String(offset + limit) : null;
    return HttpResponse.json<JobPage>({ items, next_cursor: next });
  });
}

let qc: QueryClient;
const wrapper = ({ children }: { children: ReactNode }) => (
  <QueryClientProvider client={qc}>{children}</QueryClientProvider>
);

beforeEach(() => {
  installMockDb({ assetCount: 0, seedJobs: false });
  qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  vi.stubGlobal("WebSocket", FakeSocket);
});
afterEach(() => {
  qc.clear();
  vi.unstubAllGlobals();
});

describe("任务队列的数据", () => {
  it("较早的进行中任务不被 150 个更新的已结束任务挤掉", async () => {
    const old = job(1, "running", "2026-11-01T00:00:00Z");
    const done = Array.from({ length: 150 }, (_, i) =>
      job(
        100 + i,
        "done",
        `2026-11-20T00:${String(Math.floor(i / 60)).padStart(2, "0")}:${String(i % 60).padStart(2, "0")}Z`,
      ),
    );
    server.use(jobsHandler(() => [old, ...done]));
    const { result } = renderHook(() => useQueueJobs(), { wrapper });
    await waitFor(() => expect(result.current.isPending).toBe(false));
    expect(result.current.items.map((j) => j.job_id)).toContain(old.job_id);
    expect(result.current.items.filter((j) => j.status === "done")).toHaveLength(
      RECENT_FINISHED_LIMIT,
    );
  });

  it("较早的部分失败任务（done 且有失败项）不被 150 个更新的已结束任务挤掉，留在失败组", async () => {
    const partial = {
      ...job(2, "done", "2026-11-01T00:00:00Z"),
      progress: { done: 1, failed: 1, skipped: 0, total: 2 },
    };
    const done = Array.from({ length: 150 }, (_, i) =>
      job(
        200 + i,
        "done",
        `2026-11-20T01:${String(Math.floor(i / 60)).padStart(2, "0")}:${String(i % 60).padStart(2, "0")}Z`,
      ),
    );
    server.use(jobsHandler(() => [partial, ...done]));
    const { result } = renderHook(() => useQueueJobs(), { wrapper });
    await waitFor(() => expect(result.current.isPending).toBe(false));
    expect(result.current.items.map((j) => j.job_id)).toContain(partial.job_id);
  });

  it("列表中没有的任务的事件：直接插入，不重新拉取；结束后移到已结束列表", async () => {
    server.use(jobsHandler(() => []));
    const { result } = renderHook(() => useQueueJobs(), { wrapper });
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    await waitFor(() => expect(result.current.isPending).toBe(false));
    const rec = recordRequests();
    const x = job(7, "running", "2026-11-25T00:00:00Z");
    for (let i = 0; i < 5; i++)
      FakeSocket.last?.push({ ...x, progress: { ...x.progress, done: i } });
    await waitFor(() => expect(result.current.items.map((j) => j.job_id)).toEqual([x.job_id]));
    FakeSocket.last?.push({ ...x, status: "done", finished_at: x.created_at });
    await waitFor(() => expect(result.current.items[0]?.status).toBe("done"));
    await new Promise((r) => setTimeout(r, 100));
    rec.stop();
    expect(rec.requests.filter((r) => r.path === "/api/jobs")).toHaveLength(0);
    stop();
  });

  it("晚到的列表响应（请求发出后任务已结束、done 事件先到）不会把任务退回 running", async () => {
    const x = job(9, "running", "2026-11-25T00:00:00Z");
    // 服务端在请求到达时生成快照（running），响应延迟 300ms 才到
    server.use(jobsHandler(() => [x], 300));
    const { result } = renderHook(() => useQueueJobs(), { wrapper });
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    await new Promise((r) => setTimeout(r, 100));
    FakeSocket.last?.push({ ...x, status: "done", finished_at: x.created_at });
    await waitFor(() => expect(result.current.isPending).toBe(false));
    await waitFor(() => expect(result.current.items).toHaveLength(1));
    expect(result.current.items[0]?.status).toBe("done");
    stop();
  });
});

describe("任务相关失效的节流", () => {
  it("快速的进度事件：逐项状态至多每秒重新拉取一次", async () => {
    const db = installMockDb({ assetCount: 0, seedJobs: false, itemDelayMs: 60_000 });
    const created = db.importPaths({
      paths: ["/srv/descrit/import/throttle"],
      recursive: true,
      collection_id: null,
    });
    renderHook(() => useJobItems(created.job_id, null), { wrapper });
    const stop = connectEvents({ queryClient: qc, url: "ws://x", jobThrottleMs: 1000 });
    await waitFor(() =>
      expect(qc.getQueryState(["jobs", "items", created.job_id, "all"])?.status).toBe("success"),
    );
    const rec = recordRequests();
    for (let i = 0; i < 10; i++) {
      FakeSocket.last?.push({ ...created, progress: { ...created.progress, done: i } });
      await new Promise((r) => setTimeout(r, 30));
    }
    await new Promise((r) => setTimeout(r, 1300));
    rec.stop();
    const items = rec.requests.filter((r) => r.path.endsWith("/items"));
    expect(items.length).toBeGreaterThanOrEqual(1);
    expect(items.length).toBeLessThanOrEqual(2);
    stop();
  });
});
