// mock 的远程标注输出：区域提供方的框与 LLM 的画面描述（含片段链接、门槛与分歧）。
// 按资源的种子、提供方与查询确定性地生成，重跑得到相同的结果（同一 id 的框、同一内容的 NL）。
// 区域的框按契约的规则合并相关查询（相关查询的框常落在同一处，便于在开发模式下看到合并、重叠标记与重叠对）。
import type {
  BaselineItem,
  ItemProposalEntry,
  ItemsSignals,
  NlDisagreement,
  NlGateCheck,
  NlGateSettings,
  NlLink,
  NlSignals,
  RegionOverlapPair,
  RegionQueryKind,
  RegionQueryResult,
  TermCategory,
} from "../api/types";
import { compareSpans, spansCross, surfaceForms } from "./annotation";
import { hash32, rng } from "./prng";

export type FixedQuery = "watermark" | "text" | "border";

export interface RegionParams {
  localizable: boolean;
  custom: string[];
  fixed: FixedQuery[];
  maxBoxes: number;
  /** 合并相关查询的重复框（RegionRun.merge_related） */
  mergeRelated: boolean;
  /** 合并与重叠标记的 IoU 下限（RegionRun.overlap_iou） */
  overlapIou: number;
}

export interface DescriptionParams {
  character: boolean;
  localizable: boolean;
  otherGeneral: boolean;
  regions: boolean;
  maxTerms: number;
}

/** 参考词条：基准 tags 加上本次 tagger 的结果 */
export interface RefTerm {
  name: string;
  category: TermCategory;
  localizable: boolean;
  /** 本次 tagger 的置信度；没有时为 null */
  confidence: number | null;
}

const B36 = "0123456789abcdefghijklmnopqrstuvwxyz";

/** 区域条目的确定性 id：`it_` 加 12 位 base36 */
export function regionItemId(key: string): string {
  const r = rng(hash32(key));
  let out = "it_";
  for (let i = 0; i < 12; i++) out += B36[Math.floor(r() * 36)];
  return out;
}

/** NL 提议条目的键：`set:` 加 16 位十六进制（mock 用两次 32 位哈希代替 SHA-256） */
export function nlKey(nl: string): string {
  const a = hash32(nl).toString(16).padStart(8, "0");
  const b = hash32(`${nl}\u0000`).toString(16).padStart(8, "0");
  return `set:${a}${b}`;
}

/** 查询文字：表面形式（下划线换成空格，去掉末尾的限定词） */
export function queryText(term: string): string {
  return term.replace(/_\([^()]*\)$/, "").replaceAll("_", " ");
}

/** 区域查询的顺序：角色在前，其余按置信度降序，没有置信度的在最后（保持原顺序） */
export function orderLocalizable(terms: readonly RefTerm[]): RefTerm[] {
  const loc = terms.filter((t) => t.localizable);
  const rank = (t: RefTerm) => (t.category === "character" ? 0 : t.confidence !== null ? 1 : 2);
  return loc
    .map((t, i) => ({ t, i }))
    .sort(
      (a, b) => rank(a.t) - rank(b.t) || (b.t.confidence ?? 0) - (a.t.confidence ?? 0) || a.i - b.i,
    )
    .map((x) => x.t);
}

const OCR_SAMPLES = ["OPEN 24H", "雨の夜", "Café Lumière", "NO PARKING", "ネオン", "출구"];
const SIGNATURES = ["@mira_vale", "© aster studio", null, "lumen"];

/** 归一化坐标 [y0, x0, y1, x1]（0–1，原点在左上）换成 abs_centralized 的 bbox */
function toBox(n: readonly number[], size: { width: number; height: number }): number[] {
  const h = size.height;
  const w = size.width;
  const r2 = (v: number) => Math.round(v * 100) / 100;
  return [
    r2(((n[0] ?? 0) - 0.5) * h),
    r2(((n[1] ?? 0) - 0.5) * w),
    r2(((n[2] ?? 1) - 0.5) * h),
    r2(((n[3] ?? 1) - 0.5) * w),
  ];
}

