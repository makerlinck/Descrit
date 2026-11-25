// 审核偏好：「确认后跳到下一张」（advance_after_confirm，默认开）与单图视图上次使用的模式。
// 只保存在浏览器本地（localStorage，与主题相同；plan §8 决定 8），修改后立即生效。
import { useSyncExternalStore } from "react";

export type ViewerMode = "view" | "annotate";

const ADVANCE_KEY = "descrit.advanceAfterConfirm";
const MODE_KEY = "descrit.viewerMode";

const listeners = new Set<() => void>();

function read(key: string): string | null {
  try {
    return globalThis.localStorage?.getItem(key) ?? null;
  } catch {
    return null;
  }
}

function write(key: string, value: string) {
  try {
    globalThis.localStorage?.setItem(key, value);
  } catch {
    // 无法访问 localStorage 时本次会话内仍然生效
  }
}

let advance: boolean | null = null;

export function getAdvanceAfterConfirm(): boolean {
  if (advance === null) advance = read(ADVANCE_KEY) !== "false";
  return advance;
}

export function setAdvanceAfterConfirm(v: boolean) {
  advance = v;
  write(ADVANCE_KEY, String(v));
  for (const l of listeners) l();
}

export function useAdvanceAfterConfirm(): boolean {
  return useSyncExternalStore(
    (cb) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    getAdvanceAfterConfirm,
    getAdvanceAfterConfirm,
  );
}

/** 从资源库进入单图视图时的模式：上次使用的模式，第一次为查看（docs/07 S2） */
export function lastViewerMode(): ViewerMode {
  return read(MODE_KEY) === "annotate" ? "annotate" : "view";
}

export function rememberViewerMode(mode: ViewerMode) {
  write(MODE_KEY, mode);
}

/** 测试用：清除内存中的缓存（localStorage 由测试设施清空） */
export function resetReviewPrefs() {
  advance = null;
}
