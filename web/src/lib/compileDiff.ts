// 编译追踪 → diff 片段（plan §4.4「diff 渲染是纯函数」）：预览、产物详情与修补编辑器共用。
//
// 「基准 → 产物」的 diff 以基准为参照：开头的插入、基准 tags（按基准顺序）、结尾的插入。每个片段一种去向：
// - keep：保留，文本不变；
// - delete：被删除规则删除（rules 为规则下标）；
// - insert：插入的 token（rules 为插入规则的下标）；
// - rename：改名（弃用替代、命名基准），可能同时有字符转换；
// - transform：只有字符转换（下划线转空格、括号转义）；
// - dedupe：渲染后与前面的 token 相同而去掉（插入的 token 也可能被去重）。
// 产物文本另按最终 token 序列给出（outputTokens），被转换或改名的词单独标出（docs/07 §2：产物文本中被转换的词用斜体）。
import type { CompileTrace, InsertPosition, ItemLabel, TraceRename, TraceTag } from "../api/types";

export type SegmentKind = "keep" | "delete" | "insert" | "rename" | "transform" | "dedupe";
export type Transform = TraceTag["transforms"][number];

export interface DiffSegment {
  kind: SegmentKind;
  /** 基准中的名称；插入时为 profile 中写的 token */
  source: string;
  /** 渲染后的文本；删除与去重时为 null */
  output: string | null;
  /** 依次应用的改名 */
  renames: readonly TraceRename[];
  /** 实际改变了文本的字符转换 */
  transforms: readonly Transform[];
  /** 删除它的规则（ProfileConfig.delete 的下标）或插入它的规则（ProfileConfig.insert 的下标） */
  rules: readonly number[];
  /** 插入的 token（含被去重的插入） */
  inserted: boolean;
  /** 插入的位置 */
  position: InsertPosition | null;
  verbatim: boolean;
  /** 在最终 token 序列中的位置 */
  outputIndex: number | null;
}

function tagSegment(tag: TraceTag): DiffSegment {
  const kind: SegmentKind =
    tag.deleted_by.length > 0
      ? "delete"
      : tag.deduplicated
        ? "dedupe"
        : tag.renamed.length > 0
          ? "rename"
          : tag.transforms.length > 0
            ? "transform"
            : "keep";
  return {
    kind,
    source: tag.name,
    output: kind === "delete" || kind === "dedupe" ? null : tag.output,
    renames: tag.renamed,
    transforms: tag.transforms,
    rules: kind === "delete" ? [...tag.deleted_by].sort((a, b) => a - b) : [],
    inserted: false,
    position: null,
    verbatim: tag.verbatim,
    outputIndex: kind === "delete" || kind === "dedupe" ? null : tag.output_index,
  };
}

function insertSegments(trace: CompileTrace, position: InsertPosition): DiffSegment[] {
  // 同一位置按最终位置排列；被去重的（没有位置）保持规则顺序，放在同一位置的末尾
  return trace.inserted
    .map((ins, i) => ({ ins, i }))
    .filter(({ ins }) => ins.position === position)
    .sort((a, b) => {
      const ai = a.ins.output_index;
      const bi = b.ins.output_index;
      if (ai !== null && bi !== null) return ai - bi;
      if (ai !== null) return -1;
      if (bi !== null) return 1;
      return a.ins.rule - b.ins.rule || a.i - b.i;
    })
    .map(({ ins }) => ({
      kind: ins.deduplicated ? "dedupe" : "insert",
      source: ins.token,
      output: ins.deduplicated ? null : ins.token,
      renames: [],
      transforms: [],
      rules: [ins.rule],
      inserted: true,
      position,
      verbatim: false,
      outputIndex: ins.deduplicated ? null : ins.output_index,
    }));
}

/** 「基准 → 产物」的 diff 片段：开头的插入、基准 tags（基准顺序）、结尾的插入。跳过时为空 */
export function traceSegments(trace: CompileTrace): DiffSegment[] {
  if (trace.skip_reason !== null) return [];
  return [
    ...insertSegments(trace, "head"),
    ...trace.tags.map(tagSegment),
    ...insertSegments(trace, "tail"),
  ];
}

export interface DiffCounts {
  keep: number;
  delete: number;
  insert: number;
  rename: number;
  transform: number;
  dedupe: number;
}

export function segmentCounts(segments: readonly DiffSegment[]): DiffCounts {
  const out: DiffCounts = { keep: 0, delete: 0, insert: 0, rename: 0, transform: 0, dedupe: 0 };
  for (const s of segments) out[s.kind] += 1;
  return out;
}

export interface OutputToken {
  text: string;
  inserted: boolean;
  /** 改名或字符转换改变了文本（斜体） */
  changed: boolean;
}

/**
 * 最终 token 序列（按 output_index），以及从 text 推出的分隔符。
 * text 与 token 序列对不上时（不应发生）返回 null，界面直接显示 text。
 */
export function outputTokens(
  trace: CompileTrace,
): { tokens: OutputToken[]; separator: string } | null {
  if (trace.text === null) return null;
  const slots: (OutputToken | undefined)[] = [];
  for (const tag of trace.tags) {
    if (tag.output_index === null || tag.output === null) continue;
    slots[tag.output_index] = {
      text: tag.output,
      inserted: false,
      changed: tag.renamed.length > 0 || tag.transforms.length > 0,
    };
  }
  for (const ins of trace.inserted) {
    if (ins.output_index === null) continue;
    slots[ins.output_index] = { text: ins.token, inserted: true, changed: false };
  }
  const tokens: OutputToken[] = [];
  for (let i = 0; i < slots.length; i++) {
    const tok = slots[i];
    if (!tok) return null;
    tokens.push(tok);
  }
  if (tokens.length === 0) return trace.text === "" ? { tokens, separator: "" } : null;
  if (tokens.length === 1) {
    return tokens[0]?.text === trace.text ? { tokens, separator: "" } : null;
  }
  const sum = tokens.reduce((n, tok) => n + tok.text.length, 0);
  const sepLen = (trace.text.length - sum) / (tokens.length - 1);
  if (!Number.isInteger(sepLen) || sepLen < 0) return null;
  const first = tokens[0]?.text ?? "";
  const separator = trace.text.slice(first.length, first.length + sepLen);
  return tokens.map((tok) => tok.text).join(separator) === trace.text
    ? { tokens, separator }
    : null;
}

export interface ItemSegment {
  id: string;
  label: ItemLabel;
  deleted: boolean;
  rules: readonly number[];
}

/** 区域条目的去向（删除标红删除线） */
export function itemSegments(trace: CompileTrace): ItemSegment[] {
  return trace.items.map((it) => ({
    id: it.id,
    label: it.label,
    deleted: it.deleted_by.length > 0,
    rules: [...it.deleted_by].sort((a, b) => a - b),
  }));
}
