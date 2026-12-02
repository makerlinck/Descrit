// 全局界面状态：导入面板、设置弹窗、调用记录抽屉。用 useSyncExternalStore 订阅。
import { useSyncExternalStore } from "react";
import type { CallStep } from "../api/types";
import type { UploadEntry } from "../lib/uploadBatches";

export type SettingsSection =
  | "appearance"
  | "review"
  | "models"
  | "llm"
  | "prompts"
  | "regions"
  | "credentials"
  | "autofill"
  | "about";

/** 调用记录抽屉的对象：任务中心里任务的一项，或审核面板中的一条提议（在资源最近的记录中按 proposal_ids 查找） */
export type CallsTarget =
  | { kind: "job-item"; jobId: string; itemKey: string; label: string }
  | { kind: "proposal"; assetId: string; proposalId: string; step: CallStep };

interface UiState {
  importOpen: boolean;
  /** 拖入窗口的文件，打开导入面板时带入 */
  droppedEntries: UploadEntry[] | null;
  settingsOpen: boolean;
  settingsSection: SettingsSection;
  /** 打开设置时要定位到的对象（LLM 提示词：预设的 id） */
  settingsFocus: string | null;
  calls: CallsTarget | null;
}

const INITIAL: UiState = {
  importOpen: false,
  droppedEntries: null,
  settingsOpen: false,
  settingsSection: "appearance",
  settingsFocus: null,
  calls: null,
};

let state: UiState = INITIAL;
const listeners = new Set<() => void>();

/**
 * 离开设置的当前分区（关闭设置或切换分区）之前的检查：有未保存的修改时由分区拦下并确认，
 * 返回 true 表示已拦下（确认放弃之后由分区调用 proceed 继续）
 */
export type SettingsGuard = (proceed: () => void) => boolean;
let settingsGuard: SettingsGuard | null = null;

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
  /** 「设置」定位到上次所在的分区；「关于」直接定位到关于（docs/07 §3）。focus 为分区中要定位的对象 */
  openSettings(section?: SettingsSection, focus: string | null = null) {
    const next = section ?? state.settingsSection;
    const go = () => set({ settingsOpen: true, settingsSection: next, settingsFocus: focus });
    if (state.settingsOpen && next !== state.settingsSection && settingsGuard?.(go)) return;
    go();
  },
  setSettingsSection(section: SettingsSection) {
    const go = () => set({ settingsSection: section, settingsFocus: null });
    if (section !== state.settingsSection && settingsGuard?.(go)) return;
    go();
  },
  closeSettings() {
    const go = () => set({ settingsOpen: false, settingsFocus: null });
    if (settingsGuard?.(go)) return;
    go();
  },
  /** 登记离开分区之前的检查；返回注销函数 */
  setSettingsGuard(guard: SettingsGuard): () => void {
    settingsGuard = guard;
    return () => {
      if (settingsGuard === guard) settingsGuard = null;
    };
  },
  openCalls(target: CallsTarget) {
    set({ calls: target });
  },
  closeCalls() {
    set({ calls: null });
  },
  reset() {
    settingsGuard = null;
    set(INITIAL);
  },
};

export function useUi<T>(select: (s: UiState) => T): T {
  return useSyncExternalStore(
    ui.subscribe,
    () => select(state),
    () => select(state),
  );
}
