// 标注模式的右侧面板（审核工作台）：顶部待审条目数与「存草稿 ⇧↵」「确认 ↵」，
// 冲突横幅，词条区、NL 区、区域条目列表、分级。
import { CircleAlert } from "lucide-react";
import { type Ref, useMemo, useState } from "react";
import type {
  Baseline,
  BaselineItem,
  ItemsProposal,
  NlProposal,
  Proposal,
  TermBrief,
} from "../../../api/types";
import { Button, cx } from "../../../components/ui";
import { t } from "../../../i18n/zh";
import type { Size } from "../../../lib/bbox";
import { type ConflictDiff, conflictDiff } from "../../../lib/conflictDiff";
import { useDisplayName } from "../../../lib/displayName";
import {
  acceptEntry,
  type Draft,
  type DraftEntry,
  edit,
  editFrom,
  editQuiet,
  rejectEntry,
  undo,
  visibleEntries,
} from "../../../lib/draft";
import { modLabel } from "../../../lib/keys";
import { lookTerm } from "../../../lib/termCache";
import { ui } from "../../../shell/uiStore";
import s from "./Annotate.module.css";
import { ItemList, RatingControl } from "./AnnotateSections";
import { type ItemEntry, ItemProposalCard } from "./ItemProposals";
import { NlEditor, NlProposalCard } from "./NlSection";
import { TagEditor } from "./TagEditor";
import type { TermInputHandle } from "./TermInput";

const EMPTY_TERMS: ReadonlyMap<string, TermBrief> = new Map();

