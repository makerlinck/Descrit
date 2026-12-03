// 运行标注弹窗记在本机的模式与参数（localStorage，带版本）。只在打开弹窗时读一次；
// 结构不符合（版本不同、字段缺失或取值不合法）时整体回到默认值。提供方记 id，不存在时由弹窗回到默认。
// v2 在画面描述中加入按 LLM 提供方记住的提示词预设与版本；读到 v1 时迁移（没有记住的提示词，即内置预设），
// 保存时写 v2 并删去 v1。
// 区域条目的相关查询合并（开关与 IoU 阈值）按区域提供方另记在单独的键中，不改变 v2 的结构。
import type { PromptRef } from "../../api/types";

export type AnnotateMode = "full" | "tags" | "nl" | "items";
export type FixedQuery = "watermark" | "text" | "border";
export type TaggerKind = "tags" | "rating";

export const ANNOTATE_MODES: readonly AnnotateMode[] = ["full", "tags", "nl", "items"];
export const FIXED_QUERIES: readonly FixedQuery[] = ["watermark", "text", "border"];
export const MAX_CUSTOM_QUERIES = 16;

export interface TaggerPrefs {
  modelId: string | null;
  kinds: TaggerKind[];
  /** null：取模型的默认阈值 */
  general: number | null;
  character: number | null;
}

export interface RegionPrefs {
  provider: string | null;
  localizable: boolean;
  fixed: FixedQuery[];
  custom: string[];
  maxBoxes: number;
}

export interface DescriptionPrefs {
  provider: string | null;
  character: boolean;
  localizable: boolean;
  otherGeneral: boolean;
  regions: boolean;
  maxTerms: number;
  /** 各 LLM 提供方上次所选的提示词（version 为 null 时跟随最新）；没有记住的为内置预设 */
  prompts: Record<string, PromptRef>;
}

export interface AnnotatePrefs {
  v: 2;
  mode: AnnotateMode;
  /** 完整采集中各步是否勾选 */
  steps: { tagger: boolean; region: boolean; description: boolean };
  tagger: TaggerPrefs;
  region: RegionPrefs;
  description: DescriptionPrefs;
}

export const ANNOTATE_PREFS_KEY = "descrit.annotateDialog.v2";
/** v1：没有提示词 */
export const ANNOTATE_PREFS_V1_KEY = "descrit.annotateDialog.v1";
/** 更早的版本只记住模型 */
const LEGACY_MODEL_KEY = "descrit.annotateModel";
/** 记住的提示词最多这么多个提供方 */
const MAX_REMEMBERED_PROMPTS = 64;
const PRESET_ID = /^(builtin:[a-z][a-z0-9._]*|[0-9A-HJKMNP-TV-Z]{26})$/;

