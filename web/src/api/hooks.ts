// TanStack Query 的查询键与数据钩子。所有请求都经过 openapi-fetch 客户端，类型来自契约。
import {
  hashKey,
  type InfiniteData,
  type Query,
  type QueryClient,
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useMemo } from "react";
import { splitSelection } from "../lib/selection";
import { ApiRequestError, api, unwrap, unwrapVoid } from "./client";
import { isDeletedQuery } from "./deleted";
import type {
  AssetDetail,
  AssetPage,
  AssetQuery,
  AssetSummary,
  CollectionCreate,
  CollectionPatch,
  Job,
  JobItemStatus,
  JobStatus,
  Meta,
  PathImportRequest,
  Selection,
} from "./types";

export const queryKeys = {
  meta: ["meta"] as const,
  stats: ["library-stats"] as const,
  collections: ["collections"] as const,
  assetsAll: ["assets"] as const,
  assets: (q: Omit<AssetQuery, "cursor">) => ["assets", q] as const,
  assetAll: ["asset"] as const,
  asset: (id: string) => ["asset", id] as const,
  importRoots: ["import-roots"] as const,
  jobsAll: ["jobs"] as const,
  jobs: (status: readonly JobStatus[] | null) => ["jobs", "list", status ?? "all"] as const,
  job: (id: string) => ["jobs", "one", id] as const,
  jobItems: (id: string, status: readonly JobItemStatus[] | null) =>
    ["jobs", "items", id, status ?? "all"] as const,
};

// ---------- 系统 ----------

export function useMeta() {
  return useQuery({
    queryKey: queryKeys.meta,
    queryFn: () => unwrap(api.GET("/api/meta")),
    staleTime: 5 * 60 * 1000,
  });
}

/** Meta 尚未加载时使用的保守上限 */
export const FALLBACK_LIMITS: Meta["limits"] = {
  max_upload_batch_bytes: 64 * 1024 * 1024,
  max_selection_ids: 10000,
};

export function useLibraryStats() {
  return useQuery({
    queryKey: queryKeys.stats,
    queryFn: () => unwrap(api.GET("/api/library/stats")),
  });
}

// ---------- 资源 ----------

export function useAssetPages(query: Omit<AssetQuery, "cursor">, enabled = true) {
  const key = queryKeys.assets(query);
  const hash = hashKey(key);
  const result = useInfiniteQuery({
    queryKey: key,
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) => {
      // 深度重拉留下的大页：从头重拉时按同样的大小，保持已加载的条数（见 deepRefetch）
      const limit = bigPageLimit(hash, pageParam) ?? query.limit;
      const body = { ...query, ...(limit !== undefined ? { limit } : {}) };
      return unwrap(
        api.POST("/api/assets/query", {
          body: pageParam ? { ...body, cursor: pageParam } : body,
          signal,
        }),
      );
    },
    getNextPageParam: (last: AssetPage) => last.next_cursor,
    enabled,
  });
  const pages = result.data?.pages;
  // 刷新时只替换第一页（refreshAssetLists），页与页之间可能有重复，按 asset_id 去重
  const items = useMemo<AssetSummary[]>(() => {
    if (!pages) return [];
    const seen = new Set<string>();
    const out: AssetSummary[] = [];
    for (const p of pages)
      for (const a of p.items) {
        if (seen.has(a.asset_id)) continue;
        seen.add(a.asset_id);
        out.push(a);
      }
    return out;
  }, [pages]);
  const total = pages && pages.length > 0 ? (pages[pages.length - 1]?.total ?? 0) : 0;
  return { ...result, items, total };
}

export function useAsset(id: string | null) {
  return useQuery({
    queryKey: queryKeys.asset(id ?? ""),
    queryFn: () =>
      unwrap(api.GET("/api/assets/{asset_id}", { params: { path: { asset_id: id ?? "" } } })),
    enabled: id !== null,
  });
}

/** 在已加载的列表缓存中替换一个资源（修改标题后立即生效，不必重新拉取全部分页） */
function patchAssetInLists(qc: QueryClient, detail: AssetDetail) {
  const { sources: _s, collections: _c, ...summary } = detail;
  qc.setQueriesData<InfiniteData<AssetPage>>({ queryKey: queryKeys.assetsAll }, (data) => {
    if (!data) return data;
    return {
      ...data,
      pages: data.pages.map((p) => ({
        ...p,
        items: p.items.map((a) => (a.asset_id === summary.asset_id ? summary : a)),
      })),
    };
  });
}

export function usePatchAsset() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, title }: { id: string; title: string }) =>
      unwrap(
        api.PATCH("/api/assets/{asset_id}", {
          params: { path: { asset_id: id } },
          body: { title },
        }),
      ),
    onSuccess: (detail) => {
      qc.setQueryData(queryKeys.asset(detail.asset_id), detail);
      patchAssetInLists(qc, detail);
    },
  });
}

export type AssetPages = InfiniteData<AssetPage, string | null>;

/**
 * 本客户端最近移出列表的资源（移入回收站、恢复、移出集合）。随后到达的 assets.changed 事件
 * 会带着这些 ID：它们已经从当前列表中去掉，不应因此放弃接上已加载的部分。
 */