/**
 * 区域运行的参数哈希的输入（mock 不真的求哈希）：查询、每个查询的框数与是否合并；合并时才计 IoU 阈值
 * （不合并时阈值不影响结果）
 */
export function regionParamsKey(p: RegionParams): string {
  return JSON.stringify({
    localizable: p.localizable,
    custom: p.custom,
    fixed: p.fixed,
    maxBoxes: p.maxBoxes,
    mergeRelated: p.mergeRelated,
    ...(p.mergeRelated ? { overlapIou: p.overlapIou } : {}),
  });
}

/** 后缀规则的修饰词（与契约 RegionRun 的说明一致） */
const MODIFIERS = new Set(
  "red orange yellow green blue aqua purple pink brown black white grey gray silver gold blonde light dark pale multicolored two-tone".split(
    " ",
  ),
);

/** 词条之间的关系（由 MockDb 按词表给出）；不给时只按查询文字判定 */
export interface TermRelations {
  /** 同一等价类 */
  sameClass: (a: string, b: string) => boolean;
  /** specific（直接或间接）蕴含 generic 所在的类 */
  implies: (specific: string, generic: string) => boolean;
}

type QueryRelation =
  | { kind: "generic"; generic: 0 | 1; via: "implication" | "suffix" }
  | { kind: "equivalent" | "sibling" | "unrelated" };

interface SentQuery {
  kind: RegionQueryKind;
  text: string;
  /** 词条查询的词条（同一表面形式或同一等价类的合为一个查询）；其它查询为空 */
  terms: string[];
}

const words = (text: string) => text.toLowerCase().split(/\s+/).filter(Boolean);

/** a 的词是 b 的真后缀，且 b 多出的前缀词都是修饰词 */
function suffixOf(a: readonly string[], b: readonly string[]): boolean {
  if (a.length === 0 || a.length >= b.length) return false;
  const extra = b.length - a.length;
  return a.every((w, i) => w === b[extra + i]) && b.slice(0, extra).every((w) => MODIFIERS.has(w));
}

function stripModifiers(ws: readonly string[]): string {
  let i = 0;
  while (i < ws.length && MODIFIERS.has(ws[i] ?? "")) i++;
  return ws.slice(i).join(" ");
}

const sameClassOf = (rel: TermRelations | undefined) => (a: string, b: string) =>
  a === b || (rel?.sameClass(a, b) ?? false);

/**
 * 两个查询的关系（契约 RegionRun 的规则；mock 的简化：兄弟只按修饰词判定）。
 * 只有词条查询之间有关系；generic 为泛的一方（0 为 p，1 为 q）
 */
function relate(p: SentQuery, q: SentQuery, rel: TermRelations | undefined): QueryRelation {
  if (p.kind !== "term" || q.kind !== "term") return { kind: "unrelated" };
  const same = sameClassOf(rel);
  if (p.terms.some((a) => q.terms.some((b) => same(a, b)))) return { kind: "equivalent" };
  const implies = (xs: string[], ys: string[]) =>
    rel !== undefined && xs.some((x) => ys.some((y) => rel.implies(x, y)));
  if (implies(q.terms, p.terms)) return { kind: "generic", generic: 0, via: "implication" };
  if (implies(p.terms, q.terms)) return { kind: "generic", generic: 1, via: "implication" };
  const wp = words(p.text);
  const wq = words(q.text);
  if (suffixOf(wp, wq)) return { kind: "generic", generic: 0, via: "suffix" };
  if (suffixOf(wq, wp)) return { kind: "generic", generic: 1, via: "suffix" };
  const rp = stripModifiers(wp);
  return rp !== "" && rp === stripModifiers(wq) ? { kind: "sibling" } : { kind: "unrelated" };
}

