// 轻提示：任务结束或失败、操作结果与错误。点击可跳转到结果。
import { CircleAlert, CircleCheck, Info, X } from "lucide-react";
import { useEffect, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { t } from "../i18n/zh";
import { cx, IconButton, uiStyles as s } from "./ui";

export interface Toast {
  id: number;
  kind: "info" | "success" | "error";
  title: string;
  detail?: string;
  onClick?: () => void;
  durationMs?: number;
}

let toasts: Toast[] = [];
let nextId = 1;
const listeners = new Set<() => void>();
const emit = () => {
  for (const l of listeners) l();
};

export function showToast(toast: Omit<Toast, "id">): number {
  const id = nextId++;
  toasts = [...toasts.slice(-4), { ...toast, id }];
  emit();
  return id;
}

export function dismissToast(id: number) {
  toasts = toasts.filter((x) => x.id !== id);
  emit();
}

/** 测试用：清空所有轻提示（每个测试结束时调用，提示不会留到下一个测试） */
export function resetToasts() {
  toasts = [];
  emit();
}

function useToasts(): Toast[] {
  return useSyncExternalStore(
    (cb) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    () => toasts,
    () => toasts,
  );
}

function ToastItem({ toast }: { toast: Toast }) {
  useEffect(() => {
    const timer = setTimeout(() => dismissToast(toast.id), toast.durationMs ?? 6000);
    return () => clearTimeout(timer);
  }, [toast.id, toast.durationMs]);
  const Icon = toast.kind === "error" ? CircleAlert : toast.kind === "success" ? CircleCheck : Info;
  return (
    <div className={s.toast} role="status">
      <Icon className={cx(s.toastIcon, toast.kind === "error" && s.toastIconError)} />
      <button
        type="button"
        className={s.toastMain}
        onClick={() => {
          toast.onClick?.();
          dismissToast(toast.id);
        }}
        disabled={!toast.onClick}
        style={{ cursor: toast.onClick ? "pointer" : "default" }}
      >
        <span className={s.toastTitle}>{toast.title}</span>
        {toast.detail ? <span className={s.toastDetail}>{toast.detail}</span> : null}
      </button>
      <IconButton label={t.toast.dismiss} size="sm" onClick={() => dismissToast(toast.id)}>
        <X />
      </IconButton>
    </div>
  );
}

/**
 * 轻提示挂在 body 下（不在应用根内），并标记 data-inert-exempt：模态弹窗打开时应用根被设为 inert，
 * 轻提示仍然可见、可点，aria-live 仍会播报。容器始终存在，读屏才能注意到后来加入的内容。
 */
export function Toaster() {
  const list = useToasts();
  return createPortal(
    <div className={s.toasts} aria-live="polite" data-inert-exempt="">
      {list.map((toast) => (
        <ToastItem key={toast.id} toast={toast} />
      ))}
    </div>,
    document.body,
  );
}
