// 设置 · 区域提供方：表格（名称、base_url、模型、状态）与编辑子页「‹ 区域提供方 / <名称>」。
// 一个端点一个模型：模型来自本次会话中测试得到的 /info（没有测试过时为「—」）。
// 字段与 LLM 提供方相同地立即保存；新建有明确的「创建」。
import { ChevronRight, CircleAlert, Plus, RefreshCw, Trash2 } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { errorText } from "../../api/errorText";
import {
  testRegionProvider,
  toRegionInput,
  useRegionProviderMutations,
  useRegionProviderSaver,
  useRegionProviders,
} from "../../api/providers";
import type {
  RegionErrorKind,
  RegionProvider,
  RegionProviderInput,
  RegionTestResult,
} from "../../api/types";
import { ConfirmDialog } from "../../components/Dialog";
import { Button, cx, IconButton, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatClock, formatCount } from "../../lib/format";
import { CredentialSelect } from "./Credentials";
import {
  CommitInput,
  errorPath,
  Field,
  ProviderStatus,
  providerNameError,
  ReadonlyName,
  usedByText,
} from "./ProviderParts";
import p from "./Providers.module.css";
import { providerSession, useProviderSession } from "./providerSession";
import s from "./SettingsDialog.module.css";
import { SettingsHeader } from "./SettingsHeader";

type View = { kind: "list" } | { kind: "edit"; name: string } | { kind: "new" };
type FieldKey = keyof typeof t.providers.fields;

const regionErrorLabel = (k: string) => t.providers.regionError[k as RegionErrorKind] ?? k;

function regionErrorText(r: RegionTestResult): string {
  const e = r.error;
  if (!e) return "";
  const label = regionErrorLabel(e.kind);
  return e.status !== null ? `${label} ${e.status}` : label;
}

export function RegionSection({ titleId }: { titleId: string }) {
  const [view, setView] = useState<View>({ kind: "list" });
  const returnTo = useRef<string | null>(null);
  if (view.kind === "edit") {
    return (
      <RegionEdit
        titleId={titleId}
        name={view.name}
        onBack={() => {
          returnTo.current = view.name;
          setView({ kind: "list" });
        }}
      />
    );
  }
  if (view.kind === "new") {
    return (
      <RegionCreate
        titleId={titleId}
        onBack={() => setView({ kind: "list" })}
        onCreated={(name) => setView({ kind: "edit", name })}
      />
    );
  }
  return (
    <RegionList
      titleId={titleId}
      returnTo={returnTo}
      onEdit={(name) => setView({ kind: "edit", name })}
      onNew={() => setView({ kind: "new" })}
    />
  );
}

