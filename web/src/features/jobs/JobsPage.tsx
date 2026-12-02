// 任务中心（S7）：完整任务列表，按状态与类型筛选；展开后查看逐项状态，支持取消与重试。

import { useQueryClient } from "@tanstack/react-query";
import {
  ChevronDown,
  ChevronRight,
  CircleAlert,
  Eraser,
  ExternalLink,
  RotateCcw,
  ScrollText,
} from "lucide-react";
import { useMemo, useState } from "react";
import { Link, useSearchParams } from "react-router";
import { useFetchRetryHidden } from "../../api/catalog";
import { errorText } from "../../api/errorText";
import {
  useClearFinishedJobs,
  useJob,
  useJobAction,
  useJobItems,
  useJobPages,
  useRemoveJob,
} from "../../api/hooks";
import {
  JOB_ITEM_STATUSES,
  JOB_KINDS,
  JOB_STATUSES,
  type Job,
  type JobItemStatus,
  type JobKind,
  type JobStatus,
} from "../../api/types";
import { showToast } from "../../components/toast";
import { Button, cx, ProgressBar } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatCount, formatDateTime, formatPercent } from "../../lib/format";
import { canCancel, canRemove, canRetry, jobProgress } from "../../lib/jobGroups";
import { JobTitle, SettingsLink } from "../../shell/TaskQueue";
import { ui } from "../../shell/uiStore";
import { showFetchRetryError } from "../settings/catalogFeedback";
import s from "./JobsPage.module.css";
import {
  errorLabel,
  errorSettingsSection,
  formatDuration,
  formatEta,
  hasRemoteRuns,
  jobDurationSeconds,
  jobProgressText,
  jobResultText,
} from "./jobText";

function Chips<T extends string>({
  label,
  value,
  options,
  render,
  onChange,
}: {
  label: string;
  value: T | null;
  options: readonly T[];
  render: (v: T) => string;
  onChange: (v: T | null) => void;
}) {
  return (
    <fieldset className={s.chips} aria-label={label}>
      <span className={s.chipsLabel}>{label}</span>
      <button
        type="button"
        className={cx(s.chip, value === null && s.chipActive)}
        aria-pressed={value === null}
        onClick={() => onChange(null)}
      >
        {t.jobs.filterAll}
      </button>
      {options.map((o) => (
        <button
          key={o}
          type="button"
          className={cx(s.chip, value === o && s.chipActive)}
          aria-pressed={value === o}
          onClick={() => onChange(o)}
        >
          {render(o)}
        </button>
      ))}
    </fieldset>
  );
}

function StatusLabel({ job }: { job: Job }) {
  const failedItems = job.progress.failed > 0;
  return (
    <span
      className={cx(
        s.status,
        (job.status === "failed" || (failedItems && job.status !== "running")) && s.statusFailed,
        job.status === "running" && s.statusRunning,
      )}
    >
      {t.jobs.status[job.status]}
      {job.status !== "failed" && failedItems ? (
        <span className={s.failedCount}>{formatCount(job.progress.failed)}</span>
      ) : null}
    </span>
  );
}

