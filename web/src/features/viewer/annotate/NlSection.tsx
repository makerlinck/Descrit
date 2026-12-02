// 标注模式的 NL 区：NL 输入（EN 标记，400ms 去抖检测）、片段链接的高亮与列表、选中文字后添加链接、
// 编辑时链接随文字平移（失效的可以撤销），以及上方的 NL 提议卡片。
// - textarea 保持原样（输入法、撤销、可访问性），后面叠一层同字体、同换行的镜像层画链接：
//   model 实线、surface 点线、human 双线，不只靠颜色区分；
// - 输入法组合期间按组合开始前的文字与链接平移（草稿中的文字与链接始终一致），但不记撤销步；
//   组合结束时把整个组合记为一步，撤销回到组合开始前。
import { Bot, Check, Link2, ScrollText, Trash2, Type, Undo2, User, X } from "lucide-react";
import {
  type KeyboardEvent,
  type ReactNode,
  useDeferredValue,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useAnnotators, useNlVerdict } from "../../../api/annotation";
import type {
  BaselineItem,
  NlGateCheck,
  NlLink,
  NlLinkOrigin,
  NlProposal,
  TermBrief,
} from "../../../api/types";
import { Button, cx, IconButton, uiStyles as u } from "../../../components/ui";
import { t } from "../../../i18n/zh";
import { annotatorLabel } from "../../../lib/annotators";
import { wordDiff } from "../../../lib/conflictDiff";
import { useDisplayName } from "../../../lib/displayName";
import type { DraftEntry } from "../../../lib/draft";
import { formatCount } from "../../../lib/format";
import { modLabel } from "../../../lib/keys";
import { addLink, type LinkNode, linkTree, shiftLinks, trimSpan } from "../../../lib/nlLinks";
import { shortSha } from "../../../lib/prompts";
import { lookTerm } from "../../../lib/termCache";
import s from "./Annotate.module.css";

export const NL_DEBOUNCE_MS = 400;
/** 「n 条链接已失效」显示的时长 */
const DROPPED_NOTICE_MS = 6000;

const ORIGIN_CLASS: Record<NlLinkOrigin, string | undefined> = {
  model: s.linkModel,
  surface: s.linkSurface,
  human: s.linkHuman,
};

const ORIGIN_ICON: Record<NlLinkOrigin, typeof Bot> = {
  model: Bot,
  surface: Type,
  human: User,
};

/** 按链接切分的文字：每条链接一个带下划线的 span（线型按 origin），嵌套的链接在里面 */
export function LinkedText({
  nodes,
  active,
}: {
  nodes: readonly LinkNode[];
  active: number | null;
}): ReactNode {
  return nodes.map((n) =>
    n.kind === "text" ? (
      n.text
    ) : (
      <span
        key={`l${n.index}`}
        className={cx(s.link, ORIGIN_CLASS[n.link.origin], n.index === active && s.linkActive)}
        data-link={n.index}
        data-origin={n.link.origin}
        data-active={n.index === active || undefined}
      >
        <LinkedText nodes={n.children} active={active} />
      </span>
    ),
  );
}

