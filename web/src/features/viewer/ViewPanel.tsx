// 查看模式的右侧面板（M1 基础上增加基准摘要与修订历史，plan §4.3）。
// 修订历史：修订号、action、actor、状态、时间；可以预览某个修订的内容，「回退到此修订」需要确认。
import { History, RotateCcw, Trash2 } from "lucide-react";
import { type Ref, useImperativeHandle, useRef, useState } from "react";
import { useRevision, useRevisions } from "../../api/annotation";
import type { AssetDetail, Baseline, RevisionSummary } from "../../api/types";
import { BaselineSummary } from "../../components/BaselineSummary";
import { ConfirmDialog } from "../../components/Dialog";
import { Button, cx, StateDot } from "../../components/ui";
import { t } from "../../i18n/zh";
import {
  formatBytes,
  formatDateTime,
  formatDimensions,
  formatMime,
  shortHash,
} from "../../lib/format";
import { CollectionChips, SourceList } from "../library/Inspector";
import s from "./Viewer.module.css";

export interface ViewPanelHandle {
  /** 定位到修订历史（修订号按钮） */
  showHistory: () => void;
}

function RevisionRow({
  assetId,
  rev,
  current,
  open,
  busy,
  onToggle,
  onRevert,
}: {
  assetId: string;
  rev: RevisionSummary;
  current: number;
  open: boolean;
  busy: boolean;
  onToggle: () => void;
  onRevert: () => void;
}) {
  const detail = useRevision(assetId, open ? rev.revision : null);
  return (
    <li className={cx(s.revision, open && s.revisionOpen)}>
      <button
        type="button"
        className={s.revisionHead}
        aria-expanded={open}
        aria-label={`${t.viewer.revision(rev.revision)} ${t.revisionAction[rev.action]}`}
        onClick={onToggle}
      >
        <span className={s.revisionNo}>{t.viewer.revision(rev.revision)}</span>
        <span className={s.revisionAction}>{t.revisionAction[rev.action]}</span>
        <span className={s.revisionActor}>
          {rev.actor === "human" ? t.viewer.actorHuman : rev.actor}
        </span>
        <span className={s.revisionState}>
          <StateDot state={rev.review_state} small locked={rev.protected} />
          {t.library.reviewState[rev.review_state]}
        </span>
        <span className={s.revisionTime}>{formatDateTime(rev.created_at)}</span>
      </button>
      {open ? (
        <div className={s.revisionBody}>
          {/* 「回退」与计数同一行：修订内容读到后显示在下方，按钮不随之移动（展开后立即点击不会点空） */}
          <div className={s.revisionBar}>
            <span className={s.revisionMeta}>
              {t.viewer.revisionMeta(rev.tag_count, rev.item_count)}
            </span>
            {rev.revision < current ? (
              <Button size="sm" icon={<RotateCcw />} disabled={busy} onClick={onRevert}>
                {t.viewer.revertTo}
              </Button>
            ) : null}
          </div>
          {detail.data ? (
            <BaselineSummary content={detail.data.content} terms={detail.data.terms} small />
          ) : null}
        </div>
      ) : null}
    </li>
  );
}

