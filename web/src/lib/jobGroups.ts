// 任务队列的分组规则（docs/07 §3.1）。
//
// - 处理中：running
// - 已提交：queued
// - 失败：failed，以及结束时仍有失败项的任务（done / cancelled 且 progress.failed > 0）
// - 已处理：done / cancelled 且没有失败项
//
// 「已处理」与 DELETE /api/jobs/finished 的清除范围一致（done 或 cancelled、且没有失败项），
// 因此「清除」恰好清掉该组里的任务。
import type { Job } from "../api/types";

export type JobGroupKey = "running" | "queued" | "failed" | "processed";

export const JOB_GROUP_ORDER: readonly JobGroupKey[] = ["running", "queued", "failed", "processed"];

/** 浮层中「已处理」只保留最近 24 小时（docs/07 §3.1） */
export const PROCESSED_WINDOW_MS = 24 * 60 * 60 * 1000;

export function jobGroup(job: Job): JobGroupKey {
  switch (job.status) {
    case "running":
      return "running";
    case "queued":
      return "queued";
    case "failed":
      return "failed";
    case "done":
    case "cancelled":
      return job.progress.failed > 0 ? "failed" : "processed";
  }
}

export function isFinished(job: Job): boolean {
  return job.status === "done" || job.status === "failed" || job.status === "cancelled";
}

/** 可以「重试」：以服务端的 retryable 为准（只因内容失败的项不可重试，重试没有意义） */
export function canRetry(job: Job): boolean {
  return job.retryable;
}

/** 可以「移除」：已结束的任务（含有失败项的），DELETE /api/jobs/{job_id} */
export function canRemove(job: Job): boolean {
  return isFinished(job);
}

/** 排队或执行中的任务可以取消；抽检升级与撤销执行批次已经做出的决定，不能取消（契约 63e3fe3） */
export function canCancel(job: Job): boolean {
  if (job.kind === "review_promote" || job.kind === "review_revoke") return false;
  return job.status === "queued" || job.status === "running";
}

export type JobGroups = Record<JobGroupKey, Job[]>;

function ts(value: string | null): number {
  return value ? Date.parse(value) : 0;
}

/**
 * 按分组整理任务。
 * @param processedWindowMs 不为 null 时，「已处理」只保留 finished_at 在窗口内的任务
 */
export function groupJobs(
  jobs: readonly Job[],
  now: number,
  processedWindowMs: number | null = PROCESSED_WINDOW_MS,
): JobGroups {
  const groups: JobGroups = { running: [], queued: [], failed: [], processed: [] };
  for (const job of jobs) {
    const key = jobGroup(job);
    if (
      key === "processed" &&
      processedWindowMs !== null &&
      now - ts(job.finished_at ?? job.created_at) > processedWindowMs
    ) {
      continue;
    }
    groups[key].push(job);
  }
  groups.running.sort((a, b) => ts(a.started_at) - ts(b.started_at));
  // 排队位置按资源类分别计算：各类中下一个执行的排在前面，位置相同时按创建时间
  groups.queued.sort((a, b) => {
    const pa = a.queue_position ?? Number.MAX_SAFE_INTEGER;
    const pb = b.queue_position ?? Number.MAX_SAFE_INTEGER;
    return pa - pb || ts(a.created_at) - ts(b.created_at);
  });
  const byFinishedDesc = (a: Job, b: Job) =>
    ts(b.finished_at ?? b.created_at) - ts(a.finished_at ?? a.created_at);
  groups.failed.sort(byFinishedDesc);
  groups.processed.sort(byFinishedDesc);
  return groups;
}

export interface QueueSummary {
  running: number;
  queued: number;
  failed: number;
  /** 处理中任务的总体进度 0–1；总数都未知时为 null */
  progress: number | null;
}

/**
 * 汇总。总体进度：按项计数的任务合起来按项数计算；fetch 任务按字节计数，不能与项数相加，
 * 每个 fetch 任务单独算一份，与按项计数的那一份取平均
 */
export function queueSummary(groups: JobGroups): QueueSummary {
  let handled = 0;
  let total = 0;
  const parts: number[] = [];
  for (const job of groups.running) {
    if (job.kind === "fetch") {
      const p = jobProgress(job);
      if (p !== null) parts.push(p);
      continue;
    }
    if (job.progress.total === null) continue;
    total += job.progress.total;
    handled += job.progress.done + job.progress.failed + job.progress.skipped;
  }
  if (total > 0) parts.push(Math.min(1, handled / total));
  return {
    running: groups.running.length,
    queued: groups.queued.length,
    failed: groups.failed.length,
    progress: parts.length > 0 ? parts.reduce((a, b) => a + b, 0) / parts.length : null,
  };
}

/** 单个任务的进度 0–1；总数未知时为 null */
export function jobProgress(job: Job): number | null {
  const { done, failed, skipped, total } = job.progress;
  if (total === null || total === 0) return null;
  return Math.min(1, (done + failed + skipped) / total);
}
