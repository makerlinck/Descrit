// 区域条目提议：每个提议一张虚线卡片，逐条接受或拒绝；行为虚线（标签、查询文字、score、OCR 原文），
// 悬停或聚焦一行时画布上对应的虚线框加粗。卡片底部是信号：未定位的词条、丢弃的框、出错与未发送的查询。
import { Check, ScrollText, X } from "lucide-react";
import { useId } from "react";
import { useAnnotators } from "../../../api/annotation";
import type { ItemsProposal, TermBrief } from "../../../api/types";
import { cx, IconButton } from "../../../components/ui";
import { t } from "../../../i18n/zh";
import { annotatorLabel } from "../../../lib/annotators";
import { useDisplayName } from "../../../lib/displayName";
import type { DraftEntry } from "../../../lib/draft";
import { lookTerm } from "../../../lib/termCache";
import s from "./Annotate.module.css";

export type ItemEntry = DraftEntry & { kind: "items" };

export function ItemProposalCard({
  provider,
  proposal,
  entries,
  terms,
  highlightId,
  onAccept,
  onReject,
  onHighlight,
  onCalls,
}: {
  provider: string;
  proposal: ItemsProposal | null;
  /** 这个提议中显示的条目（未接受、未拒绝） */
  entries: readonly ItemEntry[];
  terms: ReadonlyMap<string, TermBrief>;
  highlightId: string | null;
  onAccept: (e: ItemEntry) => void;
  onReject: (e: ItemEntry) => void;
  onHighlight: (id: string | null) => void;
  /** 打开产生这条提议的调用记录 */
  onCalls?: () => void;
}) {
  const ids = useId();
  const annotators = useAnnotators();
  const display = useDisplayName();
  const a = annotators.data?.find((x) => x.provider === provider);
  const sig = proposal?.signals ?? null;
  const errored = sig?.queries.filter((q) => q.status === "error").length ?? 0;
  const notLocated = sig?.not_located ?? [];
  return (
    <section className={s.proposalCard} aria-labelledby={`${ids}-title`} data-proposal="items">
      <header className={s.proposalHead}>
        <h4 id={`${ids}-title`} className={s.proposalTitle}>
          {t.itemProposal.title}
        </h4>
        <span className={s.proposalProvider}>{annotatorLabel(a ?? { provider, model: null })}</span>
        {onCalls ? (
          <IconButton
            size="sm"
            label={t.itemProposal.calls}
            className={s.proposalCalls}
            onClick={onCalls}
          >
            <ScrollText />
          </IconButton>
        ) : null}
      </header>
      {entries.length > 0 ? (
        <ul className={s.itemList} aria-labelledby={`${ids}-title`}>
          {entries.map((e) => {
            const it = e.entry.item;
            const name = t.itemProposal.rowName(t.itemLabel[it.label], e.entry.query.text);
            const on = highlightId === it.id;
            return (
              <li
                key={e.entry.key}
                className={cx(s.itemRow, s.itemRowProposed, on && s.itemRowHighlighted)}
                data-label={it.label}
                data-proposed-item={it.id}
                onPointerEnter={() => onHighlight(it.id)}
                onPointerLeave={() => onHighlight(null)}
                onFocus={() => onHighlight(it.id)}
                onBlur={() => onHighlight(null)}
              >
                <span className={s.itemProposedLine}>
                  <span className={cx(s.itemSwatch, s.itemSwatchProposed)} aria-hidden="true" />
                  <span className={s.itemProposedLabel}>{t.itemLabel[it.label]}</span>
                  <span className={s.itemQuery} title={e.entry.query.text}>
                    {e.entry.query.text}
                  </span>
                  {e.entry.score !== null ? (
                    <span className={s.itemScore}>{t.itemProposal.score(e.entry.score)}</span>
                  ) : null}
                  <span className={s.spacer} />
                  <button
                    type="button"
                    className={s.itemProposalAction}
                    aria-label={t.itemProposal.accept(name)}
                    title={t.itemProposal.accept(name)}
                    onClick={() => onAccept(e)}
                  >
                    <Check aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className={cx(s.itemProposalAction, s.itemProposalReject)}
                    aria-label={t.itemProposal.reject(name)}
                    title={t.itemProposal.reject(name)}
                    onClick={() => onReject(e)}
                  >
                    <X aria-hidden="true" />
                  </button>
                </span>
                {it.content !== null ? (
                  <span className={s.itemContent}>
                    <span className="visually-hidden">{`${t.itemProposal.content}：`}</span>
                    {it.content}
                  </span>
                ) : null}
              </li>
            );
          })}
        </ul>
      ) : null}
      {sig &&
      (notLocated.length > 0 ||
        sig.dropped_boxes > 0 ||
        errored > 0 ||
        sig.truncated_queries > 0) ? (
        <div className={s.proposalStats}>
          {notLocated.length > 0 ? (
            <span data-signal="not-located">
              {t.itemProposal.notLocated(
                notLocated.map((n) => display(lookTerm(n, terms))).join("、"),
              )}
            </span>
          ) : null}
          {sig.dropped_boxes > 0 ? (
            <span data-signal="dropped-boxes">
              {t.itemProposal.droppedBoxes(sig.dropped_boxes)}
            </span>
          ) : null}
          {errored > 0 ? <span>{t.itemProposal.erroredQueries(errored)}</span> : null}
          {sig.truncated_queries > 0 ? (
            <span>{t.itemProposal.truncatedQueries(sig.truncated_queries)}</span>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}
