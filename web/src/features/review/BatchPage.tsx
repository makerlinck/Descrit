// 抽检批次详情（S3，plan §4.3）：开始审核、决定（按钮上显示 outcome_if_decided，提前判定失败同样可用）、
// 取消、撤销（确认，显示 still_sampled）；摘要（进度、合格率与阈值、升级统计与任务进度、事后缺陷与缺陷率、
// 相关问题）；成员表（抽中 / 未抽中，虚拟列表），点击打开单图视图（抽检上下文）。

import { ArrowLeft } from "lucide-react";
import { useMemo, useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { thumbUrl } from "../../api/client";
import { errorText } from "../../api/errorText";
import { useAssetPages, useJob } from "../../api/hooks";
import { usePaging } from "../../api/paging";
import { useBatchAction, useBatchMembers, useReviewBatch } from "../../api/review";
import type { ReviewBatch, ReviewBatchMember } from "../../api/types";
import { ConfirmDialog } from "../../components/Dialog";
import s from "../../components/page.module.css";
import { showToast } from "../../components/toast";
import { Button, cx, ProgressBar } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { parseFilterParams, toAssetQuery } from "../../lib/filterQuery";
import { formatCount, formatDateTime } from "../../lib/format";
import { rememberViewerMode } from "../../lib/reviewPrefs";
import { VerdictBar } from "./ReviewPage";

const ROW = 52;

/** 抽检上下文的地址：资源库按批次成员筛选，单图视图为标注模式 */
export function batchReviewPath(
  batchId: string,
  assetId: string,
  opts: { sampled?: boolean; pendingOnly?: boolean } = {},
): string {
  const p = new URLSearchParams({ batch: batchId });
  if (opts.sampled !== undefined) p.set("batch_sampled", opts.sampled ? "1" : "0");
  if (opts.pendingOnly) p.set("verdict", "pending");
  p.set("asset", assetId);
  return `/library?${p.toString()}`;
}

function Stat({ label, value, bad }: { label: string; value: string; bad?: boolean }) {
  return (
    <div className={s.stat}>
      <span className={cx(s.statValue, bad && s.bad)}>{value}</span>
      <span className={s.statLabel}>{label}</span>
    </div>
  );
}

function Summary({ batch }: { batch: ReviewBatch }) {
  const job = useJob(batch.job_id);
  const { pass, fixed } = batch.verdicts;
  const S = batch.sampled_count - batch.excluded;
  const passBad = batch.pass_rate !== null && batch.pass_rate < batch.pass_threshold;
  const defectBad = batch.defect_rate !== null && batch.defect_rate > batch.defect_threshold;
  const showPromotion = batch.status === "passed" || batch.status === "revoked";
  const progress = job.data?.progress;
  return (
    <section className={s.section} aria-label={t.batch.summary.progress}>
      <div className={s.stats}>
        <Stat label={t.batch.summary.progress} value={t.batch.progress(pass + fixed, S)} />
        <Stat
          label={t.batch.summary.passRate}
          value={t.batch.rateVs(batch.pass_rate, batch.pass_threshold)}
          bad={passBad}
        />
        {batch.excluded > 0 ? (
          <Stat label={t.batch.summary.excluded} value={formatCount(batch.excluded)} />
        ) : null}
        {showPromotion ? (
          <>
            <Stat label={t.batch.summary.promoted} value={formatCount(batch.promotion.promoted)} />
            <Stat label={t.batch.summary.skipped} value={formatCount(batch.promotion.skipped)} />
            <Stat label={t.batch.summary.revoked} value={formatCount(batch.promotion.revoked)} />
            <Stat
              label={t.batch.summary.stillSampled}
              value={formatCount(batch.promotion.still_sampled)}
            />
            <Stat
              label={t.batch.summary.defects}
              value={formatCount(batch.defects)}
              bad={defectBad}
            />
            <Stat
              label={t.batch.summary.defectRate}
              value={t.batch.rateVs(batch.defect_rate, batch.defect_threshold)}
              bad={defectBad}
            />
          </>
        ) : null}
        <Stat label={t.batch.summary.seed} value={batch.sample_seed} />
      </div>
      {progress && (job.data?.status === "running" || job.data?.status === "queued") ? (
        <ProgressBar
          value={
            progress.total
              ? (progress.done + progress.failed + progress.skipped) / progress.total
              : null
          }
          width={240}
          label={t.batch.summary.job}
        />
      ) : null}
      {batch.issue_id ? (
        <Link to={`/issues?kind=${batch.status === "failed" ? "batch_failed" : "batch_defects"}`}>
          {t.batch.summary.issue}
        </Link>
      ) : null}
    </section>
  );
}

export function BatchPage() {
  const { batchId = "" } = useParams();
  const batch = useReviewBatch(batchId);
  const b = batch.data;
  const [tab, setTab] = useState<"sampled" | "unsampled">("sampled");
  const members = useBatchMembers(batchId, tab === "sampled");
  const items = useMemo(() => members.data?.pages.flatMap((p) => p.items) ?? [], [members.data]);
  // 「开始审核」打开胶片条的第一项：与单图视图同一个资源查询（资源库的排序，只含 active 的资源），
  // 不按 asset_id 取第一个尚无结论的成员（可能已在回收站）；同一个查询也让进入单图视图时直接命中缓存
  const reviewQuery = useMemo(() => {
    const p = new URL(
      batchReviewPath(batchId, "", { sampled: true, pendingOnly: true }),
      "http://localhost",
    ).searchParams;
    p.delete("asset");
    const { filter, sort } = parseFilterParams(p);
    return toAssetQuery({ scope: { kind: "all" }, filter, sort });
  }, [batchId]);
  const pending = useAssetPages(reviewQuery, b?.status === "open");
  const firstPending = pending.items[0] ?? null;
  const decide = useBatchAction("decide");
  const cancel = useBatchAction("cancel");
  const revoke = useBatchAction("revoke");
  const [confirmRevoke, setConfirmRevoke] = useState(false);
  const [confirmCancel, setConfirmCancel] = useState(false);
  const navigate = useNavigate();
  const paging = usePaging(members);

  const act = (m: ReturnType<typeof useBatchAction>) =>
    m.mutate(batchId, { onError: (e) => showToast({ kind: "error", title: errorText(e) }) });

  const open = (m: ReviewBatchMember) => {
    rememberViewerMode("annotate");
    navigate(batchReviewPath(batchId, m.asset_id, { sampled: m.sampled }));
  };

  return (
    <div className={s.page}>
      <header className={s.header}>
        <Link to="/review" aria-label={t.batch.title}>
          <ArrowLeft aria-hidden="true" width={16} height={16} />
        </Link>
        <h1 className={s.title}>{b?.title ?? ""}</h1>
        {b ? <span className={s.muted}>{t.batch.status[b.status]}</span> : null}
        <span className={s.spacer} />
        {b?.status === "open" && b.verdicts.pending > 0 && firstPending ? (
          <Button
            size="sm"
            variant="primary"
            onClick={() => {
              rememberViewerMode("annotate");
              navigate(
                batchReviewPath(batchId, firstPending.asset_id, {
                  sampled: true,
                  pendingOnly: true,
                }),
              );
            }}
          >
            {t.batch.startReview}
          </Button>
        ) : null}
        {b?.status === "open" ? (
          <Button size="sm" disabled={!b.decidable || decide.isPending} onClick={() => act(decide)}>
            {b.outcome_if_decided
              ? t.batch.decideAs(t.batch.outcome[b.outcome_if_decided])
              : t.batch.decide}
          </Button>
        ) : null}
        {b?.status === "open" ? (
          <Button
            size="sm"
            variant="ghost"
            disabled={cancel.isPending}
            onClick={() => setConfirmCancel(true)}
          >
            {t.batch.cancel}
          </Button>
        ) : null}
        {b?.status === "passed" ? (
          <Button
            size="sm"
            danger
            disabled={revoke.isPending}
            onClick={() => setConfirmRevoke(true)}
          >
            {t.batch.revoke}
          </Button>
        ) : null}
      </header>
      {batch.isError ? <div className={s.empty}>{errorText(batch.error)}</div> : null}
      {b ? <Summary batch={b} /> : null}
      <div className={s.toolbar}>
        <div className={s.tabs} role="tablist" aria-label={t.batch.columns.members}>
          {(["sampled", "unsampled"] as const).map((k) => (
            <button
              key={k}
              type="button"
              role="tab"
              aria-selected={k === tab}
              className={cx(s.tab, k === tab && s.tabActive)}
              onClick={() => setTab(k)}
            >
              {t.batch.members[k]}
              {b ? (
                <span className={s.count}>
                  {formatCount(
                    k === "sampled" ? b.sampled_count : b.member_count - b.sampled_count,
                  )}
                </span>
              ) : null}
            </button>
          ))}
        </div>
        {b ? <VerdictBar batch={b} /> : null}
        <span className={s.spacer} />
        {b ? <span className={s.muted}>{formatDateTime(b.created_at)}</span> : null}
      </div>
      <VirtualList
        items={items}
        rowHeight={ROW}
        getKey={(m) => m.asset_id}
        label={t.batch.members[tab]}
        paging={paging}
        renderRow={(m) => (
          <>
            {m.purged ? (
              // 已清除：没有缩略图，不链接到单图视图
              <>
                <span className={s.thumb} aria-hidden="true" />
                <span className={cx(s.grow, s.muted)}>{t.batch.members.purged}</span>
              </>
            ) : (
              <>
                <img className={s.thumb} src={thumbUrl(m.asset_id)} alt="" loading="lazy" />
                <button
                  type="button"
                  className={cx(s.grow, s.sideItem)}
                  style={{ paddingLeft: 0 }}
                  onClick={() => open(m)}
                >
                  {m.title}
                </button>
              </>
            )}
            <span style={{ width: 120 }}>
              {m.sampled
                ? m.verdict
                  ? t.batch.verdict[m.verdict]
                  : ""
                : m.promotion
                  ? t.batch.promotion[m.promotion]
                  : ""}
            </span>
            <span className={s.mono} style={{ width: 96 }}>
              {t.batch.members.entryRevision(m.entry_revision)}
            </span>
          </>
        )}
      />
      <ConfirmDialog
        open={confirmCancel}
        title={t.batch.cancel}
        message={b ? t.batch.cancelConfirm(b.member_count) : null}
        confirmLabel={t.batch.cancel}
        danger
        busy={cancel.isPending}
        onClose={() => setConfirmCancel(false)}
        onConfirm={() => {
          setConfirmCancel(false);
          act(cancel);
        }}
      />
      <ConfirmDialog
        open={confirmRevoke}
        title={t.batch.revoke}
        message={b ? t.batch.revokeConfirm(b.promotion.still_sampled) : null}
        confirmLabel={t.batch.revoke}
        danger
        busy={revoke.isPending}
        onClose={() => setConfirmRevoke(false)}
        onConfirm={() => {
          setConfirmRevoke(false);
          act(revoke);
        }}
      />
    </div>
  );
}
