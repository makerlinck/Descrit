// 构建详情（plan §4.3）：各目标运行的进度（任务）与统计、取消与重试；后加的目标「编译此目标」；
// 产物表按目标切换（虚拟列表、游标分页），按状态筛选（全部 / 正常 / 跳过 / 已修补 / 修补过期），
// 列为缩略图、标题、状态或跳过原因、产物文本；产物详情在右侧（diff、指纹、修补编辑器）；「与上一次对比」。
// 地址栏：?target=<target_id>&filter=<…>&asset=<asset_id>&view=compare&change=<…>&against=<build_id>
import { ArrowLeft } from "lucide-react";
import { useMemo, useState } from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router";
import { thumbUrl } from "../../api/client";
import {
  OUTPUT_FILTERS,
  type OutputFilter,
  useBuild,
  useBuilds,
  useCreateRun,
  useDataset,
  useDeleteBuild,
  useOutputs,
  usePatchBuild,
} from "../../api/datasets";
import { errorText } from "../../api/errorText";
import { useJob, useJobAction } from "../../api/hooks";
import { usePaging } from "../../api/paging";
import type { Build, CompileRun, Dataset } from "../../api/types";
import { ConfirmDialog, Dialog } from "../../components/Dialog";
import p from "../../components/page.module.css";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { formatCount, formatDateTime } from "../../lib/format";
import { CompareView, compareSelectionParam, parseCompareSelection } from "./CompareView";
import s from "./datasets.module.css";
import { OutputPanel, OutputStatusBadge } from "./OutputPanel";
import { RunLine, skippedTotal } from "./RunLine";

const ROW = 48;

function filterCount(run: CompileRun, f: OutputFilter): number {
  const st = run.stats;
  switch (f) {
    case "all":
      // 有产物的资源：processed 还含失败的项（没有产物，不在产物表中）
      return st.ok + st.patched + skippedTotal(run);
    case "ok":
      return st.ok;
    case "skipped":
      return skippedTotal(run);
    case "patched":
      return st.patched;
    case "stale":
      return st.patch_stale;
  }
}

function RunCard({ run }: { run: CompileRun }) {
  const job = useJob(run.job_id);
  const cancel = useJobAction("cancel");
  const retry = useJobAction("retry");
  const onError = (e: unknown) => showToast({ kind: "error", title: errorText(e) });
  const active = run.status === "queued" || run.status === "running";
  return (
    <div className={s.cardHead} data-run-card={run.run_id}>
      <RunLine run={run} />
      <span className={p.spacer} />
      {run.job_id && active ? (
        <Button
          size="sm"
          variant="ghost"
          disabled={cancel.isPending}
          onClick={() => cancel.mutate(run.job_id ?? "", { onError })}
        >
          {t.datasets.run.cancel}
        </Button>
      ) : null}
      {run.job_id && job.data?.retryable && !active ? (
        <Button
          size="sm"
          variant="ghost"
          disabled={retry.isPending}
          onClick={() => retry.mutate(run.job_id ?? "", { onError })}
        >
          {t.datasets.run.retry}
        </Button>
      ) : null}
    </div>
  );
}

