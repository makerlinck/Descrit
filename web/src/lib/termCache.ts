// 词条信息的会话缓存：名称 → 分类与特征。基准中的词条信息以服务端（Baseline.terms）为准；
// 本地刚加入、尚未提交的词条，取自动补全、解析与新建的结果。
import type { TermBrief, TermCategory, TermTrait } from "../api/types";

export interface TermLook {
  term_id: number;
  name: string;
  category: TermCategory;
  traits: TermTrait[];
  /** 已弃用（M2b）：chip 带「弃」小标，菜单中可以替换为替代词条 */
  deprecated: boolean;
}

const cache = new Map<string, TermLook>();

export const termCache = {
  set(name: string, b: TermBrief | TermLook) {
    cache.set(name, {
      term_id: b.term_id,
      name: b.name,
      category: b.category,
      traits: [...b.traits],
      deprecated: b.deprecated,
    });
    if (cache.size > 5000) {
      const first = cache.keys().next().value;
      if (first !== undefined) cache.delete(first);
    }
  },
  get(name: string): TermLook | undefined {
    return cache.get(name);
  },
  reset() {
    cache.clear();
  },
};

/** 名称的显示信息：先看基准给出的，再看缓存；都没有时按 fallback（提议条目的分类）或 unknown */
export function lookTerm(
  name: string,
  fromBaseline: ReadonlyMap<string, TermBrief>,
  fallback?: TermCategory,
): TermLook {
  const b = fromBaseline.get(name) ?? cache.get(name);
  if (b) {
    return {
      term_id: b.term_id,
      name,
      category: b.category,
      traits: [...b.traits],
      deprecated: b.deprecated,
    };
  }
  return { term_id: 0, name, category: fallback ?? "unknown", traits: [], deprecated: false };
}
