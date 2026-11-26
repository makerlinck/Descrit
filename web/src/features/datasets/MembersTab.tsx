// 成员（plan §4.3）：复用资源库网格（AssetFilter.dataset_id），可以移除选中的成员；加入从资源库的批量操作
// 「加入数据集…」进行。回收站中的成员单独一栏（status=trashed，契约 removeDatasetMembers）。
// 双击打开单图视图：资源库按数据集成员筛选（胶片条为数据集成员，docs/07 S2）。
import { useEffect, useMemo, useRef, useState } from "react";
import { Link, useNavigate } from "react-router";
import { useDatasetMembers } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import { useAssetPages } from "../../api/hooks";
import { usePaging } from "../../api/paging";
import type { AssetFilter, AssetStatus, Dataset } from "../../api/types";
import { LoadMoreError } from "../../components/LoadMoreError";
import p from "../../components/page.module.css";
import { showToast } from "../../components/toast";
import { Button, cx } from "../../components/ui";
import { t } from "../../i18n/zh";
import { libraryPathFor } from "../../lib/filterQuery";
import { formatCount } from "../../lib/format";
import { isTypingTarget } from "../../lib/keys";
import {
  clearSelection,
  emptySelection,
  type SelectionModel,
  selectAll,
  selectedCount,
  toSelection,
} from "../../lib/selection";
import { AssetGrid, type GridHandle } from "../library/AssetGrid";
import bar from "../library/BatchBar.module.css";
import lib from "../library/LibraryPage.module.css";
import s from "./datasets.module.css";

const THUMB = 136;

export function MembersTab({ ds }: { ds: Dataset }) {
  const [status, setStatus] = useState<AssetStatus>("active");
  const filter = useMemo<AssetFilter>(
    () => ({ dataset_id: ds.dataset_id, status }),
    [ds.dataset_id, status],
  );
  const query = useMemo(() => ({ filter, sort: "imported_desc" as const, limit: 200 }), [filter]);
  const pages = useAssetPages(query);
  const paging = usePaging(pages);
  const [selection, setSelection] = useState<SelectionModel>(emptySelection);
  const grid = useRef<GridHandle>(null);
  const navigate = useNavigate();
  const remove = useDatasetMembers("remove");
  const count = selectedCount(selection, pages.total);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 换一栏时清空选择
  useEffect(() => setSelection(emptySelection), [status]);

  const doRemove = () => {
    const sel = toSelection(selection, filter);
    if (!sel) return;
    remove.mutate(
      { id: ds.dataset_id, selection: sel },
      {
        onSuccess: (n) => {
          showToast({ kind: "success", title: t.datasets.members.removed(n) });
          setSelection(clearSelection());
        },
        onError: (e) => showToast({ kind: "error", title: errorText(e) }),
      },
    );
  };

  const libFilter: AssetFilter = status === "trashed" ? filter : { dataset_id: ds.dataset_id };
  const open = (assetId: string) => {
    const path = libraryPathFor(libFilter);
    navigate(`${path}${path.includes("?") ? "&" : "?"}asset=${assetId}`);
  };

  return (
    <div
      className={p.main}
      style={{ position: "relative" }}
      onKeyDown={(e) => {
        if (isTypingTarget(e.target)) return;
        if ((e.key === "a" || e.key === "A") && (e.ctrlKey || e.metaKey)) {
          e.preventDefault();
          setSelection((m) => selectAll(m));
        } else if (e.key === "Escape" && count > 0) {
          e.preventDefault();
          setSelection(clearSelection());
        }
      }}
    >
      <div className={p.toolbar}>
        <div className={p.tabs} role="tablist" aria-label={t.datasets.detailTabs.members}>
          {(["active", "trashed"] as const).map((k) => (
            <button
              key={k}
              type="button"
              role="tab"
              aria-selected={k === status}
              className={cx(p.tab, k === status && p.tabActive)}
              onClick={() => setStatus(k)}
            >
              {t.datasets.members[k]}
              <span className={p.count}>
                {formatCount(k === "active" ? ds.member_count : ds.trashed_member_count)}
              </span>
            </button>
          ))}
        </div>
        <span className={p.spacer} />
        <Link className={s.link} to={libraryPathFor(libFilter)}>
          {t.datasets.members.openInLibrary}
        </Link>
      </div>
      <div className={lib.gridArea}>
        <AssetGrid
          handle={grid}
          items={pages.items}
          total={pages.total}
          hasNextPage={pages.hasNextPage}
          isFetchingNextPage={pages.isFetchingNextPage}
          fetchNextPage={paging.loadMore}
          thumbSize={THUMB}
          selection={selection}
          onSelectionChange={setSelection}
          onOpen={open}
          label={t.datasets.members.gridLabel}
        />
        {pages.isError && !pages.isFetchNextPageError ? (
          <div className={lib.empty}>{errorText(pages.error)}</div>
        ) : null}
        {paging.failed ? (
          <div className={lib.loadMore}>
            <LoadMoreError onRetry={paging.retry} />
          </div>
        ) : null}
        {count > 0 ? (
          <div className={bar.bar} role="toolbar" aria-label={t.selection.batchLabel}>
            <span className={bar.count}>
              <strong>{t.selection.selected(count)}</strong>
              <span className={bar.total}>{t.selection.ofTotal(pages.total)}</span>
            </span>
            <span className={bar.divider} />
            <Button size="sm" variant="ghost" danger disabled={remove.isPending} onClick={doRemove}>
              {t.datasets.members.remove}
            </Button>
            <span className={bar.divider} />
            <Button
              size="sm"
              variant="ghost"
              kbd="Esc"
              onClick={() => setSelection(clearSelection())}
            >
              {t.selection.clear}
            </Button>
          </div>
        ) : null}
      </div>
    </div>
  );
}
