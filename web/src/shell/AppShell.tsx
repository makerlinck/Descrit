// 外壳：通栏顶栏 + 左侧导航 + 主区域（docs/07 §3）。
import { useQueryClient } from "@tanstack/react-query";
import { Download } from "lucide-react";
import { lazy, Suspense, useEffect, useState } from "react";
import { Outlet, useNavigate } from "react-router";
import { cachedCatalogName } from "../api/catalog";
import { connectEvents } from "../api/events";
import type { Job } from "../api/types";
import { UnlockDialog } from "../auth/UnlockDialog";
import { showToast, Toaster } from "../components/toast";
import { jobLabel, jobResultText } from "../features/jobs/jobText";
import { t } from "../i18n/zh";
import { isModalOpen } from "../lib/keys";
import { entriesFromDataTransfer } from "../lib/uploadBatches";
import s from "./AppShell.module.css";
import { NavRail } from "./NavRail";
import { TopBar } from "./TopBar";
import { ui, useUi } from "./uiStore";

// 导入面板、设置弹窗与调用记录抽屉按需加载；第一次打开后保持挂载（导入面板关闭后保留上一次的结果）
const ImportPanel = lazy(() =>
  import("../features/import/ImportPanel").then((m) => ({ default: m.ImportPanel })),
);
const SettingsDialog = lazy(() =>
  import("../features/settings/SettingsDialog").then((m) => ({ default: m.SettingsDialog })),
);
const CallDrawer = lazy(() =>
  import("../features/calls/CallDrawer").then((m) => ({ default: m.CallDrawer })),
);

/** 第一次为真之后一直为真 */
function useOnceTrue(v: boolean): boolean {
  const [seen, setSeen] = useState(v);
  if (v && !seen) setSeen(true);
  return seen || v;
}

function hasFiles(e: DragEvent): boolean {
  return Array.from(e.dataTransfer?.types ?? []).includes("Files");
}

/** 把文件拖进窗口任意位置时打开导入面板 */
function useWindowDrop(): boolean {
  const [dragging, setDragging] = useState(false);
  useEffect(() => {
    let depth = 0;
    const enter = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      depth += 1;
      setDragging(true);
    };
    const leave = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      depth = Math.max(0, depth - 1);
      if (depth === 0) setDragging(false);
    };
    const over = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      if (e.dataTransfer) e.dataTransfer.dropEffect = "copy";
    };
    const drop = (e: DragEvent) => {
      if (!hasFiles(e) || !e.dataTransfer) return;
      e.preventDefault();
      depth = 0;
      setDragging(false);
      if (isModalOpen() && !ui.get().importOpen) return;
      void entriesFromDataTransfer(e.dataTransfer).then((entries) => {
        if (entries.length > 0) ui.openImport(entries);
      });
    };
    window.addEventListener("dragenter", enter);
    window.addEventListener("dragleave", leave);
    window.addEventListener("dragover", over);
    window.addEventListener("drop", drop);
    return () => {
      window.removeEventListener("dragenter", enter);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("dragover", over);
      window.removeEventListener("drop", drop);
    };
  }, []);
  return dragging;
}

function useLiveEvents() {
  const qc = useQueryClient();
  const navigate = useNavigate();
  useEffect(() => {
    const onJobFinished = (job: Job) => {
      const label = jobLabel(job, job.kind === "fetch" ? cachedCatalogName(qc, job.subject) : null);
      const title =
        job.status === "failed"
          ? t.jobs.toastFailed(label)
          : job.status === "cancelled"
            ? t.jobs.toastCancelled(label)
            : t.jobs.toastDone(label);
      const failed = job.status === "failed" || job.progress.failed > 0;
      showToast({
        kind: failed ? "error" : "success",
        title,
        detail: jobResultText(job) ?? undefined,
        onClick: () => navigate(`/jobs?job=${job.job_id}`),
      });
    };
    return connectEvents({ queryClient: qc, onJobFinished });
  }, [qc, navigate]);
}

export function AppShell() {
  const dragging = useWindowDrop();
  useLiveEvents();
  const importLoaded = useOnceTrue(useUi((st) => st.importOpen));
  const settingsLoaded = useOnceTrue(useUi((st) => st.settingsOpen));
  const callsLoaded = useOnceTrue(useUi((st) => st.calls !== null));
  return (
    <div className={s.shell}>
      <TopBar />
      <NavRail />
      <main className={s.main}>
        <Outlet />
      </main>
      {dragging ? (
        <div className={s.dropOverlay} aria-hidden="true">
          <div className={s.dropBadge}>
            <Download />
            <span>{t.import.dropTarget}</span>
          </div>
        </div>
      ) : null}
      <Suspense fallback={null}>
        {importLoaded ? <ImportPanel /> : null}
        {settingsLoaded ? <SettingsDialog /> : null}
        {callsLoaded ? <CallDrawer /> : null}
      </Suspense>
      <UnlockDialog />
      <Toaster />
    </div>
  );
}
