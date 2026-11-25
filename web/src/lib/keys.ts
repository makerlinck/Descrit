// 键盘快捷键的公共判断：焦点在输入框里时单键快捷键不生效（docs/07 S2）；
// 有模态弹窗时主界面的快捷键不生效。

export function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  if (tag === "TEXTAREA" || tag === "SELECT") return true;
  if (tag === "INPUT") {
    const type = (target as HTMLInputElement).type;
    return !["checkbox", "radio", "button", "range", "submit"].includes(type);
  }
  return false;
}

export function isModalOpen(): boolean {
  return document.querySelector('[aria-modal="true"]') !== null;
}

export const isMac =
  typeof navigator !== "undefined" &&
  /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);

/** 修饰键的显示：⌘ 或 Ctrl */
export const modLabel = isMac ? "⌘" : "Ctrl";
