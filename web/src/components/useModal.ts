// 模态弹窗的公共行为：
// - 打开时把焦点移入弹窗，关闭后还给打开前的元素；
// - Esc 关闭；Tab / Shift+Tab 只在弹窗内循环；
// - 弹窗之外的内容（body 下的其它元素，包括应用根与下层弹窗）设为 inert，鼠标、键盘与读屏都无法触及；
//   标记 data-inert-exempt 的元素除外（轻提示，aria-live 需要继续播报）。
// 弹窗可以叠放：只有最上层的弹窗响应按键，inert 按栈计算。
import { type RefObject, useEffect, useRef } from "react";

const FOCUSABLE =
  'a[href],button:not(:disabled),input:not(:disabled):not([type="hidden"]),select:not(:disabled),textarea:not(:disabled),[tabindex]:not([tabindex="-1"])';

/** 弹窗内可以用 Tab 到达的元素（不含 hidden 的元素） */
export function focusablesIn(el: HTMLElement): HTMLElement[] {
  return [...el.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(
    (e) => !e.closest("[hidden]") && !e.closest("[inert]"),
  );
}

/** 打开中的弹窗：body 下包含它的那个元素（弹窗通过 portal 挂在 body 下） */
const stack: HTMLElement[] = [];
/** 由这里设为 inert 的元素；其它代码设置的 inert 不动 */
const inerted = new Set<HTMLElement>();

function topLevel(el: HTMLElement): HTMLElement {
  let node = el;
  while (node.parentElement && node.parentElement !== document.body) node = node.parentElement;
  return node;
}

function applyInert() {
  const top = stack[stack.length - 1];
  const want = new Set<HTMLElement>();
  if (top) {
    for (const child of Array.from(document.body.children)) {
      if (
        child instanceof HTMLElement &&
        child !== top &&
        child.tagName !== "SCRIPT" &&
        !child.hasAttribute("data-inert-exempt")
      ) {
        want.add(child);
      }
    }
  }
  for (const el of inerted) {
    if (!want.has(el)) {
      el.removeAttribute("inert");
      inerted.delete(el);
    }
  }
  for (const el of want) {
    if (!el.hasAttribute("inert")) {
      el.setAttribute("inert", "");
      inerted.add(el);
    }
  }
}

export function useModal(
  ref: RefObject<HTMLElement | null>,
  open: boolean,
  onClose: () => void,
  /** 打开时获得焦点的元素；默认为第一个可聚焦的元素 */
  initialFocus?: (el: HTMLElement) => HTMLElement | null,
) {
  // 调用方常传内联的 onClose；放进 ref，打开期间只执行一次焦点处理，
  // 否则每次重新渲染（例如在输入框中输入）都会把焦点移回第一个控件
  const onCloseRef = useRef(onClose);
  const initialRef = useRef(initialFocus);
  useEffect(() => {
    onCloseRef.current = onClose;
    initialRef.current = initialFocus;
  });

  useEffect(() => {
    if (!open) return;
    const el = ref.current;
    if (!el) return;
    const previous = document.activeElement as HTMLElement | null;
    const root = topLevel(el);
    stack.push(root);
    applyInert();
    (initialRef.current?.(el) ?? focusablesIn(el)[0] ?? el).focus();

    const onKey = (e: KeyboardEvent) => {
      if (stack[stack.length - 1] !== root) return;
      if (e.key === "Escape") {
        // 展开的组合框（弹窗中的词条选择器等）先处理 Esc：收起列表，不关闭弹窗
        if ((e.target as HTMLElement | null)?.getAttribute?.("aria-expanded") === "true") return;
        e.stopPropagation();
        e.preventDefault();
        onCloseRef.current();
        return;
      }
      if (e.key !== "Tab") return;
      const list = focusablesIn(el);
      const first = list[0];
      const last = list[list.length - 1];
      const active = document.activeElement;
      if (!first || !last) {
        e.preventDefault();
        el.focus();
      } else if (e.shiftKey && (active === first || !el.contains(active))) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && (active === last || !el.contains(active))) {
        e.preventDefault();
        first.focus();
      }
    };
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("keydown", onKey, true);
      const i = stack.lastIndexOf(root);
      if (i >= 0) stack.splice(i, 1);
      applyInert();
      previous?.focus?.();
    };
  }, [open, ref]);
}