export function NlEditor({
  value,
  links,
  tags,
  items,
  terms,
  onText,
  onEdit,
  onLinks,
  onUndo,
  onHighlightItem,
  onEscape,
}: {
  value: string;
  links: readonly NlLink[];
  tags: readonly string[];
  items: readonly BaselineItem[];
  terms: ReadonlyMap<string, TermBrief>;
  /** 输入法组合期间的文字与随之平移的链接：不记撤销步 */
  onText: (text: string, links: NlLink[]) => void;
  /**
   * 文字改动与随之平移的链接，记为一步撤销，撤销回到 before（组合开始前或上一次的文字与链接）；
   * dropped 为失效的链接数
   */
  onEdit: (
    text: string,
    links: NlLink[],
    dropped: number,
    before: { text: string; links: readonly NlLink[] },
  ) => void;
  onLinks: (links: NlLink[]) => void;
  /** 撤销上一步（恢复失效的链接） */
  onUndo: () => void;
  onHighlightItem: (id: string | null) => void;
  onEscape: () => void;
}) {
  const ids = useId();
  const area = useRef<HTMLTextAreaElement>(null);
  const mirror = useRef<HTMLDivElement>(null);
  const [debounced, setDebounced] = useState(value);
  useEffect(() => {
    const id = setTimeout(() => setDebounced(value), NL_DEBOUNCE_MS);
    return () => clearTimeout(id);
  }, [value]);
  const verdict = useNlVerdict(debounced.trim());
  const v = debounced.trim() ? verdict.data : undefined;

  // 上一步的文字与链接（组合期间停在组合开始前）
  const base = useRef<{ text: string; links: readonly NlLink[] }>({ text: value, links });
  const composing = useRef(false);
  useLayoutEffect(() => {
    if (!composing.current) base.current = { text: value, links };
  }, [value, links]);

  const [selection, setSelection] = useState<[number, number] | null>(null);
  const [active, setActive] = useState<number | null>(null);
  const [dropped, setDropped] = useState<number | null>(null);
  useEffect(() => {
    if (dropped === null) return;
    const id = setTimeout(() => setDropped(null), DROPPED_NOTICE_MS);
    return () => clearTimeout(id);
  }, [dropped]);
  const [picker, setPicker] = useState<[number, number] | null>(null);

  const commit = (next: string, caret: number | undefined) => {
    // 选择器针对的是改动之前的选区
    setPicker(null);
    const before = base.current;
    if (next === before.text) {
      // 组合被取消（文字回到组合开始前）：恢复，不记撤销步
      onText(next, [...before.links]);
      return;
    }
    const r = shiftLinks(before.text, next, before.links, caret);
    base.current = { text: next, links: r.links };
    setDropped(r.dropped > 0 ? r.dropped : null);
    onEdit(next, r.links, r.dropped, before);
  };

  // 镜像层叠在 textarea 的内边距盒上（不含边框与滚动条）：同宽、同内边距，换行一致；同滚动
  const syncMirror = () => {
    const a = area.current;
    const m = mirror.current;
    if (!a || !m) return;
    m.style.left = `${a.offsetLeft + a.clientLeft}px`;
    m.style.top = `${a.offsetTop + a.clientTop}px`;
    m.style.width = `${a.clientWidth}px`;
    m.style.height = `${a.clientHeight}px`;
    m.scrollTop = a.scrollTop;
  };
  useLayoutEffect(syncMirror);
  useEffect(() => {
    const a = area.current;
    if (!a) return;
    const ro = new ResizeObserver(syncMirror);
    ro.observe(a);
    return () => ro.disconnect();
  });

  const nodes = linkTree(value, links);
  const span = selection ? trimSpan(value, selection[0], selection[1]) : null;
  const display = useDisplayName();
  const quote = (l: NlLink) => value.slice(l.span[0] ?? 0, l.span[1] ?? 0);

  const hover = (i: number | null) => {
    setActive(i);
    onHighlightItem(i === null ? null : (links[i]?.item ?? null));
  };
  // 离开（换图、切换模式）时不留下画布上的高亮
  const highlight = useRef(onHighlightItem);
  highlight.current = onHighlightItem;
  useEffect(() => () => highlight.current(null), []);

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onEscape();
      return;
    }
    // 刚有链接失效：Ctrl/⌘+Z 撤销这一步（连同链接），而不是 textarea 自己的撤销
    if (
      dropped !== null &&
      (e.ctrlKey || e.metaKey) &&
      !e.shiftKey &&
      !e.altKey &&
      e.key.toLowerCase() === "z"
    ) {
      e.preventDefault();
      e.stopPropagation();
      setDropped(null);
      onUndo();
    }
  };

  return (
    <section className={s.section} aria-labelledby={`${ids}-title`}>
      <header className={s.sectionHeader}>
        <h3 id={`${ids}-title`} className={s.sectionTitle}>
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
        <span className={s.spacer} />
        <Button
          size="sm"
          variant="ghost"
          icon={<Link2 />}
          disabled={span === null || value === ""}
          aria-expanded={picker !== null}
          aria-controls={picker ? `${ids}-picker` : undefined}
          onPointerDown={(e) => e.preventDefault()}
          onClick={() => setPicker(picker ? null : span)}
        >
          {t.nlLinks.link}
        </Button>
      </header>
      <div className={s.nlWrap}>
        <div ref={mirror} className={s.nlMirror} aria-hidden="true">
          <LinkedText nodes={nodes} active={active} />
          {/* 末尾的换行在 textarea 中占一行 */}
          {"​"}
        </div>
        <textarea
          ref={area}
          className={cx(u.input, s.nl)}
          aria-label={t.review.nlInput}
          value={value}
          rows={4}
          maxLength={10000}
          spellCheck={false}
          onScroll={syncMirror}
          onSelect={(e) => {
            const a = e.currentTarget;
            setSelection([a.selectionStart, a.selectionEnd]);
          }}
          onCompositionStart={() => {
            composing.current = true;
          }}
          onCompositionEnd={(e) => {
            composing.current = false;
            commit(e.currentTarget.value, e.currentTarget.selectionEnd);
          }}
          onChange={(e) => {
            const next = e.target.value;
            if (composing.current) {
              onText(next, shiftLinks(base.current.text, next, base.current.links).links);
            } else if (next !== base.current.text) {
              commit(next, e.target.selectionEnd);
            }
          }}
          onKeyDown={onKeyDown}
        />
      </div>
      {dropped !== null ? (
        <div className={s.nlNotice} role="status">
          <span>{t.nlLinks.dropped(dropped)}</span>
          <Button
            size="sm"
            variant="ghost"
            icon={<Undo2 />}
            kbd={`${modLabel} Z`}
            onClick={() => {
              setDropped(null);
              onUndo();
              area.current?.focus();
            }}
          >
            {t.nlLinks.undo}
          </Button>
        </div>
      ) : null}
      {picker ? (
        <LinkPicker
          id={`${ids}-picker`}
          text={value.slice(picker[0], picker[1])}
          tags={tags}
          items={items}
          terms={terms}
          onCancel={() => {
            setPicker(null);
            area.current?.focus();
            area.current?.setSelectionRange(picker[0], picker[1]);
          }}
          onAdd={(termNames, item) => {
            const r = addLink(links, picker, termNames, item);
            if (!r.ok) return r.reason;
            onLinks(r.links);
            setPicker(null);
            area.current?.focus();
            area.current?.setSelectionRange(picker[1], picker[1]);
            return null;
          }}
        />
      ) : null}
      {links.length > 0 ? (
        <div className={s.linkSection}>
          <h4 id={`${ids}-links`} className={s.linkTitle}>
            {t.nlLinks.title} <span className={s.count}>{t.nlLinks.count(links.length)}</span>
          </h4>
          <ul className={s.linkList} aria-labelledby={`${ids}-links`}>
            {links.map((l, i) => {
              const Icon = ORIGIN_ICON[l.origin];
              const itemIndex = l.item === null ? -1 : items.findIndex((it) => it.id === l.item);
              const item = items[itemIndex];
              return (
                <li
                  // 链接没有稳定的 id：区间唯一
                  key={`${l.span[0]}-${l.span[1]}`}
                  className={cx(s.linkRow, i === active && s.linkRowActive)}
                  data-link-row={i}
                  onPointerEnter={() => hover(i)}
                  onPointerLeave={() => hover(null)}
                  onFocus={() => hover(i)}
                  onBlur={() => hover(null)}
                >
                  <span
                    className={s.linkOrigin}
                    role="img"
                    aria-label={t.nlLinks.origin[l.origin]}
                    title={t.nlLinks.origin[l.origin]}
                  >
                    <Icon aria-hidden="true" />
                  </span>
                  <span className={s.linkQuote}>“{quote(l)}”</span>
                  <span className={s.linkArrow} aria-hidden="true">
                    →
                  </span>
                  <span className={s.linkTargets}>
                    {l.terms.map((name) => {
                      const missing = !tags.includes(name);
                      return (
                        <span
                          key={name}
                          className={cx(s.linkTerm, missing && s.linkTermMissing)}
                          title={missing ? t.nlLinks.notInTags : undefined}
                        >
                          {display(lookTerm(name, terms))}
                          {missing ? (
                            <span className="visually-hidden">{` · ${t.nlLinks.notInTags}`}</span>
                          ) : null}
                        </span>
                      );
                    })}
                    {l.item !== null ? (
                      item ? (
                        <span className={s.linkItem} data-label={item.label}>
                          {t.nlLinks.itemBadge(itemIndex + 1, t.itemLabel[item.label])}
                        </span>
                      ) : (
                        <span className={cx(s.linkItem, s.linkTermMissing)}>
                          {t.nlLinks.itemMissing}
                        </span>
                      )
                    ) : null}
                  </span>
                  <button
                    type="button"
                    className={s.linkDelete}
                    aria-label={t.nlLinks.remove(quote(l))}
                    title={t.nlLinks.remove(quote(l))}
                    onClick={() => {
                      hover(null);
                      onLinks(links.filter((_, j) => j !== i));
                    }}
                  >
                    <Trash2 aria-hidden="true" />
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      ) : null}
    </section>
  );
}

/** 选中文字之后的链接选择：草稿中的词条（可以多选）与条目（至多一个） */
function LinkPicker({
  id,
  text,
  tags,
  items,
  terms,
  onCancel,
  onAdd,
}: {
  id: string;
  text: string;
  tags: readonly string[];
  items: readonly BaselineItem[];
  terms: ReadonlyMap<string, TermBrief>;
  onCancel: () => void;
  /** 返回拒绝的原因，成功时为 null */
  onAdd: (terms: string[], item: string | null) => "crossing" | "empty" | "full" | null;
}) {
  const display = useDisplayName();
  const [filter, setFilter] = useState("");
  const [picked, setPicked] = useState<string[]>([]);
  const [item, setItem] = useState<string | null>(null);
  const [error, setError] = useState<"crossing" | "empty" | "full" | null>(null);
  const shown = tags.filter((n) => {
    const q = filter.trim().toLowerCase();
    return (
      !q || n.toLowerCase().includes(q) || display(lookTerm(n, terms)).toLowerCase().includes(q)
    );
  });
  const add = () => setError(onAdd(picked, item));
  return (
    <fieldset
      id={id}
      className={s.linkPicker}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          onCancel();
        } else if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
          e.preventDefault();
          e.stopPropagation();
          add();
        }
      }}
    >
      <legend className={s.linkPickerTitle}>{t.nlLinks.linkSelection(text)}</legend>
      <fieldset className={s.linkPickerGroup}>
        <legend className={s.linkPickerLegend}>{t.nlLinks.terms}</legend>
        {tags.length > 8 ? (
          <input
            className={cx(u.input, s.linkPickerFilter)}
            aria-label={t.nlLinks.termsFilter}
            placeholder={t.nlLinks.termsFilter}
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          />
        ) : null}
        {tags.length === 0 ? <span className={s.count}>{t.nlLinks.noTerms}</span> : null}
        <div className={s.linkPickerOptions}>
          {shown.map((n) => (
            <label key={n} className={s.linkPickerOption}>
              <input
                type="checkbox"
                className={u.checkbox}
                checked={picked.includes(n)}
                onChange={(e) => {
                  setError(null);
                  setPicked((p) => (e.target.checked ? [...p, n] : p.filter((x) => x !== n)));
                }}
              />
              {display(lookTerm(n, terms))}
            </label>
          ))}
        </div>
      </fieldset>
      {items.length > 0 ? (
        <fieldset className={s.linkPickerGroup}>
          <legend className={s.linkPickerLegend}>{t.nlLinks.item}</legend>
          <div className={s.linkPickerOptions}>
            {[null, ...items].map((it, i) => (
              <label key={it?.id ?? "none"} className={s.linkPickerOption}>
                <input
                  type="radio"
                  name={`${id}-item`}
                  checked={item === (it?.id ?? null)}
                  onChange={() => {
                    setError(null);
                    setItem(it?.id ?? null);
                  }}
                />
                {it ? (
                  <>
                    {t.nlLinks.itemBadge(i, t.itemLabel[it.label])}
                    {it.text ? <span className={s.count}>{it.text}</span> : null}
                  </>
                ) : (
                  t.nlLinks.noItem
                )}
              </label>
            ))}
          </div>
        </fieldset>
      ) : null}
      {error ? (
        <div className={s.linkPickerError} role="alert">
          {t.nlLinks[error]}
        </div>
      ) : null}
      <div className={s.linkPickerActions}>
        <Button size="sm" onClick={onCancel}>
          {t.nlLinks.cancel}
        </Button>
        <Button
          size="sm"
          variant="primary"
          disabled={picked.length === 0 && item === null}
          onClick={add}
        >
          {t.nlLinks.add}
        </Button>
      </div>
    </fieldset>
  );
}

