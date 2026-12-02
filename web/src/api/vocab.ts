// M2b 词表的查询键与数据钩子：资源库词条浏览、参考词库与参考词条、等价与统一、实体。
// 键都在 annotationKeys.termsAll（["terms"]）或 vocabKeys.referencesAll / entitiesAll 之下，
// 事件（terms.changed、reference_vocabularies.changed、entities.changed）按前缀失效。
import {
  keepPreviousData,
  type QueryClient,
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { authStore } from "../auth/authStore";
import { annotationKeys } from "./annotation";
import { ApiRequestError, api, apiOrigin, toRequestError, unwrap, unwrapVoid } from "./client";
import { applyJobResponse } from "./hooks";
import type {
  EntityCreate,
  EntityKind,
  EntityPatch,
  EquivalenceMemberRef,
  ReferenceTermMatch,
  ReferenceVocabulary,
  ReferenceVocabularyImport,
  ReferenceVocabularyPatch,
  TermCategory,
  TermMatch,
  TermPage,
  TermUnifyRequest,
} from "./types";

export interface TermBrowseParams {
  contains: string;
  categories: readonly TermCategory[];
  sort: "name" | "usage";
  inUse: boolean;
  includeDeprecated: boolean;
  /** 只看可定位（true）或不可定位（false）的词条；null 不筛选 */
  localizable: boolean | null;
}

export const vocabKeys = {
  termBrowse: (p: TermBrowseParams) => ["terms", "browse", p] as const,
  group: (id: string) => ["terms", "group", id] as const,
  referencesAll: ["references"] as const,
  referenceList: ["references", "list"] as const,
  reference: (id: string) => ["references", "one", id] as const,
  referenceSuggest: (
    q: string,
    categories: readonly TermCategory[] | null,
    vocabularyIds: readonly string[] | null,
  ) => ["references", "suggest", q, categories ?? "all", vocabularyIds ?? "enabled"] as const,
  referenceBrowse: (vocabId: string) => ["references", "browse", vocabId] as const,
  entitiesAll: ["entities"] as const,
  entityList: (kinds: readonly EntityKind[], contains: string) =>
    ["entities", "list", kinds, contains] as const,
  entity: (id: string) => ["entities", "one", id] as const,
};

const BROWSE_LIMIT = 200;

/** 资源库词条浏览（S9）：游标分页 */
export function useTermBrowse(p: TermBrowseParams) {
  return useInfiniteQuery({
    queryKey: vocabKeys.termBrowse(p),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/terms", {
          params: {
            query: {
              limit: BROWSE_LIMIT,
              sort: p.sort,
              ...(p.contains.trim() ? { contains: p.contains.trim() } : {}),
              ...(p.categories.length > 0 ? { category: [...p.categories] } : {}),
              ...(p.inUse ? { in_use: true } : {}),
              ...(p.includeDeprecated ? { include_deprecated: true } : {}),
              ...(p.localizable !== null ? { localizable: p.localizable } : {}),
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
          signal,
        }),
      ),
    getNextPageParam: (last: TermPage) => last.next_cursor,
    placeholderData: keepPreviousData,
  });
}

/** 词条选择器（等价、替代、蕴含、实体）：资源库词条的补全，包含使用次数为 0 的词条 */
export function useTermPicker(
  q: string,
  opts: { categories?: readonly TermCategory[] | null; includeDeprecated?: boolean } = {},
) {
  const query = q.trim();
  return useQuery<TermMatch[]>({
    queryKey: ["terms", "picker", query, opts.categories ?? "all", !!opts.includeDeprecated],
    queryFn: ({ signal }) =>
      unwrap(
        api.GET("/api/terms", {
          params: {
            query: {
              q: query,
              limit: 20,
              ...(opts.categories ? { category: [...opts.categories] } : {}),
              ...(opts.includeDeprecated ? { include_deprecated: true } : {}),
            },
          },
          signal,
        }),
      ).then((d) => d.items),
    enabled: query.length > 0,
    placeholderData: keepPreviousData,
  });
}

// ---------- 参考词库 ----------

export function useReferenceVocabularies() {
  return useQuery({
    queryKey: vocabKeys.referenceList,
    queryFn: () => unwrap(api.GET("/api/reference-vocabularies")).then((d) => d.items),
  });
}

export function useReferenceVocabulary(id: string | null) {
  return useQuery({
    queryKey: vocabKeys.reference(id ?? ""),
    queryFn: () =>
      unwrap(
        api.GET("/api/reference-vocabularies/{vocabulary_id}", {
          params: { path: { vocabulary_id: id ?? "" } },
        }),
      ),
    enabled: id !== null,
  });
}

