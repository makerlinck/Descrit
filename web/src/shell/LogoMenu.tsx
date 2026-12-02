// Logo 菜单：低频的全局操作（docs/07 §3）。
import { ChevronDown, Download, Info, ListChecks, Settings, Upload } from "lucide-react";
import { useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { useMeta, useQueueJobs } from "../api/hooks";
import { LogoMark, Wordmark } from "../components/Logo";
import { Popover } from "../components/Popover";
import { cx, uiStyles as u } from "../components/ui";
import { t } from "../i18n/zh";
import { groupJobs, queueSummary } from "../lib/jobGroups";
import s from "./LogoMenu.module.css";
import { ui } from "./uiStore";

export function LogoMenu() {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  const meta = useMeta();
  const jobs = useQueueJobs();
  const navigate = useNavigate();
  const summary = useMemo(() => queueSummary(groupJobs(jobs.items, Date.now())), [jobs.items]);
  const jobsMeta = t.shell.jobsStatus(summary.running, summary.failed);

  const run = (fn: () => void) => () => {
    setOpen(false);
    fn();
  };

  return (
    <>
      <button
        ref={anchor}
        type="button"
        className={s.logoButton}
        aria-label={t.shell.logoMenu}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <LogoMark size={16} />
        <Wordmark size={14} />
        <ChevronDown className={s.chevron} aria-hidden="true" />
      </button>
      <Popover anchor={anchor} open={open} onClose={() => setOpen(false)} label={t.shell.logoMenu}>
        <div className={cx(u.menu, s.menu)} role="menu">
          <div className={s.header}>
            <LogoMark size={20} />
            <div className={s.headerText}>
              <span className={s.version}>{t.shell.version(meta.data?.version ?? "")}</span>
              <span className={s.library}>
                {t.shell.localLibrary} · {meta.data?.library_path ?? ""}
              </span>
            </div>
          </div>
          <button
            type="button"
            role="menuitem"
            className={u.menuItem}
            onClick={run(() => ui.openImport())}
          >
            <Download />
            {t.shell.menuImport}
          </button>
          <button type="button" role="menuitem" className={u.menuItem} disabled>
            <Upload />
            {t.shell.menuExport}
          </button>
          <button
            type="button"
            role="menuitem"
            className={u.menuItem}
            onClick={run(() => navigate("/jobs"))}
          >
            <ListChecks />
            {t.shell.menuJobs}
            {jobsMeta ? <span className={u.menuItemMeta}>{jobsMeta}</span> : null}
          </button>
          <button
            type="button"
            role="menuitem"
            className={u.menuItem}
            onClick={run(() => ui.openSettings())}
          >
            <Settings />
            {t.shell.menuSettings}
          </button>
          <div className={u.menuSeparator} />
          <button
            type="button"
            role="menuitem"
            className={u.menuItem}
            onClick={run(() => ui.openSettings("about"))}
          >
            <Info />
            {t.shell.menuAbout}
          </button>
        </div>
      </Popover>
    </>
  );
}