const recentlyRemoved = new Map<string, number>();
const RECENTLY_REMOVED_MS = 60_000;

function noteRemoved(ids: ReadonlySet<string>) {
  const now = Date.now();
  for (const id of ids) {
    recentlyRemoved.delete(id);
    recentlyRemoved.set(id, now);
  }
  while (recentlyRemoved.size > 20_000) {
    const oldest = recentlyRemoved.keys().next().value;
    if (oldest === undefined) break;
    recentlyRemoved.delete(oldest);
  }
}

function removedRecently(id: string): boolean {
  const at = recentlyRemoved.get(id);
  return at !== undefined && Date.now() - at < RECENTLY_REMOVED_MS;
}

/** 测试用 */
export function resetRefreshState() {
  recentlyRemoved.clear();
  bigPages.clear();
  viewports.clear();
}

// ---------- 深度滚动列表的刷新回退（plan §4.4） ----------

/** 深度重拉每次请求的条数与请求数上限（最多 5 000 项） */
export const DEEP_PAGE_LIMIT = 500;
export const DEEP_MAX_REQUESTS = 10;

/** 深度重拉得到的大页：列表 × 游标 → 条数。之后从头重拉（TanStack Query 按页数重拉）时仍按这个大小 */
const bigPages = new Map<string, number>();

function bigPageLimit(hash: string, cursor: string | null): number | undefined {
  return bigPages.get(`${hash}|${cursor ?? ""}`);
}

/** 列表当前的视口：第一个可见资源与最后一个可见位置，以及按资源恢复滚动位置 */
export interface ListViewport {
  firstId: string | null;
  lastIndex: number;
  restore: (assetId: string) => void;
}

const viewports = new Map<string, () => ListViewport | null>();

/** 资源库页面登记列表的视口（刷新回退时用来决定重拉多少，并恢复滚动位置） */
export function registerListViewport(
  query: Omit<AssetQuery, "cursor">,
  get: () => ListViewport | null,
): () => void {
  const hash = hashKey(queryKeys.assets(query));
  viewports.set(hash, get);
  return () => {
    if (viewports.get(hash) === get) viewports.delete(hash);
  };
}

/**
 * 不能安全接上、且已加载超过 REFETCH_ALL_MAX_PAGES 页时：用 limit=500 依次重拉，直到覆盖当前视口之后一页，
 * 最多 DEEP_MAX_REQUESTS 个请求；超过时返回 null（回退为只保留第一页）。
 */
async function deepRefetch(
  query: Query,
  q: AssetQuery,
  loaded: number,
): Promise<AssetPages | null> {
  const vp = viewports.get(query.queryHash)?.() ?? null;
  const need = (vp ? vp.lastIndex + 1 : loaded) + PAGE_SIZE_DEFAULT;
  if (need > DEEP_PAGE_LIMIT * DEEP_MAX_REQUESTS) return null;
  const pages: AssetPage[] = [];
  const pageParams: (string | null)[] = [];
  let cursor: string | null = null;
  let count = 0;
  for (let i = 0; i < DEEP_MAX_REQUESTS; i++) {
    const body: AssetQuery = { ...q, limit: DEEP_PAGE_LIMIT, ...(cursor ? { cursor } : {}) };
    let page: AssetPage;
    try {
      page = await unwrap(api.POST("/api/assets/query", { body }));
    } catch {
      return null;
    }
    pages.push(page);
    pageParams.push(cursor);
    count += page.items.length;
    if (page.next_cursor === null || count >= need) break;
    cursor = page.next_cursor;
  }
  const last = pages[pages.length - 1];
  if (!last || (count < need && last.next_cursor !== null)) return null;
  for (const p of pageParams) bigPages.set(`${query.queryHash}|${p ?? ""}`, DEEP_PAGE_LIMIT);
  return { pages, pageParams };
}

/** 重拉后按视口中第一个可见资源恢复滚动位置 */
function restoreViewport(query: Query) {
  const vp = viewports.get(query.queryHash)?.() ?? null;
  // 取重拉之前记下的资源：此时视口仍是旧位置
  if (!vp?.firstId) return () => {};
  const id = vp.firstId;
  return () => {
    const now = viewports.get(query.queryHash)?.() ?? null;
    now?.restore(id);
  };
}

/** 刷新时拉取第一页之外，已加载不超过这么多页的列表直接从头重新拉取（请求数有限，滚动位置不变） */
const REFETCH_ALL_MAX_PAGES = 3;
/** 资源列表默认的分页大小（与 lib/filterQuery 的 PAGE_SIZE 相同） */
const PAGE_SIZE_DEFAULT = 200;

/**
 * 刷新的依据。
 * - changed：发生变化的资源；null 表示未知（事件中 asset_ids 为空、集合成员或筛选变化）；
 * - removed：本客户端的操作中已知移出列表的资源（例如刚移入回收站的）；
 * - only：只刷新满足条件的列表（例如只刷新按某个集合筛选的列表）；
 * - unknownFor：对满足条件的列表按 changed 未知处理。
 */
