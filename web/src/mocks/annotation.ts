// mock 后端的基准与标注规则（纯函数）：内容规范化与校验、规范化 JSON、NL 语言检测、
// 固定分数表的假 tagger（plan §3.5.2、§3.5.4、§3.5.7）。
import type {
  BaselineContent,
  BaselineItem,
  ItemLabel,
  NlVerdict,
  Rating,
  RatingScores,
  TermCategory,
} from "../api/types";
import { MockHttpError } from "./errors";
import { rng } from "./prng";
import { checkTermName, type TermStore, VOCAB_SEEDS } from "./vocab";

export const RATING_ORDER: readonly Rating[] = ["general", "sensitive", "questionable", "explicit"];
const LABELS: readonly ItemLabel[] = ["object", "watermark", "censor", "border", "style"];
const ITEM_ID = /^it_[0-9a-z]{1,24}$/;

export function emptyContent(): BaselineContent {
  return { tags: [], nl: null, rating: null, items: [] };
}

export function isEmptyContent(c: BaselineContent): boolean {
  return c.tags.length === 0 && c.items.length === 0 && c.nl === null && c.rating === null;
}

function bad(path: string, message = `invalid ${path}`): MockHttpError {
  return new MockHttpError(400, "invalid_request", message, { path });
}

const round2 = (v: number) => Math.round(v * 100) / 100;

/**
 * 提交内容的规范化与校验（plan §3.5.2）：词条名去掉首尾空白、别名解析为词条名、去重保留第一次出现的位置；
 * nl 去掉首尾空白，空串归为 null；bbox 保留两位小数。不满足时 400 invalid_request（details.path）。
 */
export function normalizeContent(
  raw: unknown,
  terms: TermStore,
  size: { width: number; height: number },
): BaselineContent {
  if (typeof raw !== "object" || raw === null) throw bad("content");
  const c = raw as Partial<BaselineContent>;
  if (!Array.isArray(c.tags)) throw bad("content.tags");
  if (!Array.isArray(c.items)) throw bad("content.items");
  if (c.tags.length > 500) throw bad("content.tags", "too many tags");
  if (c.items.length > 200) throw bad("content.items", "too many items");
  const canon = (name: string) => terms.resolveRow(name)?.name ?? name;
  const dedupe = (names: string[]) => [...new Set(names)];
  const tags = dedupe(c.tags.map((t, i) => canon(checkTermName(t, `content.tags[${i}]`))));
  let nl: string | null = null;
  if (c.nl !== null && c.nl !== undefined) {
    if (typeof c.nl !== "string" || c.nl.length > 10000) throw bad("content.nl");
    nl = c.nl.trim() || null;
  }
  const rating = c.rating ?? null;
  if (rating !== null && !RATING_ORDER.includes(rating)) throw bad("content.rating");
  const hw = size.width / 2;
  const hh = size.height / 2;
  const ids = new Set<string>();
  const tagSet = new Set(tags);
  const items: BaselineItem[] = c.items.map((it, i) => {
    const p = `content.items[${i}]`;
    if (typeof it !== "object" || it === null) throw bad(p);
    if (typeof it.id !== "string" || !ITEM_ID.test(it.id)) throw bad(`${p}.id`);
    if (ids.has(it.id)) throw bad(`${p}.id`, "duplicate item id");
    ids.add(it.id);
    if (!LABELS.includes(it.label)) throw bad(`${p}.label`);
    if (typeof it.text !== "string" || it.text.length > 2000) throw bad(`${p}.text`);
    if (!Array.isArray(it.bbox) || it.bbox.length !== 4) throw bad(`${p}.bbox`);
    if (!it.bbox.every((v) => typeof v === "number" && Number.isFinite(v))) throw bad(`${p}.bbox`);
    const [y0, x0, y1, x1] = it.bbox.map(round2) as [number, number, number, number];
    if (!(y0 < y1 && x0 < x1)) throw bad(`${p}.bbox`, "empty bbox");
    if (y0 < -hh || y1 > hh || x0 < -hw || x1 > hw) throw bad(`${p}.bbox`, "bbox out of image");
    if ((it.label === "border" || it.label === "style") && !isFullImage([y0, x0, y1, x1], size)) {
      throw bad(`${p}.bbox`, "border / style must cover the whole image");
    }
    if (!Array.isArray(it.terms) || it.terms.length > 100) throw bad(`${p}.terms`);
    const itemTerms = dedupe(it.terms.map((t, j) => canon(checkTermName(t, `${p}.terms[${j}]`))));
    for (const t of itemTerms) if (!tagSet.has(t)) throw bad(`${p}.terms`, "terms must be in tags");
    return { id: it.id, label: it.label, text: it.text, bbox: [y0, x0, y1, x1], terms: itemTerms };
  });
  return { tags, nl, rating, items };
}

export function fullImageBox(size: { width: number; height: number }): number[] {
  return [-size.height / 2, -size.width / 2, size.height / 2, size.width / 2].map(round2);
}

function isFullImage(b: number[], size: { width: number; height: number }): boolean {
  const f = fullImageBox(size);
  return b.every((v, i) => Math.abs(v - (f[i] ?? 0)) < 0.011);
}

/** 规范化 JSON：键按字典序、无多余空白（用于判断内容是否相同） */
export function canonical(v: unknown): string {
  if (Array.isArray(v)) return `[${v.map(canonical).join(",")}]`;
  if (v && typeof v === "object") {
    const keys = Object.keys(v).sort();
    return `{${keys
      .map((k) => `${JSON.stringify(k)}:${canonical((v as Record<string, unknown>)[k])}`)
      .join(",")}}`;
  }
  return JSON.stringify(v ?? null);
}

// ---------- NL 语言检测（plan §3.5.7） ----------

