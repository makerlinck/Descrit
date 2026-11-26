// 补全的合并（plan §4.4）：资源库词条在前；补全范围放宽时，参考建议列在其后，按参考词库分组；
// library_term 非空的参考建议并入对应的资源库词条（资源库结果中已有时不重复列出，没有时作为资源库词条列出）；
// 对应的资源库词条已弃用时不列出（不经由参考建议把已弃用的词条加回来）。
import type { ReferenceTermMatch, TermBrief, TermMatch } from "../api/types";

export type CompletionItem =
  | { kind: "term"; term: TermMatch | TermBrief; via: ReferenceTermMatch | null }
  | { kind: "reference"; ref: ReferenceTermMatch };

export function mergeSuggestions(
  library: readonly TermMatch[],
  refs: readonly ReferenceTermMatch[],
): CompletionItem[] {
  const out: CompletionItem[] = library.map((term) => ({ kind: "term", term, via: null }));
  const seen = new Set(library.map((t) => t.term_id));
  const groups = new Map<string, ReferenceTermMatch[]>();
  for (const r of refs) {
    if (r.library_term) {
      if (r.library_term.deprecated || seen.has(r.library_term.term_id)) continue;
      seen.add(r.library_term.term_id);
      out.push({ kind: "term", term: r.library_term, via: r });
      continue;
    }
    const g = groups.get(r.vocabulary_id) ?? [];
    g.push(r);
    groups.set(r.vocabulary_id, g);
  }
  // 参考词库按建议中第一次出现的顺序（服务端按前缀 / 包含与次数排序，同一名称取优先的参考词库）
  for (const g of groups.values()) for (const ref of g) out.push({ kind: "reference", ref });
  return out;
}
