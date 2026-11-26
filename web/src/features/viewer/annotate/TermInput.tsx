// 词条输入（plan §4.3「词条输入」）：
// - 自动补全（GET /api/terms?q=，120ms 去抖），显示分类色、usage，别名命中时显示「别名 → 词条名」；
// - 输入或粘贴逗号分隔的多个名称时整体解析（POST /api/terms/resolve）；
// - 名称不在词表中时：有近似重复就弹出近似重复对话框（「作为 X 的别名」「新建」「取消」）；
//   没有近似重复就在下拉中选择分类（默认 general）后新建。
// 键盘：↑ / ↓ 选择，Enter 加入，Esc 关闭下拉；输入为空时 ← 回到词条列表。
import { useQueryClient } from "@tanstack/react-query";
import {
  type ClipboardEvent,
  type KeyboardEvent,
  type Ref,
  useEffect,
  useId,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  annotationKeys,
  resolveTerms,
  useCreateTerm,
  usePatchTerm,
  useTermSuggestions,
} from "../../../api/annotation";
import { errorText } from "../../../api/errorText";
import {
  TERM_CATEGORIES,
  type TermBrief,
  type TermCategory,
  type TermResolutionItem,
} from "../../../api/types";
import { useReferenceSuggestions } from "../../../api/vocab";
import { Dialog } from "../../../components/Dialog";
import { TermChip } from "../../../components/TermChip";
import { showToast } from "../../../components/toast";
import { Button, cx, uiStyles as u } from "../../../components/ui";
import { t } from "../../../i18n/zh";
import { type CompletionItem, mergeSuggestions } from "../../../lib/completion";
import { useDisplayName } from "../../../lib/displayName";
import { useCompletionScope } from "../../../lib/reviewPrefs";
import { termCache } from "../../../lib/termCache";
import s from "./Annotate.module.css";

export const SUGGEST_DEBOUNCE_MS = 120;
const MAX_NAME = 200;
// biome-ignore lint/suspicious/noControlCharactersInRegex: 契约 TermName 不允许控制字符
const CONTROL = /[\x00-\x1F\x7F]/;

export interface TermInputHandle {
  focus: () => void;
}

/** 拆分逗号分隔的名称（去掉首尾空白，丢弃空项） */
export function splitNames(text: string): string[] {
  return text
    .split(",")
    .map((x) => x.trim())
    .filter(Boolean);
}

function validName(name: string): boolean {
  return name.length > 0 && name.length <= MAX_NAME && !CONTROL.test(name);
}

type Option = CompletionItem | { kind: "create"; name: string };

interface NearPrompt {
  name: string;
  near: TermBrief[];
  category: TermCategory;
}

