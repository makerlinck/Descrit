// 数据集详情（S4，plan §4.3）：页头（名称、状态、编辑、归档、删除）与五个页签：概览、成员、目标、构建、导出。
// 页签在地址栏（?tab=），前进后退与刷新保持。页签与面板沿用抽检详情与资源库检查器。
import { ArrowLeft } from "lucide-react";
import { useEffect, useState } from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router";
import { useDataset, useDeleteDataset, usePatchDataset } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import type { Dataset } from "../../api/types";
import { ConfirmDialog, Dialog } from "../../components/Dialog";
import p from "../../components/page.module.css";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { BuildsTab } from "./BuildsTab";
import s from "./datasets.module.css";
import { ExportsTab } from "./ExportsTab";
import { MembersTab } from "./MembersTab";
import { OverviewTab } from "./OverviewTab";
import { TargetsTab } from "./TargetsTab";

export type DatasetTab = "overview" | "members" | "targets" | "builds" | "exports";
export const DATASET_TABS: readonly DatasetTab[] = [
  "overview",
  "members",
  "targets",
  "builds",
  "exports",
];

export function datasetPath(id: string, tab: DatasetTab = "overview"): string {
  return tab === "overview" ? `/datasets/${id}` : `/datasets/${id}?tab=${tab}`;
}

function EditDialog({ ds, onClose }: { ds: Dataset; onClose: () => void }) {
  const patch = usePatchDataset();
  const [name, setName] = useState(ds.name);
  const [description, setDescription] = useState(ds.description ?? "");
  useEffect(() => {
    setName(ds.name);
    setDescription(ds.description ?? "");
  }, [ds.name, ds.description]);
  const canSave = name.trim().length > 0 && !patch.isPending;
  const save = () => {
    if (!canSave) return;
    patch.mutate(
      {
        id: ds.dataset_id,
        patch: {
          name: name.trim(),
          description: description.trim() ? description.trim() : null,
        },
      },
      {
        onSuccess: onClose,
        onError: (e) => showToast({ kind: "error", title: errorText(e) }),
      },
    );
  };
  return (
    <Dialog
      open
      title={t.datasets.editTitle}
      onClose={onClose}
      style={{ width: 480 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" disabled={!canSave} onClick={save}>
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
          <span className={s.label}>{t.datasets.fields.name}</span>
          <input
            className={cx(u.input, s.control)}
            value={name}
            maxLength={120}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <label className={s.row}>
          <span className={s.label}>{t.datasets.fields.description}</span>
          <input
            className={cx(u.input, s.control)}
            value={description}
            maxLength={2000}
            onChange={(e) => setDescription(e.target.value)}
          />
        </label>
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}

export function DatasetPage() {
  const { datasetId = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const raw = params.get("tab");
  const tab: DatasetTab = (DATASET_TABS as readonly string[]).includes(raw ?? "")
    ? (raw as DatasetTab)
    : "overview";
  const ds = useDataset(datasetId);
  const d = ds.data;
  const patch = usePatchDataset();
  const remove = useDeleteDataset();
  const navigate = useNavigate();
  const [editing, setEditing] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);

  const setTab = (k: DatasetTab) => {
    const next = new URLSearchParams(params);
    if (k === "overview") next.delete("tab");
    else next.set("tab", k);
    setParams(next, { replace: true });
  };
  const onError = (e: unknown) => showToast({ kind: "error", title: errorText(e) });

  return (
    <div className={p.page}>
      <header className={p.header}>
        <Link to="/datasets" aria-label={t.datasets.title}>
          <ArrowLeft aria-hidden="true" width={16} height={16} />
        </Link>
        <h1 className={p.title}>{d?.name ?? ""}</h1>
        {d ? <span className={p.muted}>{t.datasets.status[d.status]}</span> : null}
        {d?.description ? <span className={s.headerSub}>{d.description}</span> : null}
        <span className={p.spacer} />
        {d ? (
          <>
            <Button size="sm" variant="ghost" onClick={() => setEditing(true)}>
              {t.datasets.edit}
            </Button>
            <Button
              size="sm"
              variant="ghost"
              disabled={patch.isPending}
              onClick={() =>
                patch.mutate(
                  {
                    id: d.dataset_id,
                    patch: { status: d.status === "active" ? "archived" : "active" },
                  },
                  { onError },
                )
              }
            >
              {d.status === "active" ? t.datasets.archive : t.datasets.unarchive}
            </Button>
            <Button size="sm" variant="ghost" danger onClick={() => setConfirmDelete(true)}>
              {t.datasets.delete}
            </Button>
          </>
        ) : null}
      </header>
      <div className={p.toolbar}>
        <div className={p.tabs} role="tablist" aria-label={d?.name ?? t.datasets.title}>
          {DATASET_TABS.map((k) => (
            <button
              key={k}
              type="button"
              role="tab"
              aria-selected={k === tab}
              className={cx(p.tab, k === tab && p.tabActive)}
              onClick={() => setTab(k)}
            >
              {t.datasets.detailTabs[k]}
            </button>
          ))}
        </div>
      </div>
      {ds.isError ? <div className={p.empty}>{errorText(ds.error)}</div> : null}
      {d ? (
        tab === "overview" ? (
          <OverviewTab ds={d} />
        ) : tab === "members" ? (
          <MembersTab ds={d} />
        ) : tab === "targets" ? (
          <TargetsTab ds={d} />
        ) : tab === "builds" ? (
          <BuildsTab ds={d} />
        ) : (
          <ExportsTab ds={d} />
        )
      ) : null}
      {editing && d ? <EditDialog ds={d} onClose={() => setEditing(false)} /> : null}
      <ConfirmDialog
        open={confirmDelete}
        title={t.datasets.deleteTitle}
        message={d ? t.datasets.deleteConfirm(d.name) : null}
        confirmLabel={t.datasets.delete}
        danger
        busy={remove.isPending}
        onClose={() => {
          if (!remove.isPending) setConfirmDelete(false);
        }}
        onConfirm={() => {
          // 对话框保留到请求结束（不能重复删除）；成功后先离开
          if (remove.isPending) return;
          remove.mutate(datasetId, {
            onSuccess: () => navigate("/datasets"),
            onSettled: () => setConfirmDelete(false),
            onError,
          });
        }}
      />
    </div>
  );
}
