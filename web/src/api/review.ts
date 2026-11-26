// M2b 抽检批次与问题队列的查询键与数据钩子。
// review_batches.changed 让相关批次失效；issues.changed 让计数与问题列表失效（events.ts 中按 400 ms 合并）。
import {
  keepPreviousData,
  type QueryClient,
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { annotationKeys } from "./annotation";
import { api, unwrap } from "./client";
import { queryKeys, refreshAssetLists } from "./hooks";
import type {
  BatchVerdict,
  IssueKind,
  IssueSelection,
  IssueStatus,
  ReviewBatch,
  ReviewBatchCreate,
  ReviewBatchStatus,
  Selection,
} from "./types";

export const reviewKeys = {
  batchesAll: ["review-batches"] as const,
  batchList: (statuses: readonly ReviewBatchStatus[]) =>
    ["review-batches", "list", statuses] as const,
  batch: (id: string) => ["review-batches", "one", id] as const,
  members: (id: string, sampled: boolean | null, verdicts: readonly BatchVerdict[]) =>
    ["review-batches", "members", id, sampled, verdicts] as const,
  preview: (selection: Selection, rate: number) =>
    ["review-batches", "preview", selection, rate] as const,
  issuesAll: ["issues"] as const,
  issueStats: ["issues", "stats"] as const,
  issueList: (kinds: readonly IssueKind[], status: IssueStatus) =>
    ["issues", "list", kinds, status] as const,
};

// ---------- 抽检批次 ----------

export function useReviewBatches(statuses: readonly ReviewBatchStatus[]) {
  return useInfiniteQuery({
    queryKey: reviewKeys.batchList(statuses),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/review-batches", {
          params: {
            query: {
              limit: 100,
              ...(statuses.length > 0 ? { status: [...statuses] } : {}),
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

export function useReviewBatch(id: string | null) {
  return useQuery({
    queryKey: reviewKeys.batch(id ?? ""),
    queryFn: () =>
      unwrap(
        api.GET("/api/review-batches/{batch_id}", { params: { path: { batch_id: id ?? "" } } }),
      ),
    enabled: id !== null,
  });
}

export function useBatchMembers(
  id: string,
  sampled: boolean | null,
  verdicts: readonly BatchVerdict[] = [],
) {
  return useInfiniteQuery({
    queryKey: reviewKeys.members(id, sampled, verdicts),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/review-batches/{batch_id}/members", {
          params: {
            path: { batch_id: id },
            query: {
              limit: 500,
              ...(sampled !== null ? { sampled } : {}),
              ...(verdicts.length > 0 ? { verdict: [...verdicts] } : {}),
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
  });
}

/** 入批预览：可入批数、三类跳过、抽中数（调用方负责去抖） */
export function useBatchPreview(selection: Selection | null, rate: number) {
  return useQuery({
    queryKey: reviewKeys.preview(selection ?? { kind: "ids", ids: [] }, rate),
    queryFn: ({ signal }) =>
      unwrap(
        api.POST("/api/review-batches/preview", {
          body: { selection: selection as Selection, sample_rate: rate },
          signal,
        }),
      ),
    enabled: selection !== null && rate > 0 && rate <= 1,
    placeholderData: keepPreviousData,
    staleTime: 0,
  });
}

/** 批次变化：详情、列表与成员；资源的审核状态与 Baseline.review_batch 可能随之变化 */
function invalidateBatch(qc: QueryClient, b: ReviewBatch) {
  qc.setQueryData(reviewKeys.batch(b.batch_id), b);
  void qc.invalidateQueries({ queryKey: reviewKeys.batchesAll });
  void qc.invalidateQueries({ queryKey: queryKeys.stats });
  // 成员的 Baseline.review_batch 随批次变化（入批、决定、取消、撤销），已缓存的基准不能沿用
  void qc.invalidateQueries({ queryKey: annotationKeys.baselineAll, refetchType: "active" });
}

export function useCreateBatch() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: ReviewBatchCreate) => unwrap(api.POST("/api/review-batches", { body })),
    onSuccess: (b) => {
      invalidateBatch(qc, b);
      void refreshAssetLists(qc);
    },
  });
}

function batchAction(path: "decide" | "cancel" | "revoke") {
  return (id: string) => {
    const opts = { params: { path: { batch_id: id } } };
    switch (path) {
      case "decide":
        return unwrap(api.POST("/api/review-batches/{batch_id}/decide", opts));
      case "cancel":
        return unwrap(api.POST("/api/review-batches/{batch_id}/cancel", opts));
      case "revoke":
        return unwrap(api.POST("/api/review-batches/{batch_id}/revoke", opts));
    }
  };
}

export function useBatchAction(path: "decide" | "cancel" | "revoke") {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: batchAction(path),
    onSuccess: (b) => {
      invalidateBatch(qc, b);
      void qc.invalidateQueries({ queryKey: reviewKeys.issuesAll });
      if (b.job_id) void qc.invalidateQueries({ queryKey: ["jobs", "list"] });
    },
  });
}

// ---------- 问题队列 ----------

export function useIssueStats() {
  return useQuery({
    queryKey: reviewKeys.issueStats,
    queryFn: () => unwrap(api.GET("/api/issues/stats")),
  });
}

export function useIssues(kinds: readonly IssueKind[], status: IssueStatus) {
  return useInfiniteQuery({
    queryKey: reviewKeys.issueList(kinds, status),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/issues", {
          params: {
            query: {
              limit: 100,
              status: [status],
              ...(kinds.length > 0 ? { kind: [...kinds] } : {}),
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

export function useIssueAction(path: "dismiss" | "resolve" | "reopen") {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (selection: IssueSelection) => {
      const opts = { body: { selection } };
      switch (path) {
        case "dismiss":
          return unwrap(api.POST("/api/issues/dismiss", opts));
        case "resolve":
          return unwrap(api.POST("/api/issues/resolve", opts));
        case "reopen":
          return unwrap(api.POST("/api/issues/reopen", opts));
      }
    },
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: reviewKeys.issuesAll });
      void qc.invalidateQueries({ queryKey: reviewKeys.batchesAll });
      void qc.invalidateQueries({ queryKey: queryKeys.stats });
    },
  });
}
