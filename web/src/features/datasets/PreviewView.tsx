// 预览（plan §4.3）：左边是样本列表（标出跳过与警告），右边逐张显示「基准 → 产物」的 diff；
// 顶部是样本中的跳过数与警告数、「换一组样本」（新种子）、样本数。
// 两种来源：目标（target_id），或 profile 编辑器中尚未保存的配置与绑定（profile，边改边看，请求去抖）。
import { useEffect, useMemo, useState } from "react";
import { ApiRequestError, thumbUrl } from "../../api/client";
import { errorPointer, usePreview, useProfileVersion } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import type {
  Bindings,
  DatasetPreviewRequest,
  ProfileConfig,
  SkipCounts,
  Target,
  TargetProblem,
  WarningCounts,
} from "../../api/types";
import p from "../../components/page.module.css";
import { cx, ProgressBar, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatCount } from "../../lib/format";
import s from "./datasets.module.css";
import { ProblemList } from "./TargetsTab";
import { TraceDiff, WarningBadges } from "./TraceDiff";

export const SAMPLE_SIZES = [20, 50, 100, 200] as const;
const DEBOUNCE_MS = 400;

function sum(c: SkipCounts | WarningCounts): number {
  return Object.values(c).reduce((n: number, v: number) => n + v, 0);
}

function breakdown<K extends string>(c: Record<K, number>, labels: Record<K, string>): string {
  return (Object.keys(c) as K[])
    .filter((k) => c[k] > 0)
    .map((k) => `${labels[k]} ${formatCount(c[k])}`)
    .join(" · ");
}

function newSeed(): string {
  return Math.random().toString(36).slice(2, 12);
}

export type PreviewSource =
  | { kind: "target"; target: Target }
  | { kind: "profile"; config: ProfileConfig; bindings: Bindings };

export function PreviewView({
  datasetId,
  source,
  compact,
}: {
  datasetId: string;
  source: PreviewSource;
  /** profile 编辑器的侧栏：样本列表在上、diff 在下 */
  compact?: boolean;
}) {
  const [size, setSize] = useState<number>(50);
  const [seed, setSeed] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const live: DatasetPreviewRequest = useMemo(() => {
    const base = { sample_size: size, ...(seed ? { seed } : {}) };
    return source.kind === "target"
      ? { ...base, target_id: source.target.target_id }
      : { ...base, profile: { config: source.config, bindings: source.bindings } };
  }, [source, size, seed]);
  // 编辑中的配置：停止修改 400 ms 之后再请求
  const [req, setReq] = useState<DatasetPreviewRequest>(live);
  const liveKey = JSON.stringify(live);
  // biome-ignore lint/correctness/useExhaustiveDependencies: 按请求内容去抖
  useEffect(() => {
    if (source.kind === "target") {
      setReq(live);
      return;
    }
    const h = setTimeout(() => setReq(live), DEBOUNCE_MS);
    return () => clearTimeout(h);
  }, [liveKey]);
  const preview = usePreview(datasetId, req);
  const data = preview.data;
  const pending = preview.isFetching || JSON.stringify(req) !== liveKey;
  // 规则名：目标形式取解析到的版本，profile 形式取编辑中的配置
  const version = useProfileVersion(
    source.kind === "target" ? source.target.profile.profile_id : null,
    source.kind === "target" ? (data?.profile_version ?? null) : null,
  );
  const config = source.kind === "profile" ? source.config : version.data?.config;
  const samples = data?.samples ?? [];
  const current = samples.find((x) => x.asset_id === selected) ?? samples[0];

  const err = preview.error;
  const problems =
    err instanceof ApiRequestError && Array.isArray(err.details?.problems)
      ? (err.details?.problems as TargetProblem[])
      : null;
  const pointer = errorPointer(err);

  return (
    <div className={p.main} data-preview="">
      <div className={p.toolbar}>
        {data ? (
          <>
            <span className={p.mono}>{t.datasetPreview.candidates(data.candidates)}</span>
            <span
              className={cx(p.mono, sum(data.skipped) > 0 && p.bad)}
              title={breakdown(data.skipped, t.compile.skipReason)}
              data-preview-skipped={sum(data.skipped)}
            >
              {t.datasetPreview.skipped(sum(data.skipped))}
            </span>
            <span
              className={p.mono}
              title={breakdown(data.warnings, t.compile.warning)}
              data-preview-warnings={sum(data.warnings)}
            >
              {t.datasetPreview.warnings(sum(data.warnings))}
            </span>
            {data.profile_version !== null ? (
              <span className={p.mono}>{t.datasetPreview.version(data.profile_version)}</span>
            ) : (
              <span className={p.muted}>{t.datasetPreview.unsaved}</span>
            )}
          </>
        ) : null}
        <span className={p.spacer} />
        {/* 请求进行中（含编辑中配置的去抖等待）：不确定进度条，结果出来之前仍显示上一次的样本 */}
        {pending ? (
          <span role="status" aria-label={t.datasetPreview.pending} data-preview-pending="">
            <ProgressBar value={null} width={64} label={t.datasetPreview.pending} />
          </span>
        ) : null}
        <label className={s.check}>
          <span className={p.muted}>{t.datasetPreview.sampleSize}</span>
          <select
            className={u.select}
            aria-label={t.datasetPreview.sampleSize}
            value={size}
            onChange={(e) => setSize(Number(e.target.value))}
          >
            {SAMPLE_SIZES.map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </select>
        </label>
        <button type="button" className={cx(u.button, u.sm)} onClick={() => setSeed(newSeed())}>
          {t.datasetPreview.reshuffle}
        </button>
      </div>
      {preview.isError ? (
        <div className={p.section}>
          {problems ? (
            <ProblemList problems={problems} />
          ) : (
            <span className={p.bad}>
              {errorText(err)}
              {pointer ? <span className={s.mono}> {pointer}</span> : null}
            </span>
          )}
        </div>
      ) : null}
      {data && samples.length === 0 ? (
        <div className={p.empty}>{t.datasetPreview.noSamples}</div>
      ) : null}
      {samples.length > 0 ? (
        <div className={s.split} style={compact ? { flexDirection: "column" } : undefined}>
          <ul
            className={s.splitList}
            aria-label={t.datasetPreview.samples}
            style={{
              margin: 0,
              padding: 0,
              listStyle: "none",
              overflow: "auto",
              ...(compact ? { width: "auto", maxHeight: 220, borderRight: "none" } : {}),
            }}
          >
            {samples.map((x) => (
              <li
                key={x.asset_id}
                className={cx(p.listRow, x.asset_id === current?.asset_id && p.rowSelected)}
                style={{ height: 44, padding: "0 12px" }}
              >
                <button
                  type="button"
                  className={s.sampleRow}
                  aria-current={x.asset_id === current?.asset_id ? "true" : undefined}
                  onClick={() => setSelected(x.asset_id)}
                >
                  <img
                    className={p.thumb}
                    style={{ width: 32, height: 32 }}
                    src={thumbUrl(x.asset_id)}
                    alt=""
                    loading="lazy"
                  />
                  <span className={p.grow}>{x.title}</span>
                  {x.trace.skip_reason ? (
                    <span className={cx(s.badge, s.badgeMuted)}>
                      {t.compile.skipReason[x.trace.skip_reason]}
                    </span>
                  ) : null}
                  <WarningBadges warnings={x.trace.warnings} />
                </button>
              </li>
            ))}
          </ul>
          {current ? (
            <section className={s.splitMain} aria-label={current.title}>
              <TraceDiff trace={current.trace} config={config} />
            </section>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
