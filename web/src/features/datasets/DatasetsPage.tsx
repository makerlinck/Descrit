// 数据集列表（S4，plan §4.3）：状态页签（进行中 / 已归档）；列为名称、成员数、目标数、最近构建
// （#seq、时间、各目标的可编译数与修补率）、open 的 patch_stale 问题数。「新建」：名称、说明、成员（集合或不带成员）。
// 表格沿用抽检列表（S3）；「编译配置」是这一页的二级入口（docs/07 S4）。
import { useMemo, useState } from "react";
import { Link, useNavigate, useSearchParams } from "react-router";
import { useDatasets } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import { usePaging } from "../../api/paging";
import { DATASET_STATUSES, type DatasetListItem, type DatasetStatus } from "../../api/types";
import p from "../../components/page.module.css";
import { Button, cx } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { formatCount, formatDateTime } from "../../lib/format";
import { CreateDatasetDialog } from "./CreateDatasetDialog";
import s from "./datasets.module.css";

const ROW = 56;

function LatestBuild({ d }: { d: DatasetListItem }) {
  const b = d.latest_build;
  if (!b) return <span className={p.muted}>{t.common.none}</span>;
  return (
    <span className={cx(p.cell, s.meta)} style={{ flexWrap: "nowrap" }}>
      <span className={s.mono}>{t.datasets.latestBuild(b.seq, formatDateTime(b.created_at))}</span>
      {b.runs.map((r) => (
        <span key={r.run_id} className={s.metaItem} title={t.datasets.run.status[r.status]}>
          {t.datasets.runSummary(
            r.target_name,
            r.stats.ok + r.stats.patched,
            t.datasets.patchRate(r.stats.patch_rate),
          )}
        </span>
      ))}
    </span>
  );
}

export function DatasetsPage() {
  const [params, setParams] = useSearchParams();
  const raw = params.get("tab");
  const tab: DatasetStatus = (DATASET_STATUSES as readonly string[]).includes(raw ?? "")
    ? (raw as DatasetStatus)
    : "active";
  const statuses = useMemo(() => [tab], [tab]);
  const list = useDatasets(statuses);
  const items = useMemo(
    () => (list.isPlaceholderData ? [] : (list.data?.pages.flatMap((pg) => pg.items) ?? [])),
    [list.data, list.isPlaceholderData],
  );
  const paging = usePaging(list);
  const navigate = useNavigate();
  const [creating, setCreating] = useState(false);

  return (
    <div className={p.page}>
      <header className={p.header}>
        <h1 className={p.title}>{t.datasets.title}</h1>
        <div className={p.tabs} role="tablist" aria-label={t.datasets.title}>
          {DATASET_STATUSES.map((k) => (
            <button
              key={k}
              type="button"
              role="tab"
              aria-selected={k === tab}
              className={cx(p.tab, k === tab && p.tabActive)}
              onClick={() => {
                const next = new URLSearchParams(params);
                if (k === "active") next.delete("tab");
                else next.set("tab", k);
                setParams(next, { replace: true });
              }}
            >
              {t.datasets.tabs[k]}
            </button>
          ))}
        </div>
        <span className={p.spacer} />
        <Link className={s.link} to="/profiles">
          {t.datasets.profilesLink}
        </Link>
        <Button size="sm" variant="primary" onClick={() => setCreating(true)}>
          {t.datasets.create}
        </Button>
      </header>
      <div className={p.toolbar}>
        <span className={cx(p.muted)} style={{ width: 220 }}>
          {t.datasets.columns.name}
        </span>
        <span className={p.muted} style={{ width: 80 }}>
          {t.datasets.columns.members}
        </span>
        <span className={p.muted} style={{ width: 56 }}>
          {t.datasets.columns.targets}
        </span>
        <span className={cx(p.muted, p.grow)}>{t.datasets.columns.latestBuild}</span>
        <span className={p.muted} style={{ width: 80 }}>
          {t.datasets.columns.patchStale}
        </span>
      </div>
      {list.isError ? <div className={p.empty}>{errorText(list.error)}</div> : null}
      {list.isSuccess && !list.isPlaceholderData && items.length === 0 ? (
        <div className={p.empty}>{t.datasets.noDatasets}</div>
      ) : null}
      <VirtualList
        items={items}
        rowHeight={ROW}
        getKey={(d) => d.dataset_id}
        label={t.datasets.listLabel}
        paging={paging}
        renderRow={(d) => (
          <>
            <button
              type="button"
              className={cx(p.sideItem)}
              style={{ width: 220, height: ROW - 12, paddingLeft: 0, flex: "none" }}
              onClick={() => navigate(`/datasets/${d.dataset_id}`)}
              title={d.description ?? undefined}
            >
              <span className={p.cell}>{d.name}</span>
            </button>
            <span className={p.mono} style={{ width: 80 }}>
              {formatCount(d.member_count)}
            </span>
            <span className={p.mono} style={{ width: 56 }}>
              {formatCount(d.target_count)}
            </span>
            <span className={p.grow}>
              <LatestBuild d={d} />
            </span>
            <span className={cx(p.mono, d.open_patch_stale > 0 && p.bad)} style={{ width: 80 }}>
              {d.open_patch_stale > 0 ? formatCount(d.open_patch_stale) : t.common.none}
            </span>
          </>
        )}
      />
      {creating ? (
        <CreateDatasetDialog
          open
          sources={{ collection: true, empty: true, initial: "empty" }}
          onClose={() => setCreating(false)}
        />
      ) : null}
    </div>
  );
}
