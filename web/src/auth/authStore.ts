// 会话状态：遇到 401 时锁定，显示解锁对话框（plan §4.3 鉴权）。
import { useSyncExternalStore } from "react";

export type AuthState = "ok" | "locked";

let state: AuthState = "ok";
const listeners = new Set<() => void>();

function emit() {
  for (const l of listeners) l();
}

export const authStore = {
  get(): AuthState {
    return state;
  },
  lock(): void {
    if (state === "locked") return;
    state = "locked";
    emit();
  },
  unlock(): void {
    if (state === "ok") return;
    state = "ok";
    emit();
  },
  subscribe(cb: () => void): () => void {
    listeners.add(cb);
    return () => listeners.delete(cb);
  },
  /** 测试用 */
  reset(): void {
    state = "ok";
    emit();
  },
};

export function useAuthState(): AuthState {
  return useSyncExternalStore(authStore.subscribe, authStore.get, authStore.get);
}