function JobItems({ job, initialStatus }: { job: Job; initialStatus: JobItemStatus | null }) {
  const [status, setStatus] = useState<JobItemStatus | null>(initialStatus);
  const items = useJobItems(job.job_id, status ? [status] : null);
  const result = jobResultText(job);
  // 含远程步骤的 annotate 任务：处理过的项（完成、失败或跳过）可以查看调用记录
  const calls = hasRemoteRuns(job);
  const finished = job.status === "done" || job.status === "failed" || job.status === "cancelled";
  const err = job.error;
  return (
    <div className={s.detail}>
      <div className={s.detailHead}>
        {result ? (
          <span className={s.result}>
            <span className={s.resultLabel}>
              {job.status === "failed" ? t.jobs.error : t.jobs.result}
            </span>
            {result}
          </span>
        ) : null}
        {err ? (
          <span className={s.errorText} title={err.message}>
            <CircleAlert aria-hidden="true" />
            {errorLabel(err, job.kind)}
          </span>
        ) : null}
        <span className={s.spacer} />
        <Chips<JobItemStatus>
          label={t.jobs.items}
          value={status}
          options={JOB_ITEM_STATUSES}
          render={(v) => t.jobs.itemStatus[v]}
          onChange={setStatus}
        />
      </div>
      <table className={s.itemTable}>
        <thead>
          <tr>
            <th>{t.jobs.itemColumns.label}</th>
            <th>{t.jobs.itemColumns.status}</th>
            <th>{t.jobs.itemColumns.error}</th>
            <th>{t.jobs.itemColumns.asset}</th>
            {calls ? <th>{t.jobs.itemColumns.calls}</th> : null}
          </tr>
        </thead>
        <tbody>
          {items.items.map((it) => (
            <tr key={it.item_key}>
              <td className={s.mono} title={it.label}>
                {it.label}
              </td>
              <td>
                <span className={cx(s.itemStatus, it.status === "failed" && s.statusFailed)}>
                  {t.jobs.itemStatus[it.status]}
                </span>
              </td>
              <td title={it.error?.message}>{it.error ? errorLabel(it.error, job.kind) : ""}</td>
              <td>
                {it.asset_id ? (
                  <Link className={s.assetLink} to={`/library?asset=${it.asset_id}`}>
                    <ExternalLink aria-hidden="true" />
                    {t.jobs.openAsset}
                  </Link>
                ) : null}
              </td>
              {calls ? (
                <td>
                  {/* 已结束的任务中等待的项也可能有记录（立即熔断：项保持等待，记录照常写入） */}
                  {it.status !== "pending" || finished ? (
                    <button
                      type="button"
                      className={s.assetLink}
                      aria-label={t.jobs.openCallsLabel(it.label)}
                      onClick={() =>
                        ui.openCalls({
                          kind: "job-item",
                          jobId: job.job_id,
                          itemKey: it.item_key,
                          label: it.label,
                        })
                      }
                    >
                      <ScrollText aria-hidden="true" />
                      {t.jobs.openCalls}
                    </button>
                  ) : null}
                </td>
              ) : null}
            </tr>
          ))}
        </tbody>
      </table>
      {items.hasNextPage ? (
        <Button
          size="sm"
          variant="ghost"
          onClick={() => void items.fetchNextPage()}
          disabled={items.isFetchingNextPage}
        >
          {t.jobs.loadMore}
        </Button>
      ) : null}
    </div>
  );
}

function JobRow({
  job,
  expanded,
  initialItemStatus,
  onToggle,
  now,
}: {
  job: Job;
  expanded: boolean;
  initialItemStatus: JobItemStatus | null;
  onToggle: () => void;
  now: number;
}) {
  const qc = useQueryClient();
  const cancel = useJobAction("cancel");
  const retry = useJobAction("retry");
  const remove = useRemoveJob();
  const retryHidden = useFetchRetryHidden(job);
  const progress = jobProgress(job);
  const duration = jobDurationSeconds(job, now);
  const onError = (e: unknown) => showToast({ kind: "error", title: errorText(e) });
  // fetch 任务的重试：409 按原因提示，并重新拉取清单
  const onRetryError = job.kind === "fetch" ? (e: unknown) => showFetchRetryError(qc, e) : onError;
  const section = errorSettingsSection(job, job.error ?? job.first_item_error);
  return (
    <>
      <tr className={cx(s.row, expanded && s.rowExpanded)}>
        <td>
          <button
            type="button"
            className={s.expand}
            aria-expanded={expanded}
            aria-label={t.jobs.items}
            onClick={onToggle}
          >
            {expanded ? <ChevronDown /> : <ChevronRight />}
          </button>
        </td>
        <td className={s.taskCell}>
          <JobTitle job={job} />
        </td>
        <td>
          <StatusLabel job={job} />
        </td>
        <td>
          <div className={s.progressCell}>
            <ProgressBar
              value={
                job.status === "running" || job.status === "queued"
                  ? progress
                  : (progress ?? (job.status === "done" ? 1 : 0))
              }
              width={96}
              label={t.jobs.columns.progress}
            />
            <span className={s.mono}>
              {jobProgressText(job)}
              {progress !== null && job.status === "running" ? ` · ${formatPercent(progress)}` : ""}
              {job.eta_seconds !== null ? ` · ${t.taskQueue.eta(formatEta(job.eta_seconds))}` : ""}
            </span>
          </div>
        </td>
        <td className={s.mono}>{t.jobs.resourceClass[job.resource_class]}</td>
        <td className={s.mono}>{duration !== null ? formatDuration(duration) : t.common.none}</td>
        <td className={s.mono}>{formatDateTime(job.created_at)}</td>
        <td className={s.actions}>
          {canCancel(job) ? (
            <Button
              size="sm"
              variant="ghost"
              onClick={() => cancel.mutate(job.job_id, { onError })}
              disabled={cancel.isPending}
            >
              {t.jobs.cancel}
            </Button>
          ) : null}
          {canRetry(job) && !retryHidden ? (
            <Button
              size="sm"
              icon={<RotateCcw />}
              onClick={() => retry.mutate(job.job_id, { onError: onRetryError })}
              disabled={retry.isPending}
            >
              {job.status === "failed" ? t.taskQueue.retryJob : t.taskQueue.retryFailed}
            </Button>
          ) : null}
          {section ? <SettingsLink section={section} onOpen={(x) => ui.openSettings(x)} /> : null}
          {canRemove(job) ? (
            <Button
              size="sm"
              variant="ghost"
              onClick={() => remove.mutate(job.job_id, { onError })}
              disabled={remove.isPending}
            >
              {t.taskQueue.remove}
            </Button>
          ) : null}
        </td>
      </tr>
      {expanded ? (
        <tr className={s.detailRow}>
          <td colSpan={8}>
            <JobItems job={job} initialStatus={initialItemStatus} />
          </td>
        </tr>
      ) : null}
    </>
  );
}

