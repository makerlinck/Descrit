// 区域条目提议：每个提议一张虚线卡片，逐条接受或拒绝；行为虚线（标签、查询文字、score、OCR 原文），
// 悬停或聚焦一行时画布上对应的虚线框加粗。并入这个条目的其它查询（也匹配）与没有合并的重叠查询（警示标记）
// 显示在原文之前。卡片底部是信号：未定位的词条、合并的框、丢弃的框、出错与未发送的查询，以及评估用的
// 跨查询重叠对（可折叠的表，默认收起）。
import { Check, ChevronDown, ChevronRight, ScrollText, TriangleAlert, X } from "lucide-react";
import { Fragment, useId, useState } from "react";
import { useAnnotators } from "../../../api/annotation";
import type {
  ItemProposalEntry,
  ItemsProposal,
  RegionOverlapPair,
  TermBrief,
} from "../../../api/types";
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
  const merged = sig?.merged_boxes ?? 0;
  const pairs = sig?.overlap_pairs ?? [];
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
            // 读屏到接受与拒绝时也听到重叠的警示
            const overlapId =
              overlapsOf(e.entry).length > 0 ? `${ids}-overlap-${it.id}` : undefined;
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
                    aria-describedby={overlapId}
                    title={t.itemProposal.accept(name)}
                    onClick={() => onAccept(e)}
                  >
                    <Check aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className={cx(s.itemProposalAction, s.itemProposalReject)}
                    aria-label={t.itemProposal.reject(name)}
                    aria-describedby={overlapId}
                    title={t.itemProposal.reject(name)}
                    onClick={() => onReject(e)}
                  >
                    <X aria-hidden="true" />
                  </button>
                </span>
                <EntryMeta entry={e.entry} overlapId={overlapId} />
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
        merged > 0 ||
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
          {merged > 0 ? (
            <span data-signal="merged-boxes">{t.itemProposal.mergedBoxes(merged)}</span>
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
      {pairs.length > 0 ? <OverlapPairs pairs={pairs} /> : null}
    </section>
  );
}

// 较早的服务端给出的条目没有这两个字段：按空读取，不让界面出错
const alsoMatchedOf = (e: ItemProposalEntry) => e.also_matched ?? [];
const overlapsOf = (e: ItemProposalEntry) => e.overlaps ?? [];

/** 一行的第二行：也匹配的查询（有分数时带分数）与没有合并的重叠（警示标记，说明也给读屏） */
function EntryMeta({ entry, overlapId }: { entry: ItemProposalEntry; overlapId?: string }) {
  const also = alsoMatchedOf(entry);
  const overlaps = overlapsOf(entry);
  if (also.length === 0 && overlaps.length === 0) return null;
  return (
    <span className={s.itemProposedMeta}>
      {also.length > 0 ? (
        <span className={s.itemAlso} data-also-matched>
          {t.itemProposal.alsoMatched}{" "}
          {also.map((h, i) => (
            <Fragment key={h.text}>
              {i > 0 ? " · " : null}
              <span className={s.itemAlsoQuery}>{h.text}</span>
              {h.score !== null ? (
                <span className={s.itemScore}>{` ${t.itemProposal.score(h.score)}`}</span>
              ) : null}
            </Fragment>
          ))}
        </span>
      ) : null}
      {overlaps.length > 0 ? (
        <span
          id={overlapId}
          className={s.itemOverlap}
          title={t.itemProposal.overlapHint}
          data-overlaps
        >
          <TriangleAlert aria-hidden="true" />
          <span>{t.itemProposal.overlapWith(overlaps.join("、"))}</span>
          <span className="visually-hidden">{`。${t.itemProposal.overlapHint}`}</span>
        </span>
      ) : null}
    </span>
  );
}

function relationText(p: RegionOverlapPair): string {
  const r = t.itemProposal.relation[p.relation];
  return p.relation === "generic" && p.via ? `${r} · ${t.itemProposal.via[p.via]}` : r;
}

const scoreText = (v: number | null) => (v === null ? t.common.none : t.itemProposal.score(v));

/** 评估用：合并之前的跨查询重叠对（IoU 降序），默认收起 */
function OverlapPairs({ pairs }: { pairs: readonly RegionOverlapPair[] }) {
  const [open, setOpen] = useState(false);
  const col = t.itemProposal.overlapColumns;
  return (
    <div className={s.overlapPairs} data-signal="overlap-pairs">
      <button
        type="button"
        className={s.overlapToggle}
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        {open ? <ChevronDown aria-hidden="true" /> : <ChevronRight aria-hidden="true" />}
        {t.itemProposal.overlapPairs(pairs.length)}
      </button>
      {open ? (
        <div className={s.overlapTableWrap}>
          <table className={s.overlapTable}>
            <caption className="visually-hidden">{t.itemProposal.overlapTable}</caption>
            <thead>
              <tr>
                <th scope="col">{col.a}</th>
                <th scope="col">{col.b}</th>
                <th scope="col">{col.relation}</th>
                <th scope="col" className={s.overlapNum}>
                  {col.iou}
                </th>
                <th scope="col" className={s.overlapNum}>
                  {col.ios}
                </th>
                <th scope="col" className={s.overlapNum}>
                  {col.score}
                </th>
                <th scope="col">{col.outcome}</th>
              </tr>
            </thead>
            <tbody>
              {pairs.map((p, i) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: 重叠对按 IoU 排好，同一对查询可能出现多次
                <tr key={i} data-outcome={p.outcome}>
                  <td className={s.overlapQuery}>{p.a.text}</td>
                  <td className={s.overlapQuery}>{p.b.text}</td>
                  <td>{relationText(p)}</td>
                  <td className={s.overlapNum}>{p.iou.toFixed(3)}</td>
                  <td className={s.overlapNum}>{p.ios.toFixed(3)}</td>
                  <td className={s.overlapNum}>
                    {`${scoreText(p.a.score)} / ${scoreText(p.b.score)}`}
                  </td>
                  <td
                    className={cx(
                      p.outcome === "flagged" && s.overlapFlagged,
                      p.outcome === "none" && s.overlapNone,
                    )}
                  >
                    {t.itemProposal.outcome[p.outcome]}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : null}
    </div>
  );
}