/** 参考词库变化：列表、详情与建议；unknown 词条可能改了分类 */
function invalidateReferences(qc: QueryClient) {
  void qc.invalidateQueries({ queryKey: vocabKeys.referencesAll });
  void qc.invalidateQueries({ queryKey: annotationKeys.termsAll });
}

export function usePatchReferenceVocabulary() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: ReferenceVocabularyPatch }) =>
      unwrap(
        api.PATCH("/api/reference-vocabularies/{vocabulary_id}", {
          params: { path: { vocabulary_id: id } },
          body: patch,
        }),
      ),
    onSuccess: (v) => {
      qc.setQueryData(vocabKeys.reference(v.vocabulary_id), v);
      invalidateReferences(qc);
    },
  });
}

export function useOrderReferenceVocabularies() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (ids: string[]) =>
      unwrap(api.POST("/api/reference-vocabularies/order", { body: { vocabulary_ids: ids } })),
    onMutate: async (ids) => {
      // 乐观更新：按新顺序排列。先取消进行中的拉取，免得旧的结果覆盖乐观更新
      await qc.cancelQueries({ queryKey: vocabKeys.referenceList });
      const prev = qc.getQueryData<ReferenceVocabulary[]>(vocabKeys.referenceList);
      if (prev) {
        const byId = new Map(prev.map((v) => [v.vocabulary_id, v]));
        qc.setQueryData(
          vocabKeys.referenceList,
          ids
            .map((id, i) => {
              const v = byId.get(id);
              return v ? { ...v, priority: i } : null;
            })
            .filter((v): v is ReferenceVocabulary => v !== null),
        );
      }
      return { prev };
    },
    onError: (_e, _ids, ctx) => {
      // 回滚后重新拉取：失败期间别处的修改（或被取消的拉取）不会因回滚丢失
      if (ctx?.prev) qc.setQueryData(vocabKeys.referenceList, ctx.prev);
      void qc.invalidateQueries({ queryKey: vocabKeys.referenceList });
    },
    onSuccess: (list) => {
      qc.setQueryData(vocabKeys.referenceList, list.items);
      invalidateReferences(qc);
    },
  });
}

export function useDeleteReferenceVocabulary() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      unwrapVoid(
        api.DELETE("/api/reference-vocabularies/{vocabulary_id}", {
          params: { path: { vocabulary_id: id } },
        }),
      ),
    onSuccess: () => invalidateReferences(qc),
  });
}

/** 导入参考词库的请求体：file 为原始文件（不解码，编码由服务端处理），options 为 JSON 文本 */
export function referenceImportFormData(file: File, options: ReferenceVocabularyImport): FormData {
  const form = new FormData();
  form.append("file", file, file.name);
  form.append("options", JSON.stringify(options));
  return form;
}

/**
 * 导入参考词库（multipart：file + options）。与上传相同，用 FormData 发送原始字节
 * （XMLHttpRequest，cookie 会话）；不在浏览器中按 UTF-8 解码，GBK 等编码的文件原样到达服务端
 */
export function importReferenceVocabulary(
  file: File,
  options: ReferenceVocabularyImport,
): Promise<ReferenceVocabulary> {
  const body = referenceImportFormData(file, options);
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("POST", `${apiOrigin()}/api/reference-vocabularies`);
    xhr.withCredentials = true;
    xhr.responseType = "text";
    xhr.onload = () => {
      let parsed: unknown = null;
      try {
        parsed = xhr.responseText ? JSON.parse(xhr.responseText) : null;
      } catch {
        parsed = null;
      }
      if (xhr.status >= 200 && xhr.status < 300) resolve(parsed as ReferenceVocabulary);
      else {
        if (xhr.status === 401) authStore.lock();
        reject(toRequestError(xhr.status, parsed));
      }
    };
    xhr.onerror = () => reject(new ApiRequestError(0, "network", "import failed"));
    xhr.send(body);
  });
}

export function useImportReferenceVocabulary() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ file, options }: { file: File; options: ReferenceVocabularyImport }) =>
      importReferenceVocabulary(file, options),
    onSuccess: () => invalidateReferences(qc),
  });
}

