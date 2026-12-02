// 实时事件：订阅 /api/events（WebSocket），按事件让查询失效；断线后指数退避重连。
// 每次连上（包括第一次）都重新拉取当前可见数据（契约 README「实时事件」）；
// 握手失败时探测会话，会话失效则显示解锁对话框。
import type { QueryClient } from "@tanstack/react-query";
import { authStore } from "../auth/authStore";
import { annotationKeys } from "./annotation";
import { invalidateCalls } from "./calls";
import { api, eventsUrl, unwrap } from "./client";
import {
  invalidateBuildOutputs,
  invalidateBuildsChanged,
  invalidateDataset,
  invalidateProfile,
} from "./datasets";
import { noteJobEvent, queryKeys, refreshAll, refreshAssetLists, upsertJob } from "./hooks";
import { promptKeys } from "./prompts";
import { providerKeys } from "./providers";
import { reviewKeys } from "./review";
import type { ApiEvent, AssetQuery, Collection, Job } from "./types";
import { vocabKeys } from "./vocab";

/** 事件通道连上的次数，与最近一次连上后重新拉取的完成（测试等待用，不依赖时间） */
const sync: { opens: number; done: Promise<unknown> } = { opens: 0, done: Promise.resolve() };

export function eventsSync(): { opens: number; done: Promise<unknown> } {
  return sync;
}

/** 测试用 */
export function resetEventsSync() {
  sync.opens = 0;
  sync.done = Promise.resolve();
}

export const BACKOFF_MS = [500, 1000, 2000, 4000, 8000, 15000, 30000] as const;

export function backoffDelay(attempt: number, random: () => number = Math.random): number {
  const base = BACKOFF_MS[Math.min(attempt, BACKOFF_MS.length - 1)] ?? 30000;
  return Math.round(base * (0.75 + random() * 0.5));
}

export interface EventsOptions {
  queryClient: QueryClient;
  /** 任务进入结束状态（done / failed / cancelled）时调用，用于轻提示 */
  onJobFinished?: (job: Job) => void;
  url?: string;
  /** 合并失效请求的间隔 */
  coalesceMs?: number;
  /**
   * 资源列表的刷新至多每隔多久一次（每次只拉取第一页，见 refreshAssetLists）。
   * 导入过程中 assets.changed 很频繁，合并后再刷新。
   */
  listThrottleMs?: number;
  /** 任务中心分页列表与任务逐项状态的失效至多每隔多久一次（进度事件每个任务至多每 250ms 一条） */
  jobThrottleMs?: number;
  /** 产物页的重新拉取至多每隔多久一次（M3：编译进行中 builds.changed 至多每秒一条） */
  outputThrottleMs?: number;
}

const TERMINAL = new Set(["done", "failed", "cancelled"]);

const KNOWN_EVENTS: ReadonlySet<string> = new Set([
  "job.updated",
  "assets.changed",
  "collections.changed",
  "library.changed",
  "baseline.changed",
  "proposals.changed",
  "terms.changed",
  "settings.changed",
  "issues.changed",
  "review_batches.changed",
  "entities.changed",
  "reference_vocabularies.changed",
  "datasets.changed",
  "builds.changed",
  "profiles.changed",
  "llm_providers.changed",
  "region_providers.changed",
  "credentials.changed",
  "prompts.changed",
]);

/** 解析一条事件；未知的事件类型忽略（契约：客户端遇到未知的事件类型时应忽略） */
export function parseEvent(raw: unknown): ApiEvent | null {
  if (typeof raw !== "string") return null;
  try {
    const v = JSON.parse(raw) as { type?: unknown };
    if (v && typeof v.type === "string" && KNOWN_EVENTS.has(v.type)) {
      return v as ApiEvent;
    }
  } catch {
    // 忽略无法解析的消息
  }
  return null;
}

/**
 * 建立事件连接。返回关闭函数。
 */