export function defaultAnnotatePrefs(): AnnotatePrefs {
  return {
    v: 2,
    mode: "tags",
    steps: { tagger: true, region: true, description: true },
    tagger: { modelId: null, kinds: ["tags", "rating"], general: null, character: null },
    region: { provider: null, localizable: true, fixed: [], custom: [], maxBoxes: 4 },
    description: {
      provider: null,
      character: true,
      localizable: true,
      otherGeneral: false,
      regions: true,
      maxTerms: 48,
      prompts: {},
    },
  };
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const isBool = (v: unknown): v is boolean => typeof v === "boolean";
const isInt = (v: unknown, min: number, max: number): v is number =>
  typeof v === "number" && Number.isInteger(v) && v >= min && v <= max;
const isThreshold = (v: unknown): v is number | null =>
  v === null || (typeof v === "number" && v > 0 && v < 1);
const isId = (v: unknown): v is string | null =>
  v === null || (typeof v === "string" && v.length > 0 && v.length <= 200);
const subsetOf = <T extends string>(v: unknown, all: readonly T[]): v is T[] =>
  Array.isArray(v) && v.every((x) => all.includes(x as T)) && new Set(v).size === v.length;

/** 自定义查询的规范化：去掉首尾空白，1–64 个字符，不含控制字符 */
export function normalizeQuery(raw: string): string | null {
  const v = raw.trim();
  if (v.length < 1 || v.length > 64) return null;
  for (const ch of v) {
    const c = ch.charCodeAt(0);
    if (c < 0x20 || c === 0x7f) return null;
  }
  return v;
}

/** 记住的提示词：不合法的条目逐条丢弃（不影响其它参数） */
function parsePrompts(raw: unknown): Record<string, PromptRef> {
  const out: Record<string, PromptRef> = {};
  if (!isObj(raw)) return out;
  // 越靠后越近（recentPrompts）：超过上限时保留最近的
  for (const [provider, v] of Object.entries(raw).slice(-MAX_REMEMBERED_PROMPTS)) {
    if (!isId(provider) || !isObj(v)) continue;
    if (typeof v.preset !== "string" || !PRESET_ID.test(v.preset)) continue;
    if (v.version !== null && !isInt(v.version, 1, Number.MAX_SAFE_INTEGER)) continue;
    out[provider] = { preset: v.preset, version: v.version };
  }
  return out;
}

/**
 * 记住的提示词按最近使用排序（越靠后越近）：当前的提供方移到最后，超过上限时去掉最早的
 */
export function recentPrompts(
  prompts: Readonly<Record<string, PromptRef>>,
  current: string | null,
): Record<string, PromptRef> {
  const entries = Object.entries(prompts).filter(([k]) => k !== current);
  const mine = current === null ? undefined : prompts[current];
  if (current !== null && mine) entries.push([current, mine]);
  return Object.fromEntries(entries.slice(-MAX_REMEMBERED_PROMPTS));
}

/** v1 与 v2 的结构相同，只是 v2 的画面描述多了 prompts */
function parse(raw: unknown, version: 1 | 2): AnnotatePrefs | null {
  if (!isObj(raw) || raw.v !== version) return null;
  const { mode, steps, tagger, region, description } = raw;
  if (!ANNOTATE_MODES.includes(mode as AnnotateMode)) return null;
  if (!isObj(steps) || !isBool(steps.tagger) || !isBool(steps.region)) return null;
  if (!isBool(steps.description)) return null;
  if (!isObj(tagger) || !isId(tagger.modelId)) return null;
  if (!subsetOf(tagger.kinds, ["tags", "rating"] as const) || tagger.kinds.length === 0) {
    return null;
  }
  if (!isThreshold(tagger.general) || !isThreshold(tagger.character)) return null;
  if (!isObj(region) || !isId(region.provider) || !isBool(region.localizable)) return null;
  if (!subsetOf(region.fixed, FIXED_QUERIES) || !isInt(region.maxBoxes, 1, 16)) return null;
  const custom = region.custom;
  if (!Array.isArray(custom) || custom.length > MAX_CUSTOM_QUERIES) return null;
  if (!custom.every((c) => typeof c === "string" && normalizeQuery(c) === c)) return null;
  if (new Set(custom).size !== custom.length) return null;
  if (!isObj(description) || !isId(description.provider)) return null;
  const d = description;
  if (!isBool(d.character) || !isBool(d.localizable) || !isBool(d.otherGeneral)) return null;
  if (!isBool(d.regions) || !isInt(d.maxTerms, 0, 128)) return null;
  return {
    v: 2,
    mode: mode as AnnotateMode,
    steps: { tagger: steps.tagger, region: steps.region, description: steps.description },
    tagger: {
      modelId: tagger.modelId,
      kinds: [...tagger.kinds],
      general: tagger.general,
      character: tagger.character,
    },
    region: {
      provider: region.provider,
      localizable: region.localizable,
      fixed: [...region.fixed],
      custom: [...(custom as string[])],
      maxBoxes: region.maxBoxes,
    },
    description: {
      provider: description.provider as string | null,
      character: d.character,
      localizable: d.localizable,
      otherGeneral: d.otherGeneral,
      regions: d.regions,
      maxTerms: d.maxTerms,
      prompts: version === 2 ? parsePrompts(d.prompts) : {},
    },
  };
}

export function loadAnnotatePrefs(): AnnotatePrefs {
  try {
    const raw = localStorage.getItem(ANNOTATE_PREFS_KEY);
    if (raw !== null) return parse(JSON.parse(raw), 2) ?? defaultAnnotatePrefs();
    const v1 = localStorage.getItem(ANNOTATE_PREFS_V1_KEY);
    if (v1 !== null) return parse(JSON.parse(v1), 1) ?? defaultAnnotatePrefs();
    const prefs = defaultAnnotatePrefs();
    const legacy = localStorage.getItem(LEGACY_MODEL_KEY);
    if (legacy && isId(legacy)) prefs.tagger.modelId = legacy;
    return prefs;
  } catch {
    return defaultAnnotatePrefs();
  }
}

export function saveAnnotatePrefs(prefs: AnnotatePrefs) {
  try {
    localStorage.setItem(ANNOTATE_PREFS_KEY, JSON.stringify(prefs));
    localStorage.removeItem(ANNOTATE_PREFS_V1_KEY);
  } catch {
    // 存储不可用（隐私模式、配额）时不记住
  }
}

// ---------- 区域条目的相关查询合并（单独的键） ----------

/** 相关查询的合并（RegionRun.merge_related 与 overlap_iou） */
export interface RegionMergePrefs {
  related: boolean;
  /** 0.5–0.95 */
  iou: number;
}

/** 各区域提供方上次的合并设置：`{ v: 1, providers: { <provider>: RegionMergePrefs } }` */
export const REGION_MERGE_KEY = "descrit.annotateDialog.regionMerge.v1";
/** 记住的合并设置最多这么多个提供方（越靠后越近：改动时移到最后） */
const MAX_REMEMBERED_MERGES = 64;
export const MIN_OVERLAP_IOU = 0.5;
export const MAX_OVERLAP_IOU = 0.95;
/** 没有记住时的合并设置（与契约的默认值一致） */
export const DEFAULT_REGION_MERGE: Readonly<RegionMergePrefs> = { related: true, iou: 0.8 };

export const isOverlapIou = (v: unknown): v is number =>
  typeof v === "number" && v >= MIN_OVERLAP_IOU && v <= MAX_OVERLAP_IOU;

/** 记住的合并设置：结构或版本不符时为空；不合法的条目逐条丢弃；超过上限时保留最近的 */
export function loadRegionMerge(): Record<string, RegionMergePrefs> {
  const out: Record<string, RegionMergePrefs> = {};
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(REGION_MERGE_KEY) ?? "null");
    if (!isObj(raw) || raw.v !== 1 || !isObj(raw.providers)) return out;
    for (const [provider, v] of Object.entries(raw.providers).slice(-MAX_REMEMBERED_MERGES)) {
      if (!isId(provider) || !isObj(v) || !isBool(v.related) || !isOverlapIou(v.iou)) continue;
      out[provider] = { related: v.related, iou: v.iou };
    }
  } catch {
    // 读取失败（不是 JSON、存储不可用）时没有记住的值
  }
  return out;
}

/** providers 按最近改动排序（越靠后越近）；超过上限时去掉最早的，不调整顺序 */
export function saveRegionMerge(providers: Readonly<Record<string, RegionMergePrefs>>) {
  try {
    const kept = Object.fromEntries(Object.entries(providers).slice(-MAX_REMEMBERED_MERGES));
    localStorage.setItem(REGION_MERGE_KEY, JSON.stringify({ v: 1, providers: kept }));
  } catch {
    // 存储不可用（隐私模式、配额）时不记住
  }
}
