// 冲突横幅的差异（M2a 遗留）：服务端最新基准与本地草稿之间的差异。
// 词条按「服务端有、本地没有」与「本地有、服务端没有」列出；分级变化；NL 是否不同；区域条目的增 / 删 / 改数量。
// 用户据此选择「载入最新」或「基于最新提交 / 继续」。比较按服务端的规范化规则（与抽检标签共用）。
import type { BaselineContent, Rating } from "../api/types";
import { normalizeContent } from "./batchLabel";

export interface ConflictDiff {
  /** 服务端有、本地没有的词条 */
  serverOnly: string[];
  /** 本地有、服务端没有的词条 */
  localOnly: string[];
  rating: { server: Rating | null; local: Rating | null } | null;
  nl: { server: string | null; local: string | null } | null;
  /** 区域条目：服务端新增（本地没有）、本地新增（服务端没有）、两边都有但不同 */
  items: { serverOnly: number; localOnly: number; changed: number };
  /** 没有任何差异 */
  same: boolean;
}

export function conflictDiff(server: BaselineContent, local: BaselineContent): ConflictDiff {
  const a = normalizeContent(server);
  const b = normalizeContent(local);
  const serverOnly = a.tags.filter((x) => !b.tags.includes(x));
  const localOnly = b.tags.filter((x) => !a.tags.includes(x));
  const rating = a.rating === b.rating ? null : { server: a.rating, local: b.rating };
  const nl = a.nl === b.nl ? null : { server: a.nl, local: b.nl };
  const byId = (c: BaselineContent) => new Map(c.items.map((it) => [it.id, JSON.stringify(it)]));
  const ai = byId(a);
  const bi = byId(b);
  let sOnly = 0;
  let lOnly = 0;
  let changed = 0;
  for (const [id, v] of ai) {
    const w = bi.get(id);
    if (w === undefined) sOnly += 1;
    else if (w !== v) changed += 1;
  }
  for (const id of bi.keys()) if (!ai.has(id)) lOnly += 1;
  const items = { serverOnly: sOnly, localOnly: lOnly, changed };
  const tagOrder = a.tags.join("\u0000") !== b.tags.join("\u0000");
  return {
    serverOnly,
    localOnly,
    rating,
    nl,
    items,
    same:
      !tagOrder &&
      serverOnly.length === 0 &&
      localOnly.length === 0 &&
      rating === null &&
      nl === null &&
      sOnly + lOnly + changed === 0,
  };
}

export type WordDiffPart = { op: "keep" | "add" | "remove"; text: string };

/** 按词的差异的上限：去掉公共的首尾之后，两边词数之积超过它时中间整段替换 */
const WORD_DIFF_CELLS = 2_000_000;

/**
 * 两段文字按词（连同其后的空白）的差异：先去掉公共的开头与结尾，中间求最长公共子序列；删除在前、
 * 加入在后；相邻的同类片段合并。保留的片段用新文字中的写法。中间部分过长时退化为整段删除与加入。
 */
export function wordDiff(from: string, to: string): WordDiffPart[] {
  const split = (s: string) => s.match(/\S+\s*|\s+/g) ?? [];
  const a = split(from);
  const b = split(to);
  // 比较时忽略词后的空白
  const ka = a.map((x) => x.trimEnd());
  const kb = b.map((x) => x.trimEnd());
  const parts: WordDiffPart[] = [];
  const push = (op: WordDiffPart["op"], text: string) => {
    if (!text) return;
    const last = parts[parts.length - 1];
    if (last && last.op === op) last.text += text;
    else parts.push({ op, text });
  };
  let pre = 0;
  while (pre < a.length && pre < b.length && ka[pre] === kb[pre]) pre += 1;
  let suf = 0;
  while (
    suf < a.length - pre &&
    suf < b.length - pre &&
    ka[a.length - 1 - suf] === kb[b.length - 1 - suf]
  ) {
    suf += 1;
  }
  push("keep", b.slice(0, pre).join(""));
  const n = a.length - pre - suf;
  const m = b.length - pre - suf;
  if (n * m > WORD_DIFF_CELLS) {
    push("remove", a.slice(pre, pre + n).join(""));
    push("add", b.slice(pre, pre + m).join(""));
  } else {
    // lcs[i][j]：a 中间部分从 i 起与 b 中间部分从 j 起的最长公共子序列长度
    const w = m + 1;
    const lcs = new Uint32Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i -= 1) {
      for (let j = m - 1; j >= 0; j -= 1) {
        lcs[i * w + j] =
          ka[pre + i] === kb[pre + j]
            ? (lcs[(i + 1) * w + j + 1] ?? 0) + 1
            : Math.max(lcs[(i + 1) * w + j] ?? 0, lcs[i * w + j + 1] ?? 0);
      }
    }
    let i = 0;
    let j = 0;
    while (i < n || j < m) {
      if (i < n && j < m && ka[pre + i] === kb[pre + j]) {
        push("keep", b[pre + j] ?? "");
        i += 1;
        j += 1;
      } else if (j >= m || (i < n && (lcs[(i + 1) * w + j] ?? 0) >= (lcs[i * w + j + 1] ?? 0))) {
        push("remove", a[pre + i] ?? "");
        i += 1;
      } else {
        push("add", b[pre + j] ?? "");
        j += 1;
      }
    }
  }
  push("keep", b.slice(b.length - suf).join(""));
  return parts;
}
