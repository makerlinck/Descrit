import { describe, expect, it } from "vitest";
import type { Job } from "../api/types";
import {
  canCancel,
  canRemove,
  canRetry,
  groupJobs,
  jobGroup,
  jobProgress,
  queueSummary,
} from "./jobGroups";

const NOW = Date.parse("2026-11-25T12:00:00Z");
let seq = 0;

function job(patch: Omit<Partial<Job>, "progress"> & { progress?: Partial<Job["progress"]> }): Job {
  seq += 1;
  const { progress, ...rest } = patch;
  return {
    job_id: `01JOB${String(seq).padStart(21, "0")}`,
    kind: "import",
    subject: null,
    status: "done",
    resource_class: "cpu",
    progress: { done: 0, failed: 0, skipped: 0, total: null, ...progress },
    queue_position: null,
    eta_seconds: null,
    error: null,
    first_item_error: null,
    result: null,
    created_at: "2026-11-25T11:00:00Z",
    started_at: null,
    finished_at: null,
    retryable: false,
    ...rest,
  };
}

describe("任务分组", () => {
  it("按状态分组，done / cancelled 有失败项归入失败组", () => {
    expect(jobGroup(job({ status: "running" }))).toBe("running");
    expect(jobGroup(job({ status: "queued" }))).toBe("queued");
    expect(jobGroup(job({ status: "failed" }))).toBe("failed");
    expect(jobGroup(job({ status: "done", progress: { failed: 3 } }))).toBe("failed");
    expect(jobGroup(job({ status: "cancelled", progress: { failed: 1 } }))).toBe("failed");
    expect(jobGroup(job({ status: "done" }))).toBe("processed");
    expect(jobGroup(job({ status: "cancelled", progress: { skipped: 4 } }))).toBe("processed");
  });

  it("已处理只保留最近 24 小时，排序符合各组含义", () => {
    const jobs = [
      job({ status: "queued", queue_position: 2 }),
      job({ status: "queued", queue_position: 1 }),
      job({ status: "queued", queue_position: null }),
      job({ status: "done", finished_at: "2026-11-25T10:00:00Z" }),
      job({ status: "done", finished_at: "2026-11-25T11:30:00Z" }),
      job({ status: "done", finished_at: "2026-11-23T10:00:00Z" }),
      job({ status: "running", started_at: "2026-11-25T11:50:00Z" }),
      job({ status: "running", started_at: "2026-11-25T11:40:00Z" }),
    ];
    const g = groupJobs(jobs, NOW);
    expect(g.queued.map((j) => j.queue_position)).toEqual([1, 2, null]);
    // 排队位置按资源类分别计算：不同类的位置相同时按创建时间
    const mixed = groupJobs(
      [
        job({ status: "queued", queue_position: 2, created_at: "2026-11-25T11:00:00Z" }),
        job({
          status: "queued",
          kind: "fetch",
          resource_class: "net",
          queue_position: 1,
          created_at: "2026-11-25T11:20:00Z",
        }),
        job({ status: "queued", queue_position: 1, created_at: "2026-11-25T11:10:00Z" }),
      ],
      NOW,
    ).queued;
    expect(mixed.map((j) => [j.resource_class, j.queue_position])).toEqual([
      ["cpu", 1],
      ["net", 1],
      ["cpu", 2],
    ]);
    expect(g.processed.map((j) => j.finished_at)).toEqual([
      "2026-11-25T11:30:00Z",
      "2026-11-25T10:00:00Z",
    ]);
    expect(g.running.map((j) => j.started_at)).toEqual([
      "2026-11-25T11:40:00Z",
      "2026-11-25T11:50:00Z",
    ]);
    // 任务中心不限时间
    expect(groupJobs(jobs, NOW, null).processed).toHaveLength(3);
  });

  it("指示器汇总：处理中、已提交、失败与总体进度", () => {
    const g = groupJobs(
      [
        job({ status: "running", progress: { done: 30, failed: 10, total: 100 } }),
        job({ status: "running", progress: { done: 50, skipped: 10, total: 100 } }),
        job({ status: "running", progress: { done: 5, total: null } }),
        job({ status: "queued" }),
        job({ status: "failed" }),
        job({ status: "done", progress: { failed: 1 }, finished_at: "2026-11-25T11:00:00Z" }),
      ],
      NOW,
    );
    expect(queueSummary(g)).toEqual({ running: 3, queued: 1, failed: 2, progress: 0.5 });
    expect(queueSummary(groupJobs([], NOW)).progress).toBeNull();
  });

  it("fetch 任务按字节计数，不与项数相加：每个 fetch 任务单独算一份", () => {
    const fetchJob = job({
      kind: "fetch",
      status: "running",
      progress: { done: 900_000_000, total: 1_000_000_000 },
    });
    // 只有 fetch 任务：就是它的进度
    expect(queueSummary(groupJobs([fetchJob], NOW)).progress).toBeCloseTo(0.9);
    // 与按项计数的任务（10%）一起：两份取平均，而不是被字节数压倒
    const g = groupJobs(
      [fetchJob, job({ status: "running", progress: { done: 10, total: 100 } })],
      NOW,
    );
    expect(queueSummary(g).progress).toBeCloseTo(0.5);
  });

  it("可取消、可重试与可移除", () => {
    expect(canCancel(job({ status: "queued" }))).toBe(true);
    expect(canCancel(job({ status: "running" }))).toBe(true);
    expect(canCancel(job({ status: "done" }))).toBe(false);
    // 以服务端的 retryable 为准：只因内容失败的项不可重试
    expect(canRetry(job({ status: "failed", retryable: true }))).toBe(true);
    expect(canRetry(job({ status: "done", progress: { failed: 2 }, retryable: true }))).toBe(true);
    expect(canRetry(job({ status: "done", progress: { failed: 2 }, retryable: false }))).toBe(
      false,
    );
    expect(canRetry(job({ status: "done" }))).toBe(false);
    // 已结束的任务（含有失败项的）可以移除；排队中、处理中不可以
    expect(canRemove(job({ status: "done", progress: { failed: 2 } }))).toBe(true);
    expect(canRemove(job({ status: "failed" }))).toBe(true);
    expect(canRemove(job({ status: "cancelled" }))).toBe(true);
    expect(canRemove(job({ status: "running" }))).toBe(false);
    expect(canRemove(job({ status: "queued" }))).toBe(false);
  });

  it("单个任务进度", () => {
    expect(jobProgress(job({ progress: { done: 1, failed: 1, total: 4 } }))).toBe(0.5);
    expect(jobProgress(job({ progress: { total: null } }))).toBeNull();
  });
});

describe("可以取消的任务", () => {
  it("排队或执行中的可以取消；抽检升级与撤销不能取消（契约 63e3fe3）", () => {
    expect(canCancel(job({ status: "running" }))).toBe(true);
    expect(canCancel(job({ status: "queued", kind: "term_unify" }))).toBe(true);
    expect(canCancel(job({ status: "done" }))).toBe(false);
    expect(canCancel(job({ status: "running", kind: "review_promote" }))).toBe(false);
    expect(canCancel(job({ status: "queued", kind: "review_revoke" }))).toBe(false);
  });
});
