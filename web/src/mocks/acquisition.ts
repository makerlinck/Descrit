// mock 的远程标注输出：区域提供方的框与 LLM 的画面描述（含片段链接、门槛与分歧）。
// 按资源的种子、提供方与查询确定性地生成，重跑得到相同的结果（同一 id 的框、同一内容的 NL）。
import type {
  BaselineItem,
  ItemProposalEntry,
  ItemsSignals,
  NlDisagreement,
  NlGateCheck,
  NlGateSettings,
  NlLink,
  NlSignals,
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

export function regionOutput(input: {
  seed: number;
  provider: string;
  model: string;
  size: { width: number; height: number };
  terms: readonly RefTerm[];
  params: RegionParams;
  maxQueries: number;
}): { entries: Omit<ItemProposalEntry, "resolution">[]; signals: ItemsSignals } {
  const { seed, provider, model, size, params } = input;
  const all: { kind: RegionQueryKind; text: string; term: string | null }[] = [
    ...params.fixed.map((f) => ({ kind: f, text: f, term: null })),
    ...params.custom.map((c) => ({ kind: "custom" as const, text: c, term: null })),
    ...(params.localizable
      ? orderLocalizable(input.terms).map((t) => ({
          kind: "term" as const,
          text: queryText(t.name),
          term: t.name,
        }))
      : []),
  ];
  const sent = all.slice(0, input.maxQueries);
  const entries: Omit<ItemProposalEntry, "resolution">[] = [];
  const queries: RegionQueryResult[] = [];
  const notLocated: string[] = [];
  const ids = new Set<string>();
  let dropped = 0;
  for (const q of sent) {
    const r = rng(hash32(`${seed}|${provider}|${q.kind}|${q.text}`));
    const roll = r();
    const status: RegionQueryResult["status"] =
      roll < 0.06
        ? "error"
        : roll < (q.kind === "border" ? 0.75 : q.kind === "term" ? 0.25 : 0.4)
          ? "empty"
          : "ok";
    let boxes = 0;
    if (status === "ok") {
      const want =
        q.kind === "border"
          ? 1
          : Math.min(params.maxBoxes, 1 + Math.floor(r() * (q.kind === "text" ? 3 : 2)));
      for (let k = 0; k < want && entries.length < 64; k++) {
        // 一部分框不合格而丢弃（面积过小）
        if (q.kind !== "border" && r() < 0.12) {
          dropped += 1;
          continue;
        }
        const y0 = Math.round(r() * 0.6 * 1000) / 1000;
        const x0 = Math.round(r() * 0.6 * 1000) / 1000;
        const norm =
          q.kind === "border"
            ? [0, 0, 1, 1]
            : [y0, x0, y0 + 0.12 + r() * 0.3, x0 + 0.12 + r() * 0.3];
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
                terms: q.term ? [q.term] : [],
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
        entries.push({
          key: `add:${id}`,
          op: "add",
          item,
          query: { kind: q.kind, text: q.text },
          // 文字与边框的查询没有校准过的分数
          score:
            q.kind === "text" || q.kind === "border"
              ? null
              : Math.round((0.35 + r() * 0.6) * 100) / 100,
        });
        boxes += 1;
      }
    }
    if (q.kind === "term" && status !== "error" && boxes === 0 && q.term) notLocated.push(q.term);
    queries.push({ kind: q.kind, text: q.text, status, boxes });
  }
  return {
    entries,
    signals: {
      queries,
      truncated_queries: all.length - sent.length,
      not_located: notLocated,
      dropped_boxes: dropped,
      dropped_results: 0,
    },
  };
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
