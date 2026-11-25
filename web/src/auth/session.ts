// 会话：启动时读取 URL 片段中的 #token= 换取会话 cookie，然后从地址栏移除片段（契约 README「启动 token」）。
import { ApiRequestError, api, unwrapVoid } from "../api/client";
import { authStore } from "./authStore";

export function tokenFromHash(hash: string): string | null {
  const raw = hash.startsWith("#") ? hash.slice(1) : hash;
  const params = new URLSearchParams(raw);
  const token = params.get("token");
  return token && token.length > 0 ? token : null;
}

/** 用 token 建立会话。成功返回 true；token 无效返回 false */
export async function createSession(token: string): Promise<boolean> {
  try {
    await unwrapVoid(api.POST("/api/session", { body: { token } }));
    authStore.unlock();
    return true;
  } catch (e) {
    if (e instanceof ApiRequestError && (e.status === 401 || e.status === 400)) return false;
    throw e;
  }
}

export async function exchangeTokenFromHash(): Promise<void> {
  const token = tokenFromHash(window.location.hash);
  if (!token) return;
  // 先移除片段，避免 token 留在地址栏与历史记录里
  const { pathname, search } = window.location;
  window.history.replaceState(window.history.state, "", `${pathname}${search}`);
  try {
    const ok = await createSession(token);
    if (!ok) authStore.lock();
  } catch {
    // 网络错误：之后的请求会再次触发解锁流程
  }
}