export interface RefreshHint {
  changed: readonly string[] | null;
  removed?: ReadonlySet<string>;
  only?: (q: AssetQuery) => boolean;
  unknownFor?: (q: AssetQuery) => boolean;
}

/**
 * 用新拉取的第一页替换列表开头，接上已加载内容中它之后的部分。
 * 游标是键集游标（「某一项之后」），已加载的最后一页的 next_cursor 仍然有效。
 * 只在 spliceDecision 判定安全时使用；第一页的最后一项不在已加载的内容中时只保留第一页。
 */
export function spliceFirstPage(
  data: AssetPages,
  first: AssetPage,
  removed?: ReadonlySet<string>,
): AssetPages {
  const onlyFirst: AssetPages = { pages: [first], pageParams: [null] };
  const last = first.items[first.items.length - 1];
  const lastPage = data.pages[data.pages.length - 1];
  if (first.next_cursor === null || last === undefined || !lastPage) return onlyFirst;
  // 找到第一页最后一项所在的原分页，之后的分页保持原来的边界与 pageParams：
  // 页数仍与已加载的条数相符，之后「从头重新拉取」时 TanStack Query 按页数重拉，条数不会变少
  let pageAt = -1;
  let itemAt = -1;
  for (let i = 0; i < data.pages.length && pageAt < 0; i++) {
    const j = data.pages[i]?.items.findIndex((a) => a.asset_id === last.asset_id) ?? -1;
    if (j >= 0) {
      pageAt = i;
      itemAt = j;
    }
  }
  if (pageAt < 0) return onlyFirst;
  const inFirst = new Set(first.items.map((a) => a.asset_id));
  const keep = (a: AssetSummary) => !inFirst.has(a.asset_id) && !removed?.has(a.asset_id);
  const pages: AssetPage[] = [first];
  const pageParams: (string | null)[] = [null];
  for (let i = pageAt; i < data.pages.length; i++) {
    const page = data.pages[i] as AssetPage;
    const items = (i === pageAt ? page.items.slice(itemAt + 1) : page.items).filter(keep);
    if (items.length === 0 && i < data.pages.length - 1) continue;
    pages.push({ ...page, items });
    pageParams.push(i === pageAt ? first.next_cursor : (data.pageParams[i] ?? null));
  }
  if (pages.length === 1 || pages.every((p, i) => i === 0 || p.items.length === 0)) {
    return onlyFirst;
  }
  // 总数取最新的
  pages[pages.length - 1] = { ...(pages[pages.length - 1] as AssetPage), total: first.total };
  return { pages, pageParams };
}

/** 每次刷新最多重新读取这么多个变化的资源，再多就不接上 */
const MAX_VERIFY = 20;

interface SpliceDecision {
  splice: boolean;
  /** 需要重新读取确认的变化资源（只在筛选条件仅有 status 时） */
  verify: string[];
}

/** 筛选条件只有 status（全部资源、回收站）：资源是否属于列表只取决于状态 */
function statusOnly(query: AssetQuery): boolean {
  return Object.keys(query.filter).every((k) => k === "status");
}

/**
 * 能否把新的第一页接上已加载的部分（否则只保留第一页或从头重新拉取）。前提：
 * - 排序为默认的导入时间倒序：资源的位置由导入时间决定、不会移动，新导入的只会出现在最前面；
 *   其它排序下变化可能落在已加载范围的任何位置；
 * - 变化的资源已知（事件中 asset_ids 不为空）。
 * 每个变化的资源：在新的第一页中、或是本客户端已知移出的（removed，或 RECENTLY_REMOVED_MS 内
 * 移出过的），不影响接上的部分。其余的：
 * - 筛选条件只有 status 时，返回 verify，由 verifyChanges 逐个重新读取确认（例如导入重复文件时
 *   合并来源的资源）；
 * - 其它筛选条件下（集合、全文、格式等），状态不能决定是否属于列表，不接上；并要求总数一致：
 *   新总数 = 原总数 + 第一页中新出现的 − 本次移出的已加载资源。
 */
export function spliceDecision(
  query: AssetQuery,
  data: AssetPages,
  first: AssetPage,
  hint: RefreshHint,
): SpliceDecision {
  const no: SpliceDecision = { splice: false, verify: [] };
  if ((query.sort ?? "imported_desc") !== "imported_desc") return no;
  if (hint.changed === null || hint.unknownFor?.(query)) return no;
  const lastPage = data.pages[data.pages.length - 1];
  if (!lastPage) return no;
  const inFirst = new Set(first.items.map((a) => a.asset_id));
  const removedKnown = (id: string) => !!hint.removed?.has(id) || removedRecently(id);
  const rest = hint.changed.filter((id) => !inFirst.has(id) && !removedKnown(id));
  if (statusOnly(query)) {
    return rest.length > MAX_VERIFY ? no : { splice: true, verify: rest };
  }
  if (rest.length > 0) return no;
  const loaded = new Set(data.pages.flatMap((p) => p.items.map((a) => a.asset_id)));
  const appeared = first.items.filter((a) => !loaded.has(a.asset_id)).length;
  let dropped = 0;
  for (const id of loaded) if (hint.removed?.has(id) && !inFirst.has(id)) dropped += 1;
  if (first.total !== lastPage.total + appeared - dropped) return no;
  return { splice: true, verify: [] };
}

