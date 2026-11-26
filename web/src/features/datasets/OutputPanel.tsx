// 产物详情（侧栏，plan §4.3）：diff（CompileTrace）、指纹与是否命中缓存、修补编辑器。
// 修补编辑器：文本框初始为当前产物文本，旁边是编译结果与基准的 diff；保存、丢弃。
// 过期的修补（patch = stale）显示新的编译结果与修补文本的对比，提供「沿用修补」（rebase）与「丢弃」。
import { useQueryClient } from "@tanstack/react-query";
import { X } from "lucide-react";
import { useEffect, useState } from "react";
import { Link } from "react-router";
import { ApiRequestError, thumbUrl } from "../../api/client";
import {
  datasetKeys,
  useDeletePatch,
  useOutput,
  useProfileVersion,
  usePutPatch,
  useRebasePatch,
} from "../../api/datasets";
import { errorText } from "../../api/errorText";
import type { CompileRun, OutputDetail } from "../../api/types";
import { ConfirmDialog } from "../../components/Dialog";
import p from "../../components/page.module.css";
import { showToast } from "../../components/toast";
import { Button, cx, IconButton, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatDateTime } from "../../lib/format";
import s from "./datasets.module.css";
import { OutputText, TraceDiff, WarningBadges } from "./TraceDiff";

export const PATCH_MAX_BYTES = 65536;

export function utf8Length(text: string): number {
  return new TextEncoder().encode(text).length;
}

export function OutputStatusBadge({
  status,
  patch,
  skipReason,
}: {
  status: OutputDetail["status"];
  patch: OutputDetail["patch"];
  skipReason: OutputDetail["skip_reason"];
}) {
  return (
    <>
      <span
        className={cx(
          s.badge,
          status === "patched" ? s.badgeGood : status === "skipped" ? s.badgeMuted : undefined,
        )}
      >
        {status === "skipped" && skipReason
          ? `${t.compile.outputStatus.skipped} · ${t.compile.skipReason[skipReason]}`
          : t.compile.outputStatus[status]}
      </span>
      {patch === "stale" ? (
        <span className={cx(s.badge, s.badgeBad)}>{t.compile.patchStale}</span>
      ) : null}
    </>
  );
}

interface PatchCtx {
  targetId: string;
  assetId: string;
  buildId: string;
  datasetId: string;
}

/**
 * 修补文本与备注的初值，总是取自同一个来源（评审 #10）：这次运行应用了当前的修补时取修补记录；
 * 否则取这次运行的产物文本（编译结果，或丢弃之后仍保留的历史修补文本），备注为空。
 */
export function patchSource(detail: OutputDetail): { text: string; note: string } {
  const record = detail.patch_record;
  if (record && detail.patch === "applied" && detail.text === record.text) {
    return { text: record.text, note: record.note ?? "" };
  }
  return { text: detail.text ?? "", note: "" };
}

/** 修补状态的小标：本次运行应用了修补、修补过期、修补已丢弃（应用过、记录已删除，5b6bcc6） */
function PatchStateBadges({ detail }: { detail: OutputDetail }) {
  const record = detail.patch_record;
  return (
    <>
      {detail.patch === "applied" && record ? (
        <span className={cx(s.badge, s.badgeGood)}>{t.datasets.patch.applied}</span>
      ) : null}
      {detail.patch === "applied" && !record ? (
        <span className={cx(s.badge, s.badgeMuted)} data-patch-discarded="">
          {t.datasets.patch.discardedApplied}
        </span>
      ) : null}
      {detail.patch === "stale" ? (
        <span className={cx(s.badge, s.badgeBad)}>{t.datasets.patch.stale}</span>
      ) : null}
    </>
  );
}

