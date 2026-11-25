// 导入面板（S6）：从 Logo 菜单打开，或把文件拖进窗口时打开。
// - 上传文件 / 文件夹：上传会话，按 Meta.limits.max_upload_batch_bytes 分批，显示上传进度；
//   单个文件超过上限时不上传，列为「未上传」；
// - 服务器目录：从导入根目录选择路径（桌面形态为任意本地路径）；
// - 可选目标手动集合；结果显示新增、重复、失败的数量与失败明细。
import { useQuery } from "@tanstack/react-query";
import { FileUp, FolderUp, X } from "lucide-react";
import { type ChangeEvent, useEffect, useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { errorText } from "../../api/errorText";
import {
  FALLBACK_LIMITS,
  fetchJob,
  queryKeys,
  useCollections,
  useImportPaths,
  useImportRoots,
  useJobItems,
  useMeta,
} from "../../api/hooks";
import type { Collection, Job } from "../../api/types";
import { isAbortError, runUpload } from "../../api/upload";
import { Dialog } from "../../components/Dialog";
import { Button, cx, IconButton, ProgressBar, Segmented, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatBytes, formatCount } from "../../lib/format";
import { isFinished, jobProgress } from "../../lib/jobGroups";
import {
  entriesFromFileList,
  mergeUploadEntries,
  planUploadBatches,
  type UploadEntry,
  uploadEntryKey,
} from "../../lib/uploadBatches";
import { ui, useUi } from "../../shell/uiStore";
import { errorLabel, jobResultText } from "../jobs/jobText";
import s from "./ImportPanel.module.css";

type Source = "upload" | "path";

interface UploadState {
  sentBytes: number;
  totalBytes: number;
  receivedFiles: number;
  totalFiles: number;
}

function collectionOptions(list: readonly Collection[]): { c: Collection; depth: number }[] {
  const manual = list.filter((c) => c.kind === "manual");
  const ids = new Set(manual.map((c) => c.collection_id));
  const out: { c: Collection; depth: number }[] = [];
  const walk = (parent: string | null, depth: number, seen: Set<string>) => {
    for (const c of manual
      .filter((x) => (x.parent_id && ids.has(x.parent_id) ? x.parent_id : null) === parent)
      .sort((a, b) => a.name.localeCompare(b.name, "zh-CN"))) {
      if (seen.has(c.collection_id)) continue;
      seen.add(c.collection_id);
      out.push({ c, depth });
      walk(c.collection_id, depth + 1, seen);
    }
  };
  walk(null, 0, new Set());
  return out;
}

function useLiveJob(jobId: string | null) {
  // 实时事件会更新这个缓存；没有事件连接时每 2 秒拉取一次
  return useQuery({
    queryKey: queryKeys.job(jobId ?? ""),
    queryFn: () => fetchJob(jobId ?? ""),
    enabled: jobId !== null,
    refetchInterval: (q) => {
      const job = q.state.data as Job | undefined;
      return job && isFinished(job) ? false : 2000;
    },
  });
}

function FailedItems({ jobId }: { jobId: string }) {
  const items = useJobItems(jobId, ["failed"]);
  if (items.items.length === 0) return null;
  return (
    <div className={s.failedList}>
      <span className={s.sectionLabel}>{t.import.failedItems}</span>
      <ul>
        {items.items.slice(0, 50).map((it) => (
          <li key={it.item_key} title={it.error?.message}>
            <span className={s.mono}>{it.label}</span>
            <span className={s.failedReason}>{it.error ? errorLabel(it.error) : ""}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

export function ImportPanel() {
  const open = useUi((st) => st.importOpen);
  const dropped = useUi((st) => st.droppedEntries);
  const meta = useMeta();
  const desktop = meta.data?.mode === "desktop";
  const roots = useImportRoots(open && !desktop);
  const collections = useCollections();
  const importPaths = useImportPaths();
  const navigate = useNavigate();

  const [source, setSource] = useState<Source>("upload");
  const [entries, setEntries] = useState<UploadEntry[]>([]);
  const [root, setRoot] = useState<string>("");
  const [subPath, setSubPath] = useState("");
  const [localPath, setLocalPath] = useState("");
  const [recursive, setRecursive] = useState(true);
  const [collectionId, setCollectionId] = useState<string>("");
  const [uploading, setUploading] = useState<UploadState | null>(null);
  const [unsent, setUnsent] = useState<UploadEntry[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [jobId, setJobId] = useState<string | null>(null);
  const abort = useRef<AbortController | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const folderInput = useRef<HTMLInputElement>(null);
  const job = useLiveJob(jobId);

  const maxBatch =
    meta.data?.limits.max_upload_batch_bytes ?? FALLBACK_LIMITS.max_upload_batch_bytes;
  const plan = useMemo(() => planUploadBatches(entries, maxBatch), [entries, maxBatch]);
  const options = useMemo(() => collectionOptions(collections.data ?? []), [collections.data]);
  const busy = uploading !== null || importPaths.isPending;
  const started = jobId !== null;

  // 拖入的文件
  useEffect(() => {
    if (dropped && dropped.length > 0 && !busy) {
      setSource("upload");
      setEntries(mergeUploadEntries([], dropped));
      setJobId(null);
      setUnsent([]);
      setError(null);
    }
  }, [dropped, busy]);

  useEffect(() => {
    const first = roots.data?.[0];
    if (!root && first) setRoot(first.path);
  }, [roots.data, root]);

  const reset = () => {
    setEntries([]);
    setJobId(null);
    setUnsent([]);
    setError(null);
    setUploading(null);
    setSubPath("");
  };

  // 先取出文件再清空 value（以便再次选择同一文件）：setEntries 的更新函数可能稍后才执行，
  // 那时 input.files 已随 value 清空
  const onPick = (e: ChangeEvent<HTMLInputElement>) => {
    const picked = entriesFromFileList(Array.from(e.target.files ?? []));
    e.target.value = "";
    if (picked.length > 0) setEntries((prev) => mergeUploadEntries(prev, picked));
  };

  const startUpload = async () => {
    if (plan.fileCount === 0) return;
    setError(null);
    setUnsent([]);
    const controller = new AbortController();
    abort.current = controller;
    setUploading({
      sentBytes: 0,
      totalBytes: plan.totalBytes,
      receivedFiles: 0,
      totalFiles: plan.fileCount,
    });
    try {
      const outcome = await runUpload(plan, collectionId || null, controller.signal, {
        onJob: (j) => setJobId(j.job_id),
        onProgress: (p) =>
          setUploading({
            sentBytes: p.sentBytes,
            totalBytes: p.totalBytes,
            receivedFiles: p.receivedFiles,
            totalFiles: p.totalFiles,
          }),
      });
      setJobId(outcome.job.job_id);
      setUnsent(outcome.unsent);
      if (outcome.error) setError(errorText(outcome.error));
    } catch (e) {
      // 会话建立之前取消：回到选择文件的状态，不显示错误
      if (!isAbortError(e)) setError(errorText(e));
    } finally {
      setUploading(null);
      abort.current = null;
    }
  };

  const startPath = () => {
    const path = desktop
      ? localPath.trim()
      : `${root.replace(/\/+$/, "")}${subPath.trim() ? `/${subPath.trim().replace(/^\/+/, "")}` : ""}`;
    if (!path) return;
    setError(null);
    importPaths.mutate(
      { paths: [path], recursive, collection_id: collectionId || null },
      {
        onSuccess: (j) => setJobId(j.job_id),
        onError: (e) => setError(errorText(e)),
      },
    );
  };

  const currentJob = job.data;
  const progress = currentJob ? jobProgress(currentJob) : null;
  const result = currentJob?.result?.kind === "import" ? currentJob.result : null;

  return (
    <Dialog
      open={open}
      onClose={() => ui.closeImport()}
      title={t.import.title}
      style={{ width: 640 }}
      bodyClassName={s.body}
      footer={
        started && !uploading ? (
          <>
            <Button
              variant="ghost"
              onClick={() => {
                ui.closeImport();
                navigate(`/jobs?job=${jobId}`);
              }}
            >
              {t.import.openJob}
            </Button>
            <Button onClick={reset}>{t.import.newImport}</Button>
          </>
        ) : uploading ? (
          <Button onClick={() => abort.current?.abort()}>{t.common.cancel}</Button>
        ) : (
          <Button
            variant="primary"
            onClick={() => (source === "upload" ? void startUpload() : startPath())}
            disabled={
              busy ||
              (source === "upload" ? plan.fileCount === 0 : desktop ? !localPath.trim() : !root)
            }
          >
            {t.import.start}
          </Button>
        )
      }
    >
      {!started && !uploading ? (
        <>
          <Segmented<Source>
            label={t.import.title}
            value={source}
            options={[
              { value: "upload", label: t.import.upload },
              { value: "path", label: desktop ? t.import.localPath : t.import.serverPath },
            ]}
            onChange={setSource}
          />

          {source === "upload" ? (
            <section className={s.section}>
              <div className={s.pickers}>
                <Button icon={<FileUp />} onClick={() => fileInput.current?.click()}>
                  {t.import.uploadFiles}
                </Button>
                <Button icon={<FolderUp />} onClick={() => folderInput.current?.click()}>
                  {t.import.uploadFolder}
                </Button>
                <input
                  ref={fileInput}
                  type="file"
                  multiple
                  hidden
                  data-testid="import-files"
                  onChange={onPick}
                />
                <input
                  ref={folderInput}
                  type="file"
                  hidden
                  {...{ webkitdirectory: "", directory: "" }}
                  onChange={onPick}
                />
                {entries.length > 0 ? (
                  <Button variant="ghost" size="sm" onClick={() => setEntries([])}>
                    {t.import.clearFiles}
                  </Button>
                ) : null}
              </div>
              {entries.length > 0 ? (
                <div className={s.summary}>
                  <span className={s.mono}>
                    {t.import.selectedFiles(plan.fileCount, formatBytes(plan.totalBytes))}
                  </span>
                  <span className={s.muted}>{t.import.batches(plan.batches.length)}</span>
                </div>
              ) : null}
              {entries.length > 0 ? (
                <ul className={s.fileList}>
                  {entries.slice(0, 200).map((e) => (
                    <li key={uploadEntryKey(e)}>
                      <span className={s.mono}>{e.path}</span>
                      <span className={s.muted}>{formatBytes(e.file.size)}</span>
                      <IconButton
                        size="sm"
                        label={t.import.removeFile}
                        onClick={() => setEntries((prev) => prev.filter((x) => x !== e))}
                      >
                        <X />
                      </IconButton>
                    </li>
                  ))}
                </ul>
              ) : null}
              {plan.oversized.length > 0 ? (
                <div className={s.oversized}>
                  <span className={s.sectionLabel}>
                    {t.import.oversized} {formatCount(plan.oversized.length)}
                  </span>
                  <ul>
                    {plan.oversized.map((e) => (
                      <li key={uploadEntryKey(e)} className={s.mono}>
                        {t.import.oversizedItem(e.path, formatBytes(e.file.size))}
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}
            </section>
          ) : (
            <section className={s.section}>
              {desktop ? (
                <label className={s.field}>
                  <span>{t.import.localPath}</span>
                  <input
                    className={cx(u.input, s.mono)}
                    value={localPath}
                    onChange={(e) => setLocalPath(e.target.value)}
                  />
                </label>
              ) : (
                <>
                  <label className={s.field}>
                    <span>{t.import.root}</span>
                    <select
                      className={u.select}
                      value={root}
                      onChange={(e) => setRoot(e.target.value)}
                    >
                      {(roots.data ?? []).map((r) => (
                        <option key={r.path} value={r.path}>
                          {r.label} · {r.path}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className={s.field}>
                    <span>{t.import.subPath}</span>
                    <input
                      className={cx(u.input, s.mono)}
                      value={subPath}
                      onChange={(e) => setSubPath(e.target.value)}
                    />
                  </label>
                </>
              )}
              <label className={s.checkField}>
                <input
                  type="checkbox"
                  className={u.checkbox}
                  checked={recursive}
                  onChange={(e) => setRecursive(e.target.checked)}
                />
                {t.import.recursive}
              </label>
            </section>
          )}

          <label className={s.field}>
            <span>{t.import.targetCollection}</span>
            <select
              className={u.select}
              value={collectionId}
              onChange={(e) => setCollectionId(e.target.value)}
            >
              <option value="">{t.import.noCollection}</option>
              {options.map(({ c, depth }) => (
                <option key={c.collection_id} value={c.collection_id}>
                  {`${"　".repeat(depth)}${c.name}`}
                </option>
              ))}
            </select>
          </label>
        </>
      ) : null}

      {uploading ? (
        <section className={s.section}>
          <span className={s.sectionLabel}>{t.import.uploading}</span>
          <ProgressBar
            value={uploading.totalBytes > 0 ? uploading.sentBytes / uploading.totalBytes : null}
            width="100%"
            label={t.import.uploading}
          />
          <div className={s.summary}>
            <span className={s.mono}>
              {t.import.uploaded(
                formatBytes(uploading.sentBytes),
                formatBytes(uploading.totalBytes),
              )}
            </span>
            <span className={s.mono}>
              {t.import.filesUploaded(uploading.receivedFiles, uploading.totalFiles)}
            </span>
          </div>
        </section>
      ) : null}

      {started && !uploading && currentJob ? (
        <section className={s.section}>
          <span className={s.sectionLabel}>
            {isFinished(currentJob) ? t.import.result : t.import.processing}
          </span>
          {!isFinished(currentJob) ? (
            <>
              <ProgressBar value={progress} width="100%" label={t.import.processing} />
              <span className={s.mono}>
                {t.jobs.progress(
                  currentJob.progress.done +
                    currentJob.progress.failed +
                    currentJob.progress.skipped,
                  currentJob.progress.total,
                )}
              </span>
            </>
          ) : null}
          {result ? (
            <dl className={s.counts}>
              <div>
                <dt>{t.import.added}</dt>
                <dd>{formatCount(result.added)}</dd>
              </div>
              <div>
                <dt>{t.import.duplicates}</dt>
                <dd>{formatCount(result.duplicates)}</dd>
              </div>
              <div className={result.failed > 0 ? s.countFailed : undefined}>
                <dt>{t.import.failed}</dt>
                <dd>{formatCount(result.failed)}</dd>
              </div>
              {unsent.length + plan.oversized.length > 0 ? (
                <div className={s.countFailed}>
                  <dt>{t.import.notUploaded}</dt>
                  <dd>{formatCount(unsent.length + plan.oversized.length)}</dd>
                </div>
              ) : null}
            </dl>
          ) : isFinished(currentJob) ? (
            <span className={s.mono}>{jobResultText(currentJob)}</span>
          ) : null}
          {isFinished(currentJob) && currentJob.progress.failed > 0 && jobId ? (
            <FailedItems jobId={jobId} />
          ) : null}
          {unsent.length > 0 ? (
            <div className={s.oversized}>
              <span className={s.sectionLabel}>
                {t.import.notUploaded} {formatCount(unsent.length)}
              </span>
              <ul>
                {unsent.slice(0, 50).map((e) => (
                  <li key={uploadEntryKey(e)} className={s.mono}>
                    {e.path}
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
        </section>
      ) : null}

      {error ? (
        <div className={s.error} role="alert">
          {error}
        </div>
      ) : null}
    </Dialog>
  );
}
