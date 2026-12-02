// 抽检上下文的「通过 / 修正后通过」标签：按服务端的规范化规则处理本地内容，与入批修订的内容比较。
// 契约的规范化：词条名去掉首尾空白并去重（别名解析为词条名在服务端进行，本地的 chip 已是词条名）；
// nl 去掉首尾空白、空串归为 null，片段链接随之前移；条目原文去掉首尾空白、空串归为 null；bbox 保留两位小数。
// 条目的 text 不在规范化之内，原样比较。
// 比较结果只决定标签，不影响提交，实际结论以提交响应中的 batch_verdict 为准。
import type { BaselineContent, BaselineReviewBatch } from "../api/types";
import { normalizedLinks } from "./nlLinks";

function round2(v: number): number {
  return Math.round(v * 100) / 100;
}

function text(v: string | null | undefined): string | null {
  const s = (v ?? "").trim();
  return s ? s : null;
}

/** 词条名：去掉首尾空白、去重（保留第一次出现的位置） */
function names(list: readonly string[]): string[] {
  return [...new Set(list.map((n) => n.trim()))];
}

/** 规范化后的内容（比较用） */
export function normalizeContent(c: BaselineContent): BaselineContent {
  return {
    tags: names(c.tags),
    nl: text(c.nl),
    nl_links: normalizedLinks(c.nl, c.nl_links),
    rating: c.rating,
    // 键的顺序固定，比较不受对象构造方式影响
    items: c.items.map((it) => ({
      id: it.id,
      label: it.label,
      text: it.text,
      content: text(it.content),
      bbox: it.bbox.map(round2),
      terms: names(it.terms),
    })),
  };
}

/** 内容是否与入批时相同 */
export function sameContent(a: BaselineContent, b: BaselineContent): boolean {
  return JSON.stringify(normalizeContent(a)) === JSON.stringify(normalizeContent(b));
}

/** 确认按钮的批次标签：抽中、尚无结论且批次 open 时为 pass / fixed；其它情况为 null（普通的「确认」） */
export function batchConfirmLabel(
  rb: BaselineReviewBatch | null | undefined,
  local: BaselineContent | null,
  entry: BaselineContent | null,
): "pass" | "fixed" | null {
  if (rb?.status !== "open" || !rb.sampled || rb.verdict !== "pending") return null;
  if (!local || !entry) return null;
  return sameContent(local, entry) ? "pass" : "fixed";
}