function PatchEditor({
  detail,
  run,
  ctx,
}: {
  detail: OutputDetail;
  run: CompileRun;
  ctx: PatchCtx;
}) {
  const qc = useQueryClient();
  const record = detail.patch_record;
  const source = patchSource(detail);
  const [text, setText] = useState(source.text);
  const [note, setNote] = useState(source.note);
  // 换资源、修补被别处写入或丢弃时重新取（文本与备注一起）
  useEffect(() => {
    setText(source.text);
    setNote(source.note);
  }, [source.text, source.note]);
  // 只有该目标对该资源最近一次的运行可以写入、rebase 与丢弃（5b6bcc6）；较早的运行只读，给出最近一次运行的链接。
  // 最近一次的运行由产物详情给出（OutputDetail.latest_run，1d90d29）
  const latestRun = detail.latest_run;
  const editable = latestRun !== null && latestRun.run_id === run.run_id;
  const put = usePutPatch();
  const rebase = useRebasePatch();
  const discard = useDeletePatch();
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const tooLong = utf8Length(text) > PATCH_MAX_BYTES;
  const changed = text !== source.text || note !== source.note;
  const busy = put.isPending || rebase.isPending || discard.isPending;
  const onError = (e: unknown) => {
    // 409 details.run_id：已经不是最近一次的运行（例如别处新建了构建），重新拉取产物详情（latest_run），界面转为只读
    if (
      e instanceof ApiRequestError &&
      e.code === "conflict" &&
      typeof e.details?.run_id === "string"
    ) {
      void qc.invalidateQueries({
        queryKey: datasetKeys.output(ctx.buildId, run.run_id, ctx.assetId),
      });
    }
    showToast({ kind: "error", title: errorText(e) });
  };
  // 修补过期：本次运行中指纹不同，或修补记录本身过期（基线构建已被删除，最近一次的运行早于它，8ceaadc）
  const stale = (detail.patch === "stale" || record?.stale === true) && record !== null;
  const latestLink =
    latestRun && !editable
      ? `/datasets/${ctx.datasetId}/builds/${latestRun.build_id}?${new URLSearchParams({
          target: ctx.targetId,
          asset: ctx.assetId,
        }).toString()}`
      : null;

  return (
    <section className={p.section} aria-label={t.datasets.patch.title}>
      <h3 className={p.sectionHead}>
        {t.datasets.patch.title}
        <PatchStateBadges detail={detail} />
        {record ? <span className={p.muted}>{formatDateTime(record.updated_at)}</span> : null}
      </h3>
      {!editable ? (
        !record && !changed && !latestLink ? null : (
          // 较早的运行：只显示修补的状态与文本，不能写入、沿用或丢弃。
          // 编辑中途变为只读（别处新建了运行）时，没有写入的文本仍显示（只读），不悄悄丢掉
          <div className={s.stack} style={{ gap: 8 }} data-patch-readonly="">
            {record ? (
              <div className={s.patchCol}>
                <span className={s.colLabel}>{t.datasets.patch.text}</span>
                <pre className={s.outputText} data-patch-text="">
                  {record.text === "" ? t.compile.emptyText : record.text}
                </pre>
                {record.note ? <span className={p.muted}>{record.note}</span> : null}
              </div>
            ) : null}
            {changed ? (
              <div className={s.patchCol} data-patch-unsaved="">
                <span className={s.colLabel}>{t.datasets.patch.unsaved}</span>
                <pre className={s.outputText}>{text === "" ? t.compile.emptyText : text}</pre>
                {note.trim() ? <span className={p.muted}>{note}</span> : null}
              </div>
            ) : null}
            {latestLink ? (
              <Link className={s.link} to={latestLink}>
                {t.datasets.patch.latestRun}
              </Link>
            ) : null}
          </div>
        )
      ) : stale && record ? (
        <>
          <div
            className={cx(s.banner, s.bannerBad)}
            style={{ padding: "6px 10px" }}
            data-patch-stale=""
          >
            {t.datasets.patch.stale}
          </div>
          <div className={s.patchGrid}>
            <div className={s.patchCol}>
              <span className={s.colLabel}>{t.datasets.patch.compiledNow}</span>
              <OutputText trace={detail.trace} text={detail.compiled_text} />
            </div>
            <div className={s.patchCol}>
              <span className={s.colLabel}>{t.datasets.patch.text}</span>
              <pre className={s.outputText} data-patch-text="">
                {record.text === "" ? t.compile.emptyText : record.text}
              </pre>
            </div>
          </div>
          <div className={s.actions}>
            <Button
              size="sm"
              variant="primary"
              disabled={busy}
              onClick={() =>
                rebase.mutate(
                  { ...ctx, runId: run.run_id },
                  {
                    onSuccess: () =>
                      showToast({ kind: "success", title: t.datasets.patch.rebased }),
                    onError,
                  },
                )
              }
            >
              {t.datasets.patch.rebase}
            </Button>
            <Button size="sm" danger disabled={busy} onClick={() => setConfirmDiscard(true)}>
              {t.datasets.patch.discard}
            </Button>
          </div>
        </>
      ) : (
        <>
          <textarea
            className={cx(s.textarea, tooLong && s.invalid)}
            aria-label={t.datasets.patch.text}
            value={text}
            onChange={(e) => setText(e.target.value)}
          />
          <input
            className={cx(u.input)}
            aria-label={t.datasets.patch.note}
            placeholder={t.datasets.patch.note}
            value={note}
            maxLength={2000}
            onChange={(e) => setNote(e.target.value)}
          />
          {tooLong ? <span className={s.fieldError}>{t.datasets.patch.tooLong}</span> : null}
          <div className={s.actions}>
            <Button
              size="sm"
              variant="primary"
              disabled={!changed || tooLong || busy}
              onClick={() =>
                put.mutate(
                  { ...ctx, runId: run.run_id, text, note: note.trim() ? note : null },
                  {
                    onSuccess: () => showToast({ kind: "success", title: t.datasets.patch.saved }),
                    onError,
                  },
                )
              }
            >
              {t.datasets.patch.save}
            </Button>
            {record ? (
              <Button size="sm" danger disabled={busy} onClick={() => setConfirmDiscard(true)}>
                {t.datasets.patch.discard}
              </Button>
            ) : null}
          </div>
        </>
      )}
      <ConfirmDialog
        open={confirmDiscard}
        title={t.datasets.patch.discardTitle}
        message={detail.title || detail.asset_id.slice(0, 12)}
        confirmLabel={t.datasets.patch.discard}
        danger
        busy={discard.isPending}
        onClose={() => {
          if (!discard.isPending) setConfirmDiscard(false);
        }}
        onConfirm={() => {
          if (discard.isPending) return;
          discard.mutate(ctx, {
            onSuccess: () => showToast({ kind: "success", title: t.datasets.patch.discarded }),
            onError,
            onSettled: () => setConfirmDiscard(false),
          });
        }}
      />
    </section>
  );
}