/** [y0, x0, y1, x1]（0–1）的交集、IoU 与 IoS（交集除以较小框的面积） */
function overlap(a: readonly number[], b: readonly number[]): { iou: number; ios: number } {
  const [ay0 = 0, ax0 = 0, ay1 = 0, ax1 = 0] = a;
  const [by0 = 0, bx0 = 0, by1 = 0, bx1 = 0] = b;
  const ih = Math.max(0, Math.min(ay1, by1) - Math.max(ay0, by0));
  const iw = Math.max(0, Math.min(ax1, bx1) - Math.max(ax0, bx0));
  const inter = ih * iw;
  const sa = (ay1 - ay0) * (ax1 - ax0);
  const sb = (by1 - by0) * (bx1 - bx0);
  const union = sa + sb - inter;
  return {
    iou: union > 0 ? inter / union : 0,
    ios: Math.min(sa, sb) > 0 ? inter / Math.min(sa, sb) : 0,
  };
}

/** 平移一个框（每边按框的尺寸最多移动 amount），限制在图像内 */
function jitter(norm: readonly number[], amount: number, r: () => number): number[] {
  const [y0 = 0, x0 = 0, y1 = 1, x1 = 1] = norm;
  const dy = (r() * 2 - 1) * amount * (y1 - y0);
  const dx = (r() * 2 - 1) * amount * (x1 - x0);
  const r3 = (v: number) => Math.round(Math.min(1, Math.max(0, v)) * 1000) / 1000;
  return [r3(y0 + dy), r3(x0 + dx), r3(y1 + dy), r3(x1 + dx)];
}

const r3 = (v: number) => Math.round(v * 1000) / 1000;

interface Candidate {
  /** 在 sent 中的下标 */
  q: number;
  norm: number[];
  entry: Omit<ItemProposalEntry, "resolution">;
}