/**
 * 重新读取 verify 中的资源，判断接上是否仍然正确（筛选条件只有 status、导入时间倒序）：
 * - 已加载在第一页之后的：必须仍是这个列表的状态，并返回最新内容用于更新显示；
 * - 没有加载的：已删除、状态不属于这个列表，或导入时间早于已加载的最后一项（排在已加载范围之后，
 *   滚动到那里时才加载）的，都不影响已加载的部分；否则它应当出现在已加载范围内，不接上。
 *   已加载到底（next_cursor 为 null）时没有「之后」，任何属于列表的变化都不接上。
 * @returns 可以接上时为要更新的资源内容，否则为 null
 */
async function verifyChanges(
  query: AssetQuery,
  data: AssetPages,
  ids: readonly string[],
): Promise<Map<string, AssetSummary> | null> {
  const status = query.filter.status ?? "active";
  const items = data.pages.flatMap((p) => p.items);
  const loaded = new Set(items.map((a) => a.asset_id));
  const last = items[items.length - 1];
  const atEnd = data.pages[data.pages.length - 1]?.next_cursor === null;
  const fresh = new Map<string, AssetSummary>();
  for (const id of ids) {
    let detail: AssetDetail | null;
    try {
      detail = await unwrap(
        api.GET("/api/assets/{asset_id}", { params: { path: { asset_id: id } } }),
      );
    } catch (e) {
      if (!(e instanceof ApiRequestError && e.status === 404)) return null;
      detail = null;
    }
    if (loaded.has(id)) {
      if (!detail || detail.status !== status) return null;
      const { sources: _s, collections: _c, ...summary } = detail;
      fresh.set(id, summary);
      continue;
    }
    if (!detail || detail.status !== status) continue;
    if (atEnd || !last || detail.imported_at >= last.imported_at) return null;
  }
  return fresh;
}

/** 等到列表不在拉取中（或被移除） */
function whenIdle(qc: QueryClient, query: Query): Promise<void> {
  if (query.state.fetchStatus !== "fetching") return Promise.resolve();
  return new Promise((resolve) => {
    const unsubscribe = qc.getQueryCache().subscribe((e) => {
      if (e.query !== query) return;
      if (e.type === "removed" || query.state.fetchStatus !== "fetching") {
        unsubscribe();
        resolve();
      }
    });
  });
}

async function refreshOne(qc: QueryClient, query: Query, hint: RefreshHint): Promise<void> {
  const key = query.queryKey;
  const q = key[1] as AssetQuery;
  if (!query.isActive()) {
    // 未显示的列表：只保留第一页并标记过期，下次显示时只拉取一页
    const data = query.state.data as AssetPages | undefined;
    if (data && data.pages.length > 1) {
      qc.setQueryData<AssetPages>(key, {
        pages: data.pages.slice(0, 1),
        pageParams: data.pageParams.slice(0, 1),
      });
    }
    await qc.invalidateQueries({ queryKey: key, exact: true, refetchType: "none" });
    return;
  }
  // 正在拉取（例如滚动加载下一页）：等它结束，不打断，也不放弃这次刷新
  await whenIdle(qc, query);
  const data = query.state.data as AssetPages | undefined;
  if (!data || data.pages.length <= REFETCH_ALL_MAX_PAGES) {
    // 页数少：从头重新拉取（TanStack Query 按原页数重拉，条数不变，滚动位置不变）
    await qc.invalidateQueries({ queryKey: key, exact: true }, { cancelRefetch: false });
    return;
  }
  // 一定不能接上（非默认排序、变化未知）：不必先拉第一页，直接深度重拉
  if (
    (q.sort ?? "imported_desc") !== "imported_desc" ||
    hint.changed === null ||
    hint.unknownFor?.(q)
  ) {
    const restore = restoreViewport(query);
    const loaded = data.pages.reduce((n, p) => n + p.items.length, 0);
    const deep = await deepRefetch(query, q, loaded);
    await whenIdle(qc, query);
    if (deep) {
      qc.setQueryData<AssetPages>(key, deep);
      requestAnimationFrame(restore);
    } else {
      qc.setQueryData<AssetPages>(key, (cur) =>
        cur ? { pages: cur.pages.slice(0, 1), pageParams: cur.pageParams.slice(0, 1) } : cur,
      );
      await qc.invalidateQueries({ queryKey: key, exact: true }, { cancelRefetch: false });
    }
    return;
  }
  let first: AssetPage;
  try {
    first = await unwrap(api.POST("/api/assets/query", { body: q }));
  } catch {
    // 拉取失败：标记过期，下次显示或重连后的刷新时重新拉取
    await qc.invalidateQueries({ queryKey: key, exact: true, refetchType: "none" });
    return;
  }
  // 拉取第一页期间可能开始了加载下一页：等它结束，再以当前缓存为准同步写入，不会被覆盖
  await whenIdle(qc, query);
  const onlyFirst: AssetPages = { pages: [first], pageParams: [null] };
  const decision = spliceDecision(
    q,
    (query.state.data as AssetPages | undefined) ?? data,
    first,
    hint,
  );
  let fresh: Map<string, AssetSummary> | null = new Map();
  if (decision.splice && decision.verify.length > 0) {
    fresh = await verifyChanges(
      q,
      (query.state.data as AssetPages | undefined) ?? data,
      decision.verify,
    );
    await whenIdle(qc, query);
  }
  const current = (query.state.data as AssetPages | undefined) ?? data;
  // 核对期间可能又加载了更多页：以当前缓存重新判定，需要核对的资源不能多出来
  const again = spliceDecision(q, current, first, hint);
  if (
    !decision.splice ||
    fresh === null ||
    !again.splice ||
    again.verify.some((id) => !decision.verify.includes(id))
  ) {
    // 不能接上：深度重拉覆盖到视口之后一页，恢复滚动位置；超过上限时只保留第一页
    const restore = restoreViewport(query);
    const loaded = current.pages.reduce((n, p) => n + p.items.length, 0);
    const deep = await deepRefetch(query, q, loaded);
    await whenIdle(qc, query);
    qc.setQueryData<AssetPages>(key, deep ?? onlyFirst);
    if (deep) requestAnimationFrame(restore);
    return;
  }
  const spliced = spliceFirstPage(current, first, hint.removed);
  const patch = fresh;
  qc.setQueryData<AssetPages>(
    key,
    patch.size === 0
      ? spliced
      : {
          ...spliced,
          pages: spliced.pages.map((p) => ({
            ...p,
            items: p.items.map((a) => patch.get(a.asset_id) ?? a),
          })),
        },
  );
}

