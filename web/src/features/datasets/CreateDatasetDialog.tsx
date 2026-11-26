// 新建数据集（plan §4.3，§8 第 5 条）：名称、说明、成员。成员取自一个已有集合、当前筛选或当前选择
// （复制一次资源 ID，之后与来源无关）；数据集页新建时可以选集合或不带成员。
// 从集合新建时传 `{kind: filter, filter: {collection_id}}`（契约 createDataset）。
import { useEffect, useId, useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { useCreateDataset } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import { useCollections } from "../../api/hooks";
import type { AssetFilter, Selection } from "../../api/types";
import { Dialog } from "../../components/Dialog";
import { showToast } from "../../components/toast";
import { Button, cx, Segmented, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import s from "./datasets.module.css";

export type MemberSource = "collection" | "filter" | "selection" | "empty";

export interface CreateDatasetSources {
  /** 可以从集合新建（数据集页、侧栏集合菜单） */
  collection?: boolean;
  /** 预先选中的集合（侧栏集合菜单） */
  collectionId?: string | null;
  /** 资源库的当前筛选（总数） */
  filter?: { filter: AssetFilter; total: number } | null;
  /** 资源库的当前选择 */
  selection?: { selection: Selection; count: number } | null;
  /** 可以不带成员新建（数据集页） */
  empty?: boolean;
  initial?: MemberSource;
}

export function CreateDatasetDialog({
  open,
  onClose,
  sources,
}: {
  open: boolean;
  onClose: () => void;
  sources: CreateDatasetSources;
}) {
  const formId = useId();
  const navigate = useNavigate();
  const create = useCreateDataset();
  const collections = useCollections();
  const available = useMemo(() => {
    const out: MemberSource[] = [];
    if (sources.selection) out.push("selection");
    if (sources.filter) out.push("filter");
    if (sources.collection) out.push("collection");
    if (sources.empty) out.push("empty");
    return out;
  }, [sources.selection, sources.filter, sources.collection, sources.empty]);
  const [source, setSource] = useState<MemberSource>(sources.initial ?? available[0] ?? "empty");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [collectionId, setCollectionId] = useState(sources.collectionId ?? "");

  useEffect(() => {
    if (!open) return;
    setName("");
    setDescription("");
    setSource(sources.initial ?? available[0] ?? "empty");
    setCollectionId(sources.collectionId ?? "");
  }, [open, sources.initial, sources.collectionId, available]);

  const list = (collections.data ?? []).filter((c) => c.kind === "manual" || c.kind === "smart");
  const selection: Selection | null | undefined =
    source === "collection"
      ? collectionId
        ? { kind: "filter", filter: { collection_id: collectionId } }
        : null
      : source === "filter"
        ? sources.filter
          ? { kind: "filter", filter: sources.filter.filter }
          : null
        : source === "selection"
          ? (sources.selection?.selection ?? null)
          : undefined;
  const canSubmit = open && name.trim().length > 0 && selection !== null && !create.isPending;

  const submit = () => {
    if (!canSubmit) return;
    create.mutate(
      {
        name: name.trim(),
        description: description.trim() ? description.trim() : null,
        ...(selection ? { selection } : {}),
      },
      {
        onSuccess: (d) => {
          showToast({ kind: "success", title: t.datasets.created(d.name) });
          onClose();
          navigate(`/datasets/${d.dataset_id}`);
        },
        onError: (e) => showToast({ kind: "error", title: errorText(e) }),
      },
    );
  };

  const count =
    source === "filter"
      ? (sources.filter?.total ?? null)
      : source === "selection"
        ? (sources.selection?.count ?? null)
        : source === "collection"
          ? (list.find((c) => c.collection_id === collectionId)?.asset_count ?? null)
          : null;

  return (
    <Dialog
      open={open}
      title={t.datasets.create}
      onClose={onClose}
      style={{ width: 520 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" disabled={!canSubmit} onClick={submit}>
            {t.datasets.create}
          </Button>
        </>
      }
    >
      <form
        className={s.form}
        onSubmit={(e) => {
          e.preventDefault();
          submit();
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
        {available.length > 1 ? (
          <div className={s.row}>
            <span className={s.label}>{t.datasets.fields.source}</span>
            <Segmented
              label={t.datasets.fields.source}
              value={source}
              options={available.map((v) => ({ value: v, label: t.datasets.sources[v] }))}
              onChange={setSource}
            />
          </div>
        ) : null}
        {source === "collection" ? (
          <div className={s.row}>
            <label className={s.label} htmlFor={`${formId}-collection`}>
              {t.datasets.fields.collection}
            </label>
            <select
              id={`${formId}-collection`}
              className={cx(u.select, s.control)}
              value={collectionId}
              onChange={(e) => setCollectionId(e.target.value)}
            >
              <option value="" />
              {list.map((c) => (
                <option key={c.collection_id} value={c.collection_id}>
                  {c.name}
                </option>
              ))}
            </select>
          </div>
        ) : null}
        {count !== null ? (
          <div className={s.row}>
            <span className={s.label}>{t.datasets.fields.source}</span>
            <span className={s.mono} data-source-count="">
              {t.datasets.sourceCount(count)}
            </span>
          </div>
        ) : null}
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}
