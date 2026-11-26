// 无限列表的按需翻页（M2b 评审 #1）。
// 只在有下一页、没有任何请求进行中（含后台刷新）、且上一次翻页没有失败时请求下一页；
// 翻页失败后停下，由用户「重试」恢复，不在错误之后立即再发（否则视口仍在末尾时会形成请求风暴）。
// 翻页不取消进行中的后台刷新（cancelRefetch: false）。
import { useCallback } from "react";

export interface PagedQuery {
  hasNextPage: boolean;
  isFetching: boolean;
  isFetchNextPageError: boolean;
  fetchNextPage: (options?: { cancelRefetch?: boolean }) => Promise<unknown>;
}

export interface Paging {
  /** 现在可以请求下一页 */
  canLoadMore: boolean;
  /** 请求下一页（不满足 canLoadMore 时什么也不做） */
  loadMore: () => void;
  /** 上一次翻页失败：自动翻页停止，直到 retry */
  failed: boolean;
  retry: () => void;
}

export function canLoadMore(q: PagedQuery): boolean {
  return q.hasNextPage && !q.isFetching && !q.isFetchNextPageError;
}

export function usePaging(q: PagedQuery): Paging {
  const { hasNextPage, isFetching, isFetchNextPageError, fetchNextPage } = q;
  const can = canLoadMore({ hasNextPage, isFetching, isFetchNextPageError, fetchNextPage });
  const loadMore = useCallback(() => {
    if (can) void fetchNextPage({ cancelRefetch: false });
  }, [can, fetchNextPage]);
  const retry = useCallback(() => {
    if (!isFetching) void fetchNextPage({ cancelRefetch: false });
  }, [isFetching, fetchNextPage]);
  return { canLoadMore: can, loadMore, failed: isFetchNextPageError, retry };
}
