// 设置弹窗的 M2a 分区：
// - 审核：「确认后跳到下一张」开关（advance_after_confirm，只保存在浏览器本地）；
// - 模型：推理运行库（来源与是否已校验）、模型表格（状态、sha256、输入尺寸、标签数、默认阈值、词表、是否已加载）、
//   每行「测试」、重新扫描与模型目录（带复制）；状态用中性 ✓ / 红色 ✕，成功不用绿色（design/ui-v1）；
//   自动获取：运行库的清单项、可获取的模型与确认对话框（Catalog.tsx）；
// - 自动填充来源：tags、rating、nl、items 四行，选项为 /api/annotators 中支持该类型的提供方加「无」；
//   nl 与 items 没有候选时不显示该行。nl 选定后显示状态行与门槛的四个数值，items 选定后显示整体替换的说明。
import { Check, RefreshCw, X } from "lucide-react";
import { Fragment, useMemo, useState } from "react";
import {
  useAnnotators,
  useModels,
  usePatchSettings,
  useRescanModels,
  useSettings,
  useTestModel,
} from "../../api/annotation";
import { errorText } from "../../api/errorText";
import { useQueueJobs } from "../../api/hooks";
import type { Annotator, Model, ModelTestResult, NlGateSettings } from "../../api/types";
import { TermChip } from "../../components/TermChip";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatCount } from "../../lib/format";
import {
  type CompletionScope,
  setAdvanceAfterConfirm,
  setCompletionScope,
  setUnderscoreAsSpace,
  useAdvanceAfterConfirm,
  useCompletionScope,
  useUnderscoreAsSpace,
} from "../../lib/reviewPrefs";
import { annotateErrorText } from "../library/AnnotateDialog";
import {
  CatalogTable,
  catalogView,
  FetchConfirmDialog,
  RuntimeCatalogItem,
  RuntimeOrigin,
  runtimeItemVisible,
} from "./Catalog";
import { CopyButton } from "./CopyButton";
import { CommitInput } from "./ProviderParts";
import s from "./SettingsDialog.module.css";

export function ReviewSection() {
  const advance = useAdvanceAfterConfirm();
  const scope = useCompletionScope();
  const underscore = useUnderscoreAsSpace();
  return (
    <div className={s.rows}>
      <div className={s.row}>
        <label className={s.label} htmlFor="settings-advance">
          {t.settings.advanceAfterConfirm}
        </label>
        <input
          id="settings-advance"
          type="checkbox"
          role="switch"
          aria-checked={advance}
          className={s.switch}
          checked={advance}
          onChange={(e) => setAdvanceAfterConfirm(e.target.checked)}
        />
      </div>
      <div className={s.row}>
        <label className={s.label} htmlFor="settings-completion">
          {t.settings.completionScope}
        </label>
        <select
          id="settings-completion"
          className={u.select}
          value={scope}
          onChange={(e) => setCompletionScope(e.target.value as CompletionScope)}
        >
          {(["library", "references"] as const).map((v) => (
            <option key={v} value={v}>
              {t.settings.completionScopes[v]}
            </option>
          ))}
        </select>
      </div>
      <div className={s.row}>
        <label className={s.label} htmlFor="settings-underscore">
          {t.settings.underscoreAsSpace}
        </label>
        <input
          id="settings-underscore"
          type="checkbox"
          role="switch"
          aria-checked={underscore}
          className={s.switch}
          checked={underscore}
          onChange={(e) => setUnderscoreAsSpace(e.target.checked)}
        />
      </div>
    </div>
  );
}

function Status({ ok, problem }: { ok: boolean; problem: string | null }) {
  return ok ? (
    <span className={s.statusOk}>
      <Check aria-hidden="true" />
      {t.settings.available}
    </span>
  ) : (
    <span className={s.statusBad}>
      <X aria-hidden="true" />
      {problem}
    </span>
  );
}

