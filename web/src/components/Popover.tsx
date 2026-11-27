// 锚定在某个元素上的浮层：点击外部或按 Esc 关闭。
// 键盘：打开时焦点移到第一项；↑ / ↓ / Home / End 在项之间移动；Esc 关闭并把焦点还给锚点；
// 菜单中按 Tab 关闭并还给锚点，其它浮层中 Tab 越过首尾时关闭。
import {
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { cx, uiStyles as s } from "./ui";

export type Placement = "bottom-start" | "bottom-end" | "top-start" | "right-start";

const MENU_ITEM =
  '[role="menuitem"]:not(:disabled),[role="menuitemradio"]:not(:disabled),[role="menuitemcheckbox"]:not(:disabled)';
const FOCUSABLE =
  'button:not(:disabled),[href],input:not(:disabled),select:not(:disabled),textarea:not(:disabled),[tabindex]:not([tabindex="-1"])';

function menuItems(el: HTMLElement): HTMLElement[] {
  return [...el.querySelectorAll<HTMLElement>(MENU_ITEM)];
}

function focusables(el: HTMLElement): HTMLElement[] {
  return [...el.querySelectorAll<HTMLElement>(FOCUSABLE)];
}

export function Popover({
  anchor,
  open,
  onClose,
  placement = "bottom-start",
  offset = 4,
  className,
  children,
  label,
  width,
}: {
  anchor: RefObject<HTMLElement | null>;
  open: boolean;
  onClose: () => void;
  placement?: Placement;
  offset?: number;
  className?: string;
  children: ReactNode;
  label?: string;
  width?: number;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [style, setStyle] = useState<CSSProperties>({ visibility: "hidden" });

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const a = anchor.current?.getBoundingClientRect();
      const el = ref.current;
      if (!a || !el) return;
      // 先按最终宽度排版再测量：否则 bottom-end 按内容宽度对齐，加上 width 后会超出视口
      if (width !== undefined) el.style.width = `${width}px`;
      const w = el.offsetWidth;
      const h = el.offsetHeight;
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      let left = a.left;
      let top = a.bottom + offset;
      if (placement === "bottom-end") left = a.right - w;
      if (placement === "top-start") top = a.top - h - offset;
      if (placement === "right-start") {
        left = a.right + offset;
        top = a.top;
      }
      left = Math.max(8, Math.min(left, vw - w - 8));
      top = Math.max(8, Math.min(top, vh - h - 8));
      setStyle({ left, top, width });
    };
    place();
    window.addEventListener("resize", place);
    // 内容在打开之后才到达（例如菜单的数据加载完成）时尺寸会变：重新定位。只在打开时定位一次的话，
    // top-start 的浮层按打开时的高度放在锚点上方，内容变高后向下长出视口，下面的项点不到（联调）
    const ro = new ResizeObserver(place);
    if (ref.current) ro.observe(ref.current);
    return () => {
      window.removeEventListener("resize", place);
      ro.disconnect();
    };
  }, [open, anchor, placement, offset, width]);

  // 定位完成（可见）后把焦点移到第一项；关闭时如果焦点还在浮层里（或随浮层移除），还给锚点
  const placed = style.visibility !== "hidden";
  useEffect(() => {
    if (!open || !placed) return;
    const el = ref.current;
    if (!el) return;
    const first = menuItems(el)[0] ?? focusables(el)[0];
    (first ?? el).focus({ preventScroll: true });
    return () => {
      const active = document.activeElement;
      if (!active || active === document.body || el.contains(active)) {
        anchor.current?.focus({ preventScroll: true });
      }
    };
  }, [open, placed, anchor]);

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    // 浮层内的按键不再传给页面的全局快捷键（例如资源库的方向键、Enter、Delete）
    e.stopPropagation();
    const el = ref.current;
    if (!el) return;
    const items = menuItems(el);
    const isMenu = items.length > 0;
    if (e.key === "Tab") {
      const all = focusables(el);
      const edge = e.shiftKey
        ? document.activeElement === all[0]
        : document.activeElement === all[all.length - 1];
      if (isMenu || edge) {
        e.preventDefault();
        onClose();
        anchor.current?.focus();
      }
      return;
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp" && e.key !== "Home" && e.key !== "End") {
      return;
    }
    // 非菜单浮层中的输入框、下拉框自己处理方向键
    if (!isMenu && (e.target as HTMLElement).matches("input,select,textarea")) return;
    const list = isMenu ? items : focusables(el);
    if (list.length === 0) return;
    e.preventDefault();
    const i = list.indexOf(document.activeElement as HTMLElement);
    let next: number;
    if (e.key === "Home") next = 0;
    else if (e.key === "End") next = list.length - 1;
    else if (e.key === "ArrowDown") next = i < 0 ? 0 : (i + 1) % list.length;
    else next = i < 0 ? list.length - 1 : (i - 1 + list.length) % list.length;
    list[next]?.focus();
  };

  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      const target = e.target as Node;
      if (ref.current?.contains(target) || anchor.current?.contains(target)) return;
      onClose();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
        anchor.current?.focus();
      }
    };
    document.addEventListener("pointerdown", onDown, true);
    document.addEventListener("keydown", onKey, true);
    return () => {
      document.removeEventListener("pointerdown", onDown, true);
      document.removeEventListener("keydown", onKey, true);
    };
  }, [open, onClose, anchor]);

  if (!open) return null;
  return createPortal(
    <div
      ref={ref}
      className={cx(s.popover, className)}
      style={style}
      role="dialog"
      aria-label={label}
      tabIndex={-1}
      onKeyDown={onKeyDown}
    >
      {children}
    </div>,
    document.body,
  );
}
