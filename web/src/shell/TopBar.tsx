// 顶栏：Logo 菜单 · 面包屑 · 全局搜索 · 任务队列 · 问题计数（docs/07 §3，design/ui-v1）。
import { ChevronRight, Search, TriangleAlert } from "lucide-react";
import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { Link, useLocation, useNavigate, useSearchParams } from "react-router";
import { useBuild, useDataset, useProfile } from "../api/datasets";
import { useAsset, useCollections } from "../api/hooks";
import { useIssueStats, useReviewBatch } from "../api/review";
import type { Collection } from "../api/types";
import { cx, Kbd } from "../components/ui";
import { t } from "../i18n/zh";
import { useCurrentLocation } from "../lib/currentLocation";
import { TEXT_MAX_LENGTH } from "../lib/filterQuery";
import { modLabel } from "../lib/keys";
import { LogoMenu } from "./LogoMenu";
import { TaskQueue } from "./TaskQueue";
import s from "./TopBar.module.css";

interface Crumb {
  label: string;
  to: string | null;
}

export function collectionPath(collections: readonly Collection[], id: string): Collection[] {
  const byId = new Map(collections.map((c) => [c.collection_id, c]));
  const out: Collection[] = [];
  const seen = new Set<string>();
  let cur = byId.get(id);
  while (cur && !seen.has(cur.collection_id)) {
    seen.add(cur.collection_id);
    out.unshift(cur);
    cur = cur.parent_id ? byId.get(cur.parent_id) : undefined;
  }
  return out;
}

function useBreadcrumbs(): Crumb[] {
  const { pathname } = useLocation();
  const [params] = useSearchParams();
  const collections = useCollections();
  const assetId = params.get("asset");
  const asset = useAsset(pathname.startsWith("/library") ? assetId : null);
  const batchId = /^\/review\/([^/]+)/.exec(pathname)?.[1] ?? null;
  const batch = useReviewBatch(batchId);
  // M3：数据集 › 名称 › #构建 / 预览；数据集 › 编译配置 › profile
  const dsMatch = /^\/datasets\/([^/]+)(?:\/(builds|preview)(?:\/([^/]+))?)?/.exec(pathname);
  const datasetId = dsMatch?.[1] ?? null;
  const dataset = useDataset(datasetId);
  const buildId = dsMatch?.[2] === "builds" ? (dsMatch[3] ?? null) : null;
  const build = useBuild(buildId);
  const profileId = /^\/profiles\/([^/]+)/.exec(pathname)?.[1] ?? null;
  const profile = useProfile(profileId);
  return useMemo(() => {
    if (pathname.startsWith("/jobs")) return [{ label: t.jobs.centerTitle, to: null }];
    if (pathname.startsWith("/datasets")) {
      const crumbs: Crumb[] = [{ label: t.shell.nav.datasets, to: datasetId ? "/datasets" : null }];
      if (datasetId && dataset.data) {
        const sub = dsMatch?.[2];
        crumbs.push({ label: dataset.data.name, to: sub ? `/datasets/${datasetId}` : null });
        if (sub === "builds" && build.data) {
          crumbs.push({
            label: t.datasets.builds.title(build.data.seq, build.data.label),
            to: null,
          });
        } else if (sub === "preview") {
          crumbs.push({ label: t.datasetPreview.title, to: null });
        }
      }
      return crumbs;
    }
    if (pathname.startsWith("/profiles")) {
      const crumbs: Crumb[] = [
        { label: t.shell.nav.datasets, to: "/datasets" },
        { label: t.profiles.title, to: profileId ? "/profiles" : null },
      ];
      if (profileId && profile.data) crumbs.push({ label: profile.data.name, to: null });
      return crumbs;
    }
    if (pathname.startsWith("/review")) {
      const crumbs: Crumb[] = [{ label: t.shell.nav.review, to: batchId ? "/review" : null }];
      if (batchId && batch.data) crumbs.push({ label: batch.data.title, to: null });
      return crumbs;
    }
    if (pathname.startsWith("/issues")) return [{ label: t.shell.nav.issues, to: null }];
    if (pathname.startsWith("/vocab")) return [{ label: t.shell.nav.vocab, to: null }];
    const crumbs: Crumb[] = [{ label: t.library.title, to: "/library" }];
    if (pathname === "/library/trash")
      crumbs.push({ label: t.library.trash, to: "/library/trash" });
    const m = /^\/library\/collections\/([^/]+)/.exec(pathname);
    if (m?.[1] && collections.data) {
      for (const c of collectionPath(collections.data, m[1])) {
        crumbs.push({ label: c.name, to: `/library/collections/${c.collection_id}` });
      }
    }
    if (assetId && asset.data) crumbs.push({ label: asset.data.title, to: null });
    return crumbs;
  }, [
    pathname,
    collections.data,
    assetId,
    asset.data,
    batchId,
    batch.data,
    datasetId,
    dataset.data,
    dsMatch?.[2],
    build.data,
    profileId,
    profile.data,
  ]);
}

