// 词条选择器（词表页的等价、替代、蕴含、镜像、实体）：搜索资源库词条（含使用次数为 0 的），
// 需要时同时搜索参考词条（全部参考词库，资源库词条在前）。名称原样显示（词表页不受下划线显示影响）。
import { useEffect, useId, useMemo, useState } from "react";
import type { ReferenceTermMatch, TermBrief, TermCategory, TermMatch } from "../../api/types";
import { useReferenceSuggestions, useReferenceVocabularies, useTermPicker } from "../../api/vocab";
import { TermChip } from "../../components/TermChip";
import { cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import s from "./Vocab.module.css";

export type Picked =
  | { kind: "library"; term: TermBrief }
  | { kind: "reference"; ref: ReferenceTermMatch };

const DEBOUNCE_MS = 120;

export function TermPicker({
  label,
  onPick,
  categories,
  references = false,
  includeDeprecated = false,
  excludeIds,
  disabled = false,
}: {
  label: string;
  onPick: (p: Picked) => void;
  categories?: readonly TermCategory[] | null;
  /** 同时搜索参考词条（全部参考词库） */
  references?: boolean;
  includeDeprecated?: boolean;
  excludeIds?: ReadonlySet<number>;
  disabled?: boolean;
}) {
  const id = useId();
  const [text, setText] = useState("");
  const [q, setQ] = useState("");
  const [active, setActive] = useState(0);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const h = setTimeout(() => setQ(text.trim()), DEBOUNCE_MS);
    return () => clearTimeout(h);
  }, [text]);
  const lib = useTermPicker(q, { categories: categories ?? null, includeDeprecated });
  const vocabs = useReferenceVocabularies();
  const refs = useReferenceSuggestions(q, {
    enabled: references,
    categories: categories ?? null,
    vocabularyIds: references ? (vocabs.data ?? []).map((v) => v.vocabulary_id) : undefined,
  });
  const options = useMemo<Picked[]>(() => {
    const out: Picked[] = (lib.data ?? [])
      .filter((m: TermMatch) => !excludeIds?.has(m.term_id))
      .map((m) => ({ kind: "library", term: m }));
    if (references) for (const r of refs.data ?? []) out.push({ kind: "reference", ref: r });
    return out;
  }, [lib.data, refs.data, references, excludeIds]);
  // 只显示与当前输入对应的结果：去抖进行中、或结果还是上一次查询的（placeholderData）时不显示列表，
  // Enter 也不选择（否则会把旧结果提交为等价、替代等）
  const settled =
    q.length > 0 &&
    q === text.trim() &&
    lib.isSuccess &&
    !lib.isPlaceholderData &&
    (!references || (refs.isSuccess && !refs.isPlaceholderData));
  const show = open && settled && !disabled && options.length > 0;
  const pick = (p: Picked | undefined) => {
    if (!p) return;
    onPick(p);
    setText("");
    setQ("");
    setOpen(false);
  };
  return (
    <div className={s.picker}>
      <input
        className={cx(u.input, s.pickerInput)}
        role="combobox"
        aria-label={label}
        aria-expanded={show}
        aria-controls={`${id}-list`}
        aria-activedescendant={show ? `${id}-${active}` : undefined}
        value={text}
        maxLength={200}
        disabled={disabled}
        spellCheck={false}
        autoComplete="off"
        onChange={(e) => {
          setText(e.target.value);
          setActive(0);
          setOpen(true);
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown" && options.length > 0) {
            e.preventDefault();
            setActive((i) => (i + 1) % options.length);
          } else if (e.key === "ArrowUp" && options.length > 0) {
            e.preventDefault();
            setActive((i) => (i - 1 + options.length) % options.length);
          } else if (e.key === "Enter") {
            e.preventDefault();
            if (show) pick(options[Math.min(active, options.length - 1)]);
          } else if (e.key === "Escape") {
            if (open) {
              e.stopPropagation();
              setOpen(false);
            }
          }
          if (e.key !== "Escape") e.stopPropagation();
        }}
      />
      {show ? (
        <div className={s.pickerList} role="listbox" id={`${id}-list`} aria-label={label}>
          {options.map((o, i) => (
            <div
              key={o.kind === "library" ? `l${o.term.term_id}` : `r${o.ref.reference_term_id}`}
              id={`${id}-${i}`}
              role="option"
              tabIndex={-1}
              aria-selected={i === active}
              className={cx(s.pickerOption, i === active && s.pickerActive)}
              onPointerDown={(e) => e.preventDefault()}
              onClick={() => pick(o)}
              onMouseEnter={() => setActive(i)}
            >
              {o.kind === "library" ? (
                <>
                  <TermChip
                    raw
                    name={o.term.name}
                    category={o.term.category}
                    traits={o.term.traits}
                    small
                  />
                  <span className={s.muted}>{t.vocab.library}</span>
                </>
              ) : (
                <>
                  <TermChip raw name={o.ref.name} category={o.ref.category} small />
                  <span className={s.muted}>{o.ref.vocabulary_name}</span>
                </>
              )}
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}
