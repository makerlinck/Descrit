// 标注模式的右侧面板（审核工作台，plan §4.3）：顶部待审条目数与「存草稿 ⇧↵」「确认 ↵」，
// 冲突横幅，词条区、NL 区、区域条目列表、分级。
import { CircleAlert } from "lucide-react";
import { type Ref, useMemo } from "react";
import type { Baseline, BaselineItem, Proposal } from "../../../api/types";
import { Button, cx } from "../../../components/ui";
import { t } from "../../../i18n/zh";
import type { Size } from "../../../lib/bbox";
import {
  acceptEntry,
  type Draft,
  type DraftEntry,
  edit,
  rejectEntry,
  visibleEntries,
} from "../../../lib/draft";
import { modLabel } from "../../../lib/keys";
import s from "./Annotate.module.css";
import { ItemList, NlEditor, RatingControl } from "./AnnotateSections";
import { TagEditor } from "./TagEditor";
import type { TermInputHandle } from "./TermInput";

export function ConflictBanner({
  revision,
  canResubmit,
  busy,
  onReload,
  onResubmit,
}: {
  revision: number;
  canResubmit: boolean;
  busy: boolean;
  onReload: () => void;
  onResubmit: () => void;
}) {
  return (
    <div className={s.conflict} role="alert">
      <CircleAlert className={s.conflictIcon} aria-hidden="true" />
      <span className={s.conflictText}>{t.review.conflict(revision)}</span>
      <span className={s.spacer} />
      <Button size="sm" onClick={onReload} disabled={busy}>
        {t.review.reloadLatest}
      </Button>
      <Button size="sm" variant="primary" onClick={onResubmit} disabled={busy}>
        {canResubmit ? t.review.resubmit : t.review.rebase}
      </Button>
    </div>
  );
}

/** 提议读取失败：显示原因与重试。失败期间仍可提交（不带拒绝），见 Viewer */
function ProposalsErrorBanner({
  reason,
  retrying,
  onRetry,
}: {
  reason: string;
  retrying: boolean;
  onRetry: () => void;
}) {
  return (
    <div className={s.conflict} role="alert">
      <CircleAlert className={s.conflictIcon} aria-hidden="true" />
      <span>{t.review.proposalsFailed(reason)}</span>
      <span className={s.spacer} />
      <Button size="sm" onClick={onRetry} disabled={retrying}>
        {t.review.retry}
      </Button>
    </div>
  );
}

export function AnnotatePanel({
  baseline,
  draft,
  proposals,
  proposalsError,
  selectedId,
  drawing,
  committing,
  onSelect,
  onDraft,
  onCommit,
  onDraw,
  onConflictReload,
  onConflictResubmit,
  onEscape,
  inputHandle,
}: {
  baseline: Baseline;
  draft: Draft;
  proposals: readonly Proposal[];
  /** 提议读取失败（没有可用的数据）时的原因与重试 */
  proposalsError: { reason: string; retrying: boolean; onRetry: () => void } | null;
  selectedId: string | null;
  drawing: boolean;
  committing: boolean;
  onSelect: (id: string | null) => void;
  onDraft: (fn: (d: Draft) => Draft) => void;
  onCommit: (action: "verify" | "save_draft") => void;
  onDraw: () => void;
  onConflictReload: () => void;
  onConflictResubmit: () => void;
  onEscape: () => void;
  inputHandle: Ref<TermInputHandle>;
}) {
  const visible = useMemo(() => visibleEntries(draft, proposals), [draft, proposals]);
  const ratingEntry =
    (visible.find((e) => e.kind === "rating") as (DraftEntry & { kind: "rating" }) | undefined) ??
    null;
  const terms = useMemo(
    () => new Map(baseline.terms.map((x) => [x.name, x] as const)),
    [baseline.terms],
  );
  const items = draft.content.items;
  const selectedItem: BaselineItem | null = items.find((it) => it.id === selectedId) ?? null;
  const size: Size = baseline.reference_size;
  const enter = "↵";

  return (
    <div className={s.panel} data-annotate-asset={baseline.asset_id}>
      <div className={s.top}>
        <span className={s.pending}>{t.review.pendingCount(visible.length)}</span>
        <span className={s.spacer} />
        <Button
          size="sm"
          kbd={`⇧${enter}`}
          title={`${modLabel} ⇧ ${enter}`}
          disabled={committing}
          onClick={() => onCommit("save_draft")}
        >
          {t.review.saveDraft}
        </Button>
        <Button
          size="sm"
          variant="primary"
          kbd={enter}
          title={`${modLabel} ${enter}`}
          disabled={committing}
          onClick={() => onCommit("verify")}
        >
          {t.review.verify}
        </Button>
      </div>
      {proposalsError ? <ProposalsErrorBanner {...proposalsError} /> : null}
      {draft.conflict ? (
        <ConflictBanner
          revision={draft.conflict.serverRevision}
          canResubmit={draft.conflict.action !== null}
          busy={committing}
          onReload={onConflictReload}
          onResubmit={onConflictResubmit}
        />
      ) : null}
      <div className={cx(s.scroll)}>
        <TagEditor
          draft={draft}
          proposals={proposals}
          baselineTerms={terms}
          selectedItem={selectedItem}
          onDraft={onDraft}
          onDeselect={() => onSelect(null)}
          onEscape={onEscape}
          inputHandle={inputHandle}
        />
        <NlEditor
          value={draft.content.nl ?? ""}
          onChange={(v) =>
            onDraft((d) => edit(d, { content: { ...d.content, nl: v === "" ? null : v } }, "nl"))
          }
          onEscape={onEscape}
        />
        <ItemList
          items={items}
          selectedId={selectedId}
          size={size}
          drawing={drawing}
          onSelect={onSelect}
          onDraw={onDraw}
          onEscape={onEscape}
          onChange={(id, patch, coalesce) =>
            onDraft((d) =>
              edit(
                d,
                {
                  content: {
                    ...d.content,
                    items: d.content.items.map((it) => (it.id === id ? { ...it, ...patch } : it)),
                  },
                },
                coalesce,
              ),
            )
          }
          onDelete={(id) => {
            if (selectedId === id) onSelect(null);
            onDraft((d) =>
              edit(d, {
                content: { ...d.content, items: d.content.items.filter((it) => it.id !== id) },
              }),
            );
          }}
        />
      </div>
      <RatingControl
        value={draft.content.rating}
        proposal={ratingEntry}
        onChange={(r) => onDraft((d) => edit(d, { content: { ...d.content, rating: r } }))}
        onAccept={() => {
          if (ratingEntry) onDraft((d) => acceptEntry(d, ratingEntry));
        }}
        onReject={() => {
          if (ratingEntry) onDraft((d) => rejectEntry(d, ratingEntry));
        }}
      />
    </div>
  );
}