/** 每个列表的刷新排队执行：前一次没结束时，后一次接在它后面，不会丢失也不会交错 */
const refreshChains = new Map<string, Promise<void>>();

/**
 * 刷新资源列表，不重新拉取已加载的全部分页（无限列表失效时 TanStack Query 会按顺序重拉每一页，
 * 滚动很深时一次失效就是几十个请求）：
 * - 能安全接上时（spliceDecision），只拉取第一页并接上已加载的部分，滚动位置不变；
 * - 否则，已加载不超过 REFETCH_ALL_MAX_PAGES 页的列表从头重新拉取；更多页的只保留新的第一页，
 *   之后随滚动重新加载；
 * - 未显示的列表只保留第一页并标记过期。
 */
export function refreshAssetLists(
  qc: QueryClient,
  hint: RefreshHint = { changed: null },
): Promise<void> {
  if (hint.removed) noteRemoved(hint.removed);
  const queries = qc
    .getQueryCache()
    .findAll({ queryKey: queryKeys.assetsAll })
    .filter((query) => !hint.only || hint.only(query.queryKey[1] as AssetQuery));
  return Promise.all(
    queries.map((query) => {
      const prev = refreshChains.get(query.queryHash) ?? Promise.resolve();
      const next = prev.then(() => refreshOne(qc, query, hint)).catch(() => {});
      refreshChains.set(query.queryHash, next);
      void next.then(() => {
        if (refreshChains.get(query.queryHash) === next) refreshChains.delete(query.queryHash);
      });
      return next;
    }),
  ).then(() => undefined);
}

/** 资源变化后需要刷新的查询 */
export function invalidateLibrary(qc: QueryClient, hint: RefreshHint) {
  void refreshAssetLists(qc, hint);
  void qc.invalidateQueries({ queryKey: queryKeys.assetAll });
  void qc.invalidateQueries({ queryKey: queryKeys.stats });
  void qc.invalidateQueries({ queryKey: queryKeys.collections });
}

/** 重新拉取全部数据（断线重连、解锁之后）；资源列表按未知变化刷新 */
export function refreshAll(qc: QueryClient): Promise<unknown> {
  return Promise.all([
    // 本客户端删除了的数据集、构建与 profile 的查询不刷新（评审 N1，否则仍显示着它的页面以 404 拉取）
    qc.invalidateQueries({
      predicate: (q) => q.queryKey[0] !== queryKeys.assetsAll[0] && !isDeletedQuery(qc, q.queryKey),
    }),
    refreshAssetLists(qc),
  ]);
}

/** 批量操作后的刷新依据：明确列出的资源既是变化的、也是移出当前列表的；按筛选选择时未知 */
function selectionHint(selection: Selection): RefreshHint {
  if (selection.kind !== "ids") return { changed: null };
  return { changed: selection.ids, removed: new Set(selection.ids) };
}

type SelectionPath = "/api/assets/trash" | "/api/assets/restore";

async function postSelection(
  path: SelectionPath,
  selection: Selection,
  maxIds: number,
): Promise<number> {
  let count = 0;
  for (const part of splitSelection(selection, maxIds)) {
    const res = await unwrap(api.POST(path, { body: { selection: part } }));
    count += res.count;
  }
  return count;
}

export function useTrashAssets() {
  const qc = useQueryClient();
  const meta = useMeta();
  return useMutation({
    mutationFn: (selection: Selection) =>
      postSelection(
        "/api/assets/trash",
        selection,
        meta.data?.limits.max_selection_ids ?? FALLBACK_LIMITS.max_selection_ids,
      ),
    onSuccess: (_n, selection) => invalidateLibrary(qc, selectionHint(selection)),
  });
}

