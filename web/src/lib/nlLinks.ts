// NL 的片段链接（NlLink）：区间以 UTF-16 码元计，与浏览器中字符串的下标一致。
import type { NlLink } from "../api/types";

/** 区间排序：start 升序、end 降序（包含者在被包含者之前） */
export function compareLinks(a: NlLink, b: NlLink): number {
  return (a.span[0] ?? 0) - (b.span[0] ?? 0) || (b.span[1] ?? 0) - (a.span[1] ?? 0);
}

/**
 * 按服务端的规范化整理链接（比较用）：nl 为空时没有链接；区间按 nl 开头去掉的空白前移；
 * 词条排序；按 (start 升序, end 降序) 排序。键的顺序固定，比较不受对象构造方式影响。
 */
export function normalizedLinks(nl: string | null, links: readonly NlLink[]): NlLink[] {
  if (nl === null || nl.trim() === "") return [];
  const lead = nl.length - nl.trimStart().length;
  return links
    .map((l) => ({
      span: [(l.span[0] ?? 0) - lead, (l.span[1] ?? 0) - lead],
      terms: [...l.terms].sort(),
      item: l.item,
      origin: l.origin,
    }))
    .sort(compareLinks);
}

/**
 * 保存时实际提交的链接：词条只留仍在 tags 中的，item 指向已不存在的条目时置为 null，
 * 两者都空的链接去掉（服务端不替人工提交做这种级联）。
 */
export function effectiveLinks(
  links: readonly NlLink[],
  tags: readonly string[],
  itemIds: readonly string[],
): NlLink[] {
  const tagSet = new Set(tags);
  const ids = new Set(itemIds);
  return links.flatMap((l) => {
    const terms = l.terms.filter((t) => tagSet.has(t));
    const item = l.item !== null && ids.has(l.item) ? l.item : null;
    if (terms.length === 0 && item === null) return [];
    return [terms.length === l.terms.length && item === l.item ? l : { ...l, terms, item }];
  });
}

/**
 * 去掉 nl 首尾空白之后的链接：区间按开头去掉的长度前移，落在去掉的空白中的链接去掉。
 * nl 为空时没有链接。
 */
export function trimLinks(nl: string | null, links: readonly NlLink[]): NlLink[] {
  if (nl === null) return [];
  const trimmed = nl.trim();
  if (trimmed === "") return [];
  const lead = nl.length - nl.trimStart().length;
  return links.flatMap((l) => {
    const start = (l.span[0] ?? 0) - lead;
    const end = (l.span[1] ?? 0) - lead;
    if (start < 0 || end > trimmed.length || start >= end) return [];
    return [lead === 0 ? l : { ...l, span: [start, end] }];
  });
}

// ---------- 编辑时平移 ----------

const isHigh = (c: number) => c >= 0xd800 && c <= 0xdbff;
const isLow = (c: number) => c >= 0xdc00 && c <= 0xdfff;

/** 改动区间：旧文字中的 [start, oldEnd) 换成了新文字中的 [start, newEnd) */
export interface TextChange {
  start: number;
  oldEnd: number;
  newEnd: number;
}

/**
 * 两段文字之间的改动区间：公共前缀与公共后缀之外的部分，边界不切开代理对。
 * caret 为改动之后的光标位置（改动在新文字中的终点）：重复的字符使公共前缀把改动推到光标之后时，
 * 按光标把改动往前挪（例如在 "aa" 的开头再输入一个 a）。
 */
export function changedRange(prev: string, next: string, caret?: number): TextChange | null {
  if (prev === next) return null;
  const min = Math.min(prev.length, next.length);
  let p = 0;
  while (p < min && prev.charCodeAt(p) === next.charCodeAt(p)) p += 1;
  let q = 0;
  while (
    q < min - p &&
    prev.charCodeAt(prev.length - 1 - q) === next.charCodeAt(next.length - 1 - q)
  ) {
    q += 1;
  }
  if (caret !== undefined && caret >= 0 && caret < next.length - q) {
    const d = Math.min(next.length - q - caret, p);
    // 往前挪 d：挪进后缀的 d 个码元在两边必须相同
    if (
      d > 0 &&
      prev.slice(prev.length - q - d, prev.length - q) ===
        next.slice(next.length - q - d, next.length - q)
    ) {
      p -= d;
      q += d;
    }
  }
  if (p > 0 && isHigh(prev.charCodeAt(p - 1))) p -= 1;
  if (q > 0 && isLow(prev.charCodeAt(prev.length - q))) q -= 1;
  return { start: p, oldEnd: prev.length - q, newEnd: next.length - q };
}

/**
 * 文字改动之后的链接：改动区间之前的不变，之后的平移，与改动区间相交的丢弃。
 * 正好插在链接起点的算在链接之前（链接平移），插在链接终点的不扩展链接。
 */