export function ViewPanel({
  detail,
  baseline,
  busy,
  onRevert,
  onClear,
  onOpenCollection,
  handle,
}: {
  detail: AssetDetail | undefined;
  baseline: Baseline | undefined;
  busy: boolean;
  onRevert: (toRevision: number) => void;
  onClear: () => void;
  onOpenCollection: (id: string) => void;
  handle?: Ref<ViewPanelHandle>;
}) {
  const historyRef = useRef<HTMLElement>(null);
  const assetId = detail?.asset_id ?? baseline?.asset_id ?? "";
  const revisions = useRevisions(assetId, assetId !== "");
  const [openRev, setOpenRev] = useState<number | null>(null);
  const [confirm, setConfirm] = useState<{ kind: "revert"; to: number } | { kind: "clear" } | null>(
    null,
  );
  const current = baseline?.revision ?? 0;

  useImperativeHandle(handle, () => ({
    showHistory: () => {
      const el = historyRef.current;
      el?.scrollIntoView?.({ block: "start" });
      el?.focus({ preventScroll: true });
    },
  }));

  return (
    <>
      {detail ? (
        <section className={s.section}>
          <div className={s.panelTitle}>
            <span className={s.panelName}>{detail.title}</span>
            <span className={s.viewHash}>{shortHash(detail.asset_id)}</span>
          </div>
          <dl className={s.rows}>
            <dt>{t.viewer.fileSection}</dt>
            <dd>
              {formatDimensions(detail.width, detail.height)} · {formatMime(detail.mime)} ·{" "}
              {formatBytes(detail.byte_size)}
            </dd>
            <dt>{t.inspector.imported}</dt>
            <dd>{formatDateTime(detail.imported_at)}</dd>
            <dt>{t.inspector.origin}</dt>
            <dd>{t.library.origin[detail.origin]}</dd>
            <dt>{t.inspector.hash}</dt>
            <dd className={s.hash} title={detail.asset_id}>
              {detail.asset_id}
            </dd>
          </dl>
        </section>
      ) : null}
      {baseline ? (
        <section className={s.section} aria-labelledby="viewer-baseline-title">
          <h3 id="viewer-baseline-title" className={s.sectionTitle}>
            {t.viewer.baselineSection}{" "}
            <span className={s.sectionCount}>{t.viewer.revision(baseline.revision)}</span>
            {baseline.review_state !== "empty" && detail?.status !== "trashed" ? (
              <Button
                size="sm"
                variant="ghost"
                danger
                className={s.sectionAction}
                icon={<Trash2 />}
                disabled={busy}
                onClick={() => setConfirm({ kind: "clear" })}
              >
                {t.viewer.clearBaseline}
              </Button>
            ) : null}
          </h3>
          <BaselineSummary content={baseline.content} terms={baseline.terms} />
        </section>
      ) : null}
      <section
        ref={historyRef}
        className={s.section}
        tabIndex={-1}
        aria-labelledby="viewer-history-title"
      >
        <h3 id="viewer-history-title" className={s.sectionTitle}>
          <History className={s.sectionIcon} aria-hidden="true" />
          {t.viewer.historySection}{" "}
          <span className={s.sectionCount}>{current > 0 ? current : ""}</span>
        </h3>
        {revisions.items.length === 0 ? (
          <span className={s.muted}>{t.viewer.emptyValue}</span>
        ) : (
          <ul className={s.revisions}>
            {revisions.items.map((rev) => (
              <RevisionRow
                key={rev.revision}
                assetId={assetId}
                rev={rev}
                current={current}
                open={openRev === rev.revision}
                busy={busy || detail?.status === "trashed"}
                onToggle={() => setOpenRev((r) => (r === rev.revision ? null : rev.revision))}
                onRevert={() => setConfirm({ kind: "revert", to: rev.revision })}
              />
            ))}
          </ul>
        )}
        {revisions.hasNextPage ? (
          <Button size="sm" variant="ghost" onClick={() => void revisions.fetchNextPage()}>
            {t.viewer.loadMore}
          </Button>
        ) : null}
      </section>
      {detail ? (
        <>
          <section className={s.section}>
            <h3 className={s.sectionTitle}>
              {t.viewer.sourcesSection}{" "}
              <span className={s.sectionCount}>{detail.sources.length}</span>
            </h3>
            <SourceList sources={detail.sources} />
          </section>
          <section className={s.section}>
            <h3 className={s.sectionTitle}>{t.viewer.collectionsSection}</h3>
            <CollectionChips detail={detail} onOpenCollection={onOpenCollection} />
          </section>
        </>
      ) : null}
      <ConfirmDialog
        open={confirm !== null}
        title={confirm?.kind === "clear" ? t.viewer.clearTitle : t.viewer.revertTitle}
        message={
          confirm?.kind === "clear"
            ? t.viewer.clearConfirm(current)
            : confirm
              ? t.viewer.revertConfirm(confirm.to, current)
              : ""
        }
        confirmLabel={confirm?.kind === "clear" ? t.viewer.clearBaseline : t.viewer.revertTo}
        danger={confirm?.kind === "clear"}
        busy={busy}
        onClose={() => setConfirm(null)}
        onConfirm={() => {
          const c = confirm;
          setConfirm(null);
          if (c?.kind === "revert") onRevert(c.to);
          else if (c?.kind === "clear") onClear();
        }}
      />
    </>
  );
}