export function useRestoreAssets() {
  const qc = useQueryClient();
  const meta = useMeta();
  return useMutation({
    mutationFn: (selection: Selection) =>
      postSelection(
        "/api/assets/restore",
        selection,
        meta.data?.limits.max_selection_ids ?? FALLBACK_LIMITS.max_selection_ids,
      ),
    onSuccess: (_n, selection) => invalidateLibrary(qc, selectionHint(selection)),
  });
}

export function useEmptyTrash() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => unwrap(api.POST("/api/trash/empty")),
    onSuccess: (job) => applyJobResponse(qc, job),
  });
}

// ---------- 集合 ----------

export function useCollections() {
  return useQuery({
    queryKey: queryKeys.collections,
    queryFn: () => unwrap(api.GET("/api/collections")),
    select: (d) => d.items,
  });
}

export function useCreateCollection() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: CollectionCreate) => unwrap(api.POST("/api/collections", { body })),
    onSuccess: () => qc.invalidateQueries({ queryKey: queryKeys.collections }),
  });
}

export function usePatchCollection() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: CollectionPatch }) =>
      unwrap(
        api.PATCH("/api/collections/{collection_id}", {
          params: { path: { collection_id: id } },
          body: patch,
        }),
      ),
    onSuccess: (_c, { id, patch }) => {
      void qc.invalidateQueries({ queryKey: queryKeys.collections });
      // 智能集合的筛选变了：只影响按这个集合筛选的列表，内容未知
      if (patch.filter) {
        void refreshAssetLists(qc, { changed: null, only: (q) => q.filter.collection_id === id });
      }
    },
  });
}

export function useDeleteCollection() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      unwrapVoid(
        api.DELETE("/api/collections/{collection_id}", { params: { path: { collection_id: id } } }),
      ),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: queryKeys.collections });
      void qc.invalidateQueries({ queryKey: queryKeys.assetAll });
    },
  });
}

export function useCollectionMembers(kind: "add" | "remove") {
  const qc = useQueryClient();
  const meta = useMeta();
  return useMutation({
    mutationFn: async ({ id, selection }: { id: string; selection: Selection }) => {
      const maxIds = meta.data?.limits.max_selection_ids ?? FALLBACK_LIMITS.max_selection_ids;
      let count = 0;
      for (const part of splitSelection(selection, maxIds)) {
        const req = { params: { path: { collection_id: id } }, body: { selection: part } };
        const res =
          kind === "add"
            ? await unwrap(api.POST("/api/collections/{collection_id}/members/add", req))
            : await unwrap(api.POST("/api/collections/{collection_id}/members/remove", req));
        count += res.count;
      }
      return count;
    },
    onSuccess: (_n, { id, selection }) => {
      void qc.invalidateQueries({ queryKey: queryKeys.collections });
      void qc.invalidateQueries({ queryKey: queryKeys.assetAll });
      // 成员变化只影响按这个集合筛选的列表
      const hint = selectionHint(selection);
      void refreshAssetLists(qc, {
        ...hint,
        removed: kind === "remove" ? hint.removed : undefined,
        only: (q) => q.filter.collection_id === id,
      });
    },
  });
}

// ---------- 导入 ----------

export function useImportRoots(enabled = true) {
  return useQuery({
    queryKey: queryKeys.importRoots,
    queryFn: () => unwrap(api.GET("/api/imports/roots")),
    select: (d) => d.roots,
    enabled,
  });
}

export function useImportPaths() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: PathImportRequest) => unwrap(api.POST("/api/imports/paths", { body })),
    onSuccess: (job) => applyJobResponse(qc, job),
  });
}

// ---------- 任务 ----------

type JobList = { items: Job[]; next_cursor: string | null };

/** 任务队列中完整取回的状态：处理中、已提交、整体失败 */
export const QUEUE_ACTIVE: readonly JobStatus[] = ["queued", "running", "failed"];
/** 已结束的任务只取最近的若干个（「已处理」只显示 24 小时内） */
export const QUEUE_FINISHED: readonly JobStatus[] = ["done", "cancelled"];
/** 「失败」组中已结束但有失败项的任务：完整取回（with_failed_items），不受最近 100 个的限制 */
const FAILED_ITEMS = "failed-items";
export const RECENT_FINISHED_LIMIT = 100;
/** 进行中任务的上限（防御性；正常远少于此） */
const ACTIVE_CAP = 1000;

const byCreatedDesc = (a: Job, b: Job) =>
  a.created_at < b.created_at ? 1 : a.created_at > b.created_at ? -1 : 0;

/**
 * 实时事件收到的最新任务快照与收到时间。列表或单个任务的响应可能晚于事件到达
 * （例如请求发出后任务结束、done 事件先到），响应中的快照就比缓存旧；
 * 合并在请求发出之后收到的事件，避免把已结束的任务退回 running。
 */
const jobEvents = new Map<string, { job: Job; at: number }>();

export function noteJobEvent(job: Job) {
  jobEvents.delete(job.job_id);
  jobEvents.set(job.job_id, { job, at: performance.now() });
  if (jobEvents.size > 2000) {
    const oldest = jobEvents.keys().next().value;
    if (oldest !== undefined) jobEvents.delete(oldest);
  }
}