function RegionList({
  titleId,
  returnTo,
  onEdit,
  onNew,
}: {
  titleId: string;
  returnTo: { current: string | null };
  onEdit: (name: string) => void;
  onNew: () => void;
}) {
  const providers = useRegionProviders();
  const tests = useProviderSession((st) => st.regionTests);
  const table = useRef<HTMLTableElement>(null);
  const addRef = useRef<HTMLButtonElement>(null);
  const list = providers.data;
  useEffect(() => {
    const name = returnTo.current;
    if (!name || !list) return;
    returnTo.current = null;
    // 行不在了（提供方被删除）：焦点放到「添加提供方」
    (
      table.current?.querySelector<HTMLElement>(`[data-edit="${CSS.escape(name)}"]`) ??
      addRef.current
    )?.focus();
  }, [list, returnTo]);
  return (
    <>
      <SettingsHeader titleId={titleId} title={t.settings.sections.regions} />
      <div className={s.body}>
        <div className={s.tableHead}>
          <span className={s.tableTitle}>
            {t.providers.count}{" "}
            <span className={s.count}>{list ? formatCount(list.length) : ""}</span>
          </span>
          <Button ref={addRef} size="sm" icon={<Plus />} onClick={onNew}>
            {t.providers.add}
          </Button>
        </div>
        {providers.isError ? (
          <div className={p.alert} role="alert">
            {errorText(providers.error)}
          </div>
        ) : null}
        <table ref={table} className={cx(s.table, p.providerTable)}>
          <thead>
            <tr>
              <th>{t.providers.columns.name}</th>
              <th>{t.providers.columns.baseUrl}</th>
              <th>{t.providers.regionModel}</th>
              <th>{t.providers.columns.status}</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {(list ?? []).map((pr) => {
              const test = tests.get(pr.name);
              return (
                <tr key={pr.name} className={p.clickRow} onClick={() => onEdit(pr.name)}>
                  <td className={p.nameCell}>{pr.name}</td>
                  <td className={p.urlCell} title={pr.base_url}>
                    {pr.base_url}
                  </td>
                  <td className={p.mono}>{test?.result.info?.model ?? t.common.none}</td>
                  <td>
                    <ProviderStatus
                      problem={pr.problem}
                      status={
                        test
                          ? {
                              at: test.at,
                              ok: test.result.ok,
                              latencyMs: test.result.latency_ms,
                              status: test.result.error?.status ?? null,
                              kind: test.result.error?.kind ?? null,
                            }
                          : undefined
                      }
                      errorLabel={regionErrorLabel}
                    />
                  </td>
                  <td className={p.chevronCell}>
                    <IconButton
                      size="sm"
                      label={t.providers.edit(pr.name)}
                      data-edit={pr.name}
                      onClick={(e) => {
                        e.stopPropagation();
                        onEdit(pr.name);
                      }}
                    >
                      <ChevronRight />
                    </IconButton>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </>
  );
}

function TestResultLine({ result, at }: { result: RegionTestResult; at: number }) {
  if (!result.ok) {
    return (
      <div className={p.fetchError} role="alert">
        <CircleAlert aria-hidden="true" />
        <span>{regionErrorText(result)}</span>
        {result.error ? <span className={p.mono}>{result.error.kind}</span> : null}
        <span className={p.spacer} />
        <span className={p.meta}>{formatClock(at)}</span>
      </div>
    );
  }
  const info = result.info;
  return (
    <dl className={p.regionInfo}>
      {info ? (
        <>
          <dt>{t.providers.regionInfo.model}</dt>
          <dd className={p.mono}>{info.model}</dd>
          <dt>{t.providers.regionInfo.revision}</dt>
          <dd className={p.mono}>{info.revision ?? t.common.none}</dd>
          <dt>{t.providers.regionInfo.adapter}</dt>
          <dd className={p.mono}>{info.adapter ?? t.common.none}</dd>
          <dt>{t.providers.regionInfo.max_queries}</dt>
          <dd className={p.mono}>{formatCount(info.max_queries)}</dd>
        </>
      ) : null}
      <dt className="visually-hidden">{t.providers.columns.status}</dt>
      <dd className={p.meta}>
        {t.providers.latency(result.latency_ms)} · {formatClock(at)}
      </dd>
    </dl>
  );
}

function RegionEdit({
  titleId,
  name,
  onBack,
}: {
  titleId: string;
  name: string;
  onBack: () => void;
}) {
  const providers = useRegionProviders();
  const provider = providers.data?.find((x) => x.name === name);
  const save = useRegionProviderSaver(name);
  const { remove } = useRegionProviderMutations();
  const test = useProviderSession((st) => st.regionTests.get(name));
  const back = useRef<HTMLButtonElement>(null);
  const ids = useId();
  const [confirm, setConfirm] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});
  const [testing, setTesting] = useState(false);
  const [testError, setTestError] = useState<string | null>(null);

  useLayoutEffect(() => {
    back.current?.focus();
  }, []);
  useEffect(() => {
    if (providers.data && !provider) onBack();
  }, [providers.data, provider, onBack]);

  const saveField = (field: FieldKey, update: (i: RegionProviderInput) => RegionProviderInput) => {
    setFieldErrors(({ [field]: _, ...rest }) => rest);
    return save(update).catch((e) => {
      const path = errorPath(e);
      const key = path && path in t.providers.fields ? (path as FieldKey) : field;
      setFieldErrors((cur) => ({ ...cur, [key]: t.providers.invalid(t.providers.fields[key]) }));
      throw e;
    });
  };
  const num = (v: string) => (v.trim() === "" ? Number.NaN : Number(v));

  const runTest = async (pr: RegionProvider) => {
    setTesting(true);
    setTestError(null);
    try {
      providerSession.recordRegionTest(name, await testRegionProvider(toRegionInput(pr)));
    } catch (e) {
      setTestError(errorText(e));
    } finally {
      setTesting(false);
    }
  };

  const numberField = (
    key: "concurrency" | "timeout_seconds" | "max_image_edge",
    min: number,
    max: number,
  ) =>
    provider ? (
      <Field id={`${ids}-${key}`} label={t.providers.fields[key]} error={fieldErrors[key]}>
        <CommitInput
          id={`${ids}-${key}`}
          type="number"
          min={min}
          max={max}
          suffix={key === "timeout_seconds" ? t.providers.seconds : undefined}
          value={String(provider[key])}
          invalid={!!fieldErrors[key]}
          onCommit={(v) => saveField(key, (i) => ({ ...i, [key]: num(v) }))}
        />
      </Field>
    ) : null;

  return (
    <>
      <SettingsHeader
        titleId={titleId}
        title={t.settings.sections.regions}
        sub={name}
        onBack={onBack}
        backRef={back}
        actions={
          <Button
            size="sm"
            variant="ghost"
            danger
            icon={<Trash2 />}
            disabled={!provider}
            onClick={() => {
              setDeleteError(null);
              setConfirm(true);
            }}
          >
            {t.providers.deleteProvider}
          </Button>
        }
      />
      <div className={s.body}>
        {provider ? (
          <>
            <h4 className={p.partTitle}>{t.providers.connection}</h4>
            <div className={p.connection}>
              <Field id={`${ids}-name`} label={t.providers.fields.name}>
                <ReadonlyName id={`${ids}-name`} value={provider.name} />
              </Field>
              <Field
                id={`${ids}-base_url`}
                label={t.providers.fields.base_url}
                error={fieldErrors.base_url}
                className={p.wide2}
              >
                <CommitInput
                  id={`${ids}-base_url`}
                  value={provider.base_url}
                  mono
                  invalid={!!fieldErrors.base_url}
                  onCommit={(v) => saveField("base_url", (i) => ({ ...i, base_url: v.trim() }))}
                />
              </Field>
              <Field
                id={`${ids}-credential`}
                label={t.providers.fields.credential}
                error={fieldErrors.credential}
              >
                <CredentialSelect
                  id={`${ids}-credential`}
                  value={provider.credential}
                  invalid={!!fieldErrors.credential}
                  describedBy={fieldErrors.credential ? `${ids}-credential-error` : undefined}
                  onChange={(credential) =>
                    void saveField("credential", (i) => ({ ...i, credential })).catch(
                      () => undefined,
                    )
                  }
                />
              </Field>
              {numberField("concurrency", 1, 16)}
              {numberField("timeout_seconds", 5, 600)}
              {numberField("max_image_edge", 256, 4096)}
            </div>
            <div className={p.modelsHead}>
              <h4 className={p.partTitle}>{t.providers.regionModel}</h4>
              <span className={p.spacer} />
              <Button
                size="sm"
                icon={<RefreshCw className={testing ? u.spin : undefined} />}
                disabled={testing}
                onClick={() => void runTest(provider)}
              >
                {t.providers.regionTest}
              </Button>
            </div>
            {testError ? (
              <div className={p.fetchError} role="alert">
                <CircleAlert aria-hidden="true" />
                <span>{testError}</span>
              </div>
            ) : null}
            {test ? <TestResultLine result={test.result} at={test.at} /> : null}
          </>
        ) : providers.isError ? (
          <div className={p.alert} role="alert">
            {errorText(providers.error)}
          </div>
        ) : null}
      </div>
      <ConfirmDialog
        open={confirm}
        title={t.providers.deleteProvider}
        message={
          <>
            <span className={p.mono}>{name}</span>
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
        onConfirm={() =>
          remove.mutate(name, {
            onSuccess: () => {
              setConfirm(false);
              providerSession.forget("region", name);
              onBack();
            },
            onError: (e) => setDeleteError(usedByText(e) ?? errorText(e)),
          })
        }
        onClose={() => setConfirm(false)}
      />
    </>
  );
}

function RegionCreate({
  titleId,
  onBack,
  onCreated,
}: {
  titleId: string;
  onBack: () => void;
  onCreated: (name: string) => void;
}) {
  const { put } = useRegionProviderMutations();
  const providers = useRegionProviders();
  const ids = useId();
  const back = useRef<HTMLButtonElement>(null);
  const [name, setName] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [credential, setCredential] = useState<string | null>(null);
  const [values, setValues] = useState({
    concurrency: "2",
    timeout_seconds: "60",
    max_image_edge: "1280",
  });
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useLayoutEffect(() => {
    back.current?.focus();
  }, []);

  const create = async () => {
    const n = name.trim();
    const next: Record<string, string> = {};
    const nameError = providerNameError(n, providers.data ?? []);
    if (nameError) next.name = nameError;
    if (baseUrl.trim() === "") next.base_url = t.providers.invalid(t.providers.fields.base_url);
    setErrors(next);
    setError(null);
    if (Object.keys(next).length > 0 || !providers.data) return;
    setBusy(true);
    try {
      const created = await put.mutateAsync({
        name: n,
        body: {
          base_url: baseUrl.trim(),
          credential,
          concurrency: Number(values.concurrency),
          timeout_seconds: Number(values.timeout_seconds),
          max_image_edge: Number(values.max_image_edge),
        },
      });
      onCreated(created.name);
    } catch (e) {
      const path = errorPath(e);
      if (path && path in t.providers.fields) {
        setErrors({ [path]: t.providers.invalid(t.providers.fields[path as FieldKey]) });
      } else {
        setError(errorText(e));
      }
    } finally {
      setBusy(false);
    }
  };

  const numberInput = (key: keyof typeof values, min: number, max: number) => (
    <Field id={`${ids}-${key}`} label={t.providers.fields[key]} error={errors[key]}>
      <span className={cx(p.inputWrap, key === "timeout_seconds" && p.withSuffix)}>
        <input
          id={`${ids}-${key}`}
          className={cx(u.input, p.fill)}
          type="number"
          min={min}
          max={max}
          value={values[key]}
          aria-invalid={!!errors[key] || undefined}
          onChange={(e) => setValues((v) => ({ ...v, [key]: e.target.value }))}
        />
        {key === "timeout_seconds" ? (
          <span className={p.suffix} aria-hidden="true">
            {t.providers.seconds}
          </span>
        ) : null}
      </span>
    </Field>
  );

  return (
    <>
      <SettingsHeader
        titleId={titleId}
        title={t.settings.sections.regions}
        sub={t.providers.newProvider}
        onBack={onBack}
        backRef={back}
      />
      <form
        className={s.body}
        onSubmit={(e) => {
          e.preventDefault();
          void create();
        }}
      >
        <h4 className={p.partTitle}>{t.providers.connection}</h4>
        <div className={p.connection}>
          <Field id={`${ids}-name`} label={t.providers.fields.name} error={errors.name}>
            <input
              id={`${ids}-name`}
              className={cx(u.input, p.fill, p.mono)}
              value={name}
              maxLength={64}
              spellCheck={false}
              autoComplete="off"
              aria-invalid={!!errors.name || undefined}
              aria-describedby={errors.name ? `${ids}-name-error` : undefined}
              onChange={(e) => setName(e.target.value)}
            />
          </Field>
          <Field
            id={`${ids}-base_url`}
            label={t.providers.fields.base_url}
            error={errors.base_url}
            className={p.wide2}
          >
            <input
              id={`${ids}-base_url`}
              className={cx(u.input, p.fill, p.mono)}
              value={baseUrl}
              maxLength={2000}
              spellCheck={false}
              aria-invalid={!!errors.base_url || undefined}
              aria-describedby={errors.base_url ? `${ids}-base_url-error` : undefined}
              onChange={(e) => setBaseUrl(e.target.value)}
            />
          </Field>
          <Field
            id={`${ids}-credential`}
            label={t.providers.fields.credential}
            error={errors.credential}
          >
            <CredentialSelect
              id={`${ids}-credential`}
              value={credential}
              invalid={!!errors.credential}
              onChange={setCredential}
            />
          </Field>
          {numberInput("concurrency", 1, 16)}
          {numberInput("timeout_seconds", 5, 600)}
          {numberInput("max_image_edge", 256, 4096)}
        </div>
        {error ? (
          <div className={p.alert} role="alert">
            {error}
          </div>
        ) : null}
        <div className={p.formActions}>
          <Button variant="primary" type="submit" disabled={busy || !providers.data}>
            {t.providers.create}
          </Button>
        </div>
      </form>
    </>
  );
}
