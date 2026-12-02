// 实时事件：任务结束轻提示的判定，以及握手失败（例如 Origin 不符的 403）时的退避重连。
import { QueryClient } from "@tanstack/react-query";
import { waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { authStore } from "../auth/authStore";
import { installMockDb } from "../mocks/node";
import { annotationKeys } from "./annotation";
import { datasetKeys } from "./datasets";
import { markDeleted } from "./deleted";
import { BACKOFF_MS, connectEvents, parseEvent } from "./events";
import { queryKeys, refreshAll } from "./hooks";
import { providerKeys } from "./providers";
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

describe("自动获取的事件", () => {
  const invalidated = (key: readonly unknown[]) => qc.getQueryState(key)?.isInvalidated;
  const fetchJob = (status: JobStatus, done: number): Job => ({
    ...job(status, "01JOB0000000000000000FETCH"),
    kind: "fetch",
    subject: "wd-vit-tagger-v3",
    resource_class: "net",
    progress: { done, failed: 0, skipped: 0, total: 1000 },
    result: null,
  });

  it("fetch 任务的状态变化让模型列表（清单状态）失效，进度事件不失效；其它任务不影响", () => {
    vi.useFakeTimers();
    qc.setQueryData(annotationKeys.models, {});
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    last().push(fetchJob("queued", 0));
    last().push(fetchJob("running", 10));
    vi.advanceTimersByTime(400);
    expect(invalidated(annotationKeys.models)).toBe(true);
    // 重新拉取之后：大量进度事件不再让它失效，进度写入任务缓存
    qc.setQueryData(annotationKeys.models, {});
    for (let i = 0; i < 50; i++) last().push(fetchJob("running", 20 + i));
    vi.advanceTimersByTime(2000);
    expect(invalidated(annotationKeys.models)).toBe(false);
    expect(qc.getQueryData<Job>(queryKeys.job(fetchJob("running", 0).job_id))?.progress.done).toBe(
      69,
    );
    last().push(fetchJob("failed", 500));
    vi.advanceTimersByTime(400);
    expect(invalidated(annotationKeys.models)).toBe(true);
    qc.setQueryData(annotationKeys.models, {});
    last().push(job("running"));
    last().push(job("done"));
    vi.advanceTimersByTime(400);
    expect(invalidated(annotationKeys.models)).toBe(false);
    stop();
  });
});

describe("M3 的事件", () => {
  const DS = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
  const OTHER = "01ARZ3NDEKTSV4RRFFQ69G5FA2";
  const BUILD = "01ARZ3NDEKTSV4RRFFQ69G5FB1";
  const BUILD2 = "01ARZ3NDEKTSV4RRFFQ69G5FB2";
  const RUN = "01ARZ3NDEKTSV4RRFFQ69G5FC1";
  const PROFILE = "01ARZ3NDEKTSV4RRFFQ69G5FD1";
  const send = (e: unknown) => last().onmessage?.({ data: JSON.stringify(e) });
  const invalidated = (key: readonly unknown[]) => qc.getQueryState(key)?.isInvalidated;

  it("datasets.changed、builds.changed、profiles.changed 被识别", () => {
    for (const e of [
      { type: "datasets.changed", dataset_ids: [DS] },
      { type: "builds.changed", dataset_id: DS, build_ids: [BUILD] },
      { type: "profiles.changed", profile_ids: [PROFILE] },
    ]) {
      expect(parseEvent(JSON.stringify(e))).toEqual(e);
    }
  });

  it("datasets.changed：列表与这个数据集的详情、漏斗、构建历史、导出记录失效，其它数据集不受影响", () => {
    vi.useFakeTimers();
    const keys = {
      list: datasetKeys.datasetList(["active"]),
      one: datasetKeys.dataset(DS),
      funnel: datasetKeys.funnel(DS),
      builds: datasetKeys.builds(DS),
      exports: datasetKeys.exportList(DS),
    };
    for (const k of Object.values(keys)) qc.setQueryData(k, {});
    qc.setQueryData(datasetKeys.dataset(OTHER), {});
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    send({ type: "datasets.changed", dataset_ids: [DS] });
    vi.advanceTimersByTime(400);
    for (const [name, k] of Object.entries(keys)) expect(invalidated(k), name).toBe(true);
    expect(invalidated(datasetKeys.dataset(OTHER))).toBe(false);
    stop();
  });

  it("datasets.changed 的 dataset_ids 为空数组（超过 100 个数据集，9bb203d）：全部数据集查询失效", () => {
    vi.useFakeTimers();
    qc.setQueryData(datasetKeys.dataset(DS), {});
    qc.setQueryData(datasetKeys.funnel(OTHER), {});
    qc.setQueryData(datasetKeys.exportList(OTHER), {});
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    send({ type: "datasets.changed", dataset_ids: [] });
    vi.advanceTimersByTime(400);
    expect(invalidated(datasetKeys.dataset(DS))).toBe(true);
    expect(invalidated(datasetKeys.funnel(OTHER))).toBe(true);
    expect(invalidated(datasetKeys.exportList(OTHER))).toBe(true);
    stop();
  });

  it("builds.changed：构建详情、产物详情与对比在合并窗口后失效，产物页按节流间隔失效", () => {
    vi.useFakeTimers();
    qc.setQueryData(datasetKeys.build(BUILD), {});
    qc.setQueryData(datasetKeys.output(BUILD, RUN, "a1"), {});
    qc.setQueryData(datasetKeys.compare(BUILD, null), {});
    qc.setQueryData(datasetKeys.outputs(BUILD, RUN, "all"), {});
    qc.setQueryData(datasetKeys.outputs(BUILD2, RUN, "all"), {});
    const stop = connectEvents({ queryClient: qc, url: "ws://x", outputThrottleMs: 2000 });
    send({ type: "builds.changed", dataset_id: DS, build_ids: [BUILD] });
    vi.advanceTimersByTime(400);
    expect(invalidated(datasetKeys.build(BUILD))).toBe(true);
    expect(invalidated(datasetKeys.output(BUILD, RUN, "a1"))).toBe(true);
    expect(invalidated(datasetKeys.compare(BUILD, null))).toBe(true);
    // 第一次在合并窗口之后（上一次刷新足够早）；其它构建的产物页不受影响
    expect(invalidated(datasetKeys.outputs(BUILD, RUN, "all"))).toBe(true);
    expect(invalidated(datasetKeys.outputs(BUILD2, RUN, "all"))).toBe(false);
    // 之后的事件：产物页至多每 2 秒一次
    qc.setQueryData(datasetKeys.outputs(BUILD, RUN, "all"), {});
    send({ type: "builds.changed", dataset_id: DS, build_ids: [BUILD] });
    vi.advanceTimersByTime(400);
    expect(invalidated(datasetKeys.outputs(BUILD, RUN, "all"))).toBe(false);
    vi.advanceTimersByTime(1600);
    expect(invalidated(datasetKeys.outputs(BUILD, RUN, "all"))).toBe(true);
    stop();
  });

  it("builds.changed 不刷新漏斗、分段计数、导出记录、成员网格与成员变化；只刷新涉及这些构建的对比（评审 #6、N2）", () => {
    vi.useFakeTimers();
    const OTHER_BUILD = "01ARZ3NDEKTSV4RRFFQ69G5FB3";
    const BUILD3 = "01ARZ3NDEKTSV4RRFFQ69G5FB4";
    qc.setQueryData(datasetKeys.build(BUILD2), { dataset_id: DS });
    qc.setQueryData(datasetKeys.build(BUILD3), { dataset_id: DS });
    qc.setQueryData(datasetKeys.build(OTHER_BUILD), { dataset_id: OTHER });
    const keep = {
      funnel: datasetKeys.funnel(DS),
      exports: datasetKeys.exportList(DS),
      segment: ["asset-total", { dataset_id: DS, has_tags: false }],
      otherCompare: datasetKeys.compare(OTHER_BUILD, null),
      otherOutput: datasetKeys.output(OTHER_BUILD, RUN, "a1"),
      // 成员变化只取决于快照
      memberChanges: datasetKeys.memberChanges(BUILD, null, "added"),
      // 两边都不是 BUILD 的对比
      unrelatedCompare: datasetKeys.compare(BUILD3, BUILD2),
      unrelatedChanges: datasetKeys.outputChanges(BUILD3, RUN, RUN, "changed"),
    };
    const refresh = {
      list: datasetKeys.datasetList(["active"]),
      one: datasetKeys.dataset(DS),
      builds: datasetKeys.builds(DS),
      // 产物详情带 latest_run：同一数据集中别的构建的产物详情也刷新
      siblingOutput: datasetKeys.output(BUILD2, RUN, "a1"),
      thisCompare: datasetKeys.compare(BUILD, null),
      thisChanges: datasetKeys.outputChanges(BUILD, RUN, RUN, "changed"),
      // 另一边是 BUILD 的对比（按缓存的 against）与它的产物变化
      againstCompare: datasetKeys.compare(BUILD2, null),
      againstChanges: datasetKeys.outputChanges(BUILD2, RUN, RUN, "changed"),
    };
    for (const k of [...Object.values(keep), ...Object.values(refresh)]) qc.setQueryData(k, {});
    qc.setQueryData(datasetKeys.compare(BUILD2, null), { against: { build_id: BUILD } });
    qc.setQueryData(datasetKeys.compare(BUILD3, BUILD2), { against: { build_id: BUILD2 } });
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    send({ type: "builds.changed", dataset_id: DS, build_ids: [BUILD] });
    vi.advanceTimersByTime(400);
    for (const [name, k] of Object.entries(keep)) expect(invalidated(k), name).toBe(false);
    for (const [name, k] of Object.entries(refresh)) expect(invalidated(k), name).toBe(true);
    stop();
  });

  it("本客户端删除了的数据集、构建与 profile：之后的事件不让它们的查询失效（评审 N1）", async () => {
    vi.useFakeTimers();
    qc.setQueryData(datasetKeys.build(BUILD), { dataset_id: DS });
    qc.setQueryData(datasetKeys.build(BUILD2), { dataset_id: DS });
    const gone = {
      build: datasetKeys.build(BUILD),
      output: datasetKeys.output(BUILD, RUN, "a1"),
      compare: datasetKeys.compare(BUILD, null),
      profile: datasetKeys.profile(PROFILE),
    };
    const live = {
      sibling: datasetKeys.build(BUILD2),
      builds: datasetKeys.builds(DS),
      one: datasetKeys.dataset(DS),
      profiles: datasetKeys.profileList,
    };
    for (const k of [...Object.values(gone), ...Object.values(live)]) qc.setQueryData(k, {});
    qc.setQueryData(datasetKeys.build(BUILD), { dataset_id: DS });
    qc.setQueryData(datasetKeys.build(BUILD2), { dataset_id: DS });
    markDeleted(BUILD);
    markDeleted(PROFILE);
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    send({ type: "datasets.changed", dataset_ids: [DS] });
    send({ type: "builds.changed", dataset_id: DS, build_ids: [BUILD] });
    send({ type: "profiles.changed", profile_ids: [PROFILE] });
    vi.advanceTimersByTime(400);
    for (const [name, k] of Object.entries(gone)) expect(invalidated(k), name).toBe(false);
    for (const [name, k] of Object.entries(live)) expect(invalidated(k), name).toBe(true);
    // 数据集被删除：它的查询与它的构建的查询都不再失效（空数组也一样）
    for (const k of Object.values(live)) qc.setQueryData(k, {});
    qc.setQueryData(datasetKeys.build(BUILD2), { dataset_id: DS });
    qc.setQueryData(datasetKeys.dataset(OTHER), {});
    markDeleted(DS);
    send({ type: "datasets.changed", dataset_ids: [] });
    vi.advanceTimersByTime(400);
    expect(invalidated(datasetKeys.dataset(DS))).toBe(false);
    expect(invalidated(datasetKeys.build(BUILD2))).toBe(false);
    expect(invalidated(datasetKeys.dataset(OTHER))).toBe(true);
    stop();
  });

  it("datasets.changed 刷新这个数据集下的全部数据：构建范围的查询、预览、分段计数（5b6bcc6、评审 #3 / #5）", () => {
    vi.useFakeTimers();
    const OTHER_BUILD = "01ARZ3NDEKTSV4RRFFQ69G5FB3";
    qc.setQueryData(datasetKeys.build(BUILD), { dataset_id: DS });
    qc.setQueryData(datasetKeys.build(OTHER_BUILD), { dataset_id: OTHER });
    const refresh = {
      outputs: datasetKeys.outputs(BUILD, RUN, "all"),
      output: datasetKeys.output(BUILD, RUN, "a1"),
      compare: datasetKeys.compare(BUILD, null),
      preview: datasetKeys.preview(DS, { sample_size: 50, target_id: "t" }),
      segment: ["asset-total", { dataset_id: DS, has_rating: false }],
    };
    const keep = {
      otherOutputs: datasetKeys.outputs(OTHER_BUILD, RUN, "all"),
      otherPreview: datasetKeys.preview(OTHER, { sample_size: 50, target_id: "t" }),
      otherSegment: ["asset-total", { dataset_id: OTHER }],
    };
    for (const k of [...Object.values(keep), ...Object.values(refresh)]) qc.setQueryData(k, {});
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    send({ type: "datasets.changed", dataset_ids: [DS] });
    vi.advanceTimersByTime(400);
    for (const [name, k] of Object.entries(refresh)) expect(invalidated(k), name).toBe(true);
    for (const [name, k] of Object.entries(keep)) expect(invalidated(k), name).toBe(false);
    expect(invalidated(datasetKeys.build(BUILD))).toBe(true);
    expect(invalidated(datasetKeys.build(OTHER_BUILD))).toBe(false);
    // 空数组：全部
    send({ type: "datasets.changed", dataset_ids: [] });
    vi.advanceTimersByTime(400);
    for (const [name, k] of Object.entries(keep)) expect(invalidated(k), name).toBe(true);
    stop();
  });

  it("重连后的全部刷新（refreshAll）同样跳过本客户端删除了的对象", async () => {
    qc.setQueryData(datasetKeys.build(BUILD), { dataset_id: DS });
    qc.setQueryData(datasetKeys.build(BUILD2), { dataset_id: OTHER });
    qc.setQueryData(datasetKeys.output(BUILD, RUN, "a1"), {});
    qc.setQueryData(datasetKeys.dataset(DS), {});
    qc.setQueryData(datasetKeys.exportList(DS), {});
    qc.setQueryData(datasetKeys.dataset(OTHER), {});
    qc.setQueryData(datasetKeys.profile(PROFILE), {});
    markDeleted(DS, "pending");
    markDeleted(PROFILE);
    await refreshAll(qc);
    for (const k of [
      datasetKeys.build(BUILD),
      datasetKeys.output(BUILD, RUN, "a1"),
      datasetKeys.dataset(DS),
      datasetKeys.exportList(DS),
      datasetKeys.profile(PROFILE),
    ]) {
      expect(invalidated(k), JSON.stringify(k)).toBe(false);
    }
    expect(invalidated(datasetKeys.build(BUILD2))).toBe(true);
    expect(invalidated(datasetKeys.dataset(OTHER))).toBe(true);
  });

  it("profiles.changed：profile 列表、详情与版本历史失效", () => {
    vi.useFakeTimers();
    const keys = {
      list: datasetKeys.profileList,
      one: datasetKeys.profile(PROFILE),
      versions: datasetKeys.profileVersions(PROFILE),
    };
    for (const k of Object.values(keys)) qc.setQueryData(k, {});
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    send({ type: "profiles.changed", profile_ids: [PROFILE] });
    vi.advanceTimersByTime(400);
    for (const [name, k] of Object.entries(keys)) expect(invalidated(k), name).toBe(true);
    stop();
  });
});

describe("M4 的事件", () => {
  const send = (e: unknown) => last().onmessage?.({ data: JSON.stringify(e) });
  const invalidated = (key: readonly unknown[]) => qc.getQueryState(key)?.isInvalidated;
  const keys = {
    llm: providerKeys.llm,
    region: providerKeys.region,
    credentials: providerKeys.credentials,
    annotators: annotationKeys.annotators,
    settings: annotationKeys.settings,
    models: annotationKeys.models,
  };
  const fill = () => {
    for (const k of Object.values(keys)) qc.setQueryData(k, {});
  };
  const state = () =>
    Object.fromEntries(Object.entries(keys).map(([name, k]) => [name, invalidated(k)]));

  it("llm_providers.changed、region_providers.changed、credentials.changed 被识别", () => {
    for (const type of [
      "llm_providers.changed",
      "region_providers.changed",
      "credentials.changed",
    ]) {
      expect(parseEvent(JSON.stringify({ type }))).toEqual({ type });
    }
  });

  it("LLM 提供方变化：提供方列表、标注提供方与设置失效；区域提供方、凭据与模型不受影响", () => {
    vi.useFakeTimers();
    fill();
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    send({ type: "llm_providers.changed" });
    vi.advanceTimersByTime(400);
    expect(state()).toEqual({
      llm: true,
      region: false,
      credentials: false,
      annotators: true,
      settings: true,
      models: false,
    });
    stop();
  });

  it("区域提供方变化：区域提供方列表、标注提供方与设置失效", () => {
    vi.useFakeTimers();
    fill();
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    send({ type: "region_providers.changed" });
    vi.advanceTimersByTime(400);
    expect(state()).toEqual({
      llm: false,
      region: true,
      credentials: false,
      annotators: true,
      settings: true,
      models: false,
    });
    stop();
  });

  it("credentials.changed 只让凭据列表失效", () => {
    vi.useFakeTimers();
    fill();
    const stop = connectEvents({ queryClient: qc, url: "ws://x" });
    send({ type: "credentials.changed" });
    vi.advanceTimersByTime(400);
    expect(state()).toEqual({
      llm: false,
      region: false,
      credentials: true,
      annotators: false,
      settings: false,
      models: false,
    });
    stop();
  });
});