export function ConflictBanner({
  revision,
  canResubmit,
  busy,
  diff,
  terms = EMPTY_TERMS,
  onReload,
  onResubmit,
}: {
  revision: number;
  canResubmit: boolean;
  busy: boolean;
  /** 服务端最新基准与本地草稿的差异（M2a 遗留：帮助在「载入最新」与「基于最新提交」之间选择） */
  diff?: ConflictDiff | null;
  /** 基准中的词条（名称的显示要带特征：verbatim 的不把下划线显示为空格） */
  terms?: ReadonlyMap<string, TermBrief>;
  onReload: () => void;
  onResubmit: () => void;
}) {
  const [nlOpen, setNlOpen] = useState(false);
  const display = useDisplayName();
  const itemParts = diff
    ? [
        diff.items.serverOnly > 0 ? t.review.diffItemsServer(diff.items.serverOnly) : null,
        diff.items.localOnly > 0 ? t.review.diffItemsLocal(diff.items.localOnly) : null,
        diff.items.changed > 0 ? t.review.diffItemsChanged(diff.items.changed) : null,
      ].filter((x): x is string => x !== null)
    : [];
  return (
    <div className={s.conflictWrap} role="alert">
      <div className={s.conflict}>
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
      {diff && !diff.same ? (
        <div className={s.conflictDiff} data-conflict-diff="">
          {diff.serverOnly.length > 0 || diff.localOnly.length > 0 ? (
            <div className={s.conflictRow}>
              <span className={s.conflictLabel}>{t.review.diffServer}</span>
              {diff.serverOnly.map((n) => (
                <span key={`s${n}`} className={s.conflictAdd}>
                  + {display(lookTerm(n, terms))}
                </span>
              ))}
              {diff.localOnly.map((n) => (
                <span key={`l${n}`} className={s.conflictRemove}>
                  − {display(lookTerm(n, terms))}
                </span>
              ))}
            </div>
          ) : null}
          {diff.rating ? (
            <div className={s.conflictRow}>
              <span className={s.conflictLabel}>{t.review.rating}</span>
              <span>
                {t.review.diffRating(
                  diff.rating.local ? t.rating[diff.rating.local] : t.common.none,
                  diff.rating.server ? t.rating[diff.rating.server] : t.common.none,
                )}
              </span>
            </div>
          ) : null}
          {diff.nl ? (
            <div className={s.conflictRow}>
              <span className={s.conflictLabel}>{t.review.nl}</span>
              <button
                type="button"
                className={s.conflictToggle}
                aria-expanded={nlOpen}
                onClick={() => setNlOpen((v) => !v)}
              >
                {t.review.diffNl}
              </button>
              {nlOpen ? (
                <span className={s.conflictNl}>
                  <span className={s.conflictRemove}>{diff.nl.local ?? t.common.none}</span>
                  <span className={s.conflictAdd}>{diff.nl.server ?? t.common.none}</span>
                </span>
              ) : null}
            </div>
          ) : null}
          {itemParts.length > 0 ? (
            <div className={s.conflictRow}>
              <span className={s.conflictLabel}>{t.review.diffItems}</span>
              <span>{itemParts.join(" · ")}</span>
            </div>
          ) : null}
        </div>
      ) : null}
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
  verifyLabel,
  onSelect,
  onDraft,
  onCommit,
  onDraw,
  onConflictReload,
  onConflictResubmit,
  onEscape,
  onHighlightItem,
  highlightId,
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
  /** 抽检上下文中确认按钮的标签（「通过」/「修正后通过」）；普通情况为「确认」 */
  verifyLabel?: string;
  onSelect: (id: string | null) => void;
  onDraft: (fn: (d: Draft) => Draft) => void;
  onCommit: (action: "verify" | "save_draft") => void;
  onDraw: () => void;
  onConflictReload: () => void;
  onConflictResubmit: () => void;
  onEscape: () => void;
  /** 片段链接指向的条目（悬停或聚焦链接时在画布上高亮） */
  onHighlightItem: (id: string | null) => void;
  highlightId: string | null;
  inputHandle: Ref<TermInputHandle>;
}) {
  const visible = useMemo(() => visibleEntries(draft, proposals), [draft, proposals]);
  const ratingEntry =
    (visible.find((e) => e.kind === "rating") as (DraftEntry & { kind: "rating" }) | undefined) ??
    null;
  const nlEntries = visible.filter((e): e is DraftEntry & { kind: "nl" } => e.kind === "nl");
  // 区域条目提议按提议分组（每个提议一张卡片）
  const itemGroups = new Map<string, ItemEntry[]>();
  for (const e of visible) {
    if (e.kind !== "items") continue;
    const list = itemGroups.get(e.proposalId);
    if (list) list.push(e);
    else itemGroups.set(e.proposalId, [e]);
  }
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
          {verifyLabel ?? t.review.verify}
        </Button>
      </div>
      {proposalsError ? <ProposalsErrorBanner {...proposalsError} /> : null}
      {draft.conflict ? (
        <ConflictBanner
          revision={draft.conflict.serverRevision}
          terms={terms}
          diff={
            baseline.revision >= draft.conflict.serverRevision
              ? conflictDiff(baseline.content, draft.content)
              : null
          }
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
        {nlEntries.map((e) => (
          <NlProposalCard
            key={`${e.proposalId}:${e.entry.key}`}
            entry={e}
            proposal={
              (proposals.find((p) => p.proposal_id === e.proposalId && p.kind === "nl") as
                | NlProposal
                | undefined) ?? null
            }
            current={draft.content.nl}
            terms={terms}
            onAccept={() => onDraft((d) => acceptEntry(d, e))}
            onReject={() => onDraft((d) => rejectEntry(d, e))}
            onCalls={
              e.provider.startsWith("llm:")
                ? () =>
                    ui.openCalls({
                      kind: "proposal",
                      assetId: baseline.asset_id,
                      proposalId: e.proposalId,
                      step: "description",
                    })
                : undefined
            }
          />
        ))}
        <NlEditor
          value={draft.content.nl ?? ""}
          links={draft.content.nl_links}
          tags={draft.content.tags}
          items={items}
          terms={terms}
          onText={(v, links) =>
            onDraft((d) => editQuiet(d, { ...d.content, nl: v === "" ? null : v, nl_links: links }))
          }
          onEdit={(v, links, dropped, before) =>
            onDraft((d) =>
              editFrom(
                d,
                {
                  ...d.content,
                  nl: before.text === "" ? null : before.text,
                  nl_links: [...before.links],
                },
                { ...d.content, nl: v === "" ? null : v, nl_links: links },
                // 有链接失效的一步单独撤销
                dropped > 0 ? undefined : "nl",
              ),
            )
          }
          onLinks={(links) =>
            onDraft((d) => edit(d, { content: { ...d.content, nl_links: links } }))
          }
          onUndo={() => onDraft(undo)}
          onHighlightItem={onHighlightItem}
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
        >
          {[...itemGroups].map(([proposalId, entries]) => (
            <ItemProposalCard
              key={proposalId}
              provider={entries[0]?.provider ?? ""}
              proposal={
                (proposals.find((p) => p.proposal_id === proposalId && p.kind === "items") as
                  | ItemsProposal
                  | undefined) ?? null
              }
              entries={entries}
              terms={terms}
              highlightId={highlightId}
              onCalls={
                entries[0]?.provider.startsWith("region:")
                  ? () =>
                      ui.openCalls({
                        kind: "proposal",
                        assetId: baseline.asset_id,
                        proposalId,
                        step: "region",
                      })
                  : undefined
              }
              onAccept={(e) => {
                onHighlightItem(null);
                onDraft((d) => acceptEntry(d, e));
              }}
              onReject={(e) => {
                onHighlightItem(null);
                onDraft((d) => rejectEntry(d, e));
              }}
              onHighlight={onHighlightItem}
            />
          ))}
        </ItemList>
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