/** 参考建议（补全范围放宽时）：已启用的参考词库，资源库词条之后列出 */
export function useReferenceSuggestions(
  q: string,
  opts: {
    enabled?: boolean;
    categories?: readonly TermCategory[] | null;
    /** 指定参考词库（词表页的选择器用全部参考词库）；省略时为已启用的 */
    vocabularyIds?: readonly string[];
  } = {},
) {
  const query = q.trim();
  const ids = opts.vocabularyIds && opts.vocabularyIds.length > 0 ? opts.vocabularyIds : null;
  return useQuery<ReferenceTermMatch[]>({
    queryKey: vocabKeys.referenceSuggest(query, opts.categories ?? null, ids),
    queryFn: ({ signal }) =>
      unwrap(
        api.GET("/api/reference-terms", {
          params: {
            query: {
              q: query,
              limit: 12,
              ...(opts.categories ? { category: [...opts.categories] } : {}),
              ...(ids ? { vocabulary_id: [...ids] } : {}),
            },
          },
          signal,
        }),
      ).then((d) => d.items),
    enabled: (opts.enabled ?? true) && query.length > 0,
    placeholderData: keepPreviousData,
    staleTime: 30_000,
  });
}

/** 浏览一个参考词库的词条 */
export function useReferenceBrowse(vocabId: string | null) {
  return useInfiniteQuery({
    queryKey: vocabKeys.referenceBrowse(vocabId ?? ""),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/reference-terms", {
          params: {
            query: {
              vocabulary_id: [vocabId ?? ""],
              limit: 200,
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
    enabled: vocabId !== null,
  });
}

// ---------- 等价与统一 ----------

function invalidateTerms(qc: QueryClient) {
  void qc.invalidateQueries({ queryKey: annotationKeys.termsAll });
  void qc.invalidateQueries({ queryKey: vocabKeys.referencesAll });
}

export function useAddEquivalence() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ a, b }: { a: EquivalenceMemberRef; b: EquivalenceMemberRef }) =>
      unwrap(api.POST("/api/equivalences", { body: { a, b } })),
    onSuccess: () => invalidateTerms(qc),
  });
}

export function useRemoveEquivalence() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (member: EquivalenceMemberRef) =>
      unwrap(api.POST("/api/equivalences/remove", { body: { member } })),
    onSuccess: () => invalidateTerms(qc),
  });
}

export function useUnifyPreview(groupId: string | null, representative: number | null) {
  return useQuery({
    queryKey: ["terms", "unify-preview", groupId, representative],
    queryFn: () =>
      unwrap(
        api.POST("/api/equivalences/{group_id}/unify/preview", {
          params: { path: { group_id: groupId ?? "" } },
          body: { representative: representative ?? 0, deprecate_others: false },
        }),
      ),
    enabled: groupId !== null && representative !== null,
    staleTime: 0,
  });
}

export function useUnify() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ groupId, body }: { groupId: string; body: TermUnifyRequest }) =>
      unwrap(
        api.POST("/api/equivalences/{group_id}/unify", {
          params: { path: { group_id: groupId } },
          body,
        }),
      ),
    onSuccess: (job) => {
      applyJobResponse(qc, job);
      invalidateTerms(qc);
    },
  });
}

// ---------- 实体 ----------

export function useEntities(kinds: readonly EntityKind[], contains: string) {
  return useInfiniteQuery({
    queryKey: vocabKeys.entityList(kinds, contains.trim()),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/entities", {
          params: {
            query: {
              limit: 200,
              ...(kinds.length > 0 ? { kind: [...kinds] } : {}),
              ...(contains.trim() ? { contains: contains.trim() } : {}),
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
    placeholderData: keepPreviousData,
  });
}

export function useEntity(id: string | null) {
  return useQuery({
    queryKey: vocabKeys.entity(id ?? ""),
    queryFn: () =>
      unwrap(api.GET("/api/entities/{entity_id}", { params: { path: { entity_id: id ?? "" } } })),
    enabled: id !== null,
  });
}

function invalidateEntities(qc: QueryClient) {
  void qc.invalidateQueries({ queryKey: vocabKeys.entitiesAll });
  void qc.invalidateQueries({ queryKey: annotationKeys.termsAll });
}

export function useCreateEntity() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: EntityCreate) => unwrap(api.POST("/api/entities", { body })),
    onSuccess: () => invalidateEntities(qc),
  });
}

export function usePatchEntity() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: EntityPatch }) =>
      unwrap(
        api.PATCH("/api/entities/{entity_id}", {
          params: { path: { entity_id: id } },
          body: patch,
        }),
      ),
    onSuccess: (e) => {
      qc.setQueryData(vocabKeys.entity(e.entity_id), e);
      invalidateEntities(qc);
    },
  });
}

export function useDeleteEntity() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      unwrapVoid(api.DELETE("/api/entities/{entity_id}", { params: { path: { entity_id: id } } })),
    onSuccess: () => invalidateEntities(qc),
  });
}
