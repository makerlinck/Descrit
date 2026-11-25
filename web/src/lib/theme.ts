// 主题偏好：深色 / 浅色 / 跟随系统。保存在 localStorage，修改后立即生效（docs/07 S10）。
import { useSyncExternalStore } from "react";

export type ThemePreference = "dark" | "light" | "system";
export type ResolvedTheme = "dark" | "light";

export const THEME_STORAGE_KEY = "descrit.theme";
export const THEME_PREFERENCES: readonly ThemePreference[] = ["dark", "light", "system"];

const listeners = new Set<() => void>();

function readStored(): ThemePreference {
  try {
    const v = globalThis.localStorage?.getItem(THEME_STORAGE_KEY);
    if (v === "dark" || v === "light" || v === "system") return v;
  } catch {
    // 无法访问 localStorage（隐私模式等）时使用默认值
  }
  return "dark";
}

let preference: ThemePreference = readStored();

function systemTheme(): ResolvedTheme {
  const mq = globalThis.matchMedia?.("(prefers-color-scheme: light)");
  return mq?.matches ? "light" : "dark";
}

export function resolveTheme(pref: ThemePreference): ResolvedTheme {
  return pref === "system" ? systemTheme() : pref;
}

export function applyTheme(): void {
  if (typeof document === "undefined") return;
  document.documentElement.dataset.theme = resolveTheme(preference);
}

export function setThemePreference(pref: ThemePreference): void {
  preference = pref;
  try {
    globalThis.localStorage?.setItem(THEME_STORAGE_KEY, pref);
  } catch {
    // 忽略：本次会话内仍然生效
  }
  applyTheme();
  for (const l of listeners) l();
}

/** 启动时调用：应用已保存的主题，并在「跟随系统」时监听系统主题变化 */
export function initTheme(): void {
  preference = readStored();
  applyTheme();
  const mq = globalThis.matchMedia?.("(prefers-color-scheme: light)");
  mq?.addEventListener?.("change", () => {
    if (preference === "system") applyTheme();
  });
}

export function useThemePreference(): ThemePreference {
  return useSyncExternalStore(
    (cb) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    () => preference,
    () => preference,
  );
}
