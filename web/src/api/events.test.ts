// 实时事件：任务结束轻提示的判定，以及握手失败（例如 Origin 不符的 403）时的退避重连。
import { QueryClient } from "@tanstack/react-query";
import { waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { authStore } from "../auth/authStore";
import { installMockDb } from "../mocks/node";
import { annotationKeys } from "./annotation";
import { BACKOFF_MS, connectEvents, parseEvent } from "./events";
import { queryKeys } from "./hooks";
import { reviewKeys } from "./review";
import type { Job, JobStatus } from "./types";
import { vocabKeys } from "./vocab";

class FakeSocket {
  static instances: FakeSocket[] = [];
  onopen: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((m: { data: string }) => void) | null = null;
  closed = false;
  constructor(readonly url: string) {
    FakeSocket.instances.push(this);
  }
  close() {
    this.closed = true;
  }
  /** 握手被拒绝：浏览器只报告 error 与 close，拿不到状态码 */
  reject() {
    this.onerror?.();
    this.onclose?.();
  }
  push(job: Job) {
    this.onmessage?.({ data: JSON.stringify({ type: "job.updated", job }) });
  }
}

function job(status: JobStatus, id = "01JOB00000000000000000000A"): Job {
  const finished = status === "done" || status === "failed" || status === "cancelled";
  return {
    job_id: id,
    kind: "import",
    subject: "/srv/descrit/import/x",
    status,
    resource_class: "cpu",
    progress: { done: finished ? 3 : 1, failed: 0, skipped: 0, total: 3 },
    queue_position: null,
    eta_seconds: null,
    error: null,
    first_item_error: null,
    result: finished ? { kind: "import", added: 3, duplicates: 0, failed: 0 } : null,
    created_at: "2026-11-25T10:00:00Z",
    started_at: "2026-11-25T10:00:00Z",
    finished_at: finished ? "2026-11-25T10:00:01Z" : null,
    retryable: status === "failed",
  };
}

let qc: QueryClient;
const last = () => FakeSocket.instances[FakeSocket.instances.length - 1] as FakeSocket;

beforeEach(() => {
  installMockDb({ assetCount: 10 });
  FakeSocket.instances = [];
  vi.stubGlobal("WebSocket", FakeSocket);
  qc = new QueryClient();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("任务结束轻提示", () => {
  it("第一次收到结束状态即提示，即使缓存中已有接口返回的 done 快照；重复事件不再提示", () => {
    // 创建任务的响应先写入了缓存（后端立即执行，响应时已经结束）
    qc.setQueryData(queryKeys.jobs(null), { items: [job("done")], next_cursor: null });
    qc.setQueryData(queryKeys.job(job("done").job_id), job("done"));
    const finished = vi.fn();
    const stop = connectEvents({ queryClient: qc, onJobFinished: finished, url: "ws://x" });
    last().onopen?.();
    last().push(job("done"));
    last().push(job("done"));
    expect(finished).toHaveBeenCalledTimes(1);
    stop();
  });

  it("running → done 提示一次；重试后再次结束再提示一次", () => {
    const finished = vi.fn();
    const stop = connectEvents({ queryClient: qc, onJobFinished: finished, url: "ws://x" });
    last().onopen?.();
    last().push(job("running"));
    last().push(job("done"));
    expect(finished).toHaveBeenCalledTimes(1);
    last().push(job("queued"));
    last().push(job("running"));
    last().push(job("done"));
    expect(finished).toHaveBeenCalledTimes(2);
    expect(qc.getQueryData<Job>(queryKeys.job(job("done").job_id))?.status).toBe("done");
    stop();
  });
});

describe("握手失败", () => {
  it("被拒绝（例如 403）时按退避间隔重连，间隔递增；连上后重置", () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(0.5); // 抖动系数为 1
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    expect(FakeSocket.instances).toHaveLength(1);

    for (let attempt = 0; attempt < 3; attempt++) {
      last().reject();
      const delay = BACKOFF_MS[attempt] ?? 0;
      vi.advanceTimersByTime(delay - 1);
      expect(FakeSocket.instances).toHaveLength(attempt + 1);
      vi.advanceTimersByTime(1);
      expect(FakeSocket.instances).toHaveLength(attempt + 2);
    }

    // 连上后计数重置：再次断开从第一档开始
    last().onopen?.();
    last().onclose?.();
    vi.advanceTimersByTime(BACKOFF_MS[0]);
    expect(FakeSocket.instances).toHaveLength(5);

    stop();
    last().reject();
    vi.advanceTimersByTime(60_000);
    expect(FakeSocket.instances).toHaveLength(5);
  });
});

describe("连接与会话", () => {
  it("每次连上（包括第一次）都重新拉取可见数据", () => {
    vi.useFakeTimers();
    const stats = queryKeys.stats;
    qc.setQueryData(stats, { active: 1 });
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    expect(qc.getQueryState(stats)?.isInvalidated).toBe(false);
    last().onopen?.();
    expect(qc.getQueryState(stats)?.isInvalidated).toBe(true);

    qc.setQueryData(stats, { active: 2 });
    last().onclose?.();
    vi.advanceTimersByTime(BACKOFF_MS[BACKOFF_MS.length - 1] ?? 30_000);
    last().onopen?.();
    expect(qc.getQueryState(stats)?.isInvalidated).toBe(true);
    stop();
  });

  it("握手失败时探测会话：401 锁定并停止重连，解锁后立即重连", async () => {
    const db = installMockDb({ assetCount: 10, authenticated: false });
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    last().reject();
    await waitFor(() => expect(authStore.get()).toBe("locked"));
    // 退避到期后不再连接（锁定中）
    await new Promise((r) => setTimeout(r, BACKOFF_MS[0] * 1.5));
    expect(FakeSocket.instances).toHaveLength(1);

    db.authenticated = true;
    authStore.unlock();
    expect(FakeSocket.instances).toHaveLength(2);
    stop();
  });

  it("握手失败但会话有效（例如后端暂时不可用）：不锁定，继续退避重连", async () => {
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    last().reject();
    await new Promise((r) => setTimeout(r, BACKOFF_MS[0] * 1.5));
    expect(authStore.get()).toBe("ok");
    expect(FakeSocket.instances).toHaveLength(2);
    stop();
  });
});

describe("M2b 的事件", () => {
  it("issues.changed、review_batches.changed、entities.changed、reference_vocabularies.changed 被识别", () => {
    for (const e of [
      { type: "issues.changed" },
      { type: "review_batches.changed", batch_ids: ["01ARZ3NDEKTSV4RRFFQ69G5FAV"] },
      { type: "entities.changed" },
      { type: "reference_vocabularies.changed" },
    ]) {
      expect(parseEvent(JSON.stringify(e))).toEqual(e);
    }
    expect(parseEvent(JSON.stringify({ type: "unknown.kind" }))).toBeNull();
  });

  const BATCH = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
  const send = (e: unknown) => last().onmessage?.({ data: JSON.stringify(e) });
  const invalidated = (key: readonly unknown[]) => qc.getQueryState(key)?.isInvalidated;

  it("每种事件让对应的缓存失效（400 ms 内合并）", () => {
    vi.useFakeTimers();
    const keys = {
      issues: reviewKeys.issueList([], "open"),
      stats: reviewKeys.issueStats,
      batch: reviewKeys.batch(BATCH),
      members: reviewKeys.members(BATCH, true, []),
      batchList: reviewKeys.batchList([]),
      baseline: annotationKeys.baseline("a1"),
      entity: vocabKeys.entity("e1"),
      references: vocabKeys.referenceList,
      suggest: vocabKeys.referenceSuggest("ra", null, null),
    };
    for (const k of Object.values(keys)) qc.setQueryData(k, {});
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    send({ type: "issues.changed" });
    send({ type: "review_batches.changed", batch_ids: [BATCH] });
    send({ type: "entities.changed" });
    send({ type: "reference_vocabularies.changed" });
    // 合并窗口内还没有失效
    vi.advanceTimersByTime(399);
    expect(invalidated(keys.issues)).toBe(false);
    vi.advanceTimersByTime(1);
    for (const [name, k] of Object.entries(keys)) expect(invalidated(k), name).toBe(true);
    stop();
  });

  it("同一窗口内的多条事件只失效一次；terms.changed 同时让实体与参考建议失效", () => {
    vi.useFakeTimers();
    qc.setQueryData(reviewKeys.issueStats, {});
    qc.setQueryData(vocabKeys.entity("e1"), {});
    qc.setQueryData(vocabKeys.referenceList, {});
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    const spy = vi.spyOn(qc, "invalidateQueries");
    for (let i = 0; i < 50; i++) send({ type: "issues.changed" });
    vi.advanceTimersByTime(400);
    const issueCalls = spy.mock.calls.filter(
      ([f]) => JSON.stringify(f?.queryKey) === JSON.stringify(reviewKeys.issuesAll),
    );
    expect(issueCalls).toHaveLength(1);
    send({ type: "terms.changed" });
    vi.advanceTimersByTime(400);
    expect(invalidated(vocabKeys.entity("e1"))).toBe(true);
    expect(invalidated(vocabKeys.referenceList)).toBe(true);
    stop();
  });
});
