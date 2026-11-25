// 通用控件。文案一律由调用方从 i18n 传入。
import type { ButtonHTMLAttributes, ReactNode } from "react";
import { forwardRef } from "react";
import type { ReviewState } from "../api/types";
import { t } from "../i18n/zh";
import s from "./ui.module.css";

export function cx(...names: (string | false | null | undefined)[]): string {
  return names.filter(Boolean).join(" ");
}

/** 快捷键标记，附在对应控件上（docs/07 §1） */
export function Kbd({ children, onAccent }: { children: ReactNode; onAccent?: boolean }) {
  return <kbd className={cx(s.kbd, onAccent && s.kbdOnAccent)}>{children}</kbd>;
}

type ButtonVariant = "default" | "primary" | "ghost";

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: "sm" | "md";
  danger?: boolean;
  icon?: ReactNode;
  kbd?: string;
}

export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  { variant = "default", size = "md", danger, icon, kbd, className, children, type, ...rest },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type ?? "button"}
      className={cx(
        s.button,
        size === "sm" && s.sm,
        variant === "primary" && s.primary,
        variant === "ghost" && s.ghost,
        danger && s.danger,
        className,
      )}
      {...rest}
    >
      {icon}
      {children}
      {kbd ? <Kbd onAccent={variant === "primary"}>{kbd}</Kbd> : null}
    </button>
  );
});

export interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  label: string;
  size?: "sm" | "md";
}

export const IconButton = forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton(
  { label, size = "md", className, children, type, ...rest },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type ?? "button"}
      aria-label={label}
      title={label}
      className={cx(s.iconButton, size === "sm" && s.iconButtonSm, className)}
      {...rest}
    >
      {children}
    </button>
  );
});

export function StateDot({ state, small }: { state: ReviewState; small?: boolean }) {
  return (
    <span
      className={cx(s.dot, small && s.dotSmall, s[`dot_${state}`])}
      role="img"
      aria-label={t.library.reviewState[state]}
    />
  );
}

export function StateBadge({ state, revision }: { state: ReviewState; revision: number }) {
  return (
    <span className={cx(s.stateBadge, s[`stateBadge_${state}`])}>
      <StateDot state={state} />
      {t.library.reviewState[state]}
      <span className={s.stateRevision}>· {t.library.revision(revision)}</span>
    </span>
  );
}

export function IssueDot({ count }: { count: number }) {
  if (count <= 0) return null;
  return <span className={s.issueDot} role="img" aria-label={t.library.issueDot(count)} />;
}

/** 进度条；value 为 null 时显示不确定进度 */
export function ProgressBar({
  value,
  width,
  label,
}: {
  value: number | null;
  width?: number | string;
  label?: string;
}) {
  return (
    <div
      className={s.progress}
      style={{ width }}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={value === null ? undefined : Math.round(value * 100)}
    >
      <div
        className={cx(s.progressBar, value === null && s.progressIndeterminate)}
        style={value === null ? undefined : { width: `${Math.round(value * 100)}%` }}
      />
    </div>
  );
}

export function Segmented<T extends string>({
  value,
  options,
  onChange,
  label,
}: {
  value: T;
  options: readonly { value: T; label: string }[];
  onChange: (v: T) => void;
  label: string;
}) {
  return (
    <fieldset className={s.segmented} aria-label={label}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          aria-pressed={o.value === value}
          className={cx(s.segment, o.value === value && s.segmentActive)}
          onClick={() => onChange(o.value)}
        >
          {o.label}
        </button>
      ))}
    </fieldset>
  );
}

export { s as uiStyles };