export function connectEvents(opts: EventsOptions): () => void {
  const qc = opts.queryClient;
  const coalesceMs = opts.coalesceMs ?? 400;
  const listThrottleMs = opts.listThrottleMs ?? 2000;
  let ws: WebSocket | null = null;
  let attempt = 0;
  let disposed = false;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  // 只按事件记录任务状态，用于轻提示去重。job.updated 只在状态或进度变化时推送，
  // 因此第一次收到某任务的结束状态就是它刚刚结束（后端立即执行任务，可能没有中间事件）。
  // 不用缓存中的状态：创建任务的响应可能晚于结束事件写入缓存，会误判为「已经结束」。
  const lastStatus = new Map<string, string>();

  // 合并短时间内的多个失效请求（导入过程中 assets.changed 会很频繁）
  const pending = new Set<string>();
  // builds.changed：合并窗口内每个数据集变化的构建（评审 N2：对比只按这些构建刷新）
  const changedBuilds = new Map<string, Set<string>>();
  let flushTimer: ReturnType<typeof setTimeout> | null = null;
  const schedule = (key: string) => {
    pending.add(key);
    if (flushTimer) return;
    flushTimer = setTimeout(() => {
      flushTimer = null;
      const keys = [...pending];
      pending.clear();
      for (const k of keys) {
        if (k === "asset") void qc.invalidateQueries({ queryKey: queryKeys.assetAll });
        else if (k.startsWith("asset:"))
          void qc.invalidateQueries({ queryKey: queryKeys.asset(k.slice(6)) });
        else if (k === "collections")
          void qc.invalidateQueries({ queryKey: queryKeys.collections });
        else if (k === "stats") void qc.invalidateQueries({ queryKey: queryKeys.stats });
        else if (k === "baseline") {
          void qc.invalidateQueries({ queryKey: annotationKeys.baselineAll });
          void qc.invalidateQueries({ queryKey: annotationKeys.revisionsAll });
        } else if (k.startsWith("baseline:")) {
          void qc.invalidateQueries({ queryKey: annotationKeys.baseline(k.slice(9)) });
          void qc.invalidateQueries({ queryKey: annotationKeys.revisions(k.slice(9)) });
        } else if (k === "proposals") {
          void qc.invalidateQueries({ queryKey: annotationKeys.proposalsAll });
        } else if (k.startsWith("proposals:")) {
          void qc.invalidateQueries({ queryKey: annotationKeys.proposals(k.slice(10)) });
        } else if (k === "terms") {
          // 词表变化：自动补全与浏览、等价组，正在显示的基准与提议中的词条分类，参考建议的 library_term
          void qc.invalidateQueries({ queryKey: annotationKeys.termsAll });
          void qc.invalidateQueries({ queryKey: vocabKeys.referencesAll });
          // 实体中的身份词条与固有属性是词条的摘要（名称、分类、弃用）
          void qc.invalidateQueries({ queryKey: vocabKeys.entitiesAll });
          void qc.invalidateQueries({
            queryKey: annotationKeys.baselineAll,
            refetchType: "active",
          });
          void qc.invalidateQueries({
            queryKey: annotationKeys.proposalsAll,
            refetchType: "active",
          });
        } else if (k === "issues") {
          void qc.invalidateQueries({ queryKey: reviewKeys.issuesAll });
        } else if (k === "batch-baselines") {
          // 批次变化：成员的 Baseline.review_batch 随之变化
          void qc.invalidateQueries({
            queryKey: annotationKeys.baselineAll,
            refetchType: "active",
          });
        } else if (k === "batches") {
          void qc.invalidateQueries({ queryKey: reviewKeys.batchesAll });
        } else if (k.startsWith("batch:")) {
          const id = k.slice(6);
          void qc.invalidateQueries({ queryKey: reviewKeys.batch(id) });
          void qc.invalidateQueries({ queryKey: ["review-batches", "members", id] });
          void qc.invalidateQueries({ queryKey: ["review-batches", "list"] });
        } else if (k === "entities") {
          void qc.invalidateQueries({ queryKey: vocabKeys.entitiesAll });
        } else if (k === "references") {
          void qc.invalidateQueries({ queryKey: vocabKeys.referencesAll });
        } else if (k === "datasets") {
          invalidateDataset(qc, null);
        } else if (k.startsWith("dataset:")) {
          invalidateDataset(qc, k.slice(8));
        } else if (k.startsWith("builds-of:")) {
          const ds = k.slice(10);
          const ids = changedBuilds.get(ds);
          changedBuilds.delete(ds);
          invalidateBuildsChanged(qc, ds, ids ? [...ids] : []);
        } else if (k === "profiles") {
          invalidateProfile(qc, null);
        } else if (k.startsWith("profile:")) {
          invalidateProfile(qc, k.slice(8));
        } else if (k === "settings") {
          void qc.invalidateQueries({ queryKey: annotationKeys.settings });
          void qc.invalidateQueries({ queryKey: annotationKeys.models });
          void qc.invalidateQueries({ queryKey: annotationKeys.annotators });
        } else if (k === "models") {
          void qc.invalidateQueries({ queryKey: annotationKeys.models });
        } else if (k === "llm-providers" || k === "region-providers") {
          void qc.invalidateQueries({
            queryKey: k === "llm-providers" ? providerKeys.llm : providerKeys.region,
          });
          void qc.invalidateQueries({ queryKey: annotationKeys.annotators });
          void qc.invalidateQueries({ queryKey: annotationKeys.settings });
        } else if (k === "credentials") {
          void qc.invalidateQueries({ queryKey: providerKeys.credentials });
        } else if (k === "prompts") {
          // 预设列表与打开的预设详情（输出约定随程序版本，不随事件变化）；编辑中的正文在组件的本地状态中，不被覆盖
          void qc.invalidateQueries({ queryKey: promptKeys.list });
          void qc.invalidateQueries({ queryKey: ["prompts", "one"] });
          // nl 提议与调用记录中的 prompt.name 为预设现在的名称（改名、删除之后随之变化）
          void qc.invalidateQueries({ queryKey: annotationKeys.proposalsAll });
          void invalidateCalls(qc);
        }
      }
    }, coalesceMs);
  };

  // 任务相关的失效：进度事件很频繁，按键合并、节流
  const jobThrottleMs = opts.jobThrottleMs ?? 1000;
  const pendingJobs = new Set<string>();
  let lastJobFlush = 0;
  let jobTimer: ReturnType<typeof setTimeout> | null = null;
  const scheduleJobs = (key: string) => {
    pendingJobs.add(key);
    if (jobTimer) return;
    const wait = Math.max(0, lastJobFlush + jobThrottleMs - Date.now());
    jobTimer = setTimeout(() => {
      jobTimer = null;
      lastJobFlush = Date.now();
      const keys = [...pendingJobs];
      pendingJobs.clear();
      for (const k of keys) {
        if (k === "pages") {
          void qc.invalidateQueries({
            queryKey: ["jobs", "list"],
            predicate: (q) => q.queryKey.includes("pages"),
          });
        } else if (k.startsWith("items:")) {
          void qc.invalidateQueries({ queryKey: ["jobs", "items", k.slice(6)] });
        } else if (k === "calls") {
          void invalidateCalls(qc);
        }
      }
    }, wait);
  };

  // 产物页：编译进行中 builds.changed 至多每秒一条，已加载的产物页按构建节流重新拉取
  const outputThrottleMs = opts.outputThrottleMs ?? 2000;
  const pendingOutputs = new Set<string>();
  let lastOutputFlush = 0;
  let outputTimer: ReturnType<typeof setTimeout> | null = null;
  const scheduleOutputs = (buildId: string) => {
    pendingOutputs.add(buildId);
    if (outputTimer) return;
    const wait = Math.max(coalesceMs, lastOutputFlush + outputThrottleMs - Date.now());
    outputTimer = setTimeout(() => {
      outputTimer = null;
      lastOutputFlush = Date.now();
      const ids = [...pendingOutputs];
      pendingOutputs.clear();
      for (const id of ids) invalidateBuildOutputs(qc, id);
    }, wait);
  };

  /**
   * 结果可能随词表变化的列表：按词条包含 / 排除筛选（蕴含与别名在服务端展开），
   * 以及智能集合（保存的筛选条件中可能有词条；手动集合不受影响）
   */
  const dependsOnTerms = (q: AssetQuery) => {
    const f = q.filter;
    if ((f.tags_include?.length ?? 0) > 0 || (f.tags_exclude?.length ?? 0) > 0) return true;
    if (f.collection_id === undefined) return false;
    const list = qc.getQueryData<{ items: Collection[] }>(queryKeys.collections)?.items;
    return list?.find((c) => c.collection_id === f.collection_id)?.kind !== "manual";
  };

  // 资源列表的刷新：合并节流窗口内的变化。变化的资源 ID 累积起来交给 refreshAssetLists 判断能否接上；
  // 事件中 asset_ids 为空（数量过多）时为未知；集合变化只影响按集合筛选的列表，词表变化只影响
  // 结果可能随之变化的列表，都按未知处理（未显示的列表标记过期，下次显示时重新拉取）
  let lastListFlush = 0;
  let listTimer: ReturnType<typeof setTimeout> | null = null;
  let changedIds = new Set<string>();
  let changedUnknown = false;
  let collectionsChanged = false;
  let termsChanged = false;
  const scheduleList = (change: {
    ids?: readonly string[];
    unknown?: boolean;
    collections?: boolean;
    terms?: boolean;
  }) => {
    for (const id of change.ids ?? []) changedIds.add(id);
    if (change.unknown) changedUnknown = true;
    if (change.collections) collectionsChanged = true;
    if (change.terms) termsChanged = true;
    if (listTimer) return;
    const wait = Math.max(coalesceMs, lastListFlush + listThrottleMs - Date.now());
    listTimer = setTimeout(() => {
      listTimer = null;
      lastListFlush = Date.now();
      const ids = [...changedIds];
      const unknown = changedUnknown;
      const collections = collectionsChanged;
      const terms = termsChanged;
      changedIds = new Set();
      changedUnknown = false;
      collectionsChanged = false;
      termsChanged = false;
      const assetsChanged = unknown || ids.length > 0;
      const unknownFor = (q: AssetQuery) =>
        (collections && q.filter.collection_id !== undefined) || (terms && dependsOnTerms(q));
      // 每个列表的刷新排队执行，不会因为列表正在拉取而丢失
      void refreshAssetLists(qc, {
        changed: unknown ? null : ids,
        only: (q) => assetsChanged || unknownFor(q),
        unknownFor,
      });
    }, wait);
  };

  const handle = (event: ApiEvent) => {
    switch (event.type) {
      case "job.updated": {
        const job = event.job;
        const prev = lastStatus.get(job.job_id);
        lastStatus.set(job.job_id, job.status);
        noteJobEvent(job);
        const { pagesMissing } = upsertJob(qc, job);
        if (pagesMissing) scheduleJobs("pages");
        scheduleJobs(`items:${job.job_id}`);
        // annotate 任务的项处理完时写入（替换）调用记录
        if (job.kind === "annotate") scheduleJobs("calls");
        // 清单项的状态（fetching 与 job_id）随 fetch 任务的状态变化：只在状态变化时重新拉取模型列表，
        // 进度事件不拉取（进度直接来自任务事件写入的任务缓存）。成功后的重新扫描另有 settings.changed
        if (job.kind === "fetch" && prev !== job.status) schedule("models");
        if (TERMINAL.has(job.status) && (prev === undefined || !TERMINAL.has(prev))) {
          opts.onJobFinished?.(job);
        }
        break;
      }
      case "assets.changed":
        scheduleList(event.asset_ids.length === 0 ? { unknown: true } : { ids: event.asset_ids });
        if (event.asset_ids.length === 0) schedule("asset");
        else for (const id of event.asset_ids) schedule(`asset:${id}`);
        break;
      case "collections.changed":
        schedule("collections");
        schedule("asset");
        scheduleList({ collections: true });
        break;
      case "library.changed":
        schedule("stats");
        schedule("collections");
        break;
      // 基准与提议：只让相应资源的查询失效（资源列表随同时推送的 assets.changed 刷新）
      case "baseline.changed":
        if (event.items.length === 0) schedule("baseline");
        else for (const it of event.items) schedule(`baseline:${it.asset_id}`);
        break;
      case "proposals.changed":
        if (event.asset_ids.length === 0) schedule("proposals");
        else for (const id of event.asset_ids) schedule(`proposals:${id}`);
        break;
      case "terms.changed":
        schedule("terms");
        // 蕴含与别名变化会改变按词条筛选的结果与智能集合的计数
        scheduleList({ terms: true });
        schedule("collections");
        break;
      case "settings.changed":
        schedule("settings");
        break;
      // M4：提供方变化时运行标注与自动填充的候选随之变化；凭据只影响凭据列表
      case "llm_providers.changed":
        schedule("llm-providers");
        break;
      case "region_providers.changed":
        schedule("region-providers");
        break;
      case "credentials.changed":
        schedule("credentials");
        break;
      // M4b：提示词预设新建、改名、保存了新版本或被删除
      case "prompts.changed":
        schedule("prompts");
        break;
      // M2b：问题计数与列表、批次、实体、参考词库（按 400 ms 合并）
      case "issues.changed":
        schedule("issues");
        break;
      case "review_batches.changed":
        schedule("batch-baselines");
        if (event.batch_ids.length > 20) schedule("batches");
        else for (const id of event.batch_ids) schedule(`batch:${id}`);
        break;
      case "entities.changed":
        schedule("entities");
        break;
      case "reference_vocabularies.changed":
        schedule("references");
        break;
      // M3：数据集（含成员、目标、构建、修补、导出记录）、构建的运行与产物、profile
      case "datasets.changed":
        // 空数组：受影响的数据集超过 100 个（9bb203d），整体刷新
        if (event.dataset_ids.length === 0 || event.dataset_ids.length > 20) schedule("datasets");
        else for (const id of event.dataset_ids) schedule(`dataset:${id}`);
        break;
      case "builds.changed":
        // 只刷新随编译变化的数据（评审 #6）：不刷新漏斗、导出记录与成员网格
        {
          let ids = changedBuilds.get(event.dataset_id);
          if (!ids) {
            ids = new Set();
            changedBuilds.set(event.dataset_id, ids);
          }
          for (const id of event.build_ids) {
            ids.add(id);
            scheduleOutputs(id);
          }
          schedule(`builds-of:${event.dataset_id}`);
        }
        break;
      case "profiles.changed":
        if (event.profile_ids.length > 20) schedule("profiles");
        else for (const id of event.profile_ids) schedule(`profile:${id}`);
        break;
    }
  };

  const connect = () => {
    if (disposed) return;
    if (authStore.get() === "locked") return; // 解锁后再连接
    let socket: WebSocket;
    try {
      socket = new WebSocket(opts.url ?? eventsUrl());
    } catch {
      scheduleReconnect();
      return;
    }
    ws = socket;
    let opened = false;
    socket.onopen = () => {
      opened = true;
      attempt = 0;
      // 连接建立之前（包括第一次）可能错过事件：重新拉取当前可见数据
      sync.opens += 1;
      sync.done = refreshAll(qc);
    };
    socket.onmessage = (msg) => {
      const event = parseEvent(msg.data);
      if (event) handle(event);
    };
    socket.onclose = () => {
      if (ws === socket) ws = null;
      // 握手失败（例如服务重启后会话失效、Origin 不符）：浏览器拿不到状态码，
      // 用一个普通请求探测；401 时客户端中间件锁定会话、显示解锁对话框，解锁后再连接
      if (!opened) void probe();
      scheduleReconnect();
    };
    socket.onerror = () => {
      // onclose 随后触发
    };
  };

  const probe = async () => {
    try {
      await unwrap(api.GET("/api/meta"));
    } catch {
      // 401 已由客户端中间件处理；其它错误照常退避重连
    }
  };

  const scheduleReconnect = () => {
    if (disposed || retryTimer) return;
    const delay = backoffDelay(attempt);
    attempt += 1;
    retryTimer = setTimeout(() => {
      retryTimer = null;
      connect();
    }, delay);
  };

  const unsubscribeAuth = authStore.subscribe(() => {
    if (authStore.get() === "ok" && !ws && !retryTimer) {
      attempt = 0;
      connect();
    }
  });

  connect();

  return () => {
    disposed = true;
    unsubscribeAuth();
    if (retryTimer) clearTimeout(retryTimer);
    if (flushTimer) clearTimeout(flushTimer);
    if (listTimer) clearTimeout(listTimer);
    if (jobTimer) clearTimeout(jobTimer);
    if (outputTimer) clearTimeout(outputTimer);
    if (ws) {
      ws.onclose = null;
      ws.close();
    }
  };
}