export function TermInput({
  existing,
  onAdd,
  onLeaveStart,
  onEscape,
  handle,
}: {
  /** 当前基准中的词条（自动补全中标出已有的） */
  existing: readonly string[];
  onAdd: (names: string[]) => void;
  /** 输入为空时按 ← ：把焦点交给词条列表 */
  onLeaveStart: () => void;
  /** 下拉已关闭时按 Esc */
  onEscape: () => void;
  handle?: Ref<TermInputHandle>;
}) {
  const qc = useQueryClient();
  const [text, setText] = useState("");
  /** 最新的输入（异步解析返回时判断输入是否已经变化） */
  const textRef = useRef(text);
  textRef.current = text;
  const [debounced, setDebounced] = useState("");
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const [category, setCategory] = useState<TermCategory>("general");
  const [near, setNear] = useState<NearPrompt | null>(null);
  const queue = useRef<NearPrompt[]>([]);
  const input = useRef<HTMLInputElement>(null);
  const listId = useId();
  const createTerm = useCreateTerm();
  const patchTerm = usePatchTerm();

  useImperativeHandle(handle, () => ({ focus: () => input.current?.focus() }));

  useEffect(() => {
    const id = setTimeout(() => setDebounced(text.trim()), SUGGEST_DEBOUNCE_MS);
    return () => clearTimeout(id);
  }, [text]);

  // 补全范围（设置 · 审核）：默认只列出资源库中使用的词条；放宽时在其后列出已启用参考词库的建议
  const scope = useCompletionScope();
  const withRefs = scope === "references";
  const query = useTermSuggestions(debounced, {
    enabled: open && debounced.length > 0,
    inUse: true,
  });
  const refQuery = useReferenceSuggestions(debounced, {
    enabled: withRefs && open && debounced.length > 0,
  });
  const display = useDisplayName();
  const typed = text.trim();
  // 建议是否已对应当前输入（去抖结束且请求返回）；之前显示上一次的建议，不显示「新建」
  const settled =
    typed !== "" &&
    debounced === typed &&
    query.isSuccess &&
    !query.isPlaceholderData &&
    (!withRefs || (refQuery.isSuccess && !refQuery.isPlaceholderData));
  const suggestions = typed ? (query.data ?? []) : [];
  const refSuggestions = typed && withRefs ? (refQuery.data ?? []) : [];
  const exactHit = settled
    ? suggestions.find((m) => m.name === typed || m.matched_alias === typed)
    : undefined;
  const options = useMemo<Option[]>(() => {
    const merged = mergeSuggestions(suggestions, refSuggestions);
    const out: Option[] = [...merged];
    const hasSame = merged.some((o) => (o.kind === "term" ? o.term.name : o.ref.name) === typed);
    if (settled && !exactHit && !hasSame && validName(typed)) {
      out.push({ kind: "create", name: typed });
    }
    return out;
  }, [suggestions, refSuggestions, typed, exactHit, settled]);
  const activeIndex = Math.min(active, options.length - 1);

  // 输入变化时：有完全匹配的选它，否则选第一项
  // biome-ignore lint/correctness/useExhaustiveDependencies: 只在建议列表变化时重置
  useEffect(() => {
    const i = exactHit ? options.findIndex((o) => o.kind === "term" && o.term === exactHit) : 0;
    setActive(Math.max(0, i));
  }, [query.data, typed]);

  const reset = () => {
    setText("");
    setDebounced("");
    setOpen(false);
    setCategory("general");
  };

  const remember = (list: readonly TermBrief[]) => {
    for (const b of list) termCache.set(b.name, b);
  };

  const nextNear = () => {
    const next = queue.current.shift() ?? null;
    setNear(next);
    if (!next) requestAnimationFrame(() => input.current?.focus());
  };

  /** 新建（allow_near_duplicate 只在用户于近似重复对话框中选择「新建」时为 true） */
  const create = (name: string, cat: TermCategory, allowNear: boolean) =>
    createTerm.mutateAsync({ name, category: cat, allow_near_duplicate: allowNear }).then(
      (term) => {
        remember([term]);
        onAdd([term.name]);
      },
      (e) => showToast({ kind: "error", title: errorText(e) }),
    );

  /**
   * 解析一组名称：完全匹配与别名直接加入；有近似重复的逐个询问；其余新建
   * （单个名称用下拉中选择的分类，批量的默认 general）。
   */
  const process = async (names: string[], cat: TermCategory) => {
    const valid = names.filter(validName);
    if (valid.length < names.length) showToast({ kind: "error", title: t.review.invalidName });
    if (valid.length === 0) return;
    let items: TermResolutionItem[];
    try {
      items = await resolveTerms(valid.slice(0, 200));
    } catch (e) {
      showToast({ kind: "error", title: errorText(e) });
      return;
    }
    const add: string[] = [];
    const toCreate: string[] = [];
    for (const it of items) {
      const hit = it.exact ?? it.alias_of;
      if (hit) {
        remember([hit]);
        add.push(hit.name);
      } else if (it.near.length > 0) {
        queue.current.push({ name: it.name, near: it.near, category: cat });
      } else {
        toCreate.push(it.name);
      }
    }
    if (add.length > 0) onAdd(add);
    for (const name of toCreate) await create(name, cat, false);
    if (!near) nextNear();
  };

  /**
   * 建议还没有对应当前输入（去抖或请求未返回、列表已关闭）时的 Enter：不猜第一条建议。
   * 输入的是已有词条或别名时直接加入；否则只打开列表并立即请求建议，不新建——
   * 新建要在建议出现之后再按 Enter（选中「新建」时），或点「新建」
   */
  const enterWithoutSuggestions = async () => {
    const name = typed;
    if (!name) return;
    setOpen(true);
    setDebounced(name);
    if (!validName(name)) {
      showToast({ kind: "error", title: t.review.invalidName });
      return;
    }
    let hit: TermBrief | null = null;
    try {
      const [item] = await resolveTerms([name]);
      hit = item?.exact ?? item?.alias_of ?? null;
    } catch {
      return; // 列表照常显示
    }
    // 解析期间输入变了（继续输入、已从列表中选择）就不再加入
    if (!hit || textRef.current.trim() !== name) return;
    remember([hit]);
    onAdd([hit.name]);
    reset();
  };

  const choose = (o: Option) => {
    if (o.kind === "reference") {
      // 参考建议：没有对应的资源库词条时按新建流程（近似重复检查），分类预选为参考词条映射后的分类
      void process([o.ref.name], o.ref.category);
      reset();
      return;
    }
    if (o.kind === "term") {
      remember([o.term]);
      onAdd([o.term.name]);
    } else {
      void process([o.name], category);
    }
    reset();
  };

  const onChange = (value: string) => {
    // 输入逗号：前面的部分整体解析（用下拉中选择的分类新建），最后一段留在输入框中
    if (value.includes(",")) {
      const parts = value.split(",");
      const rest = parts.pop() ?? "";
      const names = splitNames(parts.join(","));
      if (names.length > 0) void process(names, category);
      setText(rest.trimStart());
    } else {
      setText(value);
    }
    setOpen(true);
  };

  const onPaste = (e: ClipboardEvent<HTMLInputElement>) => {
    const pasted = e.clipboardData.getData("text");
    if (!pasted.includes(",")) return;
    e.preventDefault();
    const names = splitNames(text + pasted);
    if (names.length > 0) void process(names, category);
    reset();
    setOpen(true);
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.ctrlKey || e.metaKey) return; // Ctrl+Enter 等交给单图视图（提交）
    switch (e.key) {
      case "ArrowDown":
        if (options.length === 0) return;
        e.preventDefault();
        setOpen(true);
        setActive((i) => (i + 1) % options.length);
        break;
      case "ArrowUp":
        if (options.length === 0) return;
        e.preventDefault();
        setActive((i) => (i - 1 + options.length) % options.length);
        break;
      case "Enter":
        e.preventDefault();
        e.stopPropagation();
        {
          const o = open && settled ? options[activeIndex] : undefined;
          if (o) choose(o);
          else void enterWithoutSuggestions();
        }
        break;
      case "Escape":
        e.preventDefault();
        e.stopPropagation();
        if (open && text) setOpen(false);
        else {
          reset();
          onEscape();
        }
        break;
      case "ArrowLeft":
      case "Backspace":
        if (text === "" && e.key === "ArrowLeft") {
          e.preventDefault();
          onLeaveStart();
        }
        break;
    }
  };

  const showList = open && typed.length > 0 && options.length > 0;
  const has = new Set(existing);

  return (
    <div
      className={s.termInputWrap}
      onBlur={(e) => {
        // 焦点移到下拉中的分类选择时不关闭
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOpen(false);
      }}
    >
      <input
        ref={input}
        className={cx(u.input, s.termInput)}
        aria-label={t.review.tagInput}
        role="combobox"
        aria-expanded={showList}
        aria-controls={listId}
        aria-autocomplete="list"
        aria-activedescendant={showList ? `${listId}-${activeIndex}` : undefined}
        value={text}
        maxLength={4000}
        spellCheck={false}
        autoComplete="off"
        onChange={(e) => onChange(e.target.value)}
        onFocus={() => setOpen(true)}
        onPaste={onPaste}
        onKeyDown={onKeyDown}
      />
      {showList ? (
        <div
          className={s.suggest}
          role="listbox"
          id={listId}
          aria-label={t.review.tagInput}
          // 显示的还是上一次输入的建议时为 true
          aria-busy={!settled}
        >
          {options.map((o, i) => (
            <div
              key={
                o.kind === "term"
                  ? o.term.term_id
                  : o.kind === "reference"
                    ? `ref:${o.ref.reference_term_id}`
                    : `create:${o.name}`
              }
              id={`${listId}-${i}`}
              role="option"
              tabIndex={-1}
              aria-selected={i === activeIndex}
              className={cx(s.option, i === activeIndex && s.optionActive)}
              onPointerDown={(e) => {
                // 不让输入框失去焦点（分类选择除外）
                if ((e.target as HTMLElement).tagName !== "SELECT") e.preventDefault();
              }}
              onClick={(e) => {
                if ((e.target as HTMLElement).tagName === "SELECT") return;
                choose(o);
              }}
              onMouseEnter={() => setActive(i)}
            >
              {o.kind === "term" ? (
                <>
                  <span className={s.catDot} data-category={o.term.category} />
                  <span className={cx(s.optionName, has.has(o.term.name) && s.optionExisting)}>
                    {"matched_alias" in o.term && o.term.matched_alias
                      ? t.terms.aliasOf(o.term.matched_alias, display(o.term))
                      : "matched_equivalent" in o.term && o.term.matched_equivalent
                        ? t.terms.aliasOf(o.term.matched_equivalent, display(o.term))
                        : display(o.term)}
                  </span>
                  <span className={s.optionMeta}>
                    {"usage" in o.term
                      ? t.terms.usage(o.term.usage)
                      : (o.via?.vocabulary_name ?? "")}
                  </span>
                </>
              ) : o.kind === "reference" ? (
                <>
                  <span className={s.catDot} data-category={o.ref.category} />
                  <span className={s.optionName}>{display(o.ref)}</span>
                  <span className={s.optionMeta}>{o.ref.vocabulary_name}</span>
                </>
              ) : (
                <>
                  <span className={s.optionCreate}>{t.review.createTerm(o.name)}</span>
                  <select
                    className={cx(u.select, s.categorySelect)}
                    aria-label={t.review.category}
                    value={category}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        e.stopPropagation();
                        input.current?.focus();
                      }
                    }}
                    onChange={(e) => {
                      setCategory(e.target.value as TermCategory);
                      input.current?.focus();
                    }}
                  >
                    {TERM_CATEGORIES.map((c) => (
                      <option key={c} value={c}>
                        {t.terms.category[c]}
                      </option>
                    ))}
                  </select>
                </>
              )}
            </div>
          ))}
        </div>
      ) : null}
      <Dialog
        open={near !== null}
        title={t.review.nearTitle}
        // 取消只跳过这一个名称，继续处理队列中的其余名称
        onClose={nextNear}
        style={{ width: 440 }}
        footer={
          <>
            <Button onClick={nextNear}>{t.common.cancel}</Button>
            <Button
              variant="primary"
              onClick={() => {
                const p = near;
                if (!p) return;
                void create(p.name, p.category, true).then(nextNear);
              }}
            >
              {t.review.createNew}
            </Button>
          </>
        }
      >
        {near ? (
          <div className={s.nearBody}>
            <TermChip name={near.name} category={near.category} />
            <ul className={s.nearList}>
              {near.near.map((x) => (
                <li key={x.term_id} className={s.nearRow}>
                  <TermChip name={x.name} category={x.category} traits={x.traits} />
                  <Button
                    size="sm"
                    onClick={() => {
                      patchTerm.mutate(
                        { id: x.term_id, patch: { add_aliases: [near.name] } },
                        {
                          onSuccess: (term) => {
                            remember([term]);
                            void qc.invalidateQueries({ queryKey: annotationKeys.termsAll });
                            onAdd([term.name]);
                            nextNear();
                          },
                          onError: (e) => showToast({ kind: "error", title: errorText(e) }),
                        },
                      );
                    }}
                  >
                    {t.review.asAliasOf(x.name)}
                  </Button>
                </li>
              ))}
            </ul>
          </div>
        ) : null}
      </Dialog>
    </div>
  );
}
