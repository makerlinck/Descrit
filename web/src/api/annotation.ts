// M2a 的查询键与数据钩子：基准、修订、提议、词表、NL 检测、标注、模型与设置。
import {
  keepPreviousData,
  type QueryClient,
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useMemo } from "react";
import { splitSelection } from "../lib/selection";
import { api, unwrap } from "./client";
import { applyJobResponse, FALLBACK_LIMITS, queryKeys, useMeta } from "./hooks";
import type {
  AnnotatorRun,
  AssetPage,
  Baseline,
  BaselineCommit,
  Job,
  NlVerdict,
  Selection,
  SettingsPatch,
  TermCategory,
  TermCreate,
  TermMatch,
  TermPatch,
} from "./types";

export const annotationKeys = {
  baselineAll: ["baseline"] as const,
  baseline: (id: string) => ["baseline", id] as const,
  proposalsAll: ["proposals"] as const,
  proposals: (id: string) => ["proposals", id] as const,
  revisionsAll: ["revisions"] as const,
  revisions: (id: string) => ["revisions", id] as const,
  revision: (id: string, r: number) => ["revisions", id, "one", r] as const,
  termsAll: ["terms"] as const,
  termSuggest: (q: string, categories: readonly TermCategory[] | null, inUse: boolean) =>
    ["terms", "suggest", q, categories ?? "all", inUse] as const,
  term: (id: number) => ["terms", "one", id] as const,
  nl: (text: string) => ["nl-language", text] as const,
  annotators: ["annotators"] as const,
  models: ["models"] as const,
  settings: ["settings"] as const,
};

// ---------- 基准 ----------

async function fetchBaseline(qc: QueryClient, id: string, signal?: AbortSignal): Promise<Baseline> {
  const fresh = await unwrap(
    api.GET("/api/assets/{asset_id}/baseline", { params: { path: { asset_id: id } }, signal }),
  );
  // 修订号单调递增：请求期间缓存已被更新的提交响应写到更新的修订时，不退回旧的
  const prev = qc.getQueryData<Baseline>(annotationKeys.baseline(id));
  return prev && prev.revision > fresh.revision ? prev : fresh;
}

export function baselineQuery(qc: QueryClient, id: string) {
  return {
    queryKey: annotationKeys.baseline(id),
    queryFn: ({ signal }: { signal?: AbortSignal }) => fetchBaseline(qc, id, signal),
    staleTime: 30_000,
  };
}

export function useBaseline(id: string | null) {
  const qc = useQueryClient();
  return useQuery({ ...baselineQuery(qc, id ?? ""), enabled: id !== null });
}

export function proposalsQuery(id: string) {
  return {
    queryKey: annotationKeys.proposals(id),
    queryFn: ({ signal }: { signal?: AbortSignal }) =>
      unwrap(
        api.GET("/api/assets/{asset_id}/proposals", {
          params: { path: { asset_id: id } },
          signal,
        }),
      ).then((d) => d.items),
    staleTime: 30_000,
  };
}

/** 资源的待审提议 */
export function useProposals(id: string | null) {
  return useQuery({ ...proposalsQuery(id ?? ""), enabled: id !== null });
}

/** 预取（胶片条前后各一张） */
export function prefetchAnnotation(qc: QueryClient, id: string) {
  void qc.prefetchQuery(baselineQuery(qc, id));
  void qc.prefetchQuery(proposalsQuery(id));
}

/** 写入提交响应中的基准（取消进行中的读取，避免旧响应覆盖） */
export function setBaselineData(qc: QueryClient, b: Baseline) {
  void qc.cancelQueries({ queryKey: annotationKeys.baseline(b.asset_id), exact: true });
  qc.setQueryData<Baseline>(annotationKeys.baseline(b.asset_id), (prev) =>
    prev && prev.revision > b.revision ? prev : b,
  );
}

