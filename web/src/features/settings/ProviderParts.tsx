// 设置中 LLM 提供方与区域提供方共用的部分：名称校验、错误的解读、表格的状态、表单字段与立即保存的输入。
import { Check, CircleAlert, Lock, X } from "lucide-react";
import { type ReactNode, useState } from "react";
import { ApiRequestError } from "../../api/client";
import { cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import p from "./Providers.module.css";
import type { RequestStatus } from "./providerSession";
import s from "./SettingsDialog.module.css";

const NAME = /^[a-z0-9][a-z0-9._-]{0,63}$/;
/** 与集合路径冲突的名称（/providers/models、/providers/test） */
const RESERVED = new Set(["models", "test"]);

/** 新建时的名称校验：不合法或保留字、与已有的重名；没有问题时为 null */
export function providerNameError(
  name: string,
  existing: readonly { name: string }[],
): string | null {
  if (!NAME.test(name) || RESERVED.has(name)) return t.providers.invalid(t.providers.fields.name);
  if (existing.some((x) => x.name === name)) return t.providers.nameTaken;
  return null;
}

/** 400 的 details.path（相对于请求体） */
export function errorPath(e: unknown): string | null {
  if (!(e instanceof ApiRequestError) || e.status !== 400) return null;
  const path = e.details?.path;
  return typeof path === "string" ? path : null;
}

/** 409 的 details.used_by（被自动填充来源引用） */
export function usedByText(e: unknown): string | null {
  if (!(e instanceof ApiRequestError) || e.code !== "conflict") return null;
  const used = e.details?.used_by;
  if (!Array.isArray(used)) return null;
  return t.providers.usedByAutofill(
    used.map((k) => t.settings.autofillKind[k as "nl"] ?? String(k)).join("、"),
  );
}

/** 表格中的状态：problem 优先；否则为本次会话中最近一次请求的结果 */
export function ProviderStatus({
  problem,
  status,
  errorLabel,
}: {
  problem: string | null;
  status: RequestStatus | undefined;
  errorLabel: (kind: string) => string;
}) {
  if (problem === "credential_missing") {
    return (
      <span className={s.statusBad}>
        <CircleAlert aria-hidden="true" />
        {t.providers.credentialMissing}
      </span>
    );
  }
  if (!status) return <span className={p.muted}>{t.common.none}</span>;
  if (status.ok) {
    return (
      <span className={s.statusOk}>
        <Check aria-hidden="true" />
        <span className="visually-hidden">{t.providers.ok}</span>
        {status.latencyMs !== null ? t.providers.latency(status.latencyMs) : null}
      </span>
    );
  }
  const label = status.kind ? errorLabel(status.kind) : t.errors.byCode.internal;
  return (
    <span className={s.statusBad} title={label}>
      <X aria-hidden="true" />
      {status.status !== null ? (
        <>
          <span className="visually-hidden">{label}</span>
          {status.status}
        </>
      ) : (
        label
      )}
    </span>
  );
}

export function Field({
  id,
  label,
  error,
  className,
  children,
}: {
  id: string;
  label: string;
  error?: string | null;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={cx(p.field, className)}>
      <label className={p.fieldLabel} htmlFor={id}>
        {label}
      </label>
      {children}
      {error ? (
        <span id={`${id}-error`} className={p.fieldError} role="alert">
          {error}
        </span>
      ) : null}
    </div>
  );
}

/**
 * 立即保存的文本 / 数字输入：输入时只改本地值，失焦或 Enter 时与已保存的值不同才保存；
 * 保存失败时保留输入（错误由调用方显示）。
 */
export function CommitInput({
  id,
  value,
  type = "text",
  min,
  max,
  step,
  mono,
  suffix,
  placeholder,
  disabled,
  invalid,
  label,
  onCommit,
}: {
  id?: string;
  value: string;
  type?: "text" | "number";
  min?: number;
  max?: number;
  step?: number;
  mono?: boolean;
  suffix?: string;
  placeholder?: string;
  disabled?: boolean;
  invalid?: boolean;
  /** 没有可见标签时的可访问名称 */
  label?: string;
  onCommit: (v: string) => Promise<unknown> | undefined;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const shown = draft ?? value;
  const commit = () => {
    if (draft === null) return;
    if (draft === value) {
      setDraft(null);
      return;
    }
    const pending = onCommit(draft);
    if (!pending) {
      setDraft(null);
      return;
    }
    void pending.then(
      () => setDraft(null),
      () => undefined,
    );
  };
  return (
    <span className={cx(p.inputWrap, suffix && p.withSuffix)}>
      <input
        id={id}
        className={cx(u.input, p.fill, mono && p.mono)}
        type={type}
        min={min}
        max={max}
        step={step}
        value={shown}
        placeholder={placeholder}
        disabled={disabled}
        spellCheck={false}
        aria-label={label}
        aria-invalid={invalid || undefined}
        aria-describedby={invalid && id ? `${id}-error` : undefined}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            commit();
          }
        }}
      />
      {suffix ? (
        <span className={p.suffix} aria-hidden="true">
          {suffix}
        </span>
      ) : null}
    </span>
  );
}

export function ReadonlyName({ id, value }: { id: string; value: string }) {
  return (
    <span className={p.inputWrap}>
      <input id={id} className={cx(u.input, p.fill, p.mono)} value={value} readOnly />
      <Lock className={p.lock} aria-hidden="true" />
    </span>
  );
}
