// 任务的显示文字：类型与对象、结果摘要、错误摘要。全部由结构化字段生成（契约「界面文案」约定）。
import { errorCodeText } from "../../api/errorText";
import type { Job, JobError, JobKind } from "../../api/types";
import { t } from "../../i18n/zh";
import { formatBytes, shortVersion, splitDuration } from "../../lib/format";
import type { SettingsSection } from "../../shell/uiStore";

/** 类型名 */
export function jobKindLabel(job: Job): string {
  return t.jobs.kind[job.kind];
}

/**
 * 对象：subject 为空的导入任务是浏览器上传，显示「上传 · N 个文件」；
 * fetch 的 subject 是清单项 ID，有清单中的名称时显示名称（catalogName），否则显示 ID
 */
export function jobSubject(job: Job, catalogName?: string | null): string | null {
  if (job.kind === "fetch" && catalogName) return catalogName;
  if (job.subject) return job.subject;
  if (job.kind === "import") return t.jobs.uploadSubject(job.progress.total);
  return null;
}

/**
 * annotate 任务含远程步骤（区域定位或画面描述）：subject 为各 run 的标签以「, 」连接，
 * 远程的 run 的标签是 provider（region: 或 llm: 开头）。只有这样的任务的项有调用记录
 */
export function hasRemoteRuns(job: Job): boolean {
  return (
    job.kind === "annotate" &&
    (job.subject ?? "").split(", ").some((x) => x.startsWith("llm:") || x.startsWith("region:"))
  );
}

/** 类型与对象，例如「导入 · /srv/import/rain」 */
export function jobLabel(job: Job, catalogName?: string | null): string {
  const subject = jobSubject(job, catalogName);
  return subject ? `${jobKindLabel(job)} · ${subject}` : jobKindLabel(job);
}

/** 错误文案；fetch 任务中 conflict 与 internal 的含义不同于一般接口（安装位置被占用、本地写入失败） */
export function errorLabel(err: JobError, kind?: JobKind): string {
  if (kind === "fetch") {
    const text = Object.hasOwn(t.jobs.fetchError, err.code) ? t.jobs.fetchError[err.code] : null;
    if (text) return text;
  }
  return errorCodeText(err.code);
}

/** 远程提供方的标识（llm:… 或 region:…）对应的设置分区 */
function providerSection(provider: string): SettingsSection | null {
  if (provider.startsWith("llm:")) return "llm";
  if (provider.startsWith("region:")) return "regions";
  return null;
}

/**
 * 失败可以在设置中处理时对应的分区：远程提供方的错误、模型不可用、提示词预设已被删除。
 * 远程提供方的错误按其中的 provider 判断；没有 provider 时退回按错误码与任务对象中的 run 推断
 * （两种都有时取 LLM）
 */
export function errorSettingsSection(job: Job, err: JobError | null): SettingsSection | null {
  switch (err?.code) {
    case "model_unavailable":
      return "models";
    // 提示词预设已被删除：在设置 · LLM 提示词中选择或新建预设，再重新运行标注
    case "prompt_not_found":
      return "prompts";
    case "llm_unavailable":
    case "region_unavailable":
    case "provider_output_invalid":
    case "provider_refused": {
      if (err.provider) return providerSection(err.provider);
      if (err.code === "llm_unavailable") return "llm";
      if (err.code === "region_unavailable") return "regions";
      const runs = (job.subject ?? "").split(", ");
      if (runs.some((r) => r.startsWith("llm:"))) return "llm";
      if (runs.some((r) => r.startsWith("region:"))) return "regions";
      return null;
    }
    default:
      return null;
  }
}

/** 进度的数据形式：已处理 / 总数；fetch 任务按字节计数 */
export function jobProgressText(job: Job): string {
  const { done, failed, skipped, total } = job.progress;
  if (job.kind === "fetch") {
    return t.jobs.progressBytes(formatBytes(done), total === null ? null : formatBytes(total));
  }
  return t.jobs.progress(done + failed + skipped, total);
}

/** 结果摘要：新增 / 重复 / 失败、删除数量，或标注的自动填充 / 新提议 / 未变化；整体失败时为错误类别 */
export function jobResultText(job: Job): string | null {
  if (job.status === "failed" && job.error) return errorLabel(job.error, job.kind);
  const r = job.result;
  if (!r) return null;
  switch (r.kind) {
    case "import":
      return t.jobs.importResult(r.added, r.duplicates, r.failed);
    case "annotate":
      return t.jobs.annotateResult(r.auto_filled, r.proposed, r.unchanged, r.failed);
    case "trash_purge":
      return t.jobs.purgeResult(r.purged);
    case "review_promote":
      return t.jobs.promoteResult(r.changed, r.skipped);
    case "review_revoke":
      return t.jobs.revokeResult(r.changed, r.skipped);
    case "term_unify":
      return t.jobs.unifyResult(r.rewritten, r.skipped);
    case "compile":
      return t.jobs.compileResult(r.ok + r.patched, r.skipped, r.cache_hits, r.patched, r.failed);
    case "export":
      return t.jobs.exportResult(r.exported, r.skipped, r.failed);
    case "fetch":
      return t.jobs.fetchResult(shortVersion(r.version), formatBytes(r.downloaded));
  }
}

/** 耗时（数据形式）：1h 20m、6m 5s、45s */
export function formatDuration(seconds: number): string {
  const { h, m, s } = splitDuration(seconds);
  return t.duration.short(h, m, s);
}

/** 预计剩余时间：6 分钟、1 小时 20 分钟、45 秒（design/ui-v1 任务队列浮层） */
export function formatEta(seconds: number): string {
  const { h, m, s } = splitDuration(Math.ceil(seconds));
  if (h > 0) return m > 0 ? `${t.duration.h(h)} ${t.duration.m(m)}` : t.duration.h(h);
  if (m > 0) return t.duration.m(s >= 30 ? m + 1 : m);
  return t.duration.s(s);
}

export function jobDurationSeconds(job: Job, now: number): number | null {
  if (!job.started_at) return null;
  const end = job.finished_at ? Date.parse(job.finished_at) : now;
  return Math.max(0, (end - Date.parse(job.started_at)) / 1000);
}

/**
 * fetch 任务的下载速率（字节 / 秒），由剩余字节数与预计剩余时间推算；不能推算时为 null
 */
export function fetchRate(job: Job): number | null {
  const { done, total } = job.progress;
  if (job.kind !== "fetch" || total === null || job.eta_seconds === null) return null;
  if (job.eta_seconds <= 0 || total <= done) return null;
  return (total - done) / job.eta_seconds;
}