export function regionOutput(input: {
  seed: number;
  provider: string;
  model: string;
  size: { width: number; height: number };
  terms: readonly RefTerm[];
  params: RegionParams;
  maxQueries: number;
  relations?: TermRelations;
}): {
  entries: Omit<ItemProposalEntry, "resolution">[];
  /** 提供方给出的全部框（丢弃不合格的之后、合并与 64 个上限之前），调用记录用 */
  located: Omit<ItemProposalEntry, "resolution">[];
  signals: ItemsSignals;
} {
  const { seed, provider, model, size, params } = input;
  // 可定位词条：表面形式相同、或同一等价类的合为一个查询，文字取排在最前的词条的表面形式
  const termQueries: SentQuery[] = [];
  if (params.localizable) {
    const same = sameClassOf(input.relations);
    for (const t of orderLocalizable(input.terms)) {
      const text = queryText(t.name);
      const q = termQueries.find((x) => x.text === text || x.terms.some((n) => same(n, t.name)));
      if (!q) termQueries.push({ kind: "term", text, terms: [t.name] });
      else if (!q.terms.includes(t.name)) q.terms.push(t.name);
    }
  }
  const all: SentQuery[] = [
    ...params.fixed.map((f) => ({ kind: f, text: f, terms: [] })),
    ...params.custom.map((c) => ({ kind: "custom" as const, text: c, terms: [] })),
    ...termQueries,
  ];
  const sent = all.slice(0, input.maxQueries);
  const relation = new Map<string, QueryRelation>();
  const relationOf = (i: number, j: number): QueryRelation => {
    const key = `${i}|${j}`;
    let v = relation.get(key);
    if (!v) {
      v = relate(sent[i] as SentQuery, sent[j] as SentQuery, input.relations);
      relation.set(key, v);
    }
    return v;
  };
  const candidates: Candidate[] = [];
  const statuses: RegionQueryResult["status"][] = [];
  const ids = new Set<string>();
  let dropped = 0;
  sent.forEach((q, qi) => {
    const r = rng(hash32(`${seed}|${provider}|${q.kind}|${q.text}`));
    // 与前面的查询落在同一处（演示合并与重叠）：独立的随机数，不改变其余的框
    const near = rng(hash32(`${seed}|${provider}|${q.kind}|${q.text}|near`));
    const roll = r();
    const status: RegionQueryResult["status"] =
      roll < 0.06
        ? "error"
        : roll < (q.kind === "border" ? 0.75 : q.kind === "term" ? 0.25 : 0.4)
          ? "empty"
          : "ok";
    statuses.push(status);
    if (status !== "ok") return;
    const want =
      q.kind === "border"
        ? 1
        : Math.min(params.maxBoxes, 1 + Math.floor(r() * (q.kind === "text" ? 3 : 2)));
    for (let k = 0; k < want && candidates.length < 128; k++) {
      // 一部分框不合格而丢弃（面积过小）
      if (q.kind !== "border" && r() < 0.12) {
        dropped += 1;
        continue;
      }
      const y0 = Math.round(r() * 0.6 * 1000) / 1000;
      const x0 = Math.round(r() * 0.6 * 1000) / 1000;
      let norm =
        q.kind === "border" ? [0, 0, 1, 1] : [y0, x0, y0 + 0.12 + r() * 0.3, x0 + 0.12 + r() * 0.3];
      // 第一个框：常与前面相关查询的框几乎重合；偶尔与无关查询的框部分重叠
      if (k === 0 && (q.kind === "term" || q.kind === "custom")) {
        const prior = candidates.filter(
          (c) => c.q !== qi && (sent[c.q]?.kind === "term" || sent[c.q]?.kind === "custom"),
        );
        const related = prior.find((c) => relationOf(c.q, qi).kind !== "unrelated");
        const roll2 = near();
        if (related && roll2 < 0.85) {
          norm = jitter(related.norm, roll2 < 0.7 ? 0.04 : 0.12, near);
        } else if (!related && prior.length > 0 && roll2 < 0.25) {
          const other = prior[Math.floor(near() * prior.length)] as Candidate;
          norm = jitter(other.norm, 0.2, near);
        }
      }
      const bbox = toBox(norm, size);
      const id = regionItemId(
        `${provider}|${model}|${q.kind}|${q.text}|${norm.map((v) => v.toFixed(2)).join(",")}`,
      );
      if (ids.has(id)) continue;
      ids.add(id);
      const item: BaselineItem =
        q.kind === "term"
          ? {
              id,
              label: "object",
              text: q.text,
              content: null,
              bbox,
              terms: [...q.terms],
            }
          : q.kind === "custom"
            ? { id, label: "object", text: q.text, content: null, bbox, terms: [] }
            : q.kind === "watermark"
              ? {
                  id,
                  label: "watermark",
                  text: "watermark",
                  content: SIGNATURES[Math.floor(r() * SIGNATURES.length)] ?? null,
                  bbox,
                  terms: [],
                }
              : q.kind === "text"
                ? {
                    id,
                    label: "text",
                    text: "",
                    content: OCR_SAMPLES[Math.floor(r() * OCR_SAMPLES.length)] ?? "TEXT",
                    bbox,
                    terms: [],
                  }
                : {
                    id,
                    label: "border",
                    text: "",
                    content: null,
                    bbox: toBox([0, 0, 1, 1], size),
                    terms: [],
                  };
      candidates.push({
        q: qi,
        norm,
        entry: {
          key: `add:${id}`,
          op: "add",
          item,
          query: { kind: q.kind, text: q.text },
          // 文字与边框的查询没有校准过的分数
          score:
            q.kind === "text" || q.kind === "border"
              ? null
              : Math.round((0.35 + r() * 0.6) * 100) / 100,
          also_matched: [],
          overlaps: [],
        },
      });
    }
  });
  const located = candidates.map((c) => structuredClone(c.entry));
  const merge = mergeCandidates(candidates, relationOf, params);

  const kept = candidates.filter((_, i) => !merge.removed.has(i));
  const entries = kept.slice(0, 64).map((c) => c.entry);
  dropped += kept.length - entries.length;
  const boxes = new Map<number, number>();
  for (const c of kept.slice(0, 64)) boxes.set(c.q, (boxes.get(c.q) ?? 0) + 1);
  const queries: RegionQueryResult[] = sent.map((q, qi) => ({
    kind: q.kind,
    text: q.text,
    status: statuses[qi] ?? "error",
    boxes: boxes.get(qi) ?? 0,
    merged: merge.merged.get(qi) ?? 0,
  }));
  // 一个查询的几个词条一起列出
  const notLocated = sent.flatMap((q, qi) =>
    q.kind === "term" &&
    statuses[qi] !== "error" &&
    (boxes.get(qi) ?? 0) === 0 &&
    (merge.merged.get(qi) ?? 0) === 0
      ? q.terms
      : [],
  );
  return {
    entries,
    located,
    signals: {
      queries,
      truncated_queries: all.length - sent.length,
      not_located: notLocated,
      dropped_boxes: dropped,
      dropped_results: 0,
      merged_boxes: merge.removed.size,
      overlap_pairs: merge.pairs,
    },
  };
}