function TestResult({ result }: { result: ModelTestResult }) {
  return (
    <div className={s.testResult}>
      <div className={s.testMeta}>
        {t.settings.testResult(
          t.executionProvider[result.execution_provider],
          result.load_ms,
          result.run_ms,
        )}
        <span className={s.testRating}>{t.rating[result.rating.value]}</span>
      </div>
      <div className={s.testTags}>
        {result.tags.slice(0, 16).map((tag) => (
          <TermChip
            key={tag.name}
            name={tag.name}
            category={tag.category}
            confidence={tag.confidence}
            small
          />
        ))}
      </div>
    </div>
  );
}

export function ModelsSection() {
  const models = useModels();
  const rescan = useRescanModels();
  const test = useTestModel();
  const [results, setResults] = useState<Record<string, ModelTestResult>>({});
  const [testing, setTesting] = useState<string | null>(null);
  // 确认对话框中的清单项（只能从已加载的清单项打开）
  const [confirmId, setConfirmId] = useState<string | null>(null);
  const jobs = useQueueJobs();
  const data = models.data;
  const rt = data?.runtime;
  const views = useMemo(
    () => (data?.catalog ?? []).map((item) => catalogView(item, jobs.items)),
    [data, jobs.items],
  );
  const runtimeView = views.find((v) => v.item.kind === "runtime") ?? null;
  const runtimeAvailable = rt?.status === "available";
  const modelViews = views.filter((v) => v.item.kind === "model");
  const confirmView = confirmId ? (views.find((v) => v.item.item_id === confirmId) ?? null) : null;

  const runTest = (m: Model) => {
    setTesting(m.model_id);
    test.mutate(
      { modelId: m.model_id },
      {
        onSuccess: (r) => setResults((cur) => ({ ...cur, [m.model_id]: r })),
        onError: (e) => showToast({ kind: "error", title: annotateErrorText(e) }),
        onSettled: () => setTesting(null),
      },
    );
  };

  return (
    <div className={s.section}>
      <dl className={s.rows}>
        <div className={cx(s.row, s.rowAbout)}>
          <dt className={s.label}>{t.settings.runtime}</dt>
          <dd className={s.value}>
            {rt ? (
              <span className={s.runtime}>
                <Status
                  ok={rt.status === "available"}
                  problem={rt.problem ? t.modelProblem[rt.problem] : null}
                />
                {rt.version ? (
                  <span className={s.mono}>{t.settings.runtimeVersion(rt.version)}</span>
                ) : null}
                {rt.execution_providers.map((ep) => (
                  <span key={ep} className={cx(s.ep, ep === rt.active && s.epActive)}>
                    {t.executionProvider[ep]}
                  </span>
                ))}
                <RuntimeOrigin runtime={rt} />
              </span>
            ) : null}
          </dd>
        </div>
        {rt?.library_path ? (
          <div className={cx(s.row, s.rowAbout)}>
            <dt className={s.label} />
            <dd className={s.valueMono} title={rt.library_path}>
              {rt.library_path}
            </dd>
          </div>
        ) : null}
        {rt && runtimeView && runtimeItemVisible(runtimeView, runtimeAvailable) ? (
          <div className={cx(s.row, s.rowAbout)}>
            <dt className={s.label} />
            <dd className={s.value}>
              <RuntimeCatalogItem
                view={runtimeView}
                runtimeAvailable={runtimeAvailable}
                onFetch={() => setConfirmId(runtimeView.item.item_id)}
              />
            </dd>
          </div>
        ) : null}
      </dl>
      <div className={s.tableHead}>
        <span className={s.tableTitle}>
          {t.settings.modelsCount}{" "}
          <span className={s.count}>{data ? formatCount(data.items.length) : ""}</span>
        </span>
        <Button
          size="sm"
          icon={<RefreshCw className={rescan.isPending ? u.spin : undefined} />}
          disabled={rescan.isPending}
          onClick={() =>
            rescan.mutate(undefined, {
              onError: (e) => showToast({ kind: "error", title: errorText(e) }),
            })
          }
        >
          {t.settings.rescan}
        </Button>
      </div>
      <table className={s.table} aria-label={t.settings.modelsCount}>
        <thead>
          <tr>
            <th>{t.settings.modelColumns.name}</th>
            <th>{t.settings.modelColumns.status}</th>
            <th>{t.settings.modelColumns.sha}</th>
            <th>{t.settings.modelColumns.input}</th>
            <th>{t.settings.modelColumns.tags}</th>
            <th>{t.settings.modelColumns.thresholds}</th>
            <th>{t.settings.modelColumns.vocabulary}</th>
            <th>{t.settings.modelColumns.loaded}</th>
            <th />
          </tr>
        </thead>
        <tbody>
          {(data?.items ?? []).map((m) => (
            <Fragment key={m.model_id}>
              <tr>
                <td>
                  <span className={s.modelName}>{m.name}</span>
                  {m.name !== m.model_id ? <span className={s.modelId}>{m.model_id}</span> : null}
                </td>
                <td>
                  <Status
                    ok={m.status === "available"}
                    problem={m.problem ? t.modelProblem[m.problem] : null}
                  />
                </td>
                <td className={s.mono}>{m.sha256 ? m.sha256.slice(0, 12) : t.common.none}</td>
                <td className={s.mono}>{m.input_size ?? t.common.none}</td>
                <td className={s.mono}>
                  {m.tag_count === null ? t.common.none : formatCount(m.tag_count)}
                </td>
                <td className={s.mono}>
                  {t.settings.thresholds(m.thresholds.general, m.thresholds.character)}
                </td>
                <td>{m.reference_vocabulary_id ? t.settings.registered : t.common.none}</td>
                <td>
                  {m.loaded ? (
                    <Check className={s.iconCell} aria-label={t.settings.modelColumns.loaded} />
                  ) : (
                    t.common.none
                  )}
                </td>
                <td>
                  <Button
                    size="sm"
                    variant="ghost"
                    disabled={m.status !== "available" || testing !== null}
                    onClick={() => runTest(m)}
                  >
                    {testing === m.model_id ? <RefreshCw className={u.spin} /> : null}
                    {t.settings.test}
                  </Button>
                </td>
              </tr>
              {results[m.model_id] ? (
                <tr className={s.resultRow}>
                  <td colSpan={9}>
                    <TestResult result={results[m.model_id] as ModelTestResult} />
                  </td>
                </tr>
              ) : null}
            </Fragment>
          ))}
        </tbody>
      </table>
      {modelViews.length > 0 ? (
        <>
          <div className={s.tableHead}>
            <span className={s.tableTitle}>{t.catalog.title}</span>
          </div>
          <CatalogTable views={modelViews} onFetch={setConfirmId} />
        </>
      ) : null}
      {confirmId ? (
        <FetchConfirmDialog
          key={confirmId}
          view={confirmView}
          // 对话框打开期间运行库变为可用：不再获取运行库
          blocked={
            confirmView?.item.kind === "runtime" && runtimeAvailable
              ? t.catalog.runtimeAvailable
              : null
          }
          onClose={() => setConfirmId(null)}
        />
      ) : null}
      {data ? (
        <div className={cx(s.row, s.rowAbout)}>
          <span className={s.label}>{t.settings.modelsDir}</span>
          <span className={s.valueMono} title={data.models_dir}>
            {data.models_dir}
          </span>
          <CopyButton text={data.models_dir} />
        </div>
      ) : null}
    </div>
  );
}

