// 资源库筛选状态 ↔ 地址栏参数 ↔ 契约中的 AssetFilter / AssetQuery。
//
// 范围（scope）由路由决定：全部资源、回收站、某个集合。其余筛选条件放在查询参数里，
// 这样前进后退、刷新页面、从单图视图返回时，筛选结果保持一致。
import {
  ASSET_MIMES,
  ASSET_ORIGINS,
  ASSET_SORTS,
  type AssetBatchFilter,
  type AssetFilter,
  type AssetMime,
  type AssetOrigin,
  type AssetQuery,
  type AssetSort,
  BATCH_VERDICTS,
  type BatchVerdict,
  RATINGS,
  type Rating,
  REVIEW_STATES,
  type ReviewState,
  type Ulid,
} from "../api/types";

export type LibraryScope =
  | { kind: "all" }
  | { kind: "trash" }
  | { kind: "collection"; collectionId: Ulid };

export interface LibraryFilter {
  text: string;
  reviewStates: ReviewState[];
  mimes: AssetMime[];
  origin: AssetOrigin | null;
  /** RFC 3339 UTC */
  importedAfter: string | null;
  /** RFC 3339 UTC */
  importedBefore: string | null;
  minWidth: number | null;
  minHeight: number | null;
  /** 词条包含（AND）与排除；名称原样（不得含逗号） */
  tagsInclude: string[];
  tagsExclude: string[];
  ratings: Rating[];
  /** true 只看 protected 的 draft；false 排除它们；null 不限 */
  protected: boolean | null;
  /** true 只看有待审提议的；false 只看没有的；null 不限 */
  hasPendingProposals: boolean | null;
  /** true 只看有 open 问题的；false 只看没有的；null 不限（M2b） */
  hasIssues: boolean | null;
  /** 只看某个抽检批次的成员（抽检上下文的胶片条来源，M2b） */
  reviewBatch: AssetBatchFilter | null;
  /** 只看某个数据集的成员（数据集成员与漏斗跳转，M3） */
  datasetId: Ulid | null;
  /** 基准有没有词条 / NL / 区域条目 / 分级；null 不限（漏斗跳转，M3） */
  hasTags: boolean | null;
  hasNl: boolean | null;
  hasItems: boolean | null;
  hasRating: boolean | null;
}

export interface LibraryView {
  scope: LibraryScope;
  filter: LibraryFilter;
  sort: AssetSort;
}

export const DEFAULT_SORT: AssetSort = "imported_desc";
export const TEXT_MAX_LENGTH = 200;
export const PAGE_SIZE = 200;
/** 契约 AssetFilter.tags_include / tags_exclude 的上限 */
export const TAGS_FILTER_MAX = 50;

export const emptyFilter: LibraryFilter = {
  text: "",
  reviewStates: [],
  mimes: [],
  origin: null,
  importedAfter: null,
  importedBefore: null,
  minWidth: null,
  minHeight: null,
  tagsInclude: [],
  tagsExclude: [],
  ratings: [],
  protected: null,
  hasPendingProposals: null,
  hasIssues: null,
  reviewBatch: null,
  datasetId: null,
  hasTags: null,
  hasNl: null,
  hasItems: null,
  hasRating: null,
};

/** 词条筛选中的名称：去掉首尾空白；空、过长、含逗号或控制字符的丢弃（契约 TermName） */
export function cleanTagNames(names: readonly string[]): string[] {
  const out: string[] = [];
  for (const raw of names) {
    const n = raw.trim();
    // biome-ignore lint/suspicious/noControlCharactersInRegex: 契约 TermName 不允许控制字符
    if (!n || n.length > 200 || /[,\x00-\x1F\x7F]/.test(n) || out.includes(n)) continue;
    out.push(n);
  }
  return out.slice(0, TAGS_FILTER_MAX);
}

function ordered<T>(values: readonly T[], order: readonly T[]): T[] {
  const set = new Set(values);
  return order.filter((v) => set.has(v));
}

function positiveInt(v: number | null): number | null {
  if (v === null || !Number.isFinite(v)) return null;
  const n = Math.floor(v);
  return n >= 1 ? n : null;
}

