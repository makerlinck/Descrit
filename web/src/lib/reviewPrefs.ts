// 审核偏好：「确认后跳到下一张」（advance_after_confirm，默认开）、单图视图上次使用的模式，
// 以及 M2b 的补全范围（默认只列出资源库中使用的词条）与「下划线显示为空格」（默认关，只影响显示）。
// 只保存在浏览器本地（localStorage，与主题相同；M2a plan §8 决定 8、M2b plan §8 决定 16），修改后立即生效。
import { useSyncExternalStore } from "react";

export type ViewerMode = "view" | "annotate";

const ADVANCE_KEY = "descrit.advanceAfterConfirm";
const MODE_KEY = "descrit.viewerMode";
const SCOPE_KEY = "descrit.completionScope";
const UNDERSCORE_KEY = "descrit.underscoreAsSpace";

/** 补全范围：library 为「仅资源库中使用的词条」；references 为「同时包含已启用的参考词库」 */
export type CompletionScope = "library" | "references";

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

function subscribe(cb: () => void) {
  listeners.add(cb);
  return () => {
    listeners.delete(cb);
  };
}

let scope: CompletionScope | null = null;

export function getCompletionScope(): CompletionScope {
  if (scope === null) scope = read(SCOPE_KEY) === "references" ? "references" : "library";
  return scope;
}

export function setCompletionScope(v: CompletionScope) {
  scope = v;
  write(SCOPE_KEY, v);
  for (const l of listeners) l();
}

export function useCompletionScope(): CompletionScope {
  return useSyncExternalStore(subscribe, getCompletionScope, getCompletionScope);
}

let underscore: boolean | null = null;

export function getUnderscoreAsSpace(): boolean {
  if (underscore === null) underscore = read(UNDERSCORE_KEY) === "true";
  return underscore;
}

export function setUnderscoreAsSpace(v: boolean) {
  underscore = v;
  write(UNDERSCORE_KEY, String(v));
  for (const l of listeners) l();
}

export function useUnderscoreAsSpace(): boolean {
  return useSyncExternalStore(subscribe, getUnderscoreAsSpace, getUnderscoreAsSpace);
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
  scope = null;
  underscore = null;
}
