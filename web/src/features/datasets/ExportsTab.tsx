// 导出（plan §4.3）：选择构建与目标（已完成的运行）→ 导出器与参数（预填目标的默认值）→
// 「导出到服务器目录」（导出根目录 + 相对路径；桌面形态为任意路径）或「下载 zip」（<a href download>，会话 cookie 鉴权）。
// 下面是导出记录（状态、路径、数量、任务）。
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Link } from "react-router";
import { ApiRequestError } from "../../api/client";
import {
  exportZipUrl,
  useBuilds,
  useCreateExport,
  useExportRoots,
  useExports,
} from "../../api/datasets";
import { errorText } from "../../api/errorText";
import { useMeta } from "../../api/hooks";
import { usePaging } from "../../api/paging";
import type { Dataset, ExportRecord, ExportSpec } from "../../api/types";
import p from "../../components/page.module.css";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { formatDateTime } from "../../lib/format";
import s from "./datasets.module.css";
import { defaultExportSpec, ExportSpecFields, exportSpecSummary } from "./ExportSpecFields";

const ROW = 52;

/** 导出根目录 + 相对路径 → 服务器上的绝对路径（分隔符随根目录） */
export function joinExportPath(root: string, rel: string): string {
  const sep = root.includes("\\") && !root.includes("/") ? "\\" : "/";
  const clean = rel
    .trim()
    .replace(/^[\\/]+/, "")
    .split(/[\\/]+/)
    .filter(Boolean)
    .join(sep);
  if (!clean) return root;
  return root.endsWith(sep) ? `${root}${clean}` : `${root}${sep}${clean}`;
}

function exportStatusClass(status: ExportRecord["status"]): string | undefined {
  if (status === "done") return s.badgeGood;
  if (status === "failed") return s.badgeBad;
  if (status === "queued" || status === "running") return s.badgeWarn;
  return s.badgeMuted;
}