function EditBuildDialog({ build, onClose }: { build: Build; onClose: () => void }) {
  const patch = usePatchBuild();
  const [label, setLabel] = useState(build.label ?? "");
  const [note, setNote] = useState(build.note ?? "");
  const save = () =>
    patch.mutate(
      {
        id: build.build_id,
        patch: {
          label: label.trim() ? label.trim() : null,
          note: note.trim() ? note.trim() : null,
        },
      },
      { onSuccess: onClose, onError: (e) => showToast({ kind: "error", title: errorText(e) }) },
    );
  return (
    <Dialog
      open
      title={t.datasets.builds.editTitle}
      onClose={onClose}
      style={{ width: 480 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" disabled={patch.isPending} onClick={save}>
            {t.datasets.save}
          </Button>
        </>
      }
    >
      <form
        className={s.form}
        onSubmit={(e) => {
          e.preventDefault();
          save();
        }}
      >
        <label className={s.row}>
          <span className={s.label}>{t.datasets.builds.label}</span>
          <input
            className={cx(u.input, s.control)}
            value={label}
            maxLength={120}
            onChange={(e) => setLabel(e.target.value)}
          />
        </label>
        <label className={s.row}>
          <span className={s.label}>{t.datasets.builds.note}</span>
          <input
            className={cx(u.input, s.control)}
            value={note}
            maxLength={2000}
            onChange={(e) => setNote(e.target.value)}
          />
        </label>
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}

function OutputTable({
  build,
  run,
  filter,
  selected,
  onFilter,
  onSelect,
}: {
  build: Build;
  run: CompileRun;
  filter: OutputFilter;
  selected: string | null;
  onFilter: (f: OutputFilter) => void;
  onSelect: (assetId: string) => void;
}) {
  const outputs = useOutputs(build.build_id, run.run_id, filter);
  const items = useMemo(
    () => (outputs.isPlaceholderData ? [] : (outputs.data?.pages.flatMap((pg) => pg.items) ?? [])),
    [outputs.data, outputs.isPlaceholderData],
  );
  const paging = usePaging(outputs);
  return (
    <div className={p.main}>
      <div className={p.toolbar}>
        <div className={p.tabs} role="tablist" aria-label={t.datasets.outputs.listLabel}>
          {OUTPUT_FILTERS.map((f) => (
            <button
              key={f}
              type="button"
              role="tab"
              aria-selected={f === filter}
              className={cx(p.tab, f === filter && p.tabActive)}
              onClick={() => onFilter(f)}
            >
              {t.datasets.outputs.filter[f]}
              <span className={p.count}>{formatCount(filterCount(run, f))}</span>
            </button>
          ))}
        </div>
        <span className={p.spacer} />
        {/* 换筛选、新结果还没到时不显示上一个筛选的总数 */}
        <span className={p.muted}>
          {outputs.isPlaceholderData || !outputs.data
            ? ""
            : t.datasets.outputs.total(outputs.total)}
        </span>
      </div>
      {outputs.isError && !outputs.isFetchNextPageError ? (
        <div className={p.empty}>{errorText(outputs.error)}</div>
      ) : null}
      <VirtualList
        items={items}
        rowHeight={ROW}
        getKey={(o) => o.asset_id}
        label={t.datasets.outputs.listLabel}
        paging={paging}
        rowClassName={(o) => o.asset_id === selected && p.rowSelected}
        renderRow={(o) => (
          <button type="button" className={s.outputRow} onClick={() => onSelect(o.asset_id)}>
            {o.purged ? (
              <span className={p.thumb} style={{ width: 36, height: 36 }} />
            ) : (
              <img
                className={p.thumb}
                style={{ width: 36, height: 36 }}
                src={thumbUrl(o.asset_id)}
                alt=""
                loading="lazy"
              />
            )}
            <span className={cx(s.title, o.purged && p.muted)}>
              {o.purged ? t.datasets.outputs.purged : o.title}
            </span>
            <span className={s.statusCell}>
              <OutputStatusBadge status={o.status} patch={o.patch} skipReason={o.skip_reason} />
            </span>
            <span className={s.outputText1}>{o.text ?? ""}</span>
          </button>
        )}
      />
    </div>
  );
}

function MissingRuns({ ds, build }: { ds: Dataset; build: Build }) {
  const create = useCreateRun();
  const missing = ds.targets.filter((tg) => !build.runs.some((r) => r.target_id === tg.target_id));
  if (missing.length === 0) return null;
  return (
    <>
      {missing.map((tg) => (
        <div key={tg.target_id} className={s.cardHead} data-missing-run={tg.target_id}>
          <span className={s.meta}>
            <span className={s.metaItem} style={{ fontWeight: 600 }}>
              {tg.name}
            </span>
            <span className={cx(s.badge, s.badgeMuted)}>{t.datasets.run.notCompiled}</span>
          </span>
          <span className={p.spacer} />
          <Button
            size="sm"
            disabled={create.isPending || tg.problems.length > 0 || ds.status !== "active"}
            onClick={() =>
              create.mutate(
                { buildId: build.build_id, targetId: tg.target_id },
                { onError: (e) => showToast({ kind: "error", title: errorText(e) }) },
              )
            }
          >
            {t.datasets.run.compileTarget}
          </Button>
        </div>
      ))}
    </>
  );
}

export function BuildPage() {
  const { datasetId = "", buildId = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const build = useBuild(buildId);
  const ds = useDataset(datasetId);
  // 有没有更早的构建（「与上一次对比」）：按构建历史判断，不按 seq（更早的构建可能已被删除）；
  // 历史还有下一页时视为有
  const history = useBuilds(datasetId);
  const hasEarlier =
    build.data !== undefined &&
    ((history.data?.pages ?? []).some((pg) =>
      pg.items.some((x) => build.data !== undefined && x.seq < build.data.seq),
    ) ||
      !!history.hasNextPage);
  const b = build.data;
  const navigate = useNavigate();
  const remove = useDeleteBuild();
  const [editing, setEditing] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const targetParam = params.get("target");
  const run = b ? (b.runs.find((r) => r.target_id === targetParam) ?? b.runs[0] ?? null) : null;
  const filterRaw = params.get("filter");
  const filter: OutputFilter = (OUTPUT_FILTERS as readonly string[]).includes(filterRaw ?? "")
    ? (filterRaw as OutputFilter)
    : "all";
  const assetId = params.get("asset");
  const compare = params.get("view") === "compare";
  const against = params.get("against");
  const selection = parseCompareSelection(params.get("change"));

  const update = (patch: Record<string, string | null>) => {
    const next = new URLSearchParams(params);
    for (const [k, v] of Object.entries(patch)) {
      if (v === null) next.delete(k);
      else next.set(k, v);
    }
    setParams(next, { replace: true });
  };

  return (
    <div className={p.page}>
      <header className={p.header}>
        <Link to={`/datasets/${datasetId}?tab=builds`} aria-label={t.datasets.detailTabs.builds}>
          <ArrowLeft aria-hidden="true" width={16} height={16} />
        </Link>
        <h1 className={p.title}>{b ? t.datasets.builds.title(b.seq, b.label) : ""}</h1>
        {b ? (
          <>
            <span className={p.muted}>{formatDateTime(b.created_at)}</span>
            <span className={p.muted}>{t.datasets.builds.members(b.member_count)}</span>
            {b.purged_count > 0 ? (
              <span className={p.muted}>{t.datasets.builds.purged(b.purged_count)}</span>
            ) : null}
            {b.note ? <span className={s.headerSub}>{b.note}</span> : null}
          </>
        ) : null}
        <span className={p.spacer} />
        {b ? (
          <>
            <Button
              size="sm"
              variant={compare ? "primary" : "default"}
              disabled={!hasEarlier && !against}
              aria-pressed={compare}
              onClick={() =>
                update(compare ? { view: null, change: null } : { view: "compare", asset: null })
              }
            >
              {compare ? t.datasets.compare.back : t.datasets.builds.compare}
            </Button>
            <Button size="sm" variant="ghost" onClick={() => setEditing(true)}>
              {t.datasets.builds.edit}
            </Button>
            <Button size="sm" variant="ghost" danger onClick={() => setConfirmDelete(true)}>
              {t.datasets.builds.delete}
            </Button>
          </>
        ) : null}
      </header>
      {build.isError ? <div className={p.empty}>{errorText(build.error)}</div> : null}
      {b ? (
        <section className={p.section} aria-label={t.datasets.builds.columns.runs}>
          {b.runs.map((r) => (
            <RunCard key={r.run_id} run={r} />
          ))}
          {ds.data ? <MissingRuns ds={ds.data} build={b} /> : null}
        </section>
      ) : null}
      {b && compare ? (
        <CompareView
          buildId={b.build_id}
          against={against}
          selection={selection}
          onSelect={(sel) => update({ change: compareSelectionParam(sel) })}
          onStale={(runId) => {
            const r = b.runs.find((x) => x.run_id === runId);
            update({ view: null, change: null, filter: "stale", target: r?.target_id ?? null });
          }}
        />
      ) : b && run ? (
        <>
          {b.runs.length > 1 ? (
            <div className={p.toolbar}>
              <div className={p.tabs} role="tablist" aria-label={t.datasets.builds.outputs}>
                {b.runs.map((r) => (
                  <button
                    key={r.run_id}
                    type="button"
                    role="tab"
                    aria-selected={r.run_id === run.run_id}
                    className={cx(p.tab, r.run_id === run.run_id && p.tabActive)}
                    onClick={() => update({ target: r.target_id, asset: null })}
                  >
                    {r.target_name}
                  </button>
                ))}
              </div>
            </div>
          ) : null}
          <div className={s.split}>
            <OutputTable
              build={b}
              run={run}
              filter={filter}
              selected={assetId}
              onFilter={(f) => update({ filter: f === "all" ? null : f })}
              onSelect={(id) => update({ asset: id })}
            />
            {assetId ? (
              <OutputPanel
                buildId={b.build_id}
                datasetId={datasetId}
                run={run}
                assetId={assetId}
                onClose={() => update({ asset: null })}
              />
            ) : null}
          </div>
        </>
      ) : null}
      {editing && b ? <EditBuildDialog build={b} onClose={() => setEditing(false)} /> : null}
      <ConfirmDialog
        open={confirmDelete}
        title={t.datasets.builds.delete}
        message={b ? t.datasets.builds.deleteConfirm(b.seq) : null}
        confirmLabel={t.datasets.builds.delete}
        danger
        busy={remove.isPending}
        onClose={() => {
          if (!remove.isPending) setConfirmDelete(false);
        }}
        onConfirm={() => {
          // 对话框保留到请求结束（不能重复删除）；成功后先离开
          if (remove.isPending) return;
          remove.mutate(
            { id: buildId, datasetId },
            {
              onSuccess: () => navigate(`/datasets/${datasetId}?tab=builds`),
              onSettled: () => setConfirmDelete(false),
              onError: (e) => showToast({ kind: "error", title: errorText(e) }),
            },
          );
        }}
      />
    </div>
  );
}