/**
 * 相关查询的合并（契约 RegionRun 的规则）：就地改写保留下来的候选的 terms、also_matched 与 overlaps，
 * 返回被并入的候选、各查询并入的框数与评估用的重叠对
 */
function mergeCandidates(
  candidates: Candidate[],
  relationOf: (i: number, j: number) => QueryRelation,
  params: RegionParams,
): { removed: Set<number>; merged: Map<number, number>; pairs: RegionOverlapPair[] } {
  const kindOf = (c: Candidate) => c.entry.query.kind;
  const tau = params.overlapIou;
  const removed = new Set<number>();
  const merged = new Map<number, number>();
  const pairKey = (i: number, j: number) => (i < j ? `${i}|${j}` : `${j}|${i}`);
  const mergedPairs = new Set<string>();
  const flaggedPairs = new Set<string>();
  const flag = (i: number, j: number) => {
    const a = candidates[i] as Candidate;
    const b = candidates[j] as Candidate;
    flaggedPairs.add(pairKey(i, j));
    if (a.entry.query.text !== b.entry.query.text) {
      if (!a.entry.overlaps.includes(b.entry.query.text)) a.entry.overlaps.push(b.entry.query.text);
      if (!b.entry.overlaps.includes(a.entry.query.text)) b.entry.overlaps.push(a.entry.query.text);
    }
  };
  /** q 比 p 具体或与 p 等价 */
  const atLeastAsSpecific = (qi: number, pi: number) => {
    if (qi === pi) return true;
    const r = relationOf(pi, qi);
    return r.kind === "equivalent" || (r.kind === "generic" && r.generic === 0);
  };

  if (params.mergeRelated) {
    // 来自不同查询、关系为泛化（任一方向）、IoU ≥ τ 的两个词条框相连；按连通分量合并
    const parent = candidates.map((_, i) => i);
    const find = (i: number): number => {
      let root = i;
      while (parent[root] !== root) root = parent[root] as number;
      return root;
    };
    candidates.forEach((a, i) => {
      if (kindOf(a) !== "term") return;
      for (let j = i + 1; j < candidates.length; j++) {
        const b = candidates[j] as Candidate;
        if (kindOf(b) !== "term" || b.q === a.q) continue;
        const r = relationOf(a.q, b.q).kind;
        if (r === "generic" && overlap(a.norm, b.norm).iou >= tau) {
          parent[find(j)] = find(i);
        }
      }
    });
    const components = new Map<number, number[]>();
    candidates.forEach((c, i) => {
      if (kindOf(c) !== "term") return;
      const root = find(i);
      components.set(root, [...(components.get(root) ?? []), i]);
    });
    for (const members of components.values()) {
      if (members.length < 2) continue;
      const most = members.filter((i) =>
        members.every(
          (j) =>
            j === i ||
            atLeastAsSpecific((candidates[i] as Candidate).q, (candidates[j] as Candidate).q),
        ),
      );
      if (most.length !== 1) {
        for (const i of members) for (const j of members) if (i < j) flag(i, j);
        continue;
      }
      const keep = most[0] as number;
      const target = (candidates[keep] as Candidate).entry;
      for (const i of members) {
        for (const j of members) if (i < j) mergedPairs.add(pairKey(i, j));
        if (i === keep) continue;
        const c = candidates[i] as Candidate;
        removed.add(i);
        merged.set(c.q, (merged.get(c.q) ?? 0) + 1);
        for (const term of c.entry.item.terms) {
          if (!target.item.terms.includes(term)) target.item.terms.push(term);
        }
        const hit = target.also_matched.find((h) => h.text === c.entry.query.text);
        if (!hit) target.also_matched.push({ text: c.entry.query.text, score: c.entry.score });
        else if (c.entry.score !== null) hit.score = Math.max(hit.score ?? 0, c.entry.score);
      }
    }
    // 合并之后：重叠的兄弟查询互相标记
    candidates.forEach((a, i) => {
      if (kindOf(a) !== "term" || removed.has(i)) return;
      for (let j = i + 1; j < candidates.length; j++) {
        const b = candidates[j] as Candidate;
        if (kindOf(b) !== "term" || removed.has(j) || b.q === a.q) continue;
        if (relationOf(a.q, b.q).kind === "sibling" && overlap(a.norm, b.norm).iou >= tau) {
          flag(i, j);
        }
      }
    });
  }

  // 评估用：合并之前，来自不同查询（词条与自定义）的两个框，IoU ≥ 0.3 或 IoS ≥ 0.5
  const pairs: RegionOverlapPair[] = [];
  candidates.forEach((a, i) => {
    if (kindOf(a) !== "term" && kindOf(a) !== "custom") return;
    for (let j = i + 1; j < candidates.length; j++) {
      const b = candidates[j] as Candidate;
      if ((kindOf(b) !== "term" && kindOf(b) !== "custom") || b.q === a.q) continue;
      const { iou, ios } = overlap(a.norm, b.norm);
      if (iou < 0.3 && ios < 0.5) continue;
      const r = relationOf(a.q, b.q);
      const [ga, gb] = r.kind === "generic" && r.generic === 1 ? [b, a] : [a, b];
      const key = pairKey(i, j);
      pairs.push({
        a: { text: ga.entry.query.text, score: ga.entry.score },
        b: { text: gb.entry.query.text, score: gb.entry.score },
        relation: r.kind,
        via: r.kind === "generic" ? r.via : null,
        iou: r3(iou),
        ios: r3(ios),
        outcome: mergedPairs.has(key) ? "merged" : flaggedPairs.has(key) ? "flagged" : "none",
      });
    }
  });
  pairs.sort((x, y) => y.iou - x.iou);
  return { removed, merged, pairs: pairs.slice(0, 256) };
}