/** 标注提供方的显示名：llm 为「<提供方> · <模型>」，region 为提供方名，其它为 id */
export function annotatorLabel(a: Annotator): string {
  const llm = /^llm:([^/]+)\//.exec(a.provider);
  if (llm) return `${llm[1]} · ${a.model ?? a.provider.slice(llm[0].length)}`;
  const region = /^region:(.+)$/.exec(a.provider);
  return region ? (region[1] ?? a.provider) : a.provider;
}

/** LLM 提供方名（llm:<提供方>/<key>） */
export function llmProviderName(provider: string): string | null {
  return /^llm:([^/]+)\//.exec(provider)?.[1] ?? null;
}

const GATE_FIELDS: readonly {
  key: keyof NlGateSettings;
  min: number;
  max: number;
  step: number;
}[] = [
  { key: "min_chars", min: 0, max: 10000, step: 1 },
  { key: "max_chars", min: 1, max: 10000, step: 1 },
  { key: "max_unaligned_ratio", min: 0, max: 1, step: 0.05 },
  { key: "min_reference_coverage", min: 0, max: 1, step: 0.05 },
];

function NlGateInputs({ gate }: { gate: NlGateSettings }) {
  const patch = usePatchSettings();
  const [errors, setErrors] = useState<Partial<Record<keyof NlGateSettings, string>>>({});
  return (
    <div className={s.gate}>
      {GATE_FIELDS.map(({ key, min, max, step }) => (
        <div key={key} className={s.gateField}>
          <label className={s.gateLabel} htmlFor={`settings-gate-${key}`}>
            {t.settings.nlGate[key]}
          </label>
          <CommitInput
            id={`settings-gate-${key}`}
            type="number"
            min={min}
            max={max}
            step={step}
            value={String(gate[key])}
            invalid={!!errors[key]}
            onCommit={(v) => {
              setErrors(({ [key]: _, ...rest }) => rest);
              const value = v.trim() === "" ? Number.NaN : Number(v);
              return patch.mutateAsync({ nl_gate: { [key]: value } }).catch((e) => {
                setErrors((cur) => ({ ...cur, [key]: errorText(e) }));
                throw e;
              });
            }}
          />
          {errors[key] ? (
            <span id={`settings-gate-${key}-error`} className={s.gateError} role="alert">
              {errors[key]}
            </span>
          ) : null}
        </div>
      ))}
    </div>
  );
}