/** 筛选条件本身（不含 status 与 collection_id），用于保存智能集合 */
export function filterConditions(filter: LibraryFilter): AssetFilter {
  const out: AssetFilter = {};
  const text = filter.text.trim().slice(0, TEXT_MAX_LENGTH);
  if (text) out.text = text;
  const states = ordered(filter.reviewStates, REVIEW_STATES);
  if (states.length > 0) out.review_states = states;
  const mimes = ordered(filter.mimes, ASSET_MIMES);
  if (mimes.length > 0) out.mime = mimes;
  if (filter.origin) out.origin = filter.origin;
  if (filter.importedAfter) out.imported_after = filter.importedAfter;
  if (filter.importedBefore) out.imported_before = filter.importedBefore;
  const w = positiveInt(filter.minWidth);
  if (w !== null) out.min_width = w;
  const h = positiveInt(filter.minHeight);
  if (h !== null) out.min_height = h;
  const include = cleanTagNames(filter.tagsInclude);
  if (include.length > 0) out.tags_include = include;
  const exclude = cleanTagNames(filter.tagsExclude);
  if (exclude.length > 0) out.tags_exclude = exclude;
  const ratings = ordered(filter.ratings, RATINGS);
  if (ratings.length > 0) out.ratings = ratings;
  if (filter.protected !== null) out.protected = filter.protected;
  if (filter.hasPendingProposals !== null) out.has_pending_proposals = filter.hasPendingProposals;
  if (filter.hasIssues !== null) out.has_issues = filter.hasIssues;
  if (filter.reviewBatch) out.review_batch = filter.reviewBatch;
  if (filter.datasetId) out.dataset_id = filter.datasetId;
  if (filter.hasTags !== null) out.has_tags = filter.hasTags;
  if (filter.hasNl !== null) out.has_nl = filter.hasNl;
  if (filter.hasItems !== null) out.has_items = filter.hasItems;
  if (filter.hasRating !== null) out.has_rating = filter.hasRating;
  return out;
}

/** 当前视图对应的 AssetFilter（同时用于查询与 Selection.filter） */
export function toAssetFilter(view: Pick<LibraryView, "scope" | "filter">): AssetFilter {
  const out: AssetFilter = {
    status: view.scope.kind === "trash" ? "trashed" : "active",
    ...filterConditions(view.filter),
  };
  if (view.scope.kind === "collection") out.collection_id = view.scope.collectionId;
  return out;
}

export function toAssetQuery(
  view: LibraryView,
  cursor: string | null = null,
  limit = PAGE_SIZE,
): AssetQuery {
  const q: AssetQuery = { filter: toAssetFilter(view), sort: view.sort, limit };
  if (cursor) q.cursor = cursor;
  return q;
}

/** 有没有设置除范围以外的筛选条件 */
export function hasConditions(filter: LibraryFilter): boolean {
  return Object.keys(filterConditions(filter)).length > 0;
}

// ---------- 地址栏参数 ----------

const MIME_SHORT: Record<AssetMime, string> = {
  "image/jpeg": "jpeg",
  "image/png": "png",
  "image/webp": "webp",
};
const MIME_FROM_SHORT = new Map(Object.entries(MIME_SHORT).map(([k, v]) => [v, k as AssetMime]));

function list(params: URLSearchParams, key: string): string[] {
  const raw = params.get(key);
  if (!raw) return [];
  return raw
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
}

function num(params: URLSearchParams, key: string): number | null {
  const raw = params.get(key);
  if (!raw) return null;
  return positiveInt(Number(raw));
}

function bool(params: URLSearchParams, key: string): boolean | null {
  const raw = params.get(key);
  return raw === "1" ? true : raw === "0" ? false : null;
}

function timestamp(params: URLSearchParams, key: string): string | null {
  const raw = params.get(key);
  if (!raw) return null;
  const t = Date.parse(raw);
  return Number.isNaN(t) ? null : new Date(t).toISOString().replace(/\.\d{3}Z$/, "Z");
}

const ULID_RE = /^[0-9A-HJKMNP-TV-Z]{26}$/;

function ulidParam(params: URLSearchParams, key: string): string | null {
  const v = params.get(key);
  return v && ULID_RE.test(v) ? v : null;
}

