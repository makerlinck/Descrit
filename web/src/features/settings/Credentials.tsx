// 凭据（设置 · 凭据）与提供方表单中的凭据选择。
// 凭据只写：明文只存在于输入框的 state 中，保存成功后清空；不进查询缓存、URL、日志与浏览器存储。
// 列表：名称、使用方、更新时间；替换（重新输入明文）、删除（被提供方引用时不可用，标题列出引用方）。

import { useQueryClient } from "@tanstack/react-query";
import { Plus, Trash2 } from "lucide-react";
import { type KeyboardEvent, useId, useState } from "react";
import { ApiRequestError } from "../../api/client";
import { errorText } from "../../api/errorText";
import { putCredential, useCredentials, useDeleteCredential } from "../../api/providers";
import type { CredentialInfo } from "../../api/types";
import { ConfirmDialog } from "../../components/Dialog";
import { Button, cx, IconButton, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatCount, formatDateTime } from "../../lib/format";
import p from "./Providers.module.css";
import s from "./SettingsDialog.module.css";

const NAME = /^[a-z0-9][a-z0-9._-]{0,63}$/;
const NEW = "\u0000new";

/**
 * 输入明文：新建（带名称）或替换已有的凭据。成功后清空明文。
 * 不用 <form>：它会嵌在新建提供方的表单中；Enter 在这里保存，不提交外层的表单。
 */