/** 测试用 */
export function resetJobEvents() {
  jobEvents.clear();
}

/** 任务列表的筛选：状态，以及是否只要有失败项的任务（与查询键对应） */
interface JobListSpec {
  status: readonly JobStatus[] | null;
  withFailedItems: boolean;
}

const matchesSpec = (spec: JobListSpec, job: Job) =>
  (spec.status === null || spec.status.includes(job.status)) &&
  (!spec.withFailedItems || job.progress.failed > 0);

/** 从任务列表的查询键还原筛选：["jobs", "list", status | "all", "failed-items"?, "pages"?] */
function specOfKey(key: readonly unknown[]): JobListSpec {
  return {
    status: key[2] === "all" ? null : (key[2] as readonly JobStatus[]),
    withFailedItems: key[3] === FAILED_ITEMS,
  };
}

/** 把一个任务写入列表：符合筛选时替换或按 created_at 插入，不符合时移除 */
function upsertInList(list: JobList, job: Job, spec: JobListSpec, limit?: number): JobList {
  const at = list.items.findIndex((j) => j.job_id === job.job_id);
  if (!matchesSpec(spec, job)) {
    return at < 0 ? list : { ...list, items: list.items.filter((_, i) => i !== at) };
  }
  if (at >= 0) {
    const items = list.items.slice();
    items[at] = job;
    return { ...list, items };
  }
  const items = [...list.items, job].sort(byCreatedDesc);
  return { ...list, items: limit !== undefined ? items.slice(0, limit) : items };
}

function withNewerEvents(list: JobList, spec: JobListSpec, since: number, limit?: number): JobList {
  let out = list;
  for (const { job, at } of jobEvents.values()) {
    if (at >= since) out = upsertInList(out, job, spec, limit);
  }
  return out;
}

async function fetchJobList(spec: JobListSpec, limit: number, all: boolean): Promise<JobList> {
  const since = performance.now();
  const items: Job[] = [];
  let cursor: string | null = null;
  do {
    const page: JobList = await unwrap(
      api.GET("/api/jobs", {
        params: {
          query: {
            limit,
            ...(spec.status ? { status: [...spec.status] } : {}),
            ...(spec.withFailedItems ? { with_failed_items: true } : {}),
            ...(cursor ? { cursor } : {}),
          },
        },
      }),
    );
    items.push(...page.items);
    cursor = page.next_cursor;
  } while (all && cursor !== null && items.length < ACTIVE_CAP);
  return withNewerEvents({ items, next_cursor: cursor }, spec, since, all ? undefined : limit);
}

/** 单个任务；合并请求发出之后收到的事件 */
export async function fetchJob(id: string): Promise<Job> {
  const since = performance.now();
  const job = await unwrap(api.GET("/api/jobs/{job_id}", { params: { path: { job_id: id } } }));
  const ev = jobEvents.get(id);
  return ev && ev.at >= since ? ev.job : job;
}

/**
 * 任务队列（顶栏指示、浮层）与 Logo 菜单使用的任务：处理中、已提交与整体失败的全部取回，
 * 已结束的只取最近 RECENT_FINISHED_LIMIT 个。不再是「最近 100 个任务」，因此较早的进行中任务
 * 不会被大量新近结束的任务挤掉。
 */
export function useQueueJobs(): { items: Job[]; isPending: boolean } {
  const active = useQuery({
    queryKey: queryKeys.jobs(QUEUE_ACTIVE),
    queryFn: () => fetchJobList({ status: QUEUE_ACTIVE, withFailedItems: false }, 500, true),
  });
  const failedItems = useQuery({
    queryKey: [...queryKeys.jobs(QUEUE_FINISHED), FAILED_ITEMS],
    queryFn: () => fetchJobList({ status: QUEUE_FINISHED, withFailedItems: true }, 500, true),
  });
  const finished = useQuery({
    queryKey: queryKeys.jobs(QUEUE_FINISHED),
    queryFn: () =>
      fetchJobList(
        { status: QUEUE_FINISHED, withFailedItems: false },
        RECENT_FINISHED_LIMIT,
        false,
      ),
  });
  const items = useMemo(() => {
    const seen = new Set<string>();
    const out: Job[] = [];
    for (const j of [
      ...(active.data?.items ?? []),
      ...(failedItems.data?.items ?? []),
      ...(finished.data?.items ?? []),
    ]) {
      if (seen.has(j.job_id)) continue;
      seen.add(j.job_id);
      out.push(j);
    }
    return out;
  }, [active.data, failedItems.data, finished.data]);
  return {
    items,
    isPending: active.isPending || failedItems.isPending || finished.isPending,
  };
}

