// 标注模式的词条区：标题行（计数、diff 摘要、全部接受 A、全部拒绝、添加 T），
// 选中条目时的 Grounding 横幅，按分类分组的 chip（基准为实心，待加入为绿色虚线框，待删除为红色删除线），
// chip 的菜单（修改分类、切换特征、别名、从基准中移除），以及词条输入。
// 键盘：chip 列表是一个 Tab 停留点，方向键在 chip 之间移动；Enter 为点击，Delete 移除或拒绝。
import { Check, Plus, X } from "lucide-react";
import { type KeyboardEvent, type Ref, useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { usePatchTerm, useTerm } from "../../../api/annotation";
import { errorText } from "../../../api/errorText";
import {
  type BaselineContent,
  type BaselineItem,
  type Proposal,
  TERM_CATEGORIES,
  TERM_CATEGORY_ORDER,
  TERM_TRAITS,
  type TermBrief,
  type TermCategory,
} from "../../../api/types";
import { Popover } from "../../../components/Popover";
import { chipStyles, InteractiveChip } from "../../../components/TermChip";
import { showToast } from "../../../components/toast";
import { Button, cx, IconButton, Kbd, uiStyles as u } from "../../../components/ui";
import { t } from "../../../i18n/zh";
import {
  acceptAll,
  acceptEntry,
  addTags,
  type Draft,
  type DraftEntry,
  diffSummary,
  edit,
  openEntries,
  rejectAll,
  rejectEntry,
  removeTag,
  toggleGrounding,
  visibleEntries,
} from "../../../lib/draft";
import { formatCount } from "../../../lib/format";
import { lookTerm, type TermLook, termCache } from "../../../lib/termCache";
import s from "./Annotate.module.css";
import { TermInput, type TermInputHandle } from "./TermInput";

type ChipModel =
  | {
      key: string;
      kind: "base";
      look: TermLook;
      linked: boolean;
      remove: (DraftEntry & { kind: "tags" }) | null;
    }
  | { key: string; kind: "add"; look: TermLook; entry: DraftEntry & { kind: "tags" } };

/** 把基准中的一个词条换成另一个，保持原位置（替代词条已存在时去掉原词条）；条目关联同样处理 */
export function replaceTag(content: BaselineContent, from: string, to: string): BaselineContent {
  const swap = (names: readonly string[]) => {
    const out: string[] = [];
    for (const n of names) {
      const v = n === from ? to : n;
      if (!out.includes(v)) out.push(v);
    }
    return out;
  };
  return {
    ...content,
    tags: swap(content.tags),
    items: content.items.map((it) => ({ ...it, terms: swap(it.terms) })),
  };
}

function ChipMenu({
  look,
  anchor,
  open,
  onClose,
  onRemove,
  onReplace,
}: {
  look: TermLook;
  anchor: React.RefObject<HTMLElement | null>;
  open: boolean;
  onClose: () => void;
  onRemove: () => void;
  /** 已弃用的词条：替换为替代词条（一次本地修改） */
  onReplace: (to: TermBrief) => void;
}) {
  const navigate = useNavigate();
  const patch = usePatchTerm();
  const [alias, setAlias] = useState("");
  const term = look.term_id > 0 ? look : null;
  const run = (p: Parameters<typeof patch.mutate>[0]["patch"]) => {
    if (!term) return;
    patch.mutate(
      { id: term.term_id, patch: p },
      {
        onSuccess: (x) => termCache.set(x.name, x),
        onError: (e) => showToast({ kind: "error", title: errorText(e) }),
      },
    );
  };
  const current = patch.data && patch.data.term_id === look.term_id ? patch.data : null;
  const category = current?.category ?? look.category;
  const traits = current?.traits ?? look.traits;
  const loaded = useTerm(open && term ? term.term_id : null);
  const aliases = current?.aliases ?? loaded.data?.aliases ?? null;
  const replacement = (current ?? loaded.data)?.replaced_by ?? null;
  return (
    <Popover
      anchor={anchor}
      open={open}
      onClose={onClose}
      label={t.review.chipMenu(look.name)}
      width={280}
    >
      <div className={s.chipMenu}>
        <div className={s.chipMenuTitle}>{look.name}</div>
        {term ? (
          <>
            <div className={s.chipMenuLabel}>{t.review.category}</div>
            <div className={s.chipMenuGrid}>
              {TERM_CATEGORIES.map((c: TermCategory) => (
                <button
                  key={c}
                  type="button"
                  className={cx(s.chipMenuOption, c === category && s.chipMenuOptionOn)}
                  aria-pressed={c === category}
                  onClick={() => run({ category: c })}
                >
                  <span className={s.catDot} data-category={c} />
                  {t.terms.category[c]}
                </button>
              ))}
            </div>
            <div className={s.chipMenuLabel}>{t.review.traits}</div>
            <div className={s.chipMenuGrid}>
              {TERM_TRAITS.map((tr) => (
                <button
                  key={tr}
                  type="button"
                  className={cx(s.chipMenuOption, traits.includes(tr) && s.chipMenuOptionOn)}
                  aria-pressed={traits.includes(tr)}
                  onClick={() =>
                    run({
                      traits: traits.includes(tr)
                        ? traits.filter((x) => x !== tr)
                        : [...traits, tr],
                    })
                  }
                >
                  {t.terms.trait[tr]}
                </button>
              ))}
            </div>
            <div className={s.chipMenuLabel}>{t.review.aliases}</div>
            {aliases && aliases.length > 0 ? (
              <div className={s.aliasList}>
                {aliases.map((a) => (
                  <span key={a} className={s.alias}>
                    {a}
                  </span>
                ))}
              </div>
            ) : null}
            <input
              className={cx(u.input, s.aliasInput)}
              aria-label={t.review.addAlias}
              placeholder={t.review.addAlias}
              value={alias}
              spellCheck={false}
              onChange={(e) => setAlias(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && alias.trim()) {
                  e.preventDefault();
                  run({ add_aliases: [alias.trim()] });
                  setAlias("");
                }
              }}
            />
          </>
        ) : null}
        <div className={u.menuSeparator} />
        {look.deprecated && replacement ? (
          <button type="button" className={u.menuItem} onClick={() => onReplace(replacement)}>
            {t.review.replaceWith(replacement.name)}
          </button>
        ) : null}
        {term ? (
          <button
            type="button"
            className={u.menuItem}
            onClick={() => {
              onClose();
              navigate(`/vocab?term=${term.term_id}`);
            }}
          >
            {t.review.openInVocab}
          </button>
        ) : null}
        <button type="button" className={cx(u.menuItem, s.danger)} onClick={onRemove}>
          {t.review.removeFromBaseline}
          <span className={s.menuKbd}>
            <Kbd>Del</Kbd>
          </span>
        </button>
      </div>
    </Popover>
  );
}

