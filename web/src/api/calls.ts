// M4b 的调用记录：任务项各步（任务页）、资源各步最近一次（审核面板的提议）、完整的记录与重新生成的发送图像。
// 记录在每次运行时整条替换（换新的 call_id），所以列表在打开时总是重新读取；annotate 任务的事件与
// prompts.changed（记录中的预设名称是读取时的名称）让它们失效（invalidateCalls）。图像不缓存（服务端 no-store）。
import { type QueryClient, useQuery } from "@tanstack/react-query";
import { api, unwrap } from "./client";

export const callKeys = {
  all: ["calls"] as const,
  jobItem: (jobId: string, itemKey: string) => ["calls", "job-item", jobId, itemKey] as const,
  asset: (assetId: string) => ["calls", "asset", assetId] as const,
  record: (callId: string) => ["calls", "record", callId] as const,
  image: (callId: string, index: number) => ["calls", "image", callId, index] as const,
};

/** 列表与完整的记录失效（重新生成的图像不随之重新读取） */
export function invalidateCalls(qc: QueryClient) {
  return qc.invalidateQueries({
    queryKey: callKeys.all,
    predicate: (q) => q.queryKey[1] !== "image",
  });
}

/** 只让两种列表失效（读取完整的记录得到 404：它已被之后的运行覆盖） */
export function invalidateCallLists(qc: QueryClient) {
  void qc.invalidateQueries({ queryKey: ["calls", "job-item"] });
  void qc.invalidateQueries({ queryKey: ["calls", "asset"] });
}

export function useJobItemCalls(jobId: string | null, itemKey: string | null) {
  return useQuery({
    queryKey: callKeys.jobItem(jobId ?? "", itemKey ?? ""),
    queryFn: ({ signal }) =>
      unwrap(
        api.GET("/api/jobs/{job_id}/items/{item_key}/calls", {
          params: { path: { job_id: jobId ?? "", item_key: itemKey ?? "" } },
          signal,
        }),
      ).then((d) => d.items),
    enabled: jobId !== null && itemKey !== null,
    refetchOnMount: "always",
  });
}

export function useAssetCalls(assetId: string | null) {
  return useQuery({
    queryKey: callKeys.asset(assetId ?? ""),
    queryFn: ({ signal }) =>
      unwrap(
        api.GET("/api/assets/{asset_id}/calls", {
          params: { path: { asset_id: assetId ?? "" } },
          signal,
        }),
      ).then((d) => d.items),
    enabled: assetId !== null,
    refetchOnMount: "always",
  });
}

export function useCallRecord(callId: string | null) {
  return useQuery({
    queryKey: callKeys.record(callId ?? ""),
    queryFn: ({ signal }) =>
      unwrap(
        api.GET("/api/calls/{call_id}", { params: { path: { call_id: callId ?? "" } }, signal }),
      ),
    enabled: callId !== null,
  });
}

export interface CallImageData {
  blob: Blob;
  /** 重新生成的图像与当时发送的是否一致（X-Descrit-Image-Match）；没有这个响应头时为 null */
  match: "match" | "mismatch" | null;
}

/** 重新生成的发送图像（JPEG） */
export function useCallImage(callId: string, index: number) {
  return useQuery({
    queryKey: callKeys.image(callId, index),
    queryFn: async ({ signal }): Promise<CallImageData> => {
      let match: CallImageData["match"] = null;
      const blob = await unwrap(
        api
          .GET("/api/calls/{call_id}/images/{index}", {
            params: { path: { call_id: callId, index } },
            parseAs: "blob",
            signal,
          })
          .then((r) => {
            const m = r.response.headers.get("X-Descrit-Image-Match");
            match = m === "match" || m === "mismatch" ? m : null;
            return r;
          }),
      );
      return { blob: blob as Blob, match };
    },
    staleTime: Number.POSITIVE_INFINITY,
    gcTime: 30_000,
    retry: false,
  });
}