export function useJobPages(status: readonly JobStatus[] | null) {
  const result = useInfiniteQuery({
    queryKey: [...queryKeys.jobs(status), "pages"],
    initialPageParam: null as string | null,
    queryFn: ({ pageParam }) =>
      unwrap(
        api.GET("/api/jobs", {
          params: {
            query: {
              limit: 100,
              ...(status ? { status: [...status] } : {}),
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
  });
  const pages = result.data?.pages;
  const items = useMemo<Job[]>(() => (pages ? pages.flatMap((p) => p.items) : []), [pages]);
  return { ...result, items };
}

export function useJob(id: string | null) {
  return useQuery({
    queryKey: queryKeys.job(id ?? ""),
    queryFn: () => fetchJob(id ?? ""),
    enabled: id !== null,
  });
}

export function useJobItems(jobId: string, status: readonly JobItemStatus[] | null) {
  const result = useInfiniteQuery({
    queryKey: queryKeys.jobItems(jobId, status),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam }) =>
      unwrap(
        api.GET("/api/jobs/{job_id}/items", {
          params: {
            path: { job_id: jobId },
            query: {
              limit: 200,
              ...(status ? { status: [...status] } : {}),
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
  });
  const pages = result.data?.pages;
  const items = useMemo(() => (pages ? pages.flatMap((p) => p.items) : []), [pages]);
  return { ...result, items };
}

/**
 * 写入创建、取消、重试等接口返回的任务，并重新拉取该任务与任务列表。
 * 后端立即开始执行任务，实时事件与这个响应走不同的连接，可能先到：响应中的快照
 * 可能比缓存旧（例如缓存已是 done，响应仍是 running）。之后不会再有事件纠正它，
 * 所以写入后以服务端的当前状态为准。
 */
export function applyJobResponse(qc: QueryClient, job: Job) {
  upsertJob(qc, job);
  void qc.invalidateQueries({ queryKey: queryKeys.job(job.job_id) });
  void qc.invalidateQueries({ queryKey: ["jobs", "list"] });
  void qc.invalidateQueries({ queryKey: ["jobs", "items", job.job_id] });
}

/**
 * 把一个任务写入缓存：单个任务；状态筛选的任务列表（替换、按状态插入或移除，不重新拉取）；
 * 任务中心的分页列表（存在时就地替换）。
 * @returns 任务中心的分页列表中缺少这个任务、需要重新拉取时为 true（由调用方节流）
 */
export function upsertJob(qc: QueryClient, job: Job): { pagesMissing: boolean } {
  qc.setQueryData(queryKeys.job(job.job_id), job);
  let pagesMissing = false;
  for (const query of qc.getQueryCache().findAll({ queryKey: ["jobs", "list"] })) {
    const key = query.queryKey;
    const spec = specOfKey(key);
    if (key.includes("pages")) {
      const data = query.state.data as InfiniteData<JobList> | undefined;
      if (!data) continue;
      let found = false;
      const pages = data.pages.map((p) => {
        if (!p.items.some((j) => j.job_id === job.job_id)) return p;
        found = true;
        return upsertInList(p, job, spec);
      });
      if (found) qc.setQueryData(key, { ...data, pages });
      else if (matchesSpec(spec, job)) pagesMissing = true;
      continue;
    }
    const data = query.state.data as JobList | undefined;
    if (!data) continue;
    const limit =
      !spec.withFailedItems && JSON.stringify(spec.status) === JSON.stringify(QUEUE_FINISHED)
        ? RECENT_FINISHED_LIMIT
        : undefined;
    qc.setQueryData(key, upsertInList(data, job, spec, limit));
  }
  return { pagesMissing };
}

/** 任务被移除后从所有缓存中去掉（列表、任务中心分页、单个任务、逐项状态、事件记录） */
function forgetJob(qc: QueryClient, id: string) {
  jobEvents.delete(id);
  for (const query of qc.getQueryCache().findAll({ queryKey: ["jobs", "list"] })) {
    const key = query.queryKey;
    if (key.includes("pages")) {
      const data = query.state.data as InfiniteData<JobList> | undefined;
      if (!data) continue;
      qc.setQueryData(key, {
        ...data,
        pages: data.pages.map((p) => ({ ...p, items: p.items.filter((j) => j.job_id !== id) })),
      });
      continue;
    }
    const data = query.state.data as JobList | undefined;
    if (data) qc.setQueryData(key, { ...data, items: data.items.filter((j) => j.job_id !== id) });
  }
  qc.removeQueries({ queryKey: queryKeys.job(id), exact: true });
  qc.removeQueries({ queryKey: ["jobs", "items", id] });
}

/** 移除一个已结束的任务（DELETE /api/jobs/{job_id}） */
export function useRemoveJob() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (jobId: string) =>
      unwrapVoid(api.DELETE("/api/jobs/{job_id}", { params: { path: { job_id: jobId } } })),
    onSuccess: (_v, jobId) => forgetJob(qc, jobId),
  });
}

export function useJobAction(action: "cancel" | "retry") {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (jobId: string) => {
      const req = { params: { path: { job_id: jobId } } };
      return action === "cancel"
        ? unwrap(api.POST("/api/jobs/{job_id}/cancel", req))
        : unwrap(api.POST("/api/jobs/{job_id}/retry", req));
    },
    onSuccess: (job) => applyJobResponse(qc, job),
  });
}

export function useClearFinishedJobs() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => unwrap(api.DELETE("/api/jobs/finished")),
    onSuccess: () => qc.invalidateQueries({ queryKey: queryKeys.jobsAll }),
  });
}