export function TagEditor({
  draft,
  proposals,
  baselineTerms,
  selectedItem,
  onDraft,
  onDeselect,
  onEscape,
  inputHandle,
}: {
  draft: Draft;
  proposals: readonly Proposal[];
  baselineTerms: ReadonlyMap<string, TermBrief>;
  selectedItem: BaselineItem | null;
  onDraft: (fn: (d: Draft) => Draft) => void;
  onDeselect: () => void;
  onEscape: () => void;
  inputHandle: Ref<TermInputHandle>;
}) {
  const content = draft.content;
  const visible = useMemo(() => visibleEntries(draft, proposals), [draft, proposals]);
  const tagEntries = useMemo(
    () => visible.filter((e): e is DraftEntry & { kind: "tags" } => e.kind === "tags"),
    [visible],
  );
  const diff = diffSummary(visible);
  /** 待审提议条目的分类（读取时的词表分类，契约 TagProposalEntry.category） */
  const proposalCategory = useMemo(() => {
    const m = new Map<string, TermCategory>();
    for (const e of openEntries(proposals))
      if (e.kind === "tags") m.set(e.entry.tag, e.entry.category);
    return m;
  }, [proposals]);

  const chips = useMemo<ChipModel[]>(() => {
    const removing = new Map(
      tagEntries.filter((e) => e.entry.op === "remove").map((e) => [e.entry.tag, e] as const),
    );
    const linked = new Set(selectedItem?.terms ?? []);
    const base: ChipModel[] = content.tags.map((name) => ({
      key: `b:${name}`,
      kind: "base",
      // 接受的提议条目在提交之前不在 Baseline.terms 中：用条目给出的分类
      look: lookTerm(name, baselineTerms, proposalCategory.get(name)),
      linked: linked.has(name),
      remove: removing.get(name) ?? null,
    }));
    const adds: ChipModel[] = tagEntries
      .filter((e) => e.entry.op === "add")
      .sort((a, b) => (b.entry.confidence ?? 0) - (a.entry.confidence ?? 0))
      .map((e) => ({
        key: `a:${e.proposalId}:${e.entry.key}`,
        kind: "add",
        look: lookTerm(e.entry.tag, baselineTerms, e.entry.category),
        entry: e,
      }));
    const all = [...base, ...adds];
    return TERM_CATEGORY_ORDER.flatMap((c) => all.filter((m) => m.look.category === c));
  }, [content.tags, tagEntries, baselineTerms, selectedItem, proposalCategory]);

  const groups = TERM_CATEGORY_ORDER.map((c) => ({
    category: c,
    chips: chips.filter((m) => m.look.category === c),
  })).filter((g) => g.chips.length > 0);

  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  const [focusIndex, setFocusIndex] = useState(0);
  const roving = Math.min(focusIndex, Math.max(0, chips.length - 1));
  const [menu, setMenu] = useState<{ name: string; index: number } | null>(null);
  const menuAnchor = useRef<HTMLElement | null>(null);
  const inputRef = useRef<TermInputHandle | null>(null);

  const focusChip = (i: number) => {
    const clamped = Math.max(0, Math.min(chips.length - 1, i));
    setFocusIndex(clamped);
    refs.current[clamped]?.focus();
  };

  const act = (m: ChipModel, how: "click" | "delete" | "accept" | "reject") => {
    if (m.kind === "add") {
      onDraft((d) =>
        how === "click" || how === "accept" ? acceptEntry(d, m.entry) : rejectEntry(d, m.entry),
      );
      return;
    }
    if (m.remove) {
      const e = m.remove;
      onDraft((d) => (how === "click" || how === "accept" ? acceptEntry(d, e) : rejectEntry(d, e)));
      return;
    }
    if (how === "delete") {
      onDraft((d) => edit(d, { content: removeTag(d.content, m.look.name) }));
      return;
    }
    if (selectedItem) {
      const id = selectedItem.id;
      onDraft((d) => edit(d, { content: toggleGrounding(d.content, id, m.look.name) }));
      return;
    }
    const i = chips.indexOf(m);
    menuAnchor.current = refs.current[i] ?? null;
    setMenu({ name: m.look.name, index: i });
  };

  const onChipKey = (e: KeyboardEvent<HTMLButtonElement>, i: number) => {
    const m = chips[i];
    if (!m) return;
    switch (e.key) {
      case "ArrowRight":
      case "ArrowDown":
        e.preventDefault();
        e.stopPropagation();
        if (i >= chips.length - 1) inputRef.current?.focus();
        else focusChip(i + 1);
        break;
      case "ArrowLeft":
      case "ArrowUp":
        e.preventDefault();
        e.stopPropagation();
        focusChip(i - 1);
        break;
      case "Home":
        e.preventDefault();
        focusChip(0);
        break;
      case "End":
        e.preventDefault();
        focusChip(chips.length - 1);
        break;
      case "Delete":
      case "Backspace":
        e.preventDefault();
        e.stopPropagation();
        // 按住不放产生的重复按键不再删除：焦点会移到相邻的 chip 上，连续删除不是用户的意图
        if (e.repeat) break;
        act(m, "delete");
        // 焦点留在列表中相邻的 chip 上
        requestAnimationFrame(() => focusChip(Math.min(i, chips.length - 2)));
        break;
      case "ContextMenu":
      case "F10":
        if (e.key === "F10" && !e.shiftKey) return;
        if (m.kind === "base" && !m.remove) {
          e.preventDefault();
          menuAnchor.current = refs.current[i] ?? null;
          setMenu({ name: m.look.name, index: i });
        }
        break;
    }
  };

  const chipLabel = (m: ChipModel) => {
    const cat = t.terms.category[m.look.category];
    if (m.kind === "add") return t.review.chipAddLabel(m.look.name, cat);
    if (m.remove) return t.review.chipRemoveLabel(m.look.name, cat);
    return t.review.chipLabel(m.look.name, cat);
  };

  const menuChip = menu
    ? chips.find((m) => m.look.name === menu.name && m.kind === "base")
    : undefined;
  let chipIndex = -1;

  return (
    <section className={s.section} aria-labelledby="annotate-tags-title">
      <header className={s.sectionHeader}>
        <h3 id="annotate-tags-title" className={s.sectionTitle}>
          {t.review.tags}
        </h3>
        <span className={s.count}>{formatCount(content.tags.length)}</span>
        {diff.add > 0 ? <span className={s.diffAdd}>{t.review.diffAdd(diff.add)}</span> : null}
        {diff.remove > 0 ? (
          <span className={s.diffRemove}>{t.review.diffRemove(diff.remove)}</span>
        ) : null}
        <span className={s.spacer} />
        <Button
          size="sm"
          variant="ghost"
          icon={<Check className={s.acceptIcon} />}
          kbd="A"
          disabled={visible.length === 0}
          onClick={() => onDraft((d) => acceptAll(d, proposals))}
        >
          {t.review.acceptAll}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          icon={<X className={s.rejectIcon} />}
          disabled={visible.length === 0}
          onClick={() => onDraft((d) => rejectAll(d, proposals))}
        >
          {t.review.rejectAll}
        </Button>
        <IconButton size="sm" label={t.review.addTag} onClick={() => inputRef.current?.focus()}>
          <Plus />
        </IconButton>
        <Kbd>T</Kbd>
      </header>
      {selectedItem ? (
        <div className={s.grounding}>
          <span>
            {t.review.selectedItem(
              selectedItem.id,
              t.itemLabel[selectedItem.label],
              selectedItem.terms.length,
            )}
          </span>
          <span className={s.spacer} />
          <Button size="sm" variant="ghost" kbd="Esc" onClick={onDeselect}>
            {t.review.deselect}
          </Button>
        </div>
      ) : null}
      <fieldset className={s.groups} aria-label={t.review.chipList}>
        {groups.map((g) => (
          <div key={g.category} className={cx(s.group, g.category === "general" && s.groupWide)}>
            <span className={s.groupHead} aria-hidden="true">
              <span className={s.catDot} data-category={g.category} />
              {t.terms.category[g.category]}
              <span className={s.groupCount}>{formatCount(g.chips.length)}</span>
            </span>
            {g.chips.map((m) => {
              chipIndex += 1;
              const i = chipIndex;
              const variant = m.kind === "add" ? "add" : m.remove ? "remove" : "base";
              // 没有置信度（LLM 的分歧）时不显示数值
              const confidence =
                (m.kind === "add"
                  ? m.entry.entry.confidence
                  : m.remove
                    ? m.remove.entry.confidence
                    : undefined) ?? undefined;
              return (
                <InteractiveChip
                  key={m.key}
                  ref={(el) => {
                    refs.current[i] = el;
                  }}
                  dataKey={m.key}
                  name={m.look.name}
                  category={m.look.category}
                  traits={m.look.traits}
                  variant={variant}
                  confidence={confidence}
                  highlighted={m.kind === "base" && m.linked}
                  deprecated={m.look.deprecated}
                  isNew={m.kind === "add" && !m.entry.entry.in_library}
                  label={chipLabel(m)}
                  // LLM 的分歧：理由作为第二行直接显示
                  note={m.kind === "base" ? (m.remove?.entry.reason ?? undefined) : undefined}
                  tabIndex={i === roving ? 0 : -1}
                  onFocus={() => setFocusIndex(i)}
                  onClick={() => act(m, "click")}
                  onKeyDown={(e) => onChipKey(e, i)}
                  actions={
                    variant !== "base" ? (
                      <>
                        <button
                          type="button"
                          tabIndex={-1}
                          className={chipStyles.action}
                          aria-label={`${t.review.accept} ${m.look.name}`}
                          onClick={() => act(m, "accept")}
                        >
                          <Check />
                        </button>
                        <button
                          type="button"
                          tabIndex={-1}
                          className={cx(chipStyles.action, chipStyles.reject)}
                          aria-label={`${t.review.reject} ${m.look.name}`}
                          onClick={() => act(m, "reject")}
                        >
                          <X />
                        </button>
                      </>
                    ) : null
                  }
                />
              );
            })}
          </div>
        ))}
      </fieldset>
      <TermInput
        handle={(h) => {
          inputRef.current = h;
          if (typeof inputHandle === "function") inputHandle(h);
          else if (inputHandle && "current" in inputHandle) {
            (inputHandle as { current: TermInputHandle | null }).current = h;
          }
        }}
        existing={content.tags}
        onAdd={(names) => onDraft((d) => edit(d, { content: addTags(d.content, names) }))}
        onLeaveStart={() => focusChip(chips.length - 1)}
        onEscape={onEscape}
      />
      {menuChip ? (
        <ChipMenu
          look={menuChip.look}
          anchor={menuAnchor}
          open
          onClose={() => setMenu(null)}
          onRemove={() => {
            const name = menuChip.look.name;
            setMenu(null);
            onDraft((d) => edit(d, { content: removeTag(d.content, name) }));
          }}
          onReplace={(to) => {
            const name = menuChip.look.name;
            setMenu(null);
            termCache.set(to.name, to);
            onDraft((d) => edit(d, { content: replaceTag(d.content, name, to.name) }));
          }}
        />
      ) : null}
    </section>
  );
}