export function CredentialForm({
  name: fixedName,
  existing,
  onSaved,
  onCancel,
}: {
  /** 替换时为已有的名称；新建时不传 */
  name?: string;
  existing: readonly CredentialInfo[];
  onSaved: (info: CredentialInfo) => void;
  onCancel: () => void;
}) {
  const qc = useQueryClient();
  const id = useId();
  const [name, setName] = useState(fixedName ?? "");
  const [secret, setSecret] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (busy || secret.trim() === "") return;
    const n = fixedName ?? name.trim();
    if (!NAME.test(n)) {
      setError(t.credentials.invalidName);
      return;
    }
    if (fixedName === undefined && existing.some((c) => c.name === n)) {
      setError(t.credentials.nameTaken);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const info = await putCredential(qc, n, secret);
      setSecret("");
      onSaved(info);
    } catch (err) {
      const path = err instanceof ApiRequestError ? err.details?.path : undefined;
      setError(path === "secret" ? t.credentials.invalidSecret : errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== "Enter" || e.nativeEvent.isComposing || !(e.target instanceof HTMLInputElement)) {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    void submit();
  };
  return (
    <div className={p.credentialForm} onKeyDown={onKeyDown}>
      {fixedName === undefined ? (
        <input
          className={cx(u.input, p.mono)}
          aria-label={t.credentials.name}
          placeholder={t.credentials.name}
          value={name}
          maxLength={64}
          spellCheck={false}
          autoComplete="off"
          aria-invalid={error === t.credentials.invalidName || error === t.credentials.nameTaken}
          aria-describedby={error ? `${id}-error` : undefined}
          onChange={(e) => setName(e.target.value)}
        />
      ) : null}
      {/* API key 不是登录密码：不要 new-password（浏览器会建议强密码），
          并让常见的密码管理器忽略这个输入框 */}
      <input
        className={cx(u.input, p.grow)}
        type="password"
        aria-label={
          fixedName === undefined ? t.credentials.secret : `${t.credentials.secret} · ${fixedName}`
        }
        placeholder={t.credentials.secret}
        value={secret}
        autoComplete="off"
        autoCapitalize="off"
        autoCorrect="off"
        spellCheck={false}
        data-1p-ignore=""
        data-lpignore="true"
        data-bwignore=""
        data-form-type="other"
        onChange={(e) => setSecret(e.target.value)}
      />
      <Button
        size="sm"
        variant="primary"
        disabled={busy || secret.trim() === ""}
        onClick={() => void submit()}
      >
        {t.credentials.save}
      </Button>
      <Button size="sm" variant="ghost" onClick={onCancel}>
        {t.common.cancel}
      </Button>
      {error ? (
        <span id={`${id}-error`} className={p.fieldError} role="alert">
          {error}
        </span>
      ) : null}
    </div>
  );
}

/** 提供方表单中的凭据：「无」、已有凭据、「新建凭据…」（行内输入名称与明文） */
export function CredentialSelect({
  id,
  value,
  disabled,
  invalid,
  describedBy,
  onChange,
}: {
  id: string;
  value: string | null;
  disabled?: boolean;
  invalid?: boolean;
  describedBy?: string;
  onChange: (name: string | null) => void;
}) {
  const credentials = useCredentials();
  const list = credentials.data ?? [];
  const [creating, setCreating] = useState(false);
  const missing =
    value !== null && credentials.data !== undefined && !list.some((c) => c.name === value);
  return (
    <div className={p.credentialSelect}>
      <select
        id={id}
        className={cx(u.select, p.mono, p.fill)}
        value={value ?? ""}
        disabled={disabled || !credentials.data}
        aria-invalid={invalid || missing || undefined}
        aria-describedby={describedBy}
        onChange={(e) => {
          const v = e.target.value;
          if (v === NEW) {
            setCreating(true);
            return;
          }
          onChange(v === "" ? null : v);
        }}
      >
        <option value="">{t.providers.noCredential}</option>
        {list.map((c) => (
          <option key={c.name} value={c.name}>
            {c.name}
          </option>
        ))}
        {missing ? (
          <option value={value}>{`${value} · ${t.providers.credentialMissing}`}</option>
        ) : null}
        <option value={NEW}>{t.providers.newCredential}</option>
      </select>
      {creating ? (
        <CredentialForm
          existing={list}
          onSaved={(info) => {
            setCreating(false);
            onChange(info.name);
          }}
          onCancel={() => setCreating(false)}
        />
      ) : null}
    </div>
  );
}

export function CredentialsSection() {
  const credentials = useCredentials();
  const remove = useDeleteCredential();
  const [adding, setAdding] = useState(false);
  const [replacing, setReplacing] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const list = credentials.data ?? [];
  const refs = (c: CredentialInfo) => c.used_by.map((r) => t.credentials.ref(r)).join("、");
  return (
    <div className={s.section}>
      <div className={s.tableHead}>
        <span className={s.tableTitle}>
          {t.credentials.count}{" "}
          <span className={s.count}>{credentials.data ? formatCount(list.length) : ""}</span>
        </span>
        <Button size="sm" icon={<Plus />} onClick={() => setAdding(true)} disabled={adding}>
          {t.credentials.add}
        </Button>
      </div>
      {credentials.isError ? (
        <div className={p.alert} role="alert">
          {errorText(credentials.error)}
        </div>
      ) : null}
      {adding ? (
        <CredentialForm
          existing={list}
          onSaved={() => setAdding(false)}
          onCancel={() => setAdding(false)}
        />
      ) : null}
      <table className={s.table}>
        <thead>
          <tr>
            <th>{t.credentials.columns.name}</th>
            <th>{t.credentials.columns.usedBy}</th>
            <th>{t.credentials.columns.updated}</th>
            <th />
          </tr>
        </thead>
        <tbody>
          {list.map((c) => (
            <tr key={c.name}>
              <td className={p.nameCell}>{c.name}</td>
              <td className={p.wrapCell}>{c.used_by.length > 0 ? refs(c) : t.common.none}</td>
              <td className={p.mono}>{formatDateTime(c.updated_at)}</td>
              <td className={p.actionsCell}>
                {replacing === c.name ? (
                  <CredentialForm
                    name={c.name}
                    existing={list}
                    onSaved={() => setReplacing(null)}
                    onCancel={() => setReplacing(null)}
                  />
                ) : (
                  <>
                    <Button
                      size="sm"
                      variant="ghost"
                      aria-label={t.credentials.replaceItem(c.name)}
                      onClick={() => setReplacing(c.name)}
                    >
                      {t.credentials.replace}
                    </Button>
                    <IconButton
                      size="sm"
                      label={
                        c.used_by.length > 0
                          ? `${t.credentials.deleteItem(c.name)} · ${t.credentials.inUse(refs(c))}`
                          : t.credentials.deleteItem(c.name)
                      }
                      disabled={c.used_by.length > 0}
                      onClick={() => {
                        setDeleteError(null);
                        setConfirm(c.name);
                      }}
                    >
                      <Trash2 />
                    </IconButton>
                  </>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <ConfirmDialog
        open={confirm !== null}
        title={t.credentials.deleteTitle}
        message={
          <>
            <span className={p.mono}>{confirm}</span>
            {deleteError ? (
              <div className={p.alert} role="alert">
                {deleteError}
              </div>
            ) : null}
          </>
        }
        confirmLabel={t.common.delete}
        danger
        busy={remove.isPending}
        onConfirm={() => {
          if (!confirm) return;
          remove.mutate(confirm, {
            onSuccess: () => setConfirm(null),
            onError: (e) => {
              const used = e instanceof ApiRequestError ? e.details?.used_by : undefined;
              setDeleteError(
                Array.isArray(used)
                  ? t.credentials.inUse(
                      used
                        .map((r) => t.credentials.ref(r as CredentialInfo["used_by"][number]))
                        .join("、"),
                    )
                  : errorText(e),
              );
            },
          });
        }}
        onClose={() => setConfirm(null)}
      />
    </div>
  );
}