/** 抽检批次的筛选：batch（批次 ID）、batch_sampled（1 / 0）、verdict（逗号分隔） */
function batchParam(params: URLSearchParams): AssetBatchFilter | null {
  const id = params.get("batch");
  if (!id || !ULID_RE.test(id)) return null;
  const out: AssetBatchFilter = { batch_id: id };
  const sampled = bool(params, "batch_sampled");
  if (sampled !== null) out.sampled = sampled;
  const verdicts = list(params, "verdict").filter((v): v is BatchVerdict =>
    (BATCH_VERDICTS as readonly string[]).includes(v),
  );
  if (verdicts.length > 0) out.verdicts = ordered(verdicts, BATCH_VERDICTS);
  return out;
}

export function parseFilterParams(params: URLSearchParams): {
  filter: LibraryFilter;
  sort: AssetSort;
} {
  const states = list(params, "state").filter((s): s is ReviewState =>
    (REVIEW_STATES as readonly string[]).includes(s),
  );
  const mimes = list(params, "mime")
    .map((s) => MIME_FROM_SHORT.get(s))
    .filter((m): m is AssetMime => m !== undefined);
  const originRaw = params.get("origin");
  const origin = (ASSET_ORIGINS as readonly string[]).includes(originRaw ?? "")
    ? (originRaw as AssetOrigin)
    : null;
  const ratings = list(params, "rating").filter((r): r is Rating =>
    (RATINGS as readonly string[]).includes(r),
  );
  const sortRaw = params.get("sort");
  const sort = (ASSET_SORTS as readonly string[]).includes(sortRaw ?? "")
    ? (sortRaw as AssetSort)
    : DEFAULT_SORT;
  return {
    filter: {
      text: (params.get("q") ?? "").slice(0, TEXT_MAX_LENGTH),
      reviewStates: ordered(states, REVIEW_STATES),
      mimes: ordered(mimes, ASSET_MIMES),
      origin,
      importedAfter: timestamp(params, "after"),
      importedBefore: timestamp(params, "before"),
      minWidth: num(params, "minw"),
      minHeight: num(params, "minh"),
      tagsInclude: cleanTagNames(list(params, "tag")),
      tagsExclude: cleanTagNames(list(params, "xtag")),
      ratings: ordered(ratings, RATINGS),
      protected: bool(params, "protected"),
      hasPendingProposals: bool(params, "pending"),
      hasIssues: bool(params, "issues"),
      reviewBatch: batchParam(params),
      datasetId: ulidParam(params, "dataset"),
      hasTags: bool(params, "has_tags"),
      hasNl: bool(params, "has_nl"),
      hasItems: bool(params, "has_items"),
      hasRating: bool(params, "has_rating"),
    },
    sort,
  };
}

/**
 * 把筛选条件写回查询参数。保留与筛选无关的参数（例如 asset）。
 */
export function writeFilterParams(
  base: URLSearchParams,
  filter: LibraryFilter,
  sort: AssetSort,
): URLSearchParams {
  const params = new URLSearchParams(base);
  for (const key of [
    "q",
    "state",
    "mime",
    "origin",
    "after",
    "before",
    "minw",
    "minh",
    "tag",
    "xtag",
    "rating",
    "protected",
    "pending",
    "issues",
    "batch",
    "batch_sampled",
    "verdict",
    "dataset",
    "has_tags",
    "has_nl",
    "has_items",
    "has_rating",
    "sort",
  ]) {
    params.delete(key);
  }
  const c = filterConditions(filter);
  if (c.text) params.set("q", c.text);
  if (c.review_states) params.set("state", c.review_states.join(","));
  if (c.mime) params.set("mime", c.mime.map((m) => MIME_SHORT[m]).join(","));
  if (c.origin) params.set("origin", c.origin);
  if (c.imported_after) params.set("after", c.imported_after);
  if (c.imported_before) params.set("before", c.imported_before);
  if (c.min_width) params.set("minw", String(c.min_width));
  if (c.min_height) params.set("minh", String(c.min_height));
  if (c.tags_include) params.set("tag", c.tags_include.join(","));
  if (c.tags_exclude) params.set("xtag", c.tags_exclude.join(","));
  if (c.ratings) params.set("rating", c.ratings.join(","));
  if (c.protected !== undefined) params.set("protected", c.protected ? "1" : "0");
  if (c.has_pending_proposals !== undefined) {
    params.set("pending", c.has_pending_proposals ? "1" : "0");
  }
  if (c.has_issues !== undefined) params.set("issues", c.has_issues ? "1" : "0");
  if (c.review_batch) {
    params.set("batch", c.review_batch.batch_id);
    if (c.review_batch.sampled !== undefined) {
      params.set("batch_sampled", c.review_batch.sampled ? "1" : "0");
    }
    if (c.review_batch.verdicts && c.review_batch.verdicts.length > 0) {
      params.set("verdict", c.review_batch.verdicts.join(","));
    }
  }
  if (c.dataset_id) params.set("dataset", c.dataset_id);
  for (const [key, v] of [
    ["has_tags", c.has_tags],
    ["has_nl", c.has_nl],
    ["has_items", c.has_items],
    ["has_rating", c.has_rating],
  ] as const) {
    if (v !== undefined) params.set(key, v ? "1" : "0");
  }
  if (sort !== DEFAULT_SORT) params.set("sort", sort);
  return params;
}