export function OutputPanel({
  buildId,
  datasetId,
  run,
  assetId,
  onClose,
}: {
  buildId: string;
  datasetId: string;
  run: CompileRun;
  assetId: string;
  onClose: () => void;
}) {
  const out = useOutput(buildId, run.run_id, assetId);
  const version = useProfileVersion(run.profile_id, run.profile_version);
  const d = out.data;
  return (
    <aside className={s.detailPanel} aria-label={t.datasets.output.title}>
      <div className={s.detailHead}>
        {d && !d.purged ? (
          <img className={s.detailThumb} src={thumbUrl(d.asset_id)} alt="" />
        ) : (
          <span className={s.detailThumb} />
        )}
        <div className={s.stack} style={{ gap: 4, minWidth: 0, flex: 1 }}>
          <strong className={p.cell}>{d ? d.title || t.datasets.outputs.purged : ""}</strong>
          {d ? (
            <span className={s.meta}>
              <OutputStatusBadge status={d.status} patch={d.patch} skipReason={d.skip_reason} />
              <WarningBadges warnings={d.warnings} />
              <span className={s.badge}>
                {d.cache_hit ? t.datasets.output.cacheHit : t.datasets.output.cacheMiss}
              </span>
            </span>
          ) : null}
        </div>
        <IconButton label={t.datasets.output.close} onClick={onClose}>
          <X />
        </IconButton>
      </div>
      {out.isError ? <div className={p.empty}>{errorText(out.error)}</div> : null}
      {d ? (
        <>
          <section className={p.section} aria-label={t.compile.diffLabel}>
            <TraceDiff trace={d.trace} config={version.data?.config} showText={false} />
            {d.compiled_text !== null ? (
              <div className={s.patchCol}>
                <span className={s.colLabel}>{t.datasets.output.compiled}</span>
                <OutputText trace={d.trace} text={d.compiled_text} />
              </div>
            ) : null}
            {d.status === "patched" && d.text !== null ? (
              <div className={s.patchCol}>
                <span className={s.colLabel}>{t.datasets.output.text}</span>
                <pre className={s.outputText}>{d.text === "" ? t.compile.emptyText : d.text}</pre>
              </div>
            ) : null}
            <div className={s.patchCol}>
              <span className={s.colLabel}>{t.datasets.output.fingerprint}</span>
              <span className={s.fingerprint}>{d.input_fingerprint}</span>
            </div>
          </section>
          {d.status !== "skipped" ? (
            <PatchEditor
              key={`${run.run_id}:${d.asset_id}`}
              detail={d}
              run={run}
              ctx={{ targetId: run.target_id, assetId: d.asset_id, buildId, datasetId }}
            />
          ) : null}
        </>
      ) : null}
    </aside>
  );
}
