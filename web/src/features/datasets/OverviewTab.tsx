// 概览（plan §4.3）：成员数（含回收站中的数量）、目标数、最近一次构建、相关问题；
// 每个目标的准入漏斗（成员 → 审核状态 → 分级 → 必需字段 → 可编译），每一级的阻塞数可以点击，
// 跳到资源库并带上对应的筛选（lib/funnel）。一级的阻塞分成几段时（AssetFilter 只能取交集），每段单独列出。
import { Link, useNavigate } from "react-router";
import { useAssetTotal, useFunnel, useProfileVersion } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import type { Dataset, DatasetFunnel, Target, TargetFunnel } from "../../api/types";
import p from "../../components/page.module.css";
import { cx } from "../../components/ui";
import { t } from "../../i18n/zh";
import { libraryPathFor } from "../../lib/filterQuery";
import { formatCount, formatDateTime } from "../../lib/format";
import { type BlockedJump, type FunnelStep, funnelSteps } from "../../lib/funnel";
import s from "./datasets.module.css";
import { RunLine } from "./RunLine";

function Stat({
  label,
  value,
  to,
  bad,
}: {
  label: string;
  value: string;
  to?: string;
  bad?: boolean;
}) {
  return (
    <div className={p.stat}>
      {to ? (
        <Link className={cx(p.statValue, s.link, bad && p.bad)} to={to}>
          {value}
        </Link>
      ) : (
        <span className={cx(p.statValue, bad && p.bad)}>{value}</span>
      )}
      <span className={p.statLabel}>{label}</span>
    </div>
  );
}

/** 一段阻塞：数量取自资源查询的 total（与跳转后的资源库结果一致） */
function JumpPiece({ jump }: { jump: BlockedJump }) {
  const total = useAssetTotal(jump.filter);
  const navigate = useNavigate();
  return (
    <button
      type="button"
      className={s.jump}
      data-jump={jump.reason}
      onClick={() => navigate(libraryPathFor(jump.filter))}
    >
      <span className={s.jumpReason}>{t.datasets.funnel.reason[jump.reason]}</span>
      {total.data !== undefined ? formatCount(total.data) : "…"}
    </button>
  );
}

function Step({ step, members }: { step: FunnelStep; members: number }) {
  const navigate = useNavigate();
  const ratio = members > 0 ? step.count / members : 0;
  const single = step.jumps.length === 1 ? step.jumps[0] : undefined;
  const levelLabel =
    step.level === "required" ? t.datasets.funnel.admitted : t.datasets.funnel.level[step.level];
  return (
    <div className={s.funnelStep} data-funnel-level={step.level}>
      <button
        type="button"
        className={cx(s.funnelCount, s.link)}
        style={{ padding: 0, textAlign: "left" }}
        // 只有数字的按钮：可访问名称带上级别（评审）
        aria-label={t.datasets.funnel.passLabel(levelLabel, step.count)}
        onClick={() => navigate(libraryPathFor(step.pass))}
      >
        {formatCount(step.count)}
      </button>
      <span className={s.funnelLabel}>{levelLabel}</span>
      <div className={s.funnelBar}>
        <div className={s.funnelFill} style={{ width: `${Math.round(ratio * 100)}%` }} />
      </div>
      {step.blocked > 0 && single ? (
        <button
          type="button"
          className={s.jump}
          data-jump={single.reason}
          onClick={() => navigate(libraryPathFor(single.filter))}
        >
          <span className={s.jumpReason}>{t.datasets.funnel.reason[single.reason]}</span>
          {t.datasets.funnel.blocked(step.blocked)}
        </button>
      ) : step.blocked > 0 ? (
        <>
          <span className={cx(s.mono, p.bad)}>{t.datasets.funnel.blocked(step.blocked)}</span>
          {step.jumps.map((j) => (
            <JumpPiece key={j.reason} jump={j} />
          ))}
        </>
      ) : null}
    </div>
  );
}