export function shiftLinks(
  prev: string,
  next: string,
  links: readonly NlLink[],
  caret?: number,
): { links: NlLink[]; dropped: number } {
  const ch = changedRange(prev, next, caret);
  if (!ch) return { links: [...links], dropped: 0 };
  const delta = ch.newEnd - ch.oldEnd;
  let dropped = 0;
  const out: NlLink[] = [];
  for (const l of links) {
    const s = l.span[0] ?? 0;
    const e = l.span[1] ?? 0;
    if (e <= ch.start) out.push(l);
    else if (s >= ch.oldEnd) out.push({ ...l, span: [s + delta, e + delta] });
    else dropped += 1;
  }
  return { links: out, dropped };
}

// ---------- 添加 ----------

export const MAX_LINKS = 300;
export const MAX_LINK_TERMS = 16;

/** 两个区间部分交叉（相交但互不包含） */
export function spansCross(a: readonly number[], b: readonly number[]): boolean {
  const [as = 0, ae = 0] = a;
  const [bs = 0, be = 0] = b;
  return (as < bs && bs < ae && ae < be) || (bs < as && as < be && be < ae);
}

export type AddLinkResult =
  | { ok: true; links: NlLink[] }
  | { ok: false; reason: "crossing" | "empty" | "full" };

/**
 * 人工添加一条链接（origin = human）。与已有链接部分交叉时拒绝；区间与已有的完全相同时合并到那一条
 * （词条取并集，条目取新选的，origin 改为 human）。
 */
export function addLink(
  links: readonly NlLink[],
  span: [number, number],
  terms: readonly string[],
  item: string | null,
): AddLinkResult {
  if (span[0] >= span[1] || (terms.length === 0 && item === null)) {
    return { ok: false, reason: "empty" };
  }
  if (links.some((l) => spansCross(l.span, span))) return { ok: false, reason: "crossing" };
  const same = links.findIndex((l) => l.span[0] === span[0] && l.span[1] === span[1]);
  if (same >= 0) {
    const old = links[same] as NlLink;
    const merged: NlLink = {
      span: [...span],
      terms: [...new Set([...old.terms, ...terms])].slice(0, MAX_LINK_TERMS),
      item: item ?? old.item,
      origin: "human",
    };
    return { ok: true, links: links.map((l, i) => (i === same ? merged : l)) };
  }
  if (links.length >= MAX_LINKS) return { ok: false, reason: "full" };
  const link: NlLink = {
    span: [...span],
    terms: [...new Set(terms)].slice(0, MAX_LINK_TERMS),
    item,
    origin: "human",
  };
  return { ok: true, links: [...links, link].sort(compareLinks) };
}

/** 选区去掉两端空白后的区间；为空时 null */
export function trimSpan(text: string, start: number, end: number): [number, number] | null {
  let s = Math.max(0, Math.min(start, end));
  let e = Math.min(text.length, Math.max(start, end));
  while (s < e && /\s/.test(text[s] ?? "")) s += 1;
  while (e > s && /\s/.test(text[e - 1] ?? "")) e -= 1;
  return s < e ? [s, e] : null;
}

// ---------- 高亮 ----------

export type LinkNode =
  | { kind: "text"; text: string; start: number }
  | { kind: "link"; index: number; link: NlLink; children: LinkNode[] };

/**
 * 按链接切分文字，嵌套的链接成为子节点（区间按 (start 升序, end 降序) 处理）。超出文字、空的或与前面的
 * 链接交叉的链接不画。index 为链接在输入数组中的下标。
 */
export function linkTree(text: string, links: readonly NlLink[]): LinkNode[] {
  const order = links
    .map((link, index) => ({ link, index, s: link.span[0] ?? 0, e: link.span[1] ?? 0 }))
    .filter((x) => x.s >= 0 && x.s < x.e && x.e <= text.length)
    .sort((a, b) => a.s - b.s || b.e - a.e);
  const root: LinkNode[] = [];
  const stack: { node: LinkNode & { kind: "link" }; e: number }[] = [];
  let pos = 0;
  const top = () => stack[stack.length - 1];
  const target = () => top()?.node.children ?? root;
  const emit = (to: number) => {
    if (to > pos) target().push({ kind: "text", text: text.slice(pos, to), start: pos });
    pos = Math.max(pos, to);
  };
  // 关闭所有在 upTo 之前（含）结束的链接
  const close = (upTo: number) => {
    for (let t = top(); t && t.e <= upTo; t = top()) {
      emit(t.e);
      stack.pop();
    }
  };
  for (const x of order) {
    close(x.s);
    const parent = top();
    // 与外层或前面已关闭的链接交叉：不画
    if ((parent && x.e > parent.e) || x.s < pos) continue;
    emit(x.s);
    const node: LinkNode & { kind: "link" } = {
      kind: "link",
      index: x.index,
      link: x.link,
      children: [],
    };
    target().push(node);
    stack.push({ node, e: x.e });
  }
  close(Number.POSITIVE_INFINITY);
  emit(text.length);
  return root;
}
