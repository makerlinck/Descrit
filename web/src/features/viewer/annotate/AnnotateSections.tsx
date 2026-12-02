// 标注模式面板的其余各区：NL（EN 标记，400ms 去抖检测）、区域条目列表、分级（含 rating 提议）。
import { Check, SquareDashed, Trash2, X } from "lucide-react";
import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import { useNlVerdict } from "../../../api/annotation";
import {
  type BaselineItem,
  ITEM_LABELS,
  type ItemLabel,
  RATINGS,
  type Rating,
} from "../../../api/types";
import { chipStyles } from "../../../components/TermChip";
import { Button, cx, Kbd, uiStyles as u } from "../../../components/ui";
import { t } from "../../../i18n/zh";
import { fullBox, isFixedLabel, type Size } from "../../../lib/bbox";
import type { DraftEntry } from "../../../lib/draft";
import { formatCount } from "../../../lib/format";
import s from "./Annotate.module.css";

export const NL_DEBOUNCE_MS = 400;

export function NlEditor({
  value,
  onChange,
  onEscape,
}: {
  value: string;
  onChange: (v: string) => void;
  onEscape: () => void;
}) {
  const [debounced, setDebounced] = useState(value);
  useEffect(() => {
    const id = setTimeout(() => setDebounced(value), NL_DEBOUNCE_MS);
    return () => clearTimeout(id);
  }, [value]);
  const verdict = useNlVerdict(debounced.trim());
  const v = debounced.trim() ? verdict.data : undefined;
  return (
    <section className={s.section} aria-labelledby="annotate-nl-title">
      <header className={s.sectionHeader}>
        <h3 id="annotate-nl-title" className={s.sectionTitle}>
          {t.review.nl}
        </h3>
        <span
          className={cx(s.enBadge, v === "not_english" && s.enBadgeWarn)}
          role="img"
          aria-label={`${t.review.en} · ${v ? t.nlVerdict[v] : t.nlVerdict.undetermined}`}
          title={v ? t.nlVerdict[v] : undefined}
          data-verdict={v ?? "none"}
        >
          {t.review.en}
          {v === "english" ? <Check /> : v === "not_english" ? <X /> : null}
        </span>
      </header>
      <textarea
        className={cx(u.input, s.nl)}
        aria-label={t.review.nlInput}
        value={value}
        rows={4}
        maxLength={10000}
        spellCheck={false}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            onEscape();
          }
        }}
      />
    </section>
  );
}

function ItemRow({
  item,
  selected,
  onSelect,
  onLabel,
  onText,
  onDelete,
  onEscape,
}: {
  item: BaselineItem;
  selected: boolean;
  onSelect: () => void;
  onLabel: (l: ItemLabel) => void;
  onText: (text: string) => void;
  onDelete: () => void;
  onEscape: () => void;
}) {
  // 描述直接写入草稿（连续输入合并为一步撤销，同 NL）：提交（含输入框中的 Ctrl+Enter）
  // 总是带上已输入的内容，也不会留在组件状态里带到下一张图
  return (
    <li
      className={cx(s.itemRow, selected && s.itemRowSelected)}
      data-item={item.id}
      data-label={item.label}
      onPointerDown={onSelect}
      onFocusCapture={onSelect}
    >
      <span className={s.itemSwatch} aria-hidden="true" />
      <span className={s.itemId}>{item.id}</span>
      <select
        className={s.itemLabelSelect}
        aria-label={`${item.id} ${t.review.itemLabel}`}
        value={item.label}
        onChange={(e) => onLabel(e.target.value as ItemLabel)}
      >
        {ITEM_LABELS.map((l) => (
          <option key={l} value={l}>
            {t.itemLabel[l]}
          </option>
        ))}
      </select>
      <input
        className={s.itemText}
        aria-label={`${item.id} ${t.review.itemText}`}
        value={item.text}
        maxLength={2000}
        spellCheck={false}
        onChange={(e) => onText(e.target.value)}
        onKeyDown={(e: KeyboardEvent<HTMLInputElement>) => {
          if (e.key === "Enter" && !(e.ctrlKey || e.metaKey)) {
            // 单行输入：Enter 结束编辑，焦点回到单图视图
            e.preventDefault();
            e.stopPropagation();
            onEscape();
          } else if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            onEscape();
          }
        }}
      />
      <span className={s.itemTerms}>
        {item.terms.length > 0 ? t.review.linkedCount(item.terms.length) : t.review.unlinked}
      </span>
      <button
        type="button"
        className={s.itemDelete}
        aria-label={`${t.review.deleteItem} ${item.id}`}
        onClick={onDelete}
      >
        {selected ? <Kbd>Del</Kbd> : <Trash2 />}
      </button>
    </li>
  );
}