/** 在已加载的资源列表中更新由基准决定的字段（卡片状态点、修订号、悬停词条） */
function patchSummaries(qc: QueryClient, b: Baseline) {
  qc.setQueriesData<{ pages: AssetPage[]; pageParams: unknown[] }>(
    { queryKey: queryKeys.assetsAll },
    (data) => {
      if (!data) return data;
      let hit = false;
      const pages = data.pages.map((p) => ({
        ...p,
        items: p.items.map((a) => {
          if (a.asset_id !== b.asset_id || a.revision > b.revision) return a;
          hit = true;
          return {
            ...a,
            review_state: b.review_state,
            protected: b.protected,
            revision: b.revision,
            rating: b.content.rating,
            tag_count: b.content.tags.length,
            tags_preview: b.content.tags.slice(0, 8),
          };
        }),
      }));
      return hit ? { ...data, pages } : data;
    },
  );
}

export function useCommitBaseline() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ assetId, body }: { assetId: string; body: BaselineCommit }) =>
      unwrap(
        api.POST("/api/assets/{asset_id}/baseline", {
          params: { path: { asset_id: assetId } },
          body,
        }),
      ),
    onSuccess: (res, { assetId }) => {
      setBaselineData(qc, res.baseline);
      patchSummaries(qc, res.baseline);
      void qc.invalidateQueries({ queryKey: annotationKeys.proposals(assetId) });
      void qc.invalidateQueries({ queryKey: annotationKeys.revisions(assetId) });
      void qc.invalidateQueries({ queryKey: queryKeys.asset(assetId) });
      void qc.invalidateQueries({ queryKey: queryKeys.stats });
      // 资源列表随 assets.changed 事件刷新（只拉取第一页并接上，见 refreshAssetLists）
    },
  });
}

// ---------- 修订 ----------

export function useRevisions(id: string, enabled = true) {
  const result = useInfiniteQuery({
    queryKey: annotationKeys.revisions(id),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/assets/{asset_id}/baseline/revisions", {
          params: {
            path: { asset_id: id },
            query: { limit: 50, ...(pageParam ? { cursor: pageParam } : {}) },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
    enabled,
  });
  const pages = result.data?.pages;
  const items = useMemo(() => (pages ? pages.flatMap((p) => p.items) : []), [pages]);
  return { ...result, items };
}

export function useRevision(id: string, revision: number | null) {
  return useQuery({
    queryKey: annotationKeys.revision(id, revision ?? 0),
    queryFn: () =>
      unwrap(
        api.GET("/api/assets/{asset_id}/baseline/revisions/{revision}", {
          params: { path: { asset_id: id, revision: revision ?? 1 } },
        }),
      ),
    enabled: revision !== null,
    staleTime: Number.POSITIVE_INFINITY,
  });
}

// ---------- 词表 ----------

/** 自动补全的查询（q 为去掉首尾空白后的输入） */
export function termSuggestQuery(
  q: string,
  categories: readonly TermCategory[] | null = null,
  limit = 12,
  inUse = false,
) {
  return {
    queryKey: annotationKeys.termSuggest(q, categories, inUse),
    queryFn: ({ signal }: { signal?: AbortSignal }) =>
      unwrap(
        api.GET("/api/terms", {
          params: {
            query: {
              q,
              limit,
              ...(categories ? { category: [...categories] } : {}),
              ...(inUse ? { in_use: true } : {}),
            },
          },
          signal,
        }),
      ).then((d) => d.items),
    staleTime: 30_000,
  };
}

export function useTermSuggestions(
  q: string,
  opts: {
    enabled?: boolean;
    categories?: readonly TermCategory[] | null;
    limit?: number;
    /** 只列出资源库中使用的词条（补全范围的默认值，M2b） */
    inUse?: boolean;
  } = {},
) {
  const query = q.trim();
  return useQuery<TermMatch[]>({
    ...termSuggestQuery(query, opts.categories ?? null, opts.limit ?? 12, opts.inUse ?? false),
    enabled: (opts.enabled ?? true) && query.length > 0,
    placeholderData: keepPreviousData,
  });
}

export function resolveTerms(names: string[]) {
  return unwrap(api.POST("/api/terms/resolve", { body: { names } })).then((d) => d.items);
}

export function useTerm(id: number | null) {
  return useQuery({
    queryKey: annotationKeys.term(id ?? 0),
    queryFn: () =>
      unwrap(api.GET("/api/terms/{term_id}", { params: { path: { term_id: id ?? 0 } } })),
    enabled: id !== null,
  });
}

/** 词条修改后：自动补全、基准中的词条信息、提议条目的分类都可能变化 */
function invalidateTermViews(qc: QueryClient) {
  void qc.invalidateQueries({ queryKey: annotationKeys.termsAll });
  void qc.invalidateQueries({ queryKey: annotationKeys.baselineAll, refetchType: "active" });
  void qc.invalidateQueries({ queryKey: annotationKeys.proposalsAll, refetchType: "active" });
}

export function useCreateTerm() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: TermCreate) => unwrap(api.POST("/api/terms", { body })),
    onSuccess: () => invalidateTermViews(qc),
  });
}