// ---------- NL 提议 ----------

function fmt(name: string, v: number | null): string {
  if (v === null) return t.common.none;
  return name === "length" ? formatCount(v) : v.toFixed(2);
}

export function NlProposalCard({
  entry,
  proposal,
  current,
  terms,
  onAccept,
  onReject,
  onCalls,
}: {
  entry: DraftEntry & { kind: "nl" };
  proposal: NlProposal | null;
  /** 草稿中当前的 NL */
  current: string | null;
  terms: ReadonlyMap<string, TermBrief>;
  onAccept: () => void;
  onReject: () => void;
  /** 打开产生这条提议的调用记录（远程提供方的提议） */
  onCalls?: () => void;
}) {
  const ids = useId();
  const annotators = useAnnotators();
  const display = useDisplayName();
  const a = annotators.data?.find((x) => x.provider === entry.provider);
  const provider = annotatorLabel(a ?? { provider: entry.provider, model: null });
  const sig = proposal?.signals ?? null;
  // 生成时所用的提示词：预设已被删除（名称为 null）时以正文哈希的前 8 位代替名称；旧的提议没有这个字段
  const prompt = proposal?.prompt;
  const failed = sig?.gate.checks.filter((c) => !c.passed) ?? [];
  const drop = sig?.links_dropped;
  const dropTotal = drop ? drop.unaligned + drop.unresolved + drop.crossing : 0;
  const nodes = linkTree(entry.entry.nl, entry.entry.nl_links);
  // 差异随 NL 的输入重新计算：推迟到输入之后，不阻塞键入
  const cur = useDeferredValue(current?.trim() ?? "");
  const proposed = entry.entry.nl;
  const diff = useMemo(() => (cur ? wordDiff(cur, proposed) : null), [cur, proposed]);
  const checkText = (c: NlGateCheck) =>
    c.name === "english"
      ? t.nlProposal.gateCheck.english
      : t.nlProposal.checkFailed(
          t.nlProposal.gateCheck[c.name],
          fmt(c.name, c.value),
          c.min !== null && c.value !== null && c.value < c.min
            ? t.nlProposal.below(fmt(c.name, c.min))
            : t.nlProposal.above(fmt(c.name, c.max)),
        );
  return (
    <section className={s.proposalCard} aria-labelledby={`${ids}-title`} data-proposal="nl">
      <header className={s.proposalHead}>
        <h4 id={`${ids}-title`} className={s.proposalTitle}>
          {t.nlProposal.title}
        </h4>
        <span className={s.proposalProvider}>{provider}</span>
        {onCalls ? (
          <IconButton
            size="sm"
            label={t.nlProposal.calls}
            className={s.proposalCalls}
            onClick={onCalls}
          >
            <ScrollText />
          </IconButton>
        ) : null}
      </header>
      {prompt ? (
        <div className={s.proposalPrompt} data-prompt={prompt.preset}>
          <span className={s.proposalPromptLabel}>{t.nlProposal.prompt}</span>
          <span
            className={s.proposalPromptValue}
            title={`${prompt.sha256} · ${prompt.prompt_version}`}
          >
            {t.nlProposal.promptLabel(prompt.name ?? shortSha(prompt.sha256), prompt.version)}
          </span>
        </div>
      ) : null}
      {sig ? (
        <div className={s.gateRow}>
          <span id={`${ids}-gate`} className={s.gateLabel}>
            {t.nlProposal.gate}
          </span>
          <ul className={s.gateChecks} aria-labelledby={`${ids}-gate`} data-gate={sig.gate.passed}>
            {sig.gate.passed || failed.length === 0 ? (
              <li className={cx(s.gate, !sig.gate.passed && s.gateFailed)}>
                {sig.gate.passed ? <Check aria-hidden="true" /> : <X aria-hidden="true" />}
                {sig.gate.passed ? t.nlProposal.gatePassed : t.nlProposal.gateFailed}
              </li>
            ) : (
              failed.map((c) => (
                <li key={c.name} className={cx(s.gate, s.gateFailed)}>
                  <X aria-hidden="true" />
                  {t.nlProposal.failedCheck(checkText(c))}
                </li>
              ))
            )}
          </ul>
        </div>
      ) : null}
      {sig ? (
        <div className={s.proposalStats}>
          {t.nlProposal.links(entry.entry.nl_links.length)}
          {dropTotal > 0 && drop
            ? ` · ${t.nlProposal.dropped(dropTotal)}（${t.nlProposal.droppedKinds(
                drop.unaligned,
                drop.unresolved,
                drop.crossing,
              )}）`
            : null}
        </div>
      ) : null}
      <div className={s.proposalNl} data-proposed-nl>
        <span className="visually-hidden">{`${t.nlProposal.proposed}：`}</span>
        <LinkedText nodes={nodes} active={null} />
      </div>
      {diff ? (
        <div className={s.proposalDiff}>
          <span className={s.proposalSub}>{t.nlProposal.diff}</span>
          <div className={s.proposalNl} data-diff>
            {diff.map((p, i) =>
              p.op === "keep" ? (
                // biome-ignore lint/suspicious/noArrayIndexKey: 差异片段按顺序，没有其它标识
                <span key={i}>{p.text}</span>
              ) : p.op === "remove" ? (
                // biome-ignore lint/suspicious/noArrayIndexKey: 同上
                <del key={i} className={s.diffDel}>
                  <span className="visually-hidden">{`${t.nlProposal.removed}：`}</span>
                  {p.text}
                </del>
              ) : (
                // biome-ignore lint/suspicious/noArrayIndexKey: 同上
                <ins key={i} className={s.diffIns}>
                  <span className="visually-hidden">{`${t.nlProposal.added}：`}</span>
                  {p.text}
                </ins>
              ),
            )}
          </div>
        </div>
      ) : null}
      {sig && sig.disagreements_outside_base.length > 0 ? (
        <div className={s.outside}>
          <span className={s.outsideTitle}>{t.nlProposal.outside}</span>
          <ul className={s.outsideList}>
            {sig.disagreements_outside_base.map((d) => (
              <li key={d.term}>
                <span className={s.outsideTerm}>{display(lookTerm(d.term, terms))}</span>
                <span className={s.outsideReason}>{d.reason}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      <div className={s.proposalActions}>
        <Button size="sm" icon={<X />} onClick={onReject}>
          {t.nlProposal.reject}
        </Button>
        <Button size="sm" variant="primary" icon={<Check />} onClick={onAccept}>
          {t.nlProposal.accept}
        </Button>
      </div>
    </section>
  );
}
