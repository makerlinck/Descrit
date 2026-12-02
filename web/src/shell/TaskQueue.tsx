// 顶栏任务队列：常驻指示 + 浮层（docs/07 §3.1）。

import { useQueryClient } from "@tanstack/react-query";
import {
  ArrowRight,
  ChevronDown,
  CircleAlert,
  CloudDownload,
  Download,
  Eraser,
  ListChecks,
  LoaderCircle,
  RotateCcw,
  ScrollText,
  Settings,
  Trash2,
  X,
} from "lucide-react";
import { type ReactNode, useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { useCatalogName, useFetchRetryHidden } from "../api/catalog";
import { errorText } from "../api/errorText";
import { useClearFinishedJobs, useJobAction, useQueueJobs, useRemoveJob } from "../api/hooks";
import type { Job } from "../api/types";
import { Popover } from "../components/Popover";
import { showToast } from "../components/toast";
import { Button, cx, ProgressBar, uiStyles as u } from "../components/ui";
import {
  errorLabel,
  errorSettingsSection,
  formatEta,
  jobKindLabel,
  jobProgressText,
  jobResultText,
  jobSubject,
} from "../features/jobs/jobText";
import { showFetchRetryError } from "../features/settings/catalogFeedback";
import { t } from "../i18n/zh";
import { formatCount, formatPercent, formatTime } from "../lib/format";
import {
  canCancel,
  canRemove,
  canRetry,
  groupJobs,
  JOB_GROUP_ORDER,
  type JobGroupKey,
  jobProgress,
  queueSummary,
} from "../lib/jobGroups";
import s from "./TaskQueue.module.css";
import { type SettingsSection, ui } from "./uiStore";

export function JobIcon({ job }: { job: Job }) {
  const Icon =
    job.kind === "trash_purge" ? Trash2 : job.kind === "fetch" ? CloudDownload : Download;
  return <Icon className={s.jobIcon} aria-hidden="true" />;
}

export function JobTitle({ job }: { job: Job }) {
  // fetch 的对象是清单项 ID：显示清单中的名称，拿不到时显示 ID
  const catalogName = useCatalogName(job.kind === "fetch" ? job.subject : null);
  const subject = jobSubject(job, catalogName);
  return (
    <span className={s.jobTitle}>
      <JobIcon job={job} />
      <span className={s.jobKind}>{jobKindLabel(job)}</span>
      {subject ? (
        <>
          <span className={s.dotSep}>·</span>
          <span className={s.jobSubject} title={subject}>
            {subject}
          </span>
        </>
      ) : null}
    </span>
  );
}

/** 失败原因可以在设置中处理时（远程提供方、模型）的「去设置」 */
export function SettingsLink({
  section,
  onOpen,
}: {
  section: SettingsSection;
  onOpen: (section: SettingsSection) => void;
}) {
  return (
    <Button
      size="sm"
      variant="ghost"
      icon={<Settings />}
      aria-label={t.jobs.goSettingsLabel(t.settings.sections[section])}
      onClick={() => onOpen(section)}
    >
      {t.jobs.goSettings}
    </Button>
  );
}

function JobRow({
  job,
  group,
  onNavigate,
  onSettings,
}: {
  job: Job;
  group: JobGroupKey;
  onNavigate: (to: string) => void;
  onSettings: (section: SettingsSection) => void;
}) {
  const qc = useQueryClient();
  const cancel = useJobAction("cancel");
  const retry = useJobAction("retry");
  const remove = useRemoveJob();
  const retryHidden = useFetchRetryHidden(job);
  const onError = (e: unknown) => showToast({ kind: "error", title: errorText(e) });
  // fetch 任务的重试：409 按原因提示，并重新拉取清单
  const onRetryError = job.kind === "fetch" ? (e: unknown) => showFetchRetryError(qc, e) : onError;
  const removeButton = (
    <Button
      size="sm"
      variant="ghost"
      icon={<X />}
      onClick={() => remove.mutate(job.job_id, { onError })}
      disabled={remove.isPending}
    >
      {t.taskQueue.remove}
    </Button>
  );
  const progress = jobProgress(job);
  const resource = <span className={s.resource}>{t.jobs.resourceClass[job.resource_class]}</span>;

  let detail: ReactNode = null;
  let actions: ReactNode = null;
  if (group === "running") {
    detail = (
      <div className={s.runningDetail}>
        <ProgressBar value={progress} width="100%" label={jobKindLabel(job)} />
        <span className={s.meta}>
          {[
            jobProgressText(job),
            progress !== null ? formatPercent(progress) : null,
            job.eta_seconds !== null ? t.taskQueue.eta(formatEta(job.eta_seconds)) : null,
          ]
            .filter(Boolean)
            .join(" · ")}
        </span>
      </div>
    );
    actions = canCancel(job) ? (
      <Button
        size="sm"
        variant="ghost"
        onClick={() => cancel.mutate(job.job_id, { onError })}
        disabled={cancel.isPending}
      >
        {t.jobs.cancel}
      </Button>
    ) : null;
  } else if (group === "queued") {
    detail = (
      <span className={s.meta}>
        {job.queue_position !== null
          ? t.taskQueue.queuePosition(job.queue_position)
          : job.kind === "import"
            ? t.taskQueue.awaitingUpload
            : t.jobs.status.queued}
      </span>
    );
    actions = canCancel(job) ? (
      <Button
        size="sm"
        variant="ghost"
        onClick={() => cancel.mutate(job.job_id, { onError })}
        disabled={cancel.isPending}
      >
        {t.jobs.cancel}
      </Button>
    ) : null;
  } else if (group === "failed") {
    const err = job.error ?? job.first_item_error;
    const section = errorSettingsSection(job, err);
    detail = (
      <div className={s.failedDetail}>
        {job.status !== "failed" ? (
          <span className={s.meta}>
            {t.taskQueue.failedSummary(job.progress.done, job.progress.failed)}
          </span>
        ) : null}
        {err ? (
          <span className={s.errorBox} title={err.message}>
            <CircleAlert aria-hidden="true" />
            <span>{errorLabel(err, job.kind)}</span>
            {job.status !== "failed" && job.progress.failed > 1 ? (
              <span className={s.errorMore}>{t.taskQueue.moreItems(job.progress.failed)}</span>
            ) : null}
          </span>
        ) : null}
        <div className={s.inlineActions}>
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
          {section ? <SettingsLink section={section} onOpen={onSettings} /> : null}
          <Button
            size="sm"
            variant="ghost"
            icon={<ScrollText />}
            onClick={() =>
              onNavigate(`/jobs?job=${job.job_id}${job.status === "failed" ? "" : "&items=failed"}`)
            }
          >
            {t.taskQueue.viewItems}
          </Button>
          {canRemove(job) ? removeButton : null}
        </div>
      </div>
    );
  } else {
    detail = (
      <span className={s.meta}>
        {[job.finished_at ? formatTime(job.finished_at) : null, jobResultText(job)]
          .filter(Boolean)
          .join(" · ")}
      </span>
    );
    actions = (
      <>
        <Button size="sm" variant="ghost" onClick={() => onNavigate(`/jobs?job=${job.job_id}`)}>
          {t.taskQueue.viewResult}
        </Button>
        {canRemove(job) ? removeButton : null}
      </>
    );
  }

  return (
    <li className={s.row}>
      <div className={s.rowMain}>
        <div className={s.rowHead}>
          <JobTitle job={job} />
          {group !== "processed" ? resource : null}
        </div>
        <div className={s.rowDetail}>{detail}</div>
      </div>
      {actions ? <div className={s.rowActions}>{actions}</div> : null}
    </li>
  );
}

export function TaskQueue() {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const jobs = useQueueJobs();
  const clear = useClearFinishedJobs();
  const navigate = useNavigate();
  const groups = useMemo(() => groupJobs(jobs.items, Date.now()), [jobs.items]);
  const summary = queueSummary(groups);
  const busy = summary.running > 0;
  const total = JOB_GROUP_ORDER.reduce((n, k) => n + groups[k].length, 0);

  const go = (to: string) => {
    setOpen(false);
    navigate(to);
  };
  // 关闭浮层（焦点回到指示按钮）再打开设置：设置关闭后焦点回到指示按钮
  const settings = (section: SettingsSection) => {
    setOpen(false);
    ui.openSettings(section);
  };

  return (
    <>
      <button
        ref={anchor}
        type="button"
        className={cx(s.indicator, open && s.indicatorOpen)}
        aria-label={t.taskQueue.label}
        aria-expanded={open}
        aria-haspopup="dialog"
        onClick={() => setOpen((v) => !v)}
      >
        <LoaderCircle className={cx(s.indicatorIcon, busy && u.spin)} aria-hidden="true" />
        {busy ? (
          <>
            <span className={s.indicatorText}>{t.taskQueue.running(summary.running)}</span>
            <ProgressBar value={summary.progress} width={48} label={t.taskQueue.label} />
          </>
        ) : null}
        {summary.failed > 0 ? (
          <span className={s.failedBadge} title={t.taskQueue.groups.failed}>
            {formatCount(summary.failed)}
          </span>
        ) : null}
        <ChevronDown className={s.chevron} aria-hidden="true" />
      </button>
      <Popover
        anchor={anchor}
        open={open}
        onClose={() => setOpen(false)}
        placement="bottom-end"
        label={t.taskQueue.title}
        width={440}
      >
        <div className={s.panel}>
          <header className={s.panelHeader}>
            <span className={s.panelTitle}>{t.taskQueue.title}</span>
            <span className={s.panelSummary}>
              {t.taskQueue.summary(summary.running, summary.queued, summary.failed)}
            </span>
          </header>
          <div className={s.groups}>
            {total === 0 ? <div className={s.empty}>{t.taskQueue.empty}</div> : null}
            {JOB_GROUP_ORDER.map((key) =>
              groups[key].length > 0 ? (
                <section key={key} className={s.group} aria-label={t.taskQueue.groups[key]}>
                  <div className={s.groupHeader}>
                    <span className={cx(s.groupTitle, key === "failed" && s.groupTitleFailed)}>
                      {t.taskQueue.groups[key]}
                    </span>
                    <span className={s.groupCount}>{formatCount(groups[key].length)}</span>
                    {key === "processed" ? (
                      <Button
                        size="sm"
                        variant="ghost"
                        icon={<Eraser />}
                        className={s.groupAction}
                        onClick={() => clear.mutate()}
                        disabled={clear.isPending}
                      >
                        {t.taskQueue.clear}
                      </Button>
                    ) : null}
                  </div>
                  <ul className={s.list}>
                    {groups[key].map((job) => (
                      <JobRow
                        key={job.job_id}
                        job={job}
                        group={key}
                        onNavigate={go}
                        onSettings={settings}
                      />
                    ))}
                  </ul>
                </section>
              ) : null,
            )}
          </div>
          <button type="button" className={s.footer} onClick={() => go("/jobs")}>
            <ListChecks aria-hidden="true" />
            <span>{t.taskQueue.openCenter}</span>
            <ArrowRight className={s.footerArrow} aria-hidden="true" />
          </button>
        </div>
      </Popover>
    </>
  );
}