export function usePatchTerm() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: number; patch: TermPatch }) =>
      unwrap(api.PATCH("/api/terms/{term_id}", { params: { path: { term_id: id } }, body: patch })),
    onSuccess: (term) => {
      qc.setQueryData(annotationKeys.term(term.term_id), term);
      invalidateTermViews(qc);
    },
  });
}

// ---------- NL ----------

export function useNlVerdict(text: string) {
  return useQuery<NlVerdict>({
    queryKey: annotationKeys.nl(text),
    queryFn: ({ signal }) =>
      unwrap(api.POST("/api/nl/language", { body: { text }, signal })).then((d) => d.verdict),
    enabled: text.trim().length > 0,
    staleTime: Number.POSITIVE_INFINITY,
    placeholderData: keepPreviousData,
  });
}

// ---------- 标注、模型与设置 ----------

export function useAnnotators() {
  return useQuery({
    queryKey: annotationKeys.annotators,
    queryFn: () => unwrap(api.GET("/api/annotators")).then((d) => d.items),
  });
}

/** 模型列表（含运行库与可获取的清单） */
export const modelsQuery = {
  queryKey: annotationKeys.models,
  queryFn: () => unwrap(api.GET("/api/models")),
};

export function useModels(enabled = true) {
  return useQuery({ ...modelsQuery, enabled });
}

export function useRescanModels() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => unwrap(api.POST("/api/models/rescan")),
    onSuccess: (list) => qc.setQueryData(annotationKeys.models, list),
  });
}

/** 测试推理（同步执行，首次加载可能需要数秒；不设短超时） */
export function useTestModel() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ modelId, assetId }: { modelId: string; assetId?: string }) =>
      unwrap(
        api.POST("/api/models/{model_id}/test", {
          params: { path: { model_id: modelId } },
          body: assetId ? { asset_id: assetId } : {},
        }),
      ),
    onSettled: () => qc.invalidateQueries({ queryKey: annotationKeys.models }),
  });
}

export function useSettings() {
  return useQuery({
    queryKey: annotationKeys.settings,
    queryFn: () => unwrap(api.GET("/api/settings")),
  });
}

export function usePatchSettings() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: SettingsPatch) => unwrap(api.PATCH("/api/settings", { body })),
    onSuccess: (s) => qc.setQueryData(annotationKeys.settings, s),
  });
}

/** 运行标注：Selection 超过 max_selection_ids 时拆成多个任务 */
export function useAnnotate() {
  const qc = useQueryClient();
  const meta = useMeta();
  return useMutation({
    mutationFn: async ({ selection, runs }: { selection: Selection; runs: AnnotatorRun[] }) => {
      const maxIds = meta.data?.limits.max_selection_ids ?? FALLBACK_LIMITS.max_selection_ids;
      const jobs: Job[] = [];
      for (const part of splitSelection(selection, maxIds)) {
        const job = await unwrap(api.POST("/api/annotate", { body: { selection: part, runs } }));
        applyJobResponse(qc, job);
        jobs.push(job);
      }
      return jobs;
    },
  });
}