function Breadcrumbs() {
  const crumbs = useBreadcrumbs();
  const { search } = useLocation();
  return (
    <nav className={s.breadcrumbs} aria-label={t.shell.breadcrumbLabel}>
      {crumbs.map((c, i) => {
        const last = i === crumbs.length - 1;
        return (
          <Fragment key={`${c.to ?? "current"}:${c.label}`}>
            {i > 0 ? <ChevronRight className={s.crumbSep} aria-hidden="true" /> : null}
            {c.to && !last ? (
              <Link
                className={s.crumb}
                to={c.to + (c.to.startsWith("/library") ? stripAsset(search) : "")}
              >
                {c.label}
              </Link>
            ) : (
              <span
                className={cx(s.crumb, last && s.crumbCurrent)}
                aria-current={last ? "page" : undefined}
              >
                {c.label}
              </span>
            )}
          </Fragment>
        );
      })}
    </nav>
  );
}

function stripAsset(search: string): string {
  const p = new URLSearchParams(search);
  p.delete("asset");
  const q = p.toString();
  return q ? `?${q}` : "";
}

/** 全局搜索：M1 作用于资源库的 text 筛选（地址栏参数 q） */
function GlobalSearch() {
  const location = useLocation();
  const navigate = useNavigate();
  const currentLocation = useCurrentLocation();
  const [params] = useSearchParams();
  const urlText = params.get("q") ?? "";
  const onLibrary = location.pathname.startsWith("/library");
  const [value, setValue] = useState(onLibrary ? urlText : "");
  const inputRef = useRef<HTMLInputElement>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    if (document.activeElement !== inputRef.current) setValue(onLibrary ? urlText : "");
  }, [urlText, onLibrary]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        inputRef.current?.focus();
        inputRef.current?.select();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const apply = (text: string) => {
    // 去抖期间可能已经切换了范围或筛选：基于当前地址，不用设下定时器时的 location
    const loc = currentLocation();
    const here = loc.pathname.startsWith("/library");
    const base = here ? loc.pathname : "/library";
    const next = new URLSearchParams(here ? loc.search : "");
    if (text.trim()) next.set("q", text.trim().slice(0, TEXT_MAX_LENGTH));
    else next.delete("q");
    next.delete("asset");
    const q = next.toString();
    navigate(`${base}${q ? `?${q}` : ""}`, { replace: here });
  };

  return (
    <search className={s.search}>
      <Search className={s.searchIcon} aria-hidden="true" />
      <input
        ref={inputRef}
        className={s.searchInput}
        type="search"
        aria-label={t.shell.searchLabel}
        placeholder={t.shell.searchPlaceholder}
        value={value}
        maxLength={TEXT_MAX_LENGTH}
        onChange={(e) => {
          const v = e.target.value;
          setValue(v);
          if (!onLibrary) return;
          if (timer.current) clearTimeout(timer.current);
          timer.current = setTimeout(() => apply(v), 250);
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            if (timer.current) clearTimeout(timer.current);
            apply(value);
          } else if (e.key === "Escape") {
            e.currentTarget.blur();
          }
        }}
      />
      <Kbd>{`${modLabel}K`}</Kbd>
    </search>
  );
}

/** 顶栏的问题计数：open 问题数，为 0 时不显示；点击进入问题队列（S8） */
function IssueCount() {
  const stats = useIssueStats();
  const count = stats.data?.open ?? 0;
  if (count === 0) return null;
  return (
    <Link className={s.issues} to="/issues">
      <TriangleAlert aria-hidden="true" />
      {t.shell.issues(count)}
    </Link>
  );
}

export function TopBar() {
  return (
    <header className={s.topbar}>
      <div className={s.left}>
        <LogoMenu />
        <Breadcrumbs />
      </div>
      <GlobalSearch />
      <div className={s.right}>
        <TaskQueue />
        <IssueCount />
      </div>
    </header>
  );
}