function TargetFunnelCard({
  ds,
  target,
  funnel,
  tf,
}: {
  ds: Dataset;
  target: Target;
  funnel: DatasetFunnel;
  tf: TargetFunnel;
}) {
  const version = useProfileVersion(target.profile.profile_id, tf.profile_version);
  const admission = version.data?.config.admission;
  return (
    <section className={s.card} aria-label={target.name} data-target-funnel={target.target_id}>
      <div className={s.cardHead}>
        <h3 className={s.cardTitle}>{target.name}</h3>
        <span className={s.meta}>
          <span className={s.metaItem}>{target.profile.name}</span>
          <span className={s.mono}>{t.datasets.funnel.version(tf.profile_version)}</span>
        </span>
        {tf.unannotated > 0 ? (
          <span className={cx(s.badge, s.badgeWarn)}>
            {t.datasets.funnel.unannotated(tf.unannotated)}
          </span>
        ) : null}
        {tf.unreviewed > 0 ? (
          <span className={cx(s.badge, s.badgeWarn)}>
            {t.datasets.funnel.unreviewed(tf.unreviewed)}
          </span>
        ) : null}
      </div>
      {admission ? (
        <div className={s.funnel}>
          {funnelSteps(ds.dataset_id, admission, funnel.members, tf).map((step) => (
            <Step key={step.level} step={step} members={funnel.members} />
          ))}
        </div>
      ) : version.isError ? (
        <span className={p.muted}>{errorText(version.error)}</span>
      ) : null}
    </section>
  );
}

export function OverviewTab({ ds }: { ds: Dataset }) {
  const funnel = useFunnel(ds.dataset_id);
  const b = ds.latest_build;
  return (
    <div className={s.cards}>
      <div className={p.stats}>
        <Stat label={t.datasets.overview.members} value={formatCount(ds.member_count)} />
        <Stat label={t.datasets.overview.trashed} value={formatCount(ds.trashed_member_count)} />
        <Stat
          label={t.datasets.overview.targets}
          value={formatCount(ds.targets.length)}
          to={`/datasets/${ds.dataset_id}?tab=targets`}
        />
        <Stat
          label={t.datasets.overview.latestBuild}
          value={
            b
              ? t.datasets.latestBuild(b.seq, formatDateTime(b.created_at))
              : t.datasets.overview.noBuild
          }
          to={b ? `/datasets/${ds.dataset_id}/builds/${b.build_id}` : undefined}
        />
        <Stat
          label={t.datasets.overview.patchStale}
          value={formatCount(ds.open_patch_stale)}
          to={ds.open_patch_stale > 0 ? "/issues?kind=patch_stale" : undefined}
          bad={ds.open_patch_stale > 0}
        />
      </div>
      {funnel.isError ? <div className={p.empty}>{errorText(funnel.error)}</div> : null}
      {funnel.data
        ? ds.targets.map((target) => {
            const tf = funnel.data.targets.find((x) => x.target_id === target.target_id);
            return tf ? (
              <TargetFunnelCard
                key={target.target_id}
                ds={ds}
                target={target}
                funnel={funnel.data}
                tf={tf}
              />
            ) : null;
          })
        : null}
      {b ? (
        <section className={s.card} aria-label={t.datasets.overview.latestBuild}>
          <div className={s.cardHead}>
            <h3 className={s.cardTitle}>
              <Link className={s.link} to={`/datasets/${ds.dataset_id}/builds/${b.build_id}`}>
                {t.datasets.builds.title(b.seq, b.label)}
              </Link>
            </h3>
            <span className={p.muted}>{formatDateTime(b.created_at)}</span>
            <span className={p.muted}>{t.datasets.builds.members(b.member_count)}</span>
          </div>
          {b.runs.map((r) => (
            <RunLine key={r.run_id} run={r} />
          ))}
        </section>
      ) : null}
    </div>
  );
}
