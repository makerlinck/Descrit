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
