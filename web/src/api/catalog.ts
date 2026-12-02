// 运行库与模型的自动获取：清单随 listModels 返回（ModelList.catalog），获取以 fetch 任务执行。
// 清单项的状态在模型列表中（随 settings.changed 与 fetch 任务的状态变化重新拉取），
// 获取中的进度来自任务事件写入的任务缓存（不轮询）。
import { type QueryClient, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { annotationKeys, modelsQuery } from "./annotation";
import { ApiRequestError, api, unwrap } from "./client";
import { applyJobResponse } from "./hooks";
import type { CatalogItem, CatalogItemState, Job, ModelList } from "./types";

/**
 * 获取一个清单项（POST /api/models/catalog/{item_id}/fetch）。只在用户确认之后调用。
 * onError 是 hook 级的回调：发起请求的组件（确认对话框）在响应之前卸载时仍会执行（mutate 的单次回调不会）
 */
export function useFetchCatalogItem(opts: { onError?: (e: unknown) => void } = {}) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ itemId, source }: { itemId: string; source: string }) =>
      unwrap(
        api.POST("/api/models/catalog/{item_id}/fetch", {
          params: { path: { item_id: itemId } },
          body: { source },
        }),
      ),
    onSuccess: (job) => applyJobResponse(qc, job),
    onError: (e) => opts.onError?.(e),
    // 成功（清单项变为 fetching）与 409 / 400 / 404（状态、来源或清单已经变化）都重新拉取清单
    onSettled: () => qc.invalidateQueries({ queryKey: annotationKeys.models }),
  });
}

/** 409 的原因：清单项已安装 / 已被占用（details.state），或已有进行中的任务（details.job_id） */
export type FetchConflict = "installed" | "present" | "fetching";

export function fetchConflict(e: unknown): FetchConflict | null {
  if (!(e instanceof ApiRequestError) || e.status !== 409) return null;
  const state = e.details?.state as CatalogItemState | undefined;
  if (state === "installed" || state === "present") return state;
  if (typeof e.details?.job_id === "string" || state === "fetching") return "fetching";
  return null;
}

/** 清单项的名称（拿不到时为 null）。清单还没加载时拉取一次，已有数据时不因挂载重新请求 */
export function useCatalogName(itemId: string | null): string | null {
  const q = useQuery({
    ...modelsQuery,
    enabled: itemId !== null,
    staleTime: Number.POSITIVE_INFINITY,
    select: (d: ModelList) => d.catalog.find((c) => c.item_id === itemId)?.name ?? null,
  });
  return q.data ?? null;
}

/**
 * 不提供重试的 fetch 任务：运行库已可用时，运行库的 fetch 任务（与运行库可用时不提供获取一致）。
 * 模型列表还没加载到时照常提供
 */
export function useFetchRetryHidden(job: Job): boolean {
  const q = useQuery({
    ...modelsQuery,
    enabled: job.kind === "fetch" && job.subject !== null,
    staleTime: Number.POSITIVE_INFINITY,
    select: (d: ModelList) =>
      d.runtime.status === "available" &&
      d.catalog.some((c) => c.kind === "runtime" && c.item_id === job.subject),
  });
  return q.data ?? false;
}

/** 缓存中清单项的名称（事件回调中使用，不发请求） */
export function cachedCatalogName(qc: QueryClient, itemId: string | null): string | null {
  if (!itemId) return null;
  const list = qc.getQueryData<ModelList>(annotationKeys.models);
  return list?.catalog.find((c) => c.item_id === itemId)?.name ?? null;
}

export function isActiveJob(job: Job): boolean {
  return job.status === "queued" || job.status === "running";
}

/** 清单项对应的 fetch 任务 */
export interface CatalogJobs {
  /** 排队或执行中的任务（优先取清单中的 job_id） */
  active: Job | null;
  /** 最近的一个任务（失败时显示错误与重试） */
  latest: Job | null;
}

const newer = (a: Job, b: Job) =>
  a.created_at > b.created_at || (a.created_at === b.created_at && a.job_id > b.job_id);

export function catalogJobs(item: CatalogItem, jobs: readonly Job[]): CatalogJobs {
  let active: Job | null = null;
  let latest: Job | null = null;
  for (const j of jobs) {
    if (j.kind !== "fetch" || j.subject !== item.item_id) continue;
    if (isActiveJob(j) && (active === null || j.job_id === item.job_id)) active = j;
    if (latest === null || newer(j, latest)) latest = j;
  }
  return { active, latest };
}

/** 可以获取（not_installed）或重新获取（damaged） */
export function isFetchable(state: CatalogItemState): boolean {
  return state === "not_installed" || state === "damaged";
}
