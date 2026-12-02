// 全局界面状态：导入面板、设置弹窗。用 useSyncExternalStore 订阅。
import { useSyncExternalStore } from "react";
import type { UploadEntry } from "../lib/uploadBatches";

export type SettingsSection =
  | "appearance"
  | "review"
  | "models"
  | "llm"
  | "regions"
  | "credentials"
  | "autofill"
  | "about";

interface UiState {
  importOpen: boolean;
  /** 拖入窗口的文件，打开导入面板时带入 */
  droppedEntries: UploadEntry[] | null;
  settingsOpen: boolean;
  settingsSection: SettingsSection;
}

let state: UiState = {
  importOpen: false,
  droppedEntries: null,
  settingsOpen: false,
  settingsSection: "appearance",
};
const listeners = new Set<() => void>();

function set(patch: Partial<UiState>) {
  state = { ...state, ...patch };
  for (const l of listeners) l();
}

export const ui = {
  get: () => state,
  subscribe(cb: () => void) {
    listeners.add(cb);
    return () => listeners.delete(cb);
  },
  openImport(entries: UploadEntry[] | null = null) {
    set({ importOpen: true, droppedEntries: entries });
  },
  closeImport() {
    set({ importOpen: false, droppedEntries: null });
  },
  /** 「设置」定位到上次所在的分区；「关于」直接定位到关于（docs/07 §3） */
  openSettings(section?: SettingsSection) {
    set({ settingsOpen: true, settingsSection: section ?? state.settingsSection });
  },
  setSettingsSection(section: SettingsSection) {
    set({ settingsSection: section });
  },
  closeSettings() {
    set({ settingsOpen: false });
  },
  reset() {
    set({
      importOpen: false,
      droppedEntries: null,
      settingsOpen: false,
      settingsSection: "appearance",
    });
  },
};

export function useUi<T>(select: (s: UiState) => T): T {
  return useSyncExternalStore(
    ui.subscribe,
    () => select(state),
    () => select(state),
  );
}
