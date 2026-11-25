// 模态弹窗：遮罩居中，Esc 关闭，打开时把焦点移入弹窗，Tab 只在弹窗内循环，弹窗之外不可交互（useModal）。
import { X } from "lucide-react";
import { type CSSProperties, type ReactNode, useId, useRef } from "react";
import { createPortal } from "react-dom";
import { t } from "../i18n/zh";
import { cx, IconButton, Kbd, uiStyles as s } from "./ui";
import { useModal } from "./useModal";

export function Dialog({
  open,
  onClose,
  title,
  children,
  footer,
  className,
  style,
  bodyClassName,
  hideHeader,
  closeOnScrim = true,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  children: ReactNode;
  footer?: ReactNode;
  className?: string;
  style?: CSSProperties;
  bodyClassName?: string;
  hideHeader?: boolean;
  closeOnScrim?: boolean;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  useModal(ref, open, onClose, (el) =>
    el.querySelector<HTMLElement>(
      "[autofocus], input:not([hidden]), select, textarea, button:not([data-dialog-close])",
    ),
  );

  if (!open) return null;
  return createPortal(
    <div
      className={s.scrim}
      onPointerDown={(e) => {
        if (closeOnScrim && e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={ref}
        className={cx(s.dialog, className)}
        style={style}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
      >
        {hideHeader ? (
          <h2 id={titleId} className="visually-hidden">
            {title}
          </h2>
        ) : (
          <header className={s.dialogHeader}>
            <h2 id={titleId} className={s.dialogTitle}>
              {title}
            </h2>
            <div className={s.dialogHeaderActions}>
              <Kbd>Esc</Kbd>
              <IconButton label={t.common.close} onClick={onClose} data-dialog-close>
                <X />
              </IconButton>
            </div>
          </header>
        )}
        <div className={cx(s.dialogBody, bodyClassName)}>{children}</div>
        {footer ? <footer className={s.dialogFooter}>{footer}</footer> : null}
      </div>
    </div>,
    document.body,
  );
}

/** 确认对话框（只有数据与操作，不写说明句） */
export function ConfirmDialog({
  open,
  title,
  message,
  confirmLabel,
  danger,
  busy,
  onConfirm,
  onClose,
}: {
  open: boolean;
  title: string;
  message: ReactNode;
  confirmLabel: string;
  danger?: boolean;
  busy?: boolean;
  onConfirm: () => void;
  onClose: () => void;
}) {
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={title}
      style={{ width: 420 }}
      footer={
        <>
          <button type="button" className={s.button} onClick={onClose}>
            {t.common.cancel}
          </button>
          <button
            type="button"
            className={cx(s.button, !danger && s.primary, danger && s.danger)}
            onClick={onConfirm}
            disabled={busy}
          >
            {confirmLabel}
          </button>
        </>
      }
    >
      {message}
    </Dialog>
  );
}