export function AutofillSection() {
  const settings = useSettings();
  const annotators = useAnnotators();
  const patch = usePatchSettings();
  const autofill = settings.data?.autofill;
  return (
    <div className={s.rows}>
      {(["tags", "rating", "nl", "items"] as const).map((kind) => {
        const options = (annotators.data ?? []).filter((a) => a.kinds.includes(kind));
        const value = autofill?.[kind] ?? null;
        // 某类型还没有可选的提供方时不显示该行
        if ((kind === "nl" || kind === "items") && options.length === 0 && value === null) {
          return null;
        }
        // nl 的候选按 LLM 提供方分组
        const groups = new Map<string, Annotator[]>();
        for (const a of options) {
          const g = kind === "nl" ? (llmProviderName(a.provider) ?? "") : "";
          groups.set(g, [...(groups.get(g) ?? []), a]);
        }
        const option = (a: Annotator) => (
          <option key={a.provider} value={a.provider}>
            {kind === "nl" || kind === "items" ? annotatorLabel(a) : a.provider}
            {a.problem === "credential_missing" ? ` · ${t.providers.credentialMissing}` : ""}
          </option>
        );
        return (
          <div key={kind} className={s.autofillRow}>
            <div className={s.row}>
              <label className={s.label} htmlFor={`settings-autofill-${kind}`}>
                {t.settings.autofillKind[kind]}
              </label>
              <select
                id={`settings-autofill-${kind}`}
                className={cx(u.select, s.selectWide)}
                value={value ?? ""}
                disabled={!autofill || !annotators.data || patch.isPending}
                onChange={(e) =>
                  patch.mutate(
                    { autofill: { [kind]: e.target.value === "" ? null : e.target.value } },
                    { onError: (err) => showToast({ kind: "error", title: errorText(err) }) },
                  )
                }
              >
                {[...groups].map(([g, list]) =>
                  g === "" ? (
                    list.map(option)
                  ) : (
                    <optgroup key={g} label={g}>
                      {list.map(option)}
                    </optgroup>
                  ),
                )}
                {value !== null && !options.some((a) => a.provider === value) ? (
                  <option value={value}>{value}</option>
                ) : null}
                <option value="">{t.common.noneOption}</option>
              </select>
            </div>
            {kind === "nl" && value !== null && settings.data ? (
              <div className={s.autofillDetail}>
                <p className={s.autofillStatus}>{t.settings.nlGateStatus}</p>
                <NlGateInputs gate={settings.data.nl_gate} />
              </div>
            ) : null}
            {kind === "items" && value !== null ? (
              <div className={s.autofillDetail}>
                <p className={s.autofillStatus}>{t.settings.itemsReplaceNote}</p>
              </div>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}
