// 运行标注弹窗记在本机的模式与参数（localStorage，带版本）。只在打开弹窗时读一次；
// 结构不符合（版本不同、字段缺失或取值不合法）时整体回到默认值。提供方记 id，不存在时由弹窗回到默认。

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
}

export interface AnnotatePrefs {
  v: 1;
  mode: AnnotateMode;
  /** 完整采集中各步是否勾选 */
  steps: { tagger: boolean; region: boolean; description: boolean };
  tagger: TaggerPrefs;
  region: RegionPrefs;
  description: DescriptionPrefs;
}

export const ANNOTATE_PREFS_KEY = "descrit.annotateDialog.v1";
/** 之前的版本只记住模型 */
const LEGACY_MODEL_KEY = "descrit.annotateModel";

export function defaultAnnotatePrefs(): AnnotatePrefs {
  return {
    v: 1,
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

function parse(raw: unknown): AnnotatePrefs | null {
  if (!isObj(raw) || raw.v !== 1) return null;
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
    v: 1,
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
    },
  };
}

export function loadAnnotatePrefs(): AnnotatePrefs {
  try {
    const raw = localStorage.getItem(ANNOTATE_PREFS_KEY);
    if (raw !== null) return parse(JSON.parse(raw)) ?? defaultAnnotatePrefs();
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
  } catch {
    // 存储不可用（隐私模式、配额）时不记住
  }
}
