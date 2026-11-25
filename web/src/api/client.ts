// HTTP 客户端：openapi-fetch，类型由契约生成。
import createClient, { type Middleware } from "openapi-fetch";
import { authStore } from "../auth/authStore";
import type { paths } from "./schema";
import type { ApiError, ErrorCode } from "./types";

/** 页面所在源；测试环境（jsdom）里同样有 location */
export function apiOrigin(): string {
  return globalThis.location?.origin ?? "http://localhost";
}

const authMiddleware: Middleware = {
  onResponse({ request, response }) {
    if (response.status === 401 && !new URL(request.url).pathname.startsWith("/api/session")) {
      authStore.lock();
    }
    return undefined;
  },
};

export const api = createClient<paths>({
  baseUrl: apiOrigin(),
  credentials: "same-origin",
  // 每次调用时再取 globalThis.fetch，使测试中 MSW 的拦截生效
  fetch: (input) => globalThis.fetch(input),
});
api.use(authMiddleware);

/** 请求失败。code 为契约中的 ErrorCode，网络错误为 network */
export class ApiRequestError extends Error {
  readonly status: number;
  readonly code: ErrorCode | "network";
  readonly details: Record<string, unknown> | undefined;

  constructor(
    status: number,
    code: ErrorCode | "network",
    message: string,
    details?: Record<string, unknown>,
  ) {
    super(message);
    this.name = "ApiRequestError";
    this.status = status;
    this.code = code;
    this.details = details;
  }
}

function isApiError(v: unknown): v is ApiError {
  return (
    typeof v === "object" &&
    v !== null &&
    "error" in v &&
    typeof (v as ApiError).error === "object" &&
    typeof (v as ApiError).error.code === "string"
  );
}

export function toRequestError(status: number, body: unknown): ApiRequestError {
  if (isApiError(body)) {
    return new ApiRequestError(status, body.error.code, body.error.message, body.error.details);
  }
  return new ApiRequestError(
    status,
    status >= 500 ? "internal" : "invalid_request",
    `HTTP ${status}`,
  );
}

interface FetchResult<T> {
  data?: T;
  error?: unknown;
  response: Response;
}

/** 取出成功响应的数据；失败时抛出 ApiRequestError */
export async function unwrap<T>(pending: Promise<FetchResult<T>>): Promise<T> {
  let result: FetchResult<T>;
  try {
    result = await pending;
  } catch (e) {
    throw new ApiRequestError(0, "network", e instanceof Error ? e.message : String(e));
  }
  if (!result.response.ok) throw toRequestError(result.response.status, result.error);
  return result.data as T;
}

/** 没有响应体的接口（204） */
export async function unwrapVoid(pending: Promise<FetchResult<unknown>>): Promise<void> {
  await unwrap(pending);
}

export function thumbUrl(assetId: string, size: 256 | 512 = 256): string {
  return `/media/thumbs/${assetId}?size=${size}`;
}

export function originalUrl(assetId: string): string {
  return `/media/originals/${assetId}`;
}

export function eventsUrl(): string {
  const loc = globalThis.location;
  const proto = loc?.protocol === "https:" ? "wss:" : "ws:";
  return `${proto}//${loc?.host ?? "localhost"}/api/events`;
}
