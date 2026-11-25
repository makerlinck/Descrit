// 浏览器上传导入：上传会话 → 分批上传 → finish（契约 createUploadSession 说明）。
// files 接口用 XMLHttpRequest 发送，以便得到上传进度。
import { authStore } from "../auth/authStore";
import type { UploadEntry, UploadPlan } from "../lib/uploadBatches";
import { ApiRequestError, api, apiOrigin, toRequestError, unwrap } from "./client";
import type { Job, UploadBatchResult, UploadSession } from "./types";

export interface UploadProgress {
  /** 已发送的文件内容字节数（估计值，按批内进度折算） */
  sentBytes: number;
  totalBytes: number;
  /** 服务器确认收到的文件数 */
  receivedFiles: number;
  totalFiles: number;
  batchIndex: number;
  batchCount: number;
}

export interface UploadCallbacks {
  onJob?: (job: Job) => void;
  onProgress?: (p: UploadProgress) => void;
}

export interface UploadOutcome {
  job: Job;
  /** 因请求失败而没有送达的文件 */
  unsent: UploadEntry[];
  error: ApiRequestError | null;
}

/** 一批文件的请求体：每个文件一个 file 部分，文件名为相对路径 */
export function batchFormData(batch: readonly UploadEntry[]): FormData {
  const form = new FormData();
  for (const entry of batch) form.append("file", entry.file, entry.path);
  return form;
}

function sendBatch(
  sessionId: string,
  batch: UploadEntry[],
  signal: AbortSignal,
  onUploadProgress: (loaded: number, total: number) => void,
): Promise<UploadBatchResult> {
  return new Promise((resolve, reject) => {
    // 已经取消时不再发送（abort 事件只通知之后的取消）
    if (signal.aborted) {
      reject(abortError());
      return;
    }
    const form = batchFormData(batch);
    const xhr = new XMLHttpRequest();
    xhr.open("POST", `${apiOrigin()}/api/imports/uploads/${encodeURIComponent(sessionId)}/files`);
    xhr.withCredentials = true;
    xhr.responseType = "text";
    xhr.upload.onprogress = (e) => {
      if (e.lengthComputable) onUploadProgress(e.loaded, e.total);
    };
    xhr.onload = () => {
      let body: unknown = null;
      try {
        body = xhr.responseText ? JSON.parse(xhr.responseText) : null;
      } catch {
        body = null;
      }
      if (xhr.status >= 200 && xhr.status < 300) {
        resolve(body as UploadBatchResult);
        return;
      }
      if (xhr.status === 401) authStore.lock();
      reject(toRequestError(xhr.status, body));
    };
    xhr.onerror = () => reject(new ApiRequestError(0, "network", "upload failed"));
    xhr.onabort = () => reject(abortError());
    signal.addEventListener("abort", () => xhr.abort(), { once: true });
    xhr.send(form);
  });
}

export function abortError(): DOMException {
  return new DOMException("aborted", "AbortError");
}

export function isAbortError(e: unknown): boolean {
  return e instanceof DOMException && e.name === "AbortError";
}

async function currentJob(fallback: Job): Promise<Job> {
  try {
    return await unwrap(
      api.GET("/api/jobs/{job_id}", { params: { path: { job_id: fallback.job_id } } }),
    );
  } catch {
    return fallback;
  }
}

/**
 * 执行一次上传导入。
 * - 某一批失败时停止发送后续批次，但仍调用 finish，让已上传的文件进入处理；未送达的文件返回给调用方显示；
 * - 取消（signal）：发出会话请求之前取消时抛出 AbortError；会话建立后（包括会话请求进行中、finish 进行中
 *   或返回后）取消时取消任务（POST /api/jobs/{id}/cancel），返回未发送的文件；每个 await 之后都检查；
 * - finish 失败（例如会话空闲超时已被取消，409）时不抛出：返回错误、未发送的文件与任务的当前状态。
 */
export async function runUpload(
  plan: UploadPlan,
  collectionId: string | null,
  signal: AbortSignal,
  cb: UploadCallbacks = {},
): Promise<UploadOutcome> {
  if (signal.aborted) throw abortError();
  // 会话创建请求不随取消中止：请求可能已经到达服务端、建立了会话，中止后拿不到任务 ID，
  // 会留下一个等待上传的任务直到空闲超时。等它返回，再检查取消并取消这个任务
  const session: UploadSession = await unwrap(
    api.POST("/api/imports/uploads", {
      body: {
        collection_id: collectionId,
        expected_files: plan.fileCount > 0 ? plan.fileCount : null,
      },
    }),
  );
  cb.onJob?.(session.job);

  const cancel = async (notSent: UploadEntry[], error: ApiRequestError | null = null) => {
    try {
      const job = await unwrap(
        api.POST("/api/jobs/{job_id}/cancel", {
          params: { path: { job_id: session.job.job_id } },
        }),
      );
      return { job, unsent: notSent, error };
    } catch {
      return { job: await currentJob(session.job), unsent: notSent, error };
    }
  };
  if (signal.aborted) return cancel(plan.batches.flat());

  let sentBytes = 0;
  let receivedFiles = 0;
  const unsent: UploadEntry[] = [];
  let error: ApiRequestError | null = null;
  const report = (batchIndex: number, extra: number) =>
    cb.onProgress?.({
      sentBytes: sentBytes + extra,
      totalBytes: plan.totalBytes,
      receivedFiles,
      totalFiles: plan.fileCount,
      batchIndex,
      batchCount: plan.batches.length,
    });

  for (let i = 0; i < plan.batches.length; i++) {
    const batch = plan.batches[i] ?? [];
    const rest = () => [...unsent, ...batch, ...plan.batches.slice(i + 1).flat()];
    if (error) {
      unsent.push(...batch);
      continue;
    }
    if (signal.aborted) return cancel(rest());
    const batchBytes = batch.reduce((n, e) => n + e.file.size, 0);
    try {
      const res = await sendBatch(session.session_id, batch, signal, (loaded, total) =>
        report(i, total > 0 ? Math.round((loaded / total) * batchBytes) : 0),
      );
      sentBytes += batchBytes;
      receivedFiles += res.received;
      report(i, 0);
    } catch (e) {
      if (signal.aborted || isAbortError(e)) return cancel(rest());
      error = e instanceof ApiRequestError ? e : new ApiRequestError(0, "network", String(e));
      unsent.push(...batch);
    }
  }
  if (signal.aborted) return cancel(unsent);

  // 一个文件都没有送达：取消任务，避免留下空任务
  if (receivedFiles === 0 && error) return cancel(unsent, error);

  try {
    const job = await unwrap(
      api.POST("/api/imports/uploads/{session_id}/finish", {
        params: { path: { session_id: session.session_id } },
        signal,
      }),
    );
    // finish 返回之后才取消：任务已开始处理，同样取消它
    if (signal.aborted) return cancel(unsent);
    return { job, unsent, error };
  } catch (e) {
    // finish 被取消中止：服务端可能已经收到，取消任务（尚未收到时会话里的任务也一并取消）
    if (signal.aborted) return cancel(unsent);
    const finishError =
      e instanceof ApiRequestError ? e : new ApiRequestError(0, "network", String(e));
    return { job: await currentJob(session.job), unsent, error: finishError };
  }
}