/**
 * 契约 AssetFilter → 资源库的范围与筛选条件（漏斗跳转等由数据生成的筛选，M3）。
 * status 为 trashed 时是回收站，有 collection_id 时是该集合，其余条件逐项对应；不认识的条件忽略。
 */
export function viewFromAssetFilter(f: AssetFilter): Pick<LibraryView, "scope" | "filter"> {
  const scope: LibraryScope =
    f.status === "trashed"
      ? { kind: "trash" }
      : f.collection_id
        ? { kind: "collection", collectionId: f.collection_id }
        : { kind: "all" };
  return {
    scope,
    filter: {
      ...emptyFilter,
      text: f.text ?? "",
      reviewStates: ordered(f.review_states ?? [], REVIEW_STATES),
      mimes: ordered(f.mime ?? [], ASSET_MIMES),
      origin: f.origin ?? null,
      importedAfter: f.imported_after ?? null,
      importedBefore: f.imported_before ?? null,
      minWidth: f.min_width ?? null,
      minHeight: f.min_height ?? null,
      tagsInclude: cleanTagNames(f.tags_include ?? []),
      tagsExclude: cleanTagNames(f.tags_exclude ?? []),
      ratings: ordered(f.ratings ?? [], RATINGS),
      protected: f.protected ?? null,
      hasPendingProposals: f.has_pending_proposals ?? null,
      hasIssues: f.has_issues ?? null,
      reviewBatch: f.review_batch ?? null,
      datasetId: f.dataset_id ?? null,
      hasTags: f.has_tags ?? null,
      hasNl: f.has_nl ?? null,
      hasItems: f.has_items ?? null,
      hasRating: f.has_rating ?? null,
    },
  };
}

/** 打开资源库并带上这个筛选的地址 */
export function libraryPathFor(f: AssetFilter): string {
  const view = viewFromAssetFilter(f);
  const q = writeFilterParams(new URLSearchParams(), view.filter, DEFAULT_SORT).toString();
  return `${scopePath(view.scope)}${q ? `?${q}` : ""}`;
}

// ---------- 路由 ----------

export function scopePath(scope: LibraryScope): string {
  switch (scope.kind) {
    case "all":
      return "/library";
    case "trash":
      return "/library/trash";
    case "collection":
      return `/library/collections/${scope.collectionId}`;
  }
}

/** 本地日期（YYYY-MM-DD）的起点 → RFC 3339 UTC */
export function localDateToTimestamp(date: string, endOfDay = false): string | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  if (!m) return null;
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]) + (endOfDay ? 1 : 0));
  return d.toISOString().replace(/\.\d{3}Z$/, "Z");
}

/** RFC 3339 → 本地日期（YYYY-MM-DD）。endOfDay 与 localDateToTimestamp 对应 */
export function timestampToLocalDate(ts: string, endOfDay = false): string {
  const d = new Date(Date.parse(ts) - (endOfDay ? 1 : 0));
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}