// ---------- 画面描述 ----------

const OPENINGS = [
  "A night scene in the rain",
  "An illustration set on a quiet street",
  "A softly lit portrait",
  "A wide shot of a city corner",
];
const CLOSINGS = [
  "Neon reflections shimmer on the wet pavement.",
  "The colors are muted, with a cool blue cast.",
  "Light rain streaks across the frame.",
  "The background fades into soft bokeh.",
];

/** 参考词条：按类别勾选、按「角色、可定位、其它一般词条」的顺序截断（meta 等不参考） */
export function referenceTerms(terms: readonly RefTerm[], p: DescriptionParams): RefTerm[] {
  const chars = p.character ? terms.filter((t) => t.category === "character") : [];
  const loc = p.localizable ? terms.filter((t) => t.category === "general" && t.localizable) : [];
  const other = p.otherGeneral
    ? terms.filter((t) => t.category === "general" && !t.localizable)
    : [];
  return [...chars, ...loc, ...other].slice(0, p.maxTerms);
}

export function descriptionOutput(input: {
  seed: number;
  provider: string;
  refs: readonly RefTerm[];
  regions: readonly BaselineItem[];
  gate: NlGateSettings;
}): {
  nl: string;
  links: NlLink[];
  signals: Omit<NlSignals, "base_nl_empty" | "disagreements_outside_base">;
  disagreements: NlDisagreement[];
} {
  const r = rng(hash32(`${input.seed}|${input.provider}|desc`));
  const refs = input.refs;
  const chars = refs.filter((t) => t.category === "character");
  // 提到的词条：角色与一部分一般词条
  const mentioned = [
    ...chars.slice(0, 1),
    ...refs.filter((t) => t.category !== "character" && r() < 0.55).slice(0, 5),
  ];
  const opening = OPENINGS[Math.floor(r() * OPENINGS.length)] ?? OPENINGS[0];
  const closing = CLOSINGS[Math.floor(r() * CLOSINGS.length)] ?? CLOSINGS[0];
  const phrases = mentioned.map((t) => queryText(t.name));
  const region = input.regions.find((it) => it.label === "object" && it.text.trim() !== "");
  let nl = `${opening}`;
  if (phrases.length > 0) nl += ` featuring ${phrases.join(", ")}`;
  nl += ".";
  if (region) nl += ` Near the frame edge there is a ${region.text}.`;
  nl += ` ${closing}`;

  // 模型给出的链接：提到的词条与区域；一部分「对不上原文」而丢弃
  const links: NlLink[] = [];
  let unaligned = 0;
  let total = 0;
  for (const t of mentioned) {
    total += 1;
    const form = queryText(t.name);
    const at = nl.indexOf(form);
    if (at < 0 || r() < 0.08) {
      unaligned += 1;
      continue;
    }
    const span = [at, at + form.length];
    const same = links.find((l) => l.span[0] === span[0] && l.span[1] === span[1]);
    if (same) {
      same.terms.push(t.name);
      continue;
    }
    if (links.some((l) => spansCross(l.span, span))) continue;
    const item = input.regions.find((it) => it.terms.includes(t.name))?.id ?? null;
    links.push({ span, terms: [t.name], item, origin: "model" });
  }
  if (region) {
    total += 1;
    const at = nl.indexOf(region.text, nl.indexOf("Near"));
    if (at >= 0) {
      const span = [at, at + region.text.length];
      if (!links.some((l) => spansCross(l.span, span))) {
        links.push({ span, terms: [], item: region.id, origin: "model" });
      }
    }
  }
  // 表面补链：参考词条中没有被模型链接、但原文中出现的
  const lower = nl.toLowerCase();
  for (const t of refs) {
    if (links.some((l) => l.terms.includes(t.name))) continue;
    for (const form of surfaceForms(t.name)) {
      const at = lower.indexOf(form.toLowerCase());
      if (at < 0) continue;
      const span = [at, at + form.length];
      if (
        links.some((l) => spansCross(l.span, span) || (l.span[0] === at && l.span[1] === span[1]))
      )
        break;
      links.push({ span, terms: [t.name], item: null, origin: "surface" });
      break;
    }
  }
  links.sort(compareSpans);

  const salient = refs
    .filter((t) => t.category === "character" || t.localizable)
    .slice(0, 16)
    .map((t) => t.name);
  const linked = new Set(links.flatMap((l) => l.terms));
  const covered = salient.filter((n) => linked.has(n));
  const ratio = total === 0 ? 0 : Math.round((unaligned / total) * 100) / 100;
  const coverage =
    salient.length === 0 ? null : Math.round((covered.length / salient.length) * 100) / 100;
  const g = input.gate;
  const checks: NlGateCheck[] = [
    { name: "english", passed: true, value: null, min: null, max: null },
    {
      name: "length",
      passed: nl.length >= g.min_chars && nl.length <= g.max_chars,
      value: nl.length,
      min: g.min_chars,
      max: g.max_chars,
    },
    {
      name: "unaligned_ratio",
      passed: ratio <= g.max_unaligned_ratio,
      value: ratio,
      min: null,
      max: g.max_unaligned_ratio,
    },
    {
      name: "coverage",
      passed: coverage === null || coverage >= g.min_reference_coverage,
      value: coverage,
      min: g.min_reference_coverage,
      max: null,
    },
  ];

  // 分歧：没有被提到的一般词条中，偶尔有一个模型认为与画面矛盾
  const disagreements: NlDisagreement[] = [];
  const candidates = refs.filter((t) => t.category === "general" && !mentioned.includes(t));
  if (candidates.length > 0 && r() < 0.45) {
    const t = candidates[Math.floor(r() * candidates.length)];
    if (t) {
      disagreements.push({
        term: t.name,
        reason: `No ${queryText(t.name)} is visible in the image; the area it would occupy shows only the background.`,
      });
    }
  }

  return {
    nl,
    links,
    signals: {
      links_total: total,
      links_dropped: { unaligned, unresolved: 0, crossing: 0 },
      reference_terms: refs.map((t) => t.name),
      covered_terms: covered,
      gate: { passed: checks.every((c) => c.passed), checks },
    },
    disagreements,
  };
}
