// 设置 · LLM 提供方：表格（名称、协议、base_url、模型数、状态）与编辑子页「‹ LLM 提供方 / <名称>」。
// 子页分两部分：连接（名称创建后只读、协议、base_url、凭据、并发数、超时）与模型（获取模型列表、筛选、
// 勾选即启用、已启用的模型展开设置参数、按模型测试、手动添加）。改动立即保存（每次勾选、每个字段一次 PUT），
// 新建提供方有明确的「创建」。获取的列表与测试结果只在本次会话中保留（providerSession）。

import {
  Check,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  Plus,
  RefreshCw,
  Search,
  Trash2,
  X,
} from "lucide-react";
import {
  type KeyboardEvent,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { errorText } from "../../api/errorText";
import {
  listLlmModels,
  testLlmModel,
  useDeleteLlmProvider,
  useLlmProviderSaver,
  useLlmProviders,
  usePutLlmProvider,
} from "../../api/providers";
import type {
  LlmEndpointInput,
  LlmError,
  LlmJsonMode,
  LlmModel,
  LlmModelInput,
  LlmProtocol,
  LlmProvider,
  LlmProviderInput,
  LlmTestResult,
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
import { providerSession, testKey, useProviderSession } from "./providerSession";
import s from "./SettingsDialog.module.css";
import { SettingsHeader } from "./SettingsHeader";

const PROTOCOLS: readonly LlmProtocol[] = ["openai", "anthropic"];
const JSON_MODES: readonly LlmJsonMode[] = ["json_schema", "json_object", "none"];

type View = { kind: "list" } | { kind: "edit"; name: string } | { kind: "new" };

/** 失败的文案：类别加状态码（如「鉴权失败 401」） */
export function llmErrorText(e: Pick<LlmError, "kind" | "status">): string {
  const label = t.providers.llmError[e.kind] ?? e.kind;
  return e.status !== null ? `${label} ${e.status}` : label;
}

export function LlmSection({ titleId }: { titleId: string }) {
  const [view, setView] = useState<View>({ kind: "list" });
  /** 回到表格时把焦点还给进入子页的那一行 */
  const returnTo = useRef<string | null>(null);
  if (view.kind === "edit") {
    return (
      <LlmEdit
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
      <LlmCreate
        titleId={titleId}
        onBack={() => setView({ kind: "list" })}
        onCreated={(name) => setView({ kind: "edit", name })}
      />
    );
  }
  return (
    <LlmList
      titleId={titleId}
      returnTo={returnTo}
      onEdit={(name) => setView({ kind: "edit", name })}
      onNew={() => setView({ kind: "new" })}
    />
  );
}

function LlmList({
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
  const providers = useLlmProviders();
  const status = useProviderSession((st) => st.llmStatus);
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
      <SettingsHeader titleId={titleId} title={t.settings.sections.llm} />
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
              <th>{t.providers.columns.protocol}</th>
              <th>{t.providers.columns.baseUrl}</th>
              <th>{t.providers.columns.models}</th>
              <th>{t.providers.columns.status}</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {(list ?? []).map((pr) => (
              <tr key={pr.name} className={p.clickRow} onClick={() => onEdit(pr.name)}>
                <td className={p.nameCell}>{pr.name}</td>
                <td>{t.providers.protocol[pr.protocol]}</td>
                <td className={p.urlCell} title={pr.base_url}>
                  {pr.base_url}
                </td>
                <td>{t.providers.modelCount(pr.models.length)}</td>
                <td>
                  <ProviderStatus
                    problem={pr.problem}
                    status={status.get(pr.name)}
                    errorLabel={(k) => t.providers.llmError[k as LlmError["kind"]] ?? k}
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
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}

// ---------- 编辑子页 ----------

/** 新启用的模型：参数取契约的默认值，key 由服务端推导 */
function newModelInput(model: string): LlmModelInput {
  return {
    model,
    json_mode: "json_schema",
    max_output_tokens: 4096,
    max_image_edge: 1568,
    revision: null,
  };
}

function endpointOf(pr: LlmProvider): LlmEndpointInput {
  return {
    protocol: pr.protocol,
    base_url: pr.base_url,
    credential: pr.credential,
    timeout_seconds: pr.timeout_seconds,
  };
}

function LlmEdit({ titleId, name, onBack }: { titleId: string; name: string; onBack: () => void }) {
  const providers = useLlmProviders();
  const provider = providers.data?.find((x) => x.name === name);
  const save = useLlmProviderSaver(name);
  const remove = useDeleteLlmProvider();
  const back = useRef<HTMLButtonElement>(null);
  const [confirm, setConfirm] = useState(false);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});
  const ids = useId();

  // 进入子页时焦点移到返回按钮
  useLayoutEffect(() => {
    back.current?.focus();
  }, []);
  // 别处删除了这个提供方：回到表格
  useEffect(() => {
    if (providers.data && !provider) onBack();
  }, [providers.data, provider, onBack]);

  /** describe：按 400 的 path 给出更具体的原因（显示在 field 下） */
  const saveField = (
    field: string,
    update: (i: LlmProviderInput) => LlmProviderInput,
    describe?: (path: string | null) => string | null,
  ) => {
    setFieldErrors(({ [field]: _, ...rest }) => rest);
    return save(update).catch((e) => {
      const path = errorPath(e);
      const own = describe?.(path) ?? null;
      const label = t.providers.fields[(path ?? field) as keyof typeof t.providers.fields];
      setFieldErrors((cur) =>
        own
          ? { ...cur, [field]: own }
          : {
              ...cur,
              [path && path in t.providers.fields ? path : field]: label
                ? t.providers.invalid(label)
                : errorText(e),
            },
      );
      throw e;
    });
  };
  // 换协议时被拒：某个模型的结构化输出与新协议不兼容
  const protocolError = (protocol: LlmProtocol) => (path: string | null) => {
    const at = /^models\[(\d+)\]\.json_mode$/.exec(path ?? "")?.[1];
    const model = at === undefined ? undefined : provider?.models[Number(at)];
    return model
      ? t.providers.jsonModeUnsupported(
          t.providers.protocol[protocol],
          model.model,
          t.providers.jsonModes[model.json_mode],
        )
      : null;
  };
  const num = (v: string) => (v.trim() === "" ? Number.NaN : Number(v));

  return (
    <>
      <SettingsHeader
        titleId={titleId}
        title={t.settings.sections.llm}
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
                id={`${ids}-protocol`}
                label={t.providers.fields.protocol}
                error={fieldErrors.protocol}
              >
                <select
                  id={`${ids}-protocol`}
                  className={cx(u.select, p.fill)}
                  value={provider.protocol}
                  aria-invalid={fieldErrors.protocol ? true : undefined}
                  aria-describedby={fieldErrors.protocol ? `${ids}-protocol-error` : undefined}
                  onChange={(e) => {
                    const protocol = e.target.value as LlmProtocol;
                    void saveField(
                      "protocol",
                      (i) => ({ ...i, protocol }),
                      protocolError(protocol),
                    ).catch(() => undefined);
                  }}
                >
                  {PROTOCOLS.map((x) => (
                    <option key={x} value={x}>
                      {t.providers.protocol[x]}
                    </option>
                  ))}
                </select>
              </Field>
              <Field
                id={`${ids}-base_url`}
                label={t.providers.fields.base_url}
                error={fieldErrors.base_url}
                className={p.wide}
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
              <Field
                id={`${ids}-concurrency`}
                label={t.providers.fields.concurrency}
                error={fieldErrors.concurrency}
              >
                <CommitInput
                  id={`${ids}-concurrency`}
                  type="number"
                  min={1}
                  max={32}
                  value={String(provider.concurrency)}
                  invalid={!!fieldErrors.concurrency}
                  onCommit={(v) => saveField("concurrency", (i) => ({ ...i, concurrency: num(v) }))}
                />
              </Field>
              <Field
                id={`${ids}-timeout_seconds`}
                label={t.providers.fields.timeout_seconds}
                error={fieldErrors.timeout_seconds}
              >
                <CommitInput
                  id={`${ids}-timeout_seconds`}
                  type="number"
                  min={10}
                  max={600}
                  suffix={t.providers.seconds}
                  value={String(provider.timeout_seconds)}
                  invalid={!!fieldErrors.timeout_seconds}
                  onCommit={(v) =>
                    saveField("timeout_seconds", (i) => ({ ...i, timeout_seconds: num(v) }))
                  }
                />
              </Field>
            </div>
            <ModelsPart provider={provider} save={save} />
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
              providerSession.forget("llm", name);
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

// ---------- 模型 ----------

type Row = { kind: "enabled"; model: LlmModel } | { kind: "listed"; id: string };

function TestSummary({ result }: { result: LlmTestResult | undefined }) {
  if (!result) return <span className={p.muted}>{t.common.none}</span>;
  // 没有走到图像这一步（连接、鉴权等）：只显示失败的类别
  if (result.vision === null && result.json === null && result.error) {
    return (
      <span className={cx(p.testSummary, s.statusBad)}>
        <X aria-hidden="true" />
        {llmErrorText(result.error)}
      </span>
    );
  }
  const mark = (v: boolean | null, label: string) => (
    <span className={cx(p.testItem, v === false && s.statusBad)}>
      {label}
      {v === null ? (
        t.common.none
      ) : (
        <>
          {v ? <Check aria-hidden="true" /> : <X aria-hidden="true" />}
          <span className="visually-hidden">{v ? t.providers.ok : t.providers.failed}</span>
        </>
      )}
    </span>
  );
  const other =
    result.error &&
    result.error.kind !== "vision_unsupported" &&
    result.error.kind !== "json_unsupported"
      ? llmErrorText(result.error)
      : null;
  return (
    <span className={p.testSummary}>
      {mark(result.vision, t.providers.vision)}
      {mark(result.json, t.providers.json)}
      <span className={p.muted}>{t.providers.latency(result.latency_ms)}</span>
      {other ? <span className={s.statusBad}>{other}</span> : null}
    </span>
  );
}

function ModelsPart({
  provider,
  save,
}: {
  provider: LlmProvider;
  save: (update: (i: LlmProviderInput) => LlmProviderInput) => Promise<LlmProvider>;
}) {
  const name = provider.name;
  const listing = useProviderSession((st) => st.listings.get(name));
  const tests = useProviderSession((st) => st.tests);
  const [fetching, setFetching] = useState(false);
  const [fetchError, setFetchError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  /** 正在保存的勾选：行 id（已启用为 key，列表中的为模型 id）→ 勾选后的状态 */
  const [pending, setPending] = useState<ReadonlyMap<string, boolean>>(new Map());
  const [rowErrors, setRowErrors] = useState<ReadonlyMap<string, string>>(new Map());
  const [testing, setTesting] = useState<ReadonlySet<string>>(new Set());
  const [manual, setManual] = useState("");
  const [adding, setAdding] = useState(false);
  const list = useRef<HTMLDivElement>(null);
  /** 勾选后行换了分组：保存完成后把焦点放到这个模型在新分组中的复选框 */
  const refocus = useRef<{ id: string; group: Row["kind"] } | null>(null);
  const searchId = useId();

  const setIn = <V,>(m: ReadonlyMap<string, V>, k: string, v: V | undefined) => {
    const next = new Map(m);
    if (v === undefined) next.delete(k);
    else next.set(k, v);
    return next;
  };

  const enabledIds = useMemo(() => new Set(provider.models.map((m) => m.model)), [provider.models]);
  const q = query.trim().toLowerCase();
  const match = (id: string) => q === "" || id.toLowerCase().includes(q);
  const enabled = [...provider.models]
    .sort((a, b) => (a.model < b.model ? -1 : a.model > b.model ? 1 : 0))
    .filter((m) => match(m.model));
  const listed = (listing?.result.models ?? [])
    .map((m) => m.id)
    .filter((id) => !enabledIds.has(id) && match(id));
  const rows: Row[] = [
    ...enabled.map((model) => ({ kind: "enabled" as const, model })),
    ...listed.map((id) => ({ kind: "listed" as const, id })),
  ];

  useLayoutEffect(() => {
    const target = refocus.current;
    if (!target || !list.current) return;
    const box = list.current.querySelector<HTMLInputElement>(
      `input[data-group="${target.group}"][data-model-id="${CSS.escape(target.id)}"]`,
    );
    if (!box) return;
    refocus.current = null;
    // 只在焦点没有被移到别处时（原来的复选框随行一起卸载，焦点落在 body 上）放回
    const active = document.activeElement;
    if (active === null || active === document.body || list.current.contains(active)) box.focus();
  });

  const fetchModels = async () => {
    setFetching(true);
    setFetchError(null);
    try {
      providerSession.recordListing(name, await listLlmModels(endpointOf(provider)));
    } catch (e) {
      setFetchError(errorText(e));
    } finally {
      setFetching(false);
    }
  };

  const rowError = (key: string, e: unknown) =>
    setRowErrors((m) => setIn(m, key, usedByText(e) ?? errorText(e)));

  const toggle = (row: Row, on: boolean) => {
    const key = row.kind === "enabled" ? row.model.key : row.id;
    const modelId = row.kind === "enabled" ? row.model.model : row.id;
    if (pending.has(key)) return;
    if (list.current?.contains(document.activeElement)) {
      refocus.current = { id: modelId, group: on ? "enabled" : "listed" };
    }
    setPending((m) => setIn(m, key, on));
    setRowErrors((m) => setIn(m, key, undefined));
    void save((i) => ({
      ...i,
      models: on
        ? [...(i.models ?? []), newModelInput(modelId)]
        : (i.models ?? []).filter((m) => m.key !== key),
    }))
      .catch((e) => {
        // 保存失败：行留在原来的分组，焦点也还在它的复选框上
        refocus.current = null;
        rowError(key, e);
      })
      .finally(() => setPending((m) => setIn(m, key, undefined)));
  };

  const saveParam = (model: LlmModel, patch: Partial<LlmModel>) => {
    setRowErrors((m) => setIn(m, model.key, undefined));
    return save((i) => ({
      ...i,
      models: (i.models ?? []).map((m) => (m.key === model.key ? { ...m, ...patch } : m)),
    })).catch((e) => {
      rowError(model.key, e);
      throw e;
    });
  };

  const runTest = async (model: LlmModel) => {
    setTesting((st) => new Set(st).add(model.key));
    setRowErrors((m) => setIn(m, model.key, undefined));
    try {
      const result = await testLlmModel({
        endpoint: endpointOf(provider),
        model: {
          model: model.model,
          json_mode: model.json_mode,
          max_output_tokens: model.max_output_tokens,
          max_image_edge: model.max_image_edge,
          revision: model.revision,
        },
      });
      providerSession.recordTest(name, model.key, result);
    } catch (e) {
      rowError(model.key, e);
    } finally {
      setTesting((st) => {
        const next = new Set(st);
        next.delete(model.key);
        return next;
      });
    }
  };

  const addManual = () => {
    const id = manual.trim();
    if (id === "" || enabledIds.has(id)) return;
    setAdding(true);
    setRowErrors((m) => setIn(m, "\u0000manual", undefined));
    void save((i) => ({ ...i, models: [...(i.models ?? []), newModelInput(id)] }))
      .then(() => setManual(""))
      .catch((e) => rowError("\u0000manual", e))
      .finally(() => setAdding(false));
  };

  /** ↑ ↓ 在模型之间移动；→ ← 展开、收起已启用模型的参数 */
  const onListKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement;
    if (!target.matches("input[data-model-id]")) return;
    const boxes = [
      ...(list.current?.querySelectorAll<HTMLInputElement>("input[data-model-id]") ?? []),
    ];
    const i = boxes.indexOf(target as HTMLInputElement);
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      boxes[
        e.key === "ArrowDown" ? Math.min(i + 1, boxes.length - 1) : Math.max(i - 1, 0)
      ]?.focus();
    } else if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
      const key = target.dataset.modelKey;
      if (!key) return;
      e.preventDefault();
      setExpanded((st) => {
        const next = new Set(st);
        if (e.key === "ArrowRight") next.add(key);
        else next.delete(key);
        return next;
      });
    }
  };

  const listingCount = listing?.result.models?.length ?? null;
  const fetchFailed = listing && !listing.result.ok ? listing.result.error : null;

  const renderRow = (row: Row) => {
    const key = row.kind === "enabled" ? row.model.key : row.id;
    const modelId = row.kind === "enabled" ? row.model.model : row.id;
    const checked = pending.get(key) ?? row.kind === "enabled";
    const open = row.kind === "enabled" && expanded.has(key);
    const err = rowErrors.get(key);
    return (
      <li key={`${row.kind}:${key}`} className={cx(p.modelRow, open && p.modelRowOpen)}>
        <div className={p.modelLine}>
          {row.kind === "enabled" ? (
            <IconButton
              size="sm"
              label={t.providers.expandParams(modelId)}
              aria-expanded={open}
              className={p.expand}
              onClick={() =>
                setExpanded((st) => {
                  const next = new Set(st);
                  if (next.has(key)) next.delete(key);
                  else next.add(key);
                  return next;
                })
              }
            >
              {open ? <ChevronDown /> : <ChevronRight />}
            </IconButton>
          ) : (
            <span className={p.expandSpacer} />
          )}
          <label className={p.modelLabel}>
            <input
              type="checkbox"
              className={u.checkbox}
              checked={checked}
              // 保存期间不改变状态，但不禁用：禁用会让键盘焦点丢失
              aria-disabled={pending.has(key) || undefined}
              data-group={row.kind}
              data-model-id={modelId}
              data-model-key={row.kind === "enabled" ? key : undefined}
              aria-invalid={err ? true : undefined}
              onChange={(e) => toggle(row, e.target.checked)}
            />
            <span className={p.modelId}>{modelId}</span>
          </label>
          {row.kind === "enabled" ? (
            <>
              <TestSummary result={tests.get(testKey(name, key))?.result} />
              <Button
                size="sm"
                aria-label={t.providers.testModel(modelId)}
                disabled={testing.has(key)}
                onClick={() => void runTest(row.model)}
              >
                {testing.has(key) ? <RefreshCw className={u.spin} aria-hidden="true" /> : null}
                {t.providers.test}
              </Button>
            </>
          ) : null}
        </div>
        {err ? (
          <div className={p.rowError} role="alert">
            <CircleAlert aria-hidden="true" />
            {err}
          </div>
        ) : null}
        {open && row.kind === "enabled" ? (
          <ModelParams model={row.model} protocol={provider.protocol} onSave={saveParam} />
        ) : null}
      </li>
    );
  };

  return (
    <section className={p.models} aria-labelledby={`${searchId}-title`}>
      <div className={p.modelsHead}>
        <h4 id={`${searchId}-title`} className={p.partTitle}>
          {t.providers.models}
        </h4>
        <span className={p.muted}>{t.providers.enabledCount(provider.models.length)}</span>
        <span className={p.spacer} />
        {listing ? (
          <span className={p.meta}>
            {t.providers.listingMeta(listingCount ?? 0, formatClock(listing.at))}
          </span>
        ) : null}
        <Button
          size="sm"
          icon={<RefreshCw className={fetching ? u.spin : undefined} />}
          disabled={fetching}
          onClick={() => void fetchModels()}
        >
          {t.providers.fetchModels}
        </Button>
      </div>
      <span className={p.search}>
        <Search aria-hidden="true" />
        <input
          className={cx(u.input, p.fill)}
          aria-label={t.providers.filterLabel}
          placeholder={t.providers.filter(listingCount)}
          value={query}
          spellCheck={false}
          onChange={(e) => setQuery(e.target.value)}
        />
      </span>
      {/* 方向键在复选框之间移动（复选框自己处理 Space） */}
      <div ref={list} className={p.modelList} onKeyDown={onListKey}>
        {fetchFailed ? (
          <div className={p.fetchError} role="alert">
            <CircleAlert aria-hidden="true" />
            <span>{t.providers.llmError[fetchFailed.kind]}</span>
            <span className={p.mono}>{fetchFailed.kind}</span>
            <span className={p.spacer} />
            <span className={p.meta}>{listing ? formatClock(listing.at) : ""}</span>
          </div>
        ) : null}
        {fetchError ? (
          <div className={p.fetchError} role="alert">
            <CircleAlert aria-hidden="true" />
            <span>{fetchError}</span>
          </div>
        ) : null}
        <fieldset className={p.group} aria-label={t.providers.enabledCount(enabled.length)}>
          <div className={p.groupHead} aria-hidden="true">
            {t.providers.enabledGroup} <span className={p.mono}>{formatCount(enabled.length)}</span>
          </div>
          <ul className={p.rows}>{rows.filter((r) => r.kind === "enabled").map(renderRow)}</ul>
        </fieldset>
        {listing?.result.ok ? (
          <fieldset className={p.group} aria-label={t.providers.disabledCount(listed.length)}>
            <div className={p.groupHead} aria-hidden="true">
              {t.providers.disabledGroup}{" "}
              <span className={p.mono}>{formatCount(listed.length)}</span>
            </div>
            <ul className={p.rows}>{rows.filter((r) => r.kind === "listed").map(renderRow)}</ul>
          </fieldset>
        ) : null}
      </div>
      <form
        className={p.manual}
        onSubmit={(e) => {
          e.preventDefault();
          addManual();
        }}
      >
        <label className={p.manualLabel} htmlFor={`${searchId}-manual`}>
          {t.providers.manualAdd}
        </label>
        <input
          id={`${searchId}-manual`}
          className={cx(u.input, p.fill, p.mono)}
          placeholder={t.providers.modelIdPlaceholder}
          value={manual}
          maxLength={200}
          spellCheck={false}
          aria-describedby={
            rowErrors.get("\u0000manual") || enabledIds.has(manual.trim())
              ? `${searchId}-manual-error`
              : undefined
          }
          onChange={(e) => setManual(e.target.value)}
        />
        <Button
          size="sm"
          type="submit"
          variant={manual.trim() !== "" ? "primary" : "default"}
          icon={<Plus />}
          disabled={adding || manual.trim() === "" || enabledIds.has(manual.trim())}
        >
          {t.providers.addModel}
        </Button>
        {rowErrors.get("\u0000manual") ? (
          <span id={`${searchId}-manual-error`} className={p.fieldError} role="alert">
            {rowErrors.get("\u0000manual")}
          </span>
        ) : enabledIds.has(manual.trim()) ? (
          <span id={`${searchId}-manual-error`} className={p.muted}>
            {t.providers.alreadyEnabled}
          </span>
        ) : null}
      </form>
    </section>
  );
}

function ModelParams({
  model,
  protocol,
  onSave,
}: {
  model: LlmModel;
  protocol: LlmProtocol;
  onSave: (model: LlmModel, patch: Partial<LlmModel>) => Promise<unknown>;
}) {
  const id = useId();
  const num = (v: string) => (v.trim() === "" ? Number.NaN : Number(v));
  return (
    <div className={p.params}>
      <Field id={`${id}-key`} label={t.providers.key}>
        <ReadonlyName id={`${id}-key`} value={model.key} />
      </Field>
      <Field id={`${id}-json`} label={t.providers.jsonMode}>
        <select
          id={`${id}-json`}
          className={cx(u.select, p.fill, p.mono)}
          value={model.json_mode}
          onChange={(e) =>
            void onSave(model, { json_mode: e.target.value as LlmJsonMode }).catch(() => undefined)
          }
        >
          {JSON_MODES.map((m) => (
            <option key={m} value={m} disabled={m === "json_object" && protocol === "anthropic"}>
              {t.providers.jsonModes[m]}
            </option>
          ))}
        </select>
      </Field>
      <Field id={`${id}-edge`} label={t.providers.maxImageEdge}>
        <CommitInput
          id={`${id}-edge`}
          type="number"
          min={256}
          max={4096}
          value={String(model.max_image_edge)}
          onCommit={(v) => onSave(model, { max_image_edge: num(v) })}
        />
      </Field>
      <Field id={`${id}-tokens`} label={t.providers.maxOutputTokens}>
        <CommitInput
          id={`${id}-tokens`}
          type="number"
          min={256}
          max={32768}
          value={String(model.max_output_tokens)}
          onCommit={(v) => onSave(model, { max_output_tokens: num(v) })}
        />
      </Field>
      <Field id={`${id}-revision`} label={t.providers.revision}>
        <CommitInput
          id={`${id}-revision`}
          value={model.revision ?? ""}
          mono
          placeholder={t.common.none}
          onCommit={(v) => onSave(model, { revision: v.trim() === "" ? null : v.trim() })}
        />
      </Field>
    </div>
  );
}

// ---------- 新建 ----------

function LlmCreate({
  titleId,
  onBack,
  onCreated,
}: {
  titleId: string;
  onBack: () => void;
  onCreated: (name: string) => void;
}) {
  const put = usePutLlmProvider();
  const providers = useLlmProviders();
  const ids = useId();
  const back = useRef<HTMLButtonElement>(null);
  const [name, setName] = useState("");
  const [protocol, setProtocol] = useState<LlmProtocol>("openai");
  const [baseUrl, setBaseUrl] = useState("");
  const [credential, setCredential] = useState<string | null>(null);
  const [concurrency, setConcurrency] = useState("2");
  const [timeout, setTimeoutValue] = useState("120");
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
          protocol,
          base_url: baseUrl.trim(),
          credential,
          concurrency: Number(concurrency),
          timeout_seconds: Number(timeout),
          models: [],
        },
      });
      onCreated(created.name);
    } catch (e) {
      const path = errorPath(e);
      if (path && path in t.providers.fields) {
        setErrors({
          [path]: t.providers.invalid(t.providers.fields[path as keyof typeof t.providers.fields]),
        });
      } else {
        setError(errorText(e));
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <SettingsHeader
        titleId={titleId}
        title={t.settings.sections.llm}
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
          <Field id={`${ids}-protocol`} label={t.providers.fields.protocol}>
            <select
              id={`${ids}-protocol`}
              className={cx(u.select, p.fill)}
              value={protocol}
              onChange={(e) => setProtocol(e.target.value as LlmProtocol)}
            >
              {PROTOCOLS.map((x) => (
                <option key={x} value={x}>
                  {t.providers.protocol[x]}
                </option>
              ))}
            </select>
          </Field>
          <Field
            id={`${ids}-base_url`}
            label={t.providers.fields.base_url}
            error={errors.base_url}
            className={p.wide}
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
          <Field
            id={`${ids}-concurrency`}
            label={t.providers.fields.concurrency}
            error={errors.concurrency}
          >
            <input
              id={`${ids}-concurrency`}
              className={cx(u.input, p.fill)}
              type="number"
              min={1}
              max={32}
              value={concurrency}
              aria-invalid={!!errors.concurrency || undefined}
              onChange={(e) => setConcurrency(e.target.value)}
            />
          </Field>
          <Field
            id={`${ids}-timeout_seconds`}
            label={t.providers.fields.timeout_seconds}
            error={errors.timeout_seconds}
          >
            <span className={cx(p.inputWrap, p.withSuffix)}>
              <input
                id={`${ids}-timeout_seconds`}
                className={cx(u.input, p.fill)}
                type="number"
                min={10}
                max={600}
                value={timeout}
                aria-invalid={!!errors.timeout_seconds || undefined}
                onChange={(e) => setTimeoutValue(e.target.value)}
              />
              <span className={p.suffix} aria-hidden="true">
                {t.providers.seconds}
              </span>
            </span>
          </Field>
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