export function JobsPage() {
  const [params, setParams] = useSearchParams();
  const [status, setStatus] = useState<JobStatus | null>(null);
  const [kind, setKind] = useState<JobKind | null>(null);
  const pages = useJobPages(status ? [status] : null);
  const clear = useClearFinishedJobs();
  const selected = params.get("job");
  const itemsParam = params.get("items");
  const initialItemStatus = (JOB_ITEM_STATUSES as readonly string[]).includes(itemsParam ?? "")
    ? (itemsParam as JobItemStatus)
    : null;
  const selectedJob = useJob(selected);
  const now = Date.now();

  const jobs = useMemo(() => {
    let list = pages.items;
    // 指定的任务不在当前列表中（例如更早的任务）时放在最前
    if (selectedJob.data && !list.some((j) => j.job_id === selectedJob.data.job_id)) {
      list = [selectedJob.data, ...list];
    }
    // 契约的 listJobs 没有类型参数，类型筛选在已加载的结果上进行
    return kind ? list.filter((j) => j.kind === kind) : list;
  }, [pages.items, selectedJob.data, kind]);

  const toggle = (id: string) => {
    const next = new URLSearchParams(params);
    if (selected === id) next.delete("job");
    else next.set("job", id);
    next.delete("items");
    setParams(next, { replace: true });
  };

  return (
    <div className={s.page}>
      <header className={s.header}>
        <h1 className={s.title}>{t.jobs.centerTitle}</h1>
        <Chips<JobStatus>
          label={t.jobs.filterStatus}
          value={status}
          options={JOB_STATUSES}
          render={(v) => t.jobs.status[v]}
          onChange={setStatus}
        />
        <Chips<JobKind>
          label={t.jobs.filterKind}
          value={kind}
          options={JOB_KINDS}
          render={(v) => t.jobs.kind[v]}
          onChange={setKind}
        />
        <span className={s.spacer} />
        <Button
          size="sm"
          variant="ghost"
          icon={<Eraser />}
          onClick={() =>
            clear.mutate(undefined, {
              onError: (e) => showToast({ kind: "error", title: errorText(e) }),
            })
          }
          disabled={clear.isPending}
        >
          {t.taskQueue.clear}
        </Button>
      </header>
      <div className={s.tableWrap}>
        <table className={s.table}>
          <thead>
            <tr>
              <th className={s.expandCol} />
              <th>{t.jobs.columns.task}</th>
              <th>{t.jobs.columns.status}</th>
              <th>{t.jobs.columns.progress}</th>
              <th>{t.jobs.columns.resource}</th>
              <th>{t.jobs.columns.duration}</th>
              <th>{t.jobs.columns.created}</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {jobs.map((job) => (
              <JobRow
                key={job.job_id}
                job={job}
                expanded={selected === job.job_id}
                initialItemStatus={selected === job.job_id ? initialItemStatus : null}
                onToggle={() => toggle(job.job_id)}
                now={now}
              />
            ))}
          </tbody>
        </table>
        {!pages.isPending && jobs.length === 0 ? (
          <div className={s.empty}>{t.taskQueue.empty}</div>
        ) : null}
        {pages.hasNextPage ? (
          <div className={s.more}>
            <Button
              size="sm"
              variant="ghost"
              onClick={() => void pages.fetchNextPage()}
              disabled={pages.isFetchingNextPage}
            >
              {t.jobs.loadMore}
            </Button>
          </div>
        ) : null}
      </div>
    </div>
  );
}