export function ExportsTab({ ds }: { ds: Dataset }) {
  const id = useId();
  const meta = useMeta();
  const desktop = meta.data?.mode === "desktop";
  const builds = useBuilds(ds.dataset_id);
  const buildList = useMemo(
    () => builds.data?.pages.flatMap((pg) => pg.items) ?? [],
    [builds.data],
  );
  // 默认值只取一次（评审 #2）：第一次拿到构建列表时选最新的构建，第一次有已完成的运行时选第一个；
  // 之后只随用户的选择改变，别的运行完成或新的构建出现时不跟着变
  const [buildId, setBuildId] = useState<string | null>(null);
  const [runId, setRunId] = useState<string | null>(null);
  const firstBuild = buildList[0]?.build_id ?? null;
  const buildKnown = buildId !== null && buildList.some((b) => b.build_id === buildId);
  useEffect(() => {
    // 第一次，或选中的构建已被删除
    if ((buildId === null || (!buildKnown && builds.isSuccess)) && firstBuild)
      setBuildId(firstBuild);
  }, [buildId, buildKnown, builds.isSuccess, firstBuild]);
  // 第一次渲染时（默认值还没存进状态）用同一个默认值，避免表单闪一下
  const build = buildList.find((b) => b.build_id === (buildId ?? firstBuild));
  const doneRuns = (build?.runs ?? []).filter((r) => r.status === "done");
  const firstDone = doneRuns[0]?.run_id ?? null;
  // 选中的运行不在当前构建已完成的运行中（构建被删除后换了构建、目标被删除）：重新取默认值（评审 N3）
  const runKnown = runId !== null && doneRuns.some((r) => r.run_id === runId);
  useEffect(() => {
    if (runId !== null && !runKnown && build) setRunId(null);
    else if (runId === null && firstDone) setRunId(firstDone);
  }, [runId, runKnown, build, firstDone]);
  const run = doneRuns.find((r) => r.run_id === (runKnown ? runId : firstDone));
  const target = ds.targets.find((tg) => tg.target_id === run?.target_id);
  const [spec, setSpec] = useState<ExportSpec>(defaultExportSpec());
  // 换运行时预填目标上的导出器与参数；数据集重新拉取（目标对象变化）时不覆盖用户改过的参数
  const prefilledFor = useRef<string | null>(null);
  useEffect(() => {
    if (!run || !target || prefilledFor.current === run.run_id) return;
    prefilledFor.current = run.run_id;
    setSpec(target.export);
  }, [run, target]);
  const roots = useExportRoots();
  const [rootPath, setRootPath] = useState("");
  const root = (roots.data ?? []).find((r) => r.path === rootPath) ?? roots.data?.[0];
  const [rel, setRel] = useState("");
  const [absolute, setAbsolute] = useState("");
  // 相对路径可以为空：导出到根目录本身（必须为空目录，契约 ExportCreate.path）
  const path = desktop ? absolute.trim() : root ? joinExportPath(root.path, rel) : "";
  const create = useCreateExport();
  const records = useExports(ds.dataset_id);
  const recordItems = useMemo(
    () => records.data?.pages.flatMap((pg) => pg.items) ?? [],
    [records.data],
  );
  const paging = usePaging(records);
  // 与进行中的导出路径冲突（409 details.export_id）：标在路径输入框上，直到路径改变
  const [busy, setBusy] = useState<{ path: string; message: string } | null>(null);
  const pathError = busy && busy.path === path ? busy.message : null;
  const errorId = `${id}-path-error`;

  const submit = () => {
    if (!run || !path) return;
    create.mutate(
      { runId: run.run_id, datasetId: ds.dataset_id, body: { path, export: spec } },
      {
        onSuccess: (rec) => {
          setBusy(null);
          showToast({ kind: "success", title: t.datasets.exports.started(rec.path) });
        },
        onError: (e) => {
          const other =
            e instanceof ApiRequestError && e.code === "conflict"
              ? e.details?.export_id
              : undefined;
          if (typeof other === "string") {
            const rec = recordItems.find((r) => r.export_id === other);
            setBusy({ path, message: t.datasets.exports.pathBusy(rec?.path ?? null) });
            return;
          }
          showToast({ kind: "error", title: errorText(e) });
        },
      },
    );
  };
  const pathProps = {
    "aria-invalid": pathError ? true : undefined,
    "aria-describedby": pathError ? errorId : undefined,
  } as const;
  const pathErrorText = pathError ? (
    <div className={s.row}>
      <span className={s.label} />
      <span id={errorId} className={s.fieldError} data-path-error="">
        {pathError}
      </span>
    </div>
  ) : null;

  return (
    <div className={p.main}>
      <section className={cx(p.section)} aria-label={t.datasets.detailTabs.exports}>
        <div className={s.form} style={{ maxWidth: 720 }}>
          <div className={s.row}>
            <label className={s.label} htmlFor={`${id}-build`}>
              {t.datasets.exports.build}
            </label>
            <select
              id={`${id}-build`}
              className={cx(u.select, s.control)}
              value={build?.build_id ?? ""}
              onChange={(e) => {
                setBuildId(e.target.value);
                setRunId(null);
              }}
            >
              {buildList.map((b) => (
                <option key={b.build_id} value={b.build_id}>
                  {t.datasets.builds.title(b.seq, b.label)} · {formatDateTime(b.created_at)}
                </option>
              ))}
            </select>
            {/* 构建历史超过一页时按需加载更早的构建 */}
            {builds.hasNextPage ? (
              <Button
                size="sm"
                variant="ghost"
                disabled={builds.isFetchingNextPage}
                onClick={() => void builds.fetchNextPage()}
              >
                {t.common.loadMore}
              </Button>
            ) : null}
          </div>
          <div className={s.row}>
            <label className={s.label} htmlFor={`${id}-run`}>
              {t.datasets.exports.target}
            </label>
            {doneRuns.length > 0 ? (
              <select
                id={`${id}-run`}
                className={cx(u.select, s.control)}
                value={run?.run_id ?? ""}
                onChange={(e) => setRunId(e.target.value)}
              >
                {doneRuns.map((r) => (
                  <option key={r.run_id} value={r.run_id}>
                    {r.target_name}
                  </option>
                ))}
              </select>
            ) : (
              <span className={p.muted}>{t.datasets.exports.noRuns}</span>
            )}
          </div>
          {run ? (
            <>
              <ExportSpecFields spec={spec} onChange={setSpec} idPrefix={id} />
              {desktop ? (
                <>
                  <label className={s.row}>
                    <span className={s.label}>{t.datasets.exports.absolutePath}</span>
                    <input
                      className={cx(u.input, s.control, s.mono, pathError && s.invalid)}
                      value={absolute}
                      maxLength={4096}
                      onChange={(e) => setAbsolute(e.target.value)}
                      {...pathProps}
                    />
                  </label>
                  {pathErrorText}
                </>
              ) : (
                <>
                  <div className={s.row}>
                    <label className={s.label} htmlFor={`${id}-root`}>
                      {t.datasets.exports.root}
                    </label>
                    <select
                      id={`${id}-root`}
                      className={cx(u.select, s.control, s.mono)}
                      value={root?.path ?? ""}
                      onChange={(e) => setRootPath(e.target.value)}
                    >
                      {(roots.data ?? []).map((r) => (
                        <option key={r.path} value={r.path}>
                          {r.label} · {r.path}
                        </option>
                      ))}
                    </select>
                  </div>
                  <label className={s.row}>
                    <span className={s.label}>{t.datasets.exports.path}</span>
                    <input
                      className={cx(u.input, s.control, s.mono, pathError && s.invalid)}
                      value={rel}
                      maxLength={1024}
                      onChange={(e) => setRel(e.target.value)}
                      {...pathProps}
                    />
                  </label>
                  {pathErrorText}
                </>
              )}
              <div className={s.row}>
                <span className={s.label} />
                <span className={s.actions}>
                  {path ? <span className={cx(s.mono, p.muted)}>{path}</span> : null}
                  <Button
                    variant="primary"
                    size="sm"
                    disabled={!path || create.isPending}
                    onClick={submit}
                  >
                    {t.datasets.exports.toServer}
                  </Button>
                  <a
                    className={cx(u.button, s.linkButton)}
                    href={exportZipUrl(run.run_id, spec)}
                    download
                    data-zip=""
                  >
                    {t.datasets.exports.download}
                  </a>
                </span>
              </div>
            </>
          ) : null}
        </div>
      </section>
      <div className={p.toolbar}>
        <span className={s.cardTitle}>{t.datasets.exports.records}</span>
      </div>
      {records.isSuccess && recordItems.length === 0 ? (
        <div className={p.empty}>{t.datasets.exports.empty}</div>
      ) : null}
      <VirtualList
        items={recordItems}
        rowHeight={ROW}
        getKey={(r) => r.export_id}
        label={t.datasets.exports.records}
        paging={paging}
        renderRow={(r) => (
          <>
            <span style={{ width: 200 }} className={p.cell}>
              {t.datasets.builds.title(r.build.seq, r.build.label)} · {r.target.name}
            </span>
            <span className={cx(p.grow, p.mono)} title={exportSpecSummary(r.export)}>
              {r.path}
            </span>
            <span style={{ width: 80 }}>
              <span className={cx(s.badge, exportStatusClass(r.status))}>
                {t.datasets.exports.status[r.status]}
              </span>
            </span>
            <span className={p.mono} style={{ width: 120 }}>
              {t.datasets.exports.counts(r.exported, r.skipped)}
            </span>
            <span className={p.mono} style={{ width: 132 }}>
              {formatDateTime(r.created_at)}
            </span>
            {r.job_id ? (
              <Link className={s.link} to={`/jobs?job=${r.job_id}`}>
                {t.datasets.exports.job}
              </Link>
            ) : (
              <span style={{ width: 28 }} />
            )}
          </>
        )}
      />
    </div>
  );
}
