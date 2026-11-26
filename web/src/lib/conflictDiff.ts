// 冲突横幅的差异（M2a 遗留，plan §4.3）：服务端最新基准与本地草稿之间的差异。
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
