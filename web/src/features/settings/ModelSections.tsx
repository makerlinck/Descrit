// 设置弹窗的 M2a 分区：
// - 审核：「确认后跳到下一张」开关（advance_after_confirm，只保存在浏览器本地）；
// - 模型：推理运行库（来源与是否已校验）、模型表格（状态、sha256、输入尺寸、标签数、默认阈值、词表、是否已加载）、
//   每行「测试」、重新扫描与模型目录（带复制）；状态用中性 ✓ / 红色 ✕，成功不用绿色（design/ui-v1）；
//   自动获取：运行库的清单项、可获取的模型与确认对话框（Catalog.tsx）；
// - 自动填充来源：tags、rating 两行，选项为 /api/annotators 中支持该类型的提供方加「无」。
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
import type { Model, ModelTestResult } from "../../api/types";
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

export function AutofillSection() {
  const settings = useSettings();
  const annotators = useAnnotators();
  const patch = usePatchSettings();
  const autofill = settings.data?.autofill;
  return (
    <div className={s.rows}>
      {(["tags", "rating"] as const).map((kind) => {
        const options = (annotators.data ?? []).filter((a) => a.kinds.includes(kind));
        const value = autofill?.[kind] ?? null;
        return (
          <div key={kind} className={s.row}>
            <label className={s.label} htmlFor={`settings-autofill-${kind}`}>
              {t.settings.autofillKind[kind]}
            </label>
            <select
              id={`settings-autofill-${kind}`}
              className={cx(u.select, s.selectWide)}
              value={value ?? ""}
              disabled={!autofill || patch.isPending}
              onChange={(e) =>
                patch.mutate(
                  { autofill: { [kind]: e.target.value === "" ? null : e.target.value } },
                  { onError: (err) => showToast({ kind: "error", title: errorText(err) }) },
                )
              }
            >
              {options.map((a) => (
                <option key={a.provider} value={a.provider}>
                  {a.provider}
                </option>
              ))}
              {value !== null && !options.some((a) => a.provider === value) ? (
                <option value={value}>{value}</option>
              ) : null}
              <option value="">{t.common.noneOption}</option>
            </select>
          </div>
        );
      })}
    </div>
  );
}