const FUNCTION_WORDS = new Set(
  `the a an and of in on with her his is are wearing holding at to by for from she he it its their they
  this that as into over under near behind while has have was were be above beside through across around
  which who there standing sitting looking or but not no one two both each other some very also while
  out up down off onto against between under among toward towards wears holds stands sits looks`
    .split(/\s+/)
    .filter(Boolean),
);

const FOREIGN_WORDS = new Set(
  `le la les des du un une et est dans avec sur pour qui que der die das und ist mit ein eine den dem
  auf zu el los las y es con en por para una del il lo gli di che con per nel della o os um uma com não`
    .split(/\s+/)
    .filter(Boolean),
);

function isLatin(ch: string): boolean {
  const c = ch.codePointAt(0) ?? 0;
  return (c >= 0x41 && c <= 0x24f) || (c >= 0x1e00 && c <= 0x1eff);
}

export function nlVerdict(text: string): NlVerdict {
  const letters = [...text].filter((ch) => /\p{L}/u.test(ch));
  if (letters.length < 4) return "undetermined";
  const nonLatin = letters.filter((ch) => !isLatin(ch)).length;
  if (nonLatin / letters.length > 0.2) return "not_english";
  if (letters.length < 12) return "undetermined";
  const words = text
    .toLowerCase()
    .split(/[^\p{L}']+/u)
    .filter(Boolean);
  if (words.length < 3) return "undetermined";
  const fw = words.filter((w) => FUNCTION_WORDS.has(w)).length;
  if (fw / words.length >= 0.15) return "english";
  const foreign = words.filter((w) => FOREIGN_WORDS.has(w)).length;
  if (foreign / words.length >= 0.15) return "not_english";
  return "undetermined";
}

// ---------- 假 tagger ----------

export interface TaggerTag {
  name: string;
  category: "general" | "character";
  score: number;
}

export interface TaggerOutput {
  tags: TaggerTag[];
  rating: RatingScores;
}

/** 词表外的标签：自动导入标签表之前按 unknown 显示 */
const EXTRA_GENERAL = [
  "wet_pavement_glow",
  "neon_glow",
  "lamp_post",
  "rain_streaks",
  "glowing_puddle",
  "street_reflection",
  "rain_veil",
];

const GENERAL_POOL: readonly string[] = [
  ...VOCAB_SEEDS.filter(
    (s) =>
      s.category === "general" &&
      !s.traits?.includes("verbatim") &&
      s.name !== "school uniform" &&
      s.name !== "Hair_Ornament",
  )
    .slice(0, 160)
    .map((s) => s.name),
  ...EXTRA_GENERAL,
  "^_^",
];
/** WD14 的颜文字名单（plan §3.5.1） */
const KAOMOJI = new Set(
  "0_0 (o)_(o) +_+ +_- ._. <o>_<o> <|>_<|> =_= >_< 3_3 6_9 >_o @_@ ^_^ o_o u_u x_x |_| ||_||".split(
    " ",
  ),
);
const CHARACTER_POOL: readonly string[] = [
  "mira_(vale)",
  "rena_(vale)",
  "hatsune_miku",
  "chara_3_(vale)",
];

/** 模型标签表（自动导入词表时使用）：general 与 character，带颜文字的 verbatim 标记 */
export const TAG_TABLE: readonly { name: string; category: TermCategory; verbatim: boolean }[] = [
  ...GENERAL_POOL.map((name) => ({
    name,
    category: "general" as const,
    verbatim: KAOMOJI.has(name),
  })),
  ...CHARACTER_POOL.map((name) => ({ name, category: "character" as const, verbatim: false })),
];

/** 固定分数表：按资源的种子确定性地给出标签分数与 rating 分数 */
export function taggerOutput(seed: number): TaggerOutput {
  const r = rng((seed ^ 0x51f15e) >>> 0);
  const tags: TaggerTag[] = [];
  const used = new Set<string>();
  const nGeneral = 14 + Math.floor(r() * 10);
  for (let k = 0; k < nGeneral; k++) {
    const name = GENERAL_POOL[Math.floor(GENERAL_POOL.length * r() ** 1.8)] ?? "solo";
    if (used.has(name)) continue;
    used.add(name);
    const score = Math.min(0.99, Math.max(0.02, 0.97 - k * 0.05 + (r() - 0.5) * 0.06));
    tags.push({ name, category: "general", score: Math.round(score * 1000) / 1000 });
  }
  if (r() < 0.3) {
    const name = CHARACTER_POOL[Math.floor(r() * CHARACTER_POOL.length)] ?? "mira_(vale)";
    tags.push({ name, category: "character", score: Math.round((0.8 + r() * 0.19) * 1000) / 1000 });
  }
  const pick = r();
  const top: Rating =
    pick < 0.6 ? "general" : pick < 0.85 ? "sensitive" : pick < 0.95 ? "questionable" : "explicit";
  const main = 0.55 + r() * 0.4;
  const rest = 1 - main;
  const others = RATING_ORDER.filter((x) => x !== top);
  const parts = [r(), r(), r()];
  const sum = parts.reduce((a, b) => a + b, 0) || 1;
  const rating = { general: 0, sensitive: 0, questionable: 0, explicit: 0 } as RatingScores;
  rating[top] = Math.round(main * 1000) / 1000;
  others.forEach((x, i) => {
    rating[x] = Math.round(((rest * (parts[i] ?? 0)) / sum) * 1000) / 1000;
  });
  return { tags, rating };
}

export function topRating(scores: RatingScores): { value: Rating; confidence: number } {
  let best: Rating = "general";
  for (const r of RATING_ORDER) if (scores[r] > scores[best]) best = r;
  return { value: best, confidence: scores[best] };
}
