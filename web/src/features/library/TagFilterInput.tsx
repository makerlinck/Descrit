// 筛选栏的词条 chip 输入（docs/07 S1，plan §4.3）：自动补全，带分类色；`-` 前缀表示排除，
// 排除的 chip 用删除线样式。Enter 加入，输入为空时 Backspace 移除最后一个，`/` 聚焦。
import { useQuery } from "@tanstack/react-query";
import { Tag, X } from "lucide-react";
import {
  type KeyboardEvent,
  type Ref,
  useEffect,
  useId,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import { resolveTerms, useTermSuggestions } from "../../api/annotation";
import type { TermCategory } from "../../api/types";
import { useReferenceSuggestions } from "../../api/vocab";
import { cx, Kbd } from "../../components/ui";
import { t } from "../../i18n/zh";
import { mergeSuggestions } from "../../lib/completion";
import { useDisplayName } from "../../lib/displayName";
import { cleanTagNames, TAGS_FILTER_MAX } from "../../lib/filterQuery";
import { useCompletionScope } from "../../lib/reviewPrefs";
import s from "./FilterBar.module.css";

const DEBOUNCE_MS = 120;

export interface TagFilterHandle {
  focus: () => void;
}

/** 词条筛选的包含与排除 */
export interface TagSets {
  include: readonly string[];
  exclude: readonly string[];
}

/** 输入框中的文字 → 包含或排除的名称（`-` 前缀表示排除） */
export function parseTagToken(raw: string): { exclude: boolean; name: string } | null {
  const v = raw.trim();
  // 反斜杠转义：`\-name` 表示名称本身以 - 开头（包含），`\\name` 表示以反斜杠开头
  if (v.startsWith("\\")) {
    const clean = cleanTagNames([v.slice(1)]);
    return clean[0] ? { exclude: false, name: clean[0] } : null;
  }
  const exclude = v.startsWith("-");
  const name = (exclude ? v.slice(1) : v).trim();
  const clean = cleanTagNames([name]);
  return clean[0] ? { exclude, name: clean[0] } : null;
}

export function TagFilterInput({
  include,
  exclude,
  onChange,
  handle,
}: {
  include: readonly string[];
  exclude: readonly string[];
  /** 修改包含 / 排除：基于调用时的当前条件计算（渲染时的 include / exclude 可能还是上一次的） */
  onChange: (update: (current: TagSets) => TagSets) => void;
  handle?: Ref<TagFilterHandle>;
}) {
  const [text, setText] = useState("");
  const [debounced, setDebounced] = useState("");
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const listId = useId();
  useImperativeHandle(handle, () => ({ focus: () => input.current?.focus() }));

  useEffect(() => {
    const id = setTimeout(() => setDebounced(text), DEBOUNCE_MS);
    return () => clearTimeout(id);
  }, [text]);

  const token = parseTagToken(debounced);
  // 补全与标注模式相同（遵守补全范围）：资源库中使用的词条，放宽时其后列出参考建议
  const withRefs = useCompletionScope() === "references";
  const display = useDisplayName();
  const suggestions = useTermSuggestions(token?.name ?? "", {
    enabled: open && !!token,
    limit: 10,
    inUse: true,
  });
  const refSuggestions = useReferenceSuggestions(token?.name ?? "", {
    enabled: withRefs && open && !!token,
  });
  const options = useMemo(
    () =>
      token && debounced === text
        ? mergeSuggestions(suggestions.data ?? [], withRefs ? (refSuggestions.data ?? []) : []).map(
            (o) =>
              o.kind === "term"
                ? {
                    key: `t${o.term.term_id}`,
                    name: o.term.name,
                    category: o.term.category,
                    traits: o.term.traits,
                    alias: "matched_alias" in o.term ? o.term.matched_alias : null,
                    meta:
                      "usage" in o.term
                        ? t.terms.usage(o.term.usage)
                        : (o.via?.vocabulary_name ?? ""),
                  }
                : {
                    key: `r${o.ref.reference_term_id}`,
                    name: o.ref.name,
                    category: o.ref.category,
                    traits: [],
                    alias: null,
                    meta: o.ref.vocabulary_name,
                  },
          )
        : [],
    [token, debounced, text, suggestions.data, refSuggestions.data, withRefs],
  );
  const names = useMemo(() => [...include, ...exclude], [include, exclude]);
  // chip 的分类色：解析当前筛选中的名称
  const looks = useQuery({
    queryKey: ["terms", "resolve", names],
    queryFn: () => resolveTerms(names),
    enabled: names.length > 0,
    staleTime: 60_000,
  });
  const brief = (name: string) => {
    const hit = looks.data?.find((r) => r.name === name);
    return hit?.exact ?? hit?.alias_of ?? null;
  };
  const category = (name: string): TermCategory | null => brief(name)?.category ?? null;

  // biome-ignore lint/correctness/useExhaustiveDependencies: 只在建议列表变化时重置
  useEffect(() => setActive(0), [suggestions.data, debounced]);

  const add = (name: string, isExclude: boolean) => {
    onChange((cur) => {
      const inc = cur.include.filter((n) => n !== name);
      const exc = cur.exclude.filter((n) => n !== name);
      if (isExclude) exc.push(name);
      else inc.push(name);
      if (inc.length > TAGS_FILTER_MAX || exc.length > TAGS_FILTER_MAX) return cur;
      return { include: inc, exclude: exc };
    });
    setText("");
    setDebounced("");
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    e.stopPropagation();
    if (e.key === "ArrowDown" && options.length > 0) {
      e.preventDefault();
      setOpen(true);
      setActive((i) => (i + 1) % options.length);
    } else if (e.key === "ArrowUp" && options.length > 0) {
      e.preventDefault();
      setActive((i) => (i - 1 + options.length) % options.length);
    } else if (e.key === "Enter") {
      e.preventDefault();
      const tok = parseTagToken(text);
      if (!tok) return;
      const pick = open && debounced === text ? options[active] : undefined;
      add(pick ? pick.name : tok.name, tok.exclude);
    } else if (e.key === "Escape") {
      e.preventDefault();
      if (open && text) setOpen(false);
      else {
        setText("");
        input.current?.blur();
      }
    } else if (e.key === "Backspace" && text === "") {
      onChange((cur) =>
        cur.exclude.length > 0
          ? { include: cur.include, exclude: cur.exclude.slice(0, -1) }
          : { include: cur.include.slice(0, -1), exclude: cur.exclude },
      );
    }
  };

  const chip = (name: string, isExclude: boolean) => {
    const cat = category(name);
    return (
      <span
        key={`${isExclude ? "-" : "+"}${name}`}
        className={cx(s.tagChip, isExclude && s.tagChipExclude)}
        data-category={cat ?? undefined}
      >
        <button
          type="button"
          className={s.tagChipPrefix}
          aria-label={t.library.filters.toggleMode(name)}
          title={t.library.filters.toggleMode(name)}
          onClick={() => {
            // 在包含与排除之间切换（名称本身以 - 开头时同样可以排除或包含）
            onChange((cur) => {
              const inc = cur.include.filter((n) => n !== name);
              const exc = cur.exclude.filter((n) => n !== name);
              if (isExclude) inc.push(name);
              else exc.push(name);
              return { include: inc, exclude: exc };
            });
          }}
        >
          {isExclude ? t.library.filters.exclude : t.library.filters.include}
        </button>
        <span className={s.tagChipName}>{display({ name, traits: brief(name)?.traits })}</span>
        <button
          type="button"
          className={s.tagChipRemove}
          aria-label={t.library.filters.removeTag(name)}
          onClick={() =>
            onChange((cur) => ({
              include: cur.include.filter((n) => isExclude || n !== name),
              exclude: cur.exclude.filter((n) => !isExclude || n !== name),
            }))
          }
        >
          <X />
        </button>
      </span>
    );
  };

  const showList = open && options.length > 0;
  return (
    <div className={s.tagRow}>
      <Tag className={s.tagIcon} aria-hidden="true" />
      {include.map((n) => chip(n, false))}
      {exclude.map((n) => chip(n, true))}
      <div className={s.tagInputWrap}>
        <input
          ref={input}
          className={s.tagInput}
          aria-label={t.library.filters.tagInput}
          role="combobox"
          aria-expanded={showList}
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={showList ? `${listId}-${active}` : undefined}
          value={text}
          spellCheck={false}
          autoComplete="off"
          onChange={(e) => {
            setText(e.target.value);
            setOpen(true);
          }}
          onFocus={() => setOpen(true)}
          onBlur={() => setOpen(false)}
          onKeyDown={onKeyDown}
        />
        {showList ? (
          <div
            className={s.tagSuggest}
            role="listbox"
            id={listId}
            aria-label={t.library.filters.tagInput}
          >
            {options.map((o, i) => (
              <div
                key={o.key}
                id={`${listId}-${i}`}
                role="option"
                tabIndex={-1}
                aria-selected={i === active}
                className={cx(s.tagOption, i === active && s.tagOptionActive)}
                onPointerDown={(e) => e.preventDefault()}
                onClick={() => add(o.name, parseTagToken(text)?.exclude ?? false)}
                onMouseEnter={() => setActive(i)}
              >
                <span className={s.catDot} data-category={o.category} />
                <span className={s.tagOptionName}>
                  {o.alias ? t.terms.aliasOf(o.alias, display(o)) : display(o)}
                </span>
                <span className={s.tagOptionMeta}>{o.meta}</span>
              </div>
            ))}
          </div>
        ) : null}
      </div>
      <Kbd>/</Kbd>
    </div>
  );
}
