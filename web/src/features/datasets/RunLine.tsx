// 一次编译运行的摘要行：目标名、状态、进度（运行中取任务的进度）、正常 / 已修补 / 跳过、缓存命中、修补率、
// 修补过期与失败数。构建历史、构建详情与概览共用。
import type { CompileRun } from "../../api/types";
import { cx, ProgressBar } from "../../components/ui";
import { t } from "../../i18n/zh";
import s from "./datasets.module.css";

export function skippedTotal(run: CompileRun): number {
  const k = run.stats.skipped;
  return (
    k.review_state + k.rating + k.missing_tags + k.missing_nl + k.missing_items + k.empty_output
  );
}

export function runStatusClass(status: CompileRun["status"]): string | undefined {
  if (status === "done") return s.badgeGood;
  if (status === "failed") return s.badgeBad;
  if (status === "running" || status === "queued") return s.badgeWarn;
  return s.badgeMuted;
}

export function RunLine({ run, compact }: { run: CompileRun; compact?: boolean }) {
  const st = run.stats;
  const active = run.status === "running" || run.status === "queued";
  return (
    <div className={s.meta} data-run={run.run_id}>
      <span className={cx(s.metaItem)} style={{ fontWeight: 600 }}>
        {run.target_name}
      </span>
      <span className={cx(s.badge, runStatusClass(run.status))}>
        {t.datasets.run.status[run.status]}
      </span>
      {active ? (
        <>
          <ProgressBar
            value={st.members > 0 ? st.processed / st.members : null}
            width={120}
            label={run.target_name}
          />
          <span className={s.mono}>{t.datasets.run.progress(st.processed, st.members)}</span>
        </>
      ) : null}
      <span className={s.mono}>{t.datasets.run.stats(st.ok, st.patched, skippedTotal(run))}</span>
      {!compact ? (
        <>
          <span className={s.mono}>{t.datasets.run.cacheHits(st.cache_hits)}</span>
          <span className={s.mono}>
            {t.datasets.run.patchRate(t.datasets.patchRate(st.patch_rate))}
          </span>
          {st.patch_stale > 0 ? (
            <span className={cx(s.badge, s.badgeBad)}>
              {t.datasets.run.patchStale(st.patch_stale)}
            </span>
          ) : null}
          {st.failed > 0 ? (
            <span className={cx(s.badge, s.badgeBad)}>{t.datasets.run.failed(st.failed)}</span>
          ) : null}
          <span className={s.mono}>{t.datasets.run.version(run.profile_version)}</span>
          {run.force ? <span className={s.badge}>{t.datasets.run.force}</span> : null}
        </>
      ) : null}
    </div>
  );
}