export function ItemList({
  items,
  selectedId,
  size,
  onSelect,
  onChange,
  onDelete,
  onDraw,
  drawing,
  onEscape,
}: {
  items: readonly BaselineItem[];
  selectedId: string | null;
  size: Size;
  onSelect: (id: string) => void;
  onChange: (id: string, patch: Partial<BaselineItem>, coalesce?: string) => void;
  onDelete: (id: string) => void;
  onDraw: () => void;
  drawing: boolean;
  onEscape: () => void;
}) {
  const list = useRef<HTMLUListElement>(null);
  useEffect(() => {
    if (!selectedId) return;
    list.current
      ?.querySelector(`[data-item="${selectedId}"]`)
      ?.scrollIntoView?.({ block: "nearest" });
  }, [selectedId]);
  return (
    <section className={s.section} aria-labelledby="annotate-items-title">
      <header className={s.sectionHeader}>
        <h3 id="annotate-items-title" className={s.sectionTitle}>
          {t.review.items}
        </h3>
        <span className={s.count}>{formatCount(items.length)}</span>
        <span className={s.spacer} />
        <Button
          size="sm"
          variant="ghost"
          icon={<SquareDashed />}
          kbd="B"
          aria-pressed={drawing}
          onClick={onDraw}
        >
          {t.review.drawBox}
        </Button>
      </header>
      <ul ref={list} className={s.itemList} aria-label={t.review.itemList}>
        {items.map((it) => (
          <ItemRow
            key={it.id}
            item={it}
            selected={it.id === selectedId}
            onSelect={() => {
              if (it.id !== selectedId) onSelect(it.id);
            }}
            onLabel={(label) => {
              // 原文只用于 watermark 与 text 条目
              const content = label === "watermark" || label === "text" ? it.content : null;
              onChange(
                it.id,
                isFixedLabel(label) ? { label, content, bbox: fullBox(size) } : { label, content },
              );
            }}
            onText={(text) => onChange(it.id, { text }, `text:${it.id}`)}
            onDelete={() => onDelete(it.id)}
            onEscape={onEscape}
          />
        ))}
      </ul>
    </section>
  );
}

export function RatingControl({
  value,
  proposal,
  onChange,
  onAccept,
  onReject,
}: {
  value: Rating | null;
  proposal: (DraftEntry & { kind: "rating" }) | null;
  onChange: (r: Rating | null) => void;
  onAccept: () => void;
  onReject: () => void;
}) {
  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  const current = value ? RATINGS.indexOf(value) : 0;
  const onKey = (e: KeyboardEvent<HTMLButtonElement>, i: number) => {
    // 建议的分级上：Delete / Backspace 拒绝（同词条 chip），Enter / 空格选中即接受
    if ((e.key === "Delete" || e.key === "Backspace") && proposal?.entry.rating === RATINGS[i]) {
      e.preventDefault();
      e.stopPropagation();
      onReject();
      return;
    }
    const delta =
      e.key === "ArrowRight" || e.key === "ArrowDown"
        ? 1
        : e.key === "ArrowLeft" || e.key === "ArrowUp"
          ? -1
          : 0;
    if (delta === 0) return;
    e.preventDefault();
    e.stopPropagation();
    const next = (i + delta + RATINGS.length) % RATINGS.length;
    const r = RATINGS[next];
    if (r) onChange(r);
    refs.current[next]?.focus();
  };
  const suggestedRating = proposal?.entry.rating ?? null;
  return (
    <section className={cx(s.section, s.ratingSection)} aria-labelledby="annotate-rating-title">
      <h3 id="annotate-rating-title" className={s.ratingTitle}>
        {t.review.rating}
      </h3>
      <fieldset className={s.rating} aria-labelledby="annotate-rating-title">
        {RATINGS.map((r, i) => {
          const suggested = suggestedRating === r;
          return (
            <button
              key={r}
              ref={(el) => {
                refs.current[i] = el;
              }}
              type="button"
              aria-pressed={value === r}
              aria-describedby={suggested ? "annotate-rating-proposal" : undefined}
              tabIndex={i === current ? 0 : -1}
              className={cx(
                s.ratingButton,
                suggested && s.ratingSuggested,
                value === r && s.ratingActive,
              )}
              onClick={() => onChange(value === r ? null : r)}
              onKeyDown={(e) => onKey(e, i)}
            >
              {t.rating[r]}
            </button>
          );
        })}
      </fieldset>
      {/* 分级提议单独一行（与词条提议的 chip 同样的样式）：分段控件保持原宽度，窄面板中不溢出。
          键盘仍在分段控件上操作：建议的分级上 Enter / 空格接受，Delete / Backspace 拒绝 */}
      {proposal && suggestedRating ? (
        <div className={s.ratingProposalRow}>
          <span className={cx(chipStyles.chip, chipStyles.small, chipStyles.add)}>
            <span id="annotate-rating-proposal">
              + {t.rating[suggestedRating]}{" "}
              <span className={s.ratingConfidence}>
                {t.review.confidence(proposal.entry.confidence)}
              </span>
            </span>
            <button
              type="button"
              tabIndex={-1}
              className={chipStyles.action}
              aria-label={`${t.review.accept} ${t.rating[suggestedRating]}`}
              onClick={onAccept}
            >
              <Check />
            </button>
            <button
              type="button"
              tabIndex={-1}
              className={cx(chipStyles.action, chipStyles.reject)}
              aria-label={`${t.review.reject} ${t.rating[suggestedRating]}`}
              onClick={onReject}
            >
              <X />
            </button>
          </span>
        </div>
      ) : null}
    </section>
  );
}
