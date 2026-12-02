// 资源库（S1）：侧栏 · 筛选栏 + 虚拟网格 + 批量操作条 · 检查器；单图视图叠加在上面，
// 关闭后网格的滚动位置与选择保持不变。

import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useLocation, useNavigate } from "react-router";
import { useDatasetMembers } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import {
  registerListViewport,
  useAssetPages,
  useCollectionMembers,
  useCollections,
  useEmptyTrash,
  useLibraryStats,
  useRestoreAssets,
  useTrashAssets,
} from "../../api/hooks";
import { usePaging } from "../../api/paging";
import type { Selection } from "../../api/types";
import { ConfirmDialog } from "../../components/Dialog";
import { LoadMoreError } from "../../components/LoadMoreError";
import { showToast } from "../../components/toast";
import { t } from "../../i18n/zh";
import {
  type AssetDropTarget,
  dragSelection,
  getCurrentDrag,
  setCurrentDrag,
} from "../../lib/dragDrop";
import { toAssetQuery } from "../../lib/filterQuery";
import { formatCount } from "../../lib/format";
import { isModalOpen, isTypingTarget } from "../../lib/keys";
import {
  clearSelection,
  emptySelection,
  isSelected,
  moveLead,
  type SelectionModel,
  selectAll,
  selectedCount,
  toSelection,
} from "../../lib/selection";
import type { CreateDatasetSources } from "../datasets/CreateDatasetDialog";
import { AnnotateDialog } from "./AnnotateDialog";
import { AssetGrid, type GridHandle } from "./AssetGrid";
import { BatchBar } from "./BatchBar";
import { FilterBar, THUMB_MAX, THUMB_MIN } from "./FilterBar";
import { Inspector } from "./Inspector";
import s from "./LibraryPage.module.css";
import { QuickPreview } from "./QuickPreview";
import { Sidebar } from "./Sidebar";
import type { TagFilterHandle } from "./TagFilterInput";
import { useLibraryView } from "./useLibraryView";

// 单图视图（含标注模式）按需加载；资源库显示后空闲时预先加载，
// 第一次打开时不必等待下载
const loadViewer = () => import("../viewer/Viewer");
// 发起抽检的对话框按需加载（与抽检页共用）
const CreateBatchDialog = lazy(() =>
  import("../review/CreateBatchDialog").then((m) => ({ default: m.CreateBatchDialog })),
);

const Viewer = lazy(() => loadViewer().then((m) => ({ default: m.Viewer })));
// 新建数据集的对话框按需加载（与数据集页共用，M3）
const CreateDatasetDialog = lazy(() =>
  import("../datasets/CreateDatasetDialog").then((m) => ({ default: m.CreateDatasetDialog })),
);

function useIdlePreload(load: () => Promise<unknown>) {
  useEffect(() => {
    const w = window as Window & {
      requestIdleCallback?: (cb: () => void, opts?: { timeout: number }) => number;
      cancelIdleCallback?: (id: number) => void;
    };
    if (w.requestIdleCallback) {
      const id = w.requestIdleCallback(() => void load(), { timeout: 3000 });
      return () => w.cancelIdleCallback?.(id);
    }
    const id = setTimeout(() => void load(), 2000);
    return () => clearTimeout(id);
  }, [load]);
}

const THUMB_KEY = "descrit.thumbSize";
const DEFAULT_THUMB = 136;

function readThumbSize(): number {
  try {
    const v = Number(localStorage.getItem(THUMB_KEY));
    if (Number.isFinite(v) && v >= THUMB_MIN && v <= THUMB_MAX) return v;
  } catch {
    // localStorage 不可用时用默认值
  }
  return DEFAULT_THUMB;
}

export function LibraryPage() {
  useIdlePreload(loadViewer);
  const { view, scope, setFilter, setSort, goScope, openAssetId } = useLibraryView();
  const navigate = useNavigate();
  const location = useLocation();
  const collections = useCollections();
  const stats = useLibraryStats();
  const [thumbSize, setThumbSize] = useState(readThumbSize);
  const [selection, setSelection] = useState<SelectionModel>(emptySelection);
  const [previewId, setPreviewId] = useState<string | null>(null);
  const [confirmEmpty, setConfirmEmpty] = useState(false);
  const [annotateSel, setAnnotateSel] = useState<{ selection: Selection; count: number } | null>(
    null,
  );
  const tagInput = useRef<TagFilterHandle>(null);
  const cols = useRef(1);
  const grid = useRef<GridHandle>(null);

  const query = useMemo(() => toAssetQuery(view), [view]);
  const assetFilter = query.filter;
  const queryKey = JSON.stringify(query);
  const pages = useAssetPages(query);
  const { items, total, hasNextPage, isFetchingNextPage } = pages;
  const ids = useMemo(() => items.map((a) => a.asset_id), [items]);

  // 刷新不能接上时按视口深度重拉，并按第一个可见资源恢复滚动位置
  const idsRef = useRef(ids);
  idsRef.current = ids;
  // biome-ignore lint/correctness/useExhaustiveDependencies: 按查询内容登记
  useEffect(
    () =>
      registerListViewport(query, () => {
        const g = grid.current;
        if (!g) return null;
        const { first, last } = g.visibleRange();
        return {
          firstId: idsRef.current[first] ?? null,
          lastIndex: last,
          restore: (id) => {
            const i = idsRef.current.indexOf(id);
            if (i >= 0) grid.current?.scrollToIndexStart(i);
          },
        };
      }),
    [queryKey],
  );

  // 筛选、范围或排序变化时清空选择
  // biome-ignore lint/correctness/useExhaustiveDependencies: 只在查询变化时触发
  useEffect(() => {
    setSelection(emptySelection);
    setPreviewId(null);
  }, [queryKey]);

  const trashMut = useTrashAssets();
  const restoreMut = useRestoreAssets();
  const addMut = useCollectionMembers("add");
  const removeMut = useCollectionMembers("remove");
  const emptyTrash = useEmptyTrash();
  const datasetAdd = useDatasetMembers("add");
  const busy =
    trashMut.isPending ||
    restoreMut.isPending ||
    addMut.isPending ||
    removeMut.isPending ||
    datasetAdd.isPending;

  const currentCollection =
    scope.kind === "collection"
      ? (collections.data ?? []).find((c) => c.collection_id === scope.collectionId)
      : undefined;
  const count = selectedCount(selection, total);
  const loadedSelected = useMemo(
    () => items.filter((a) => isSelected(selection, a.asset_id)),
    [items, selection],
  );
  const singleId =
    count === 1
      ? (loadedSelected[0]?.asset_id ??
        (selection.mode === "ids" ? [...selection.ids][0] : null) ??
        null)
      : null;

  const scopeLabel =
    scope.kind === "trash"
      ? t.library.trash
      : scope.kind === "collection"
        ? (currentCollection?.name ?? "")
        : t.library.allAssets;

  // 翻页与 M2b 的列表相同（usePaging）：请求进行中或上一次翻页失败时不请求，失败后由「重试」恢复
  const paging = usePaging(pages);
  const fetchMore = paging.loadMore;

  // ---------- 批量操作 ----------

  const runBatch = (run: (sel: Selection) => Promise<number>, message: (n: number) => string) => {
    const sel = toSelection(selection, assetFilter);
    if (!sel) return;
    run(sel)
      .then((n) => {
        showToast({ kind: "success", title: message(n) });
        setSelection(clearSelection());
      })
      .catch((e) => showToast({ kind: "error", title: errorText(e) }));
  };

  const doTrash = () =>
    runBatch((sel) => trashMut.mutateAsync(sel), t.selection.countResult.trashed);
  const doRestore = () =>
    runBatch((sel) => restoreMut.mutateAsync(sel), t.selection.countResult.restored);
  const doAdd = (id: string) =>
    runBatch((sel) => addMut.mutateAsync({ id, selection: sel }), t.selection.countResult.added);
  // ---------- 拖放（docs/07 S1）：放置后的提示与批量操作条相同 ----------

  const dragPayload = useCallback(
    (id: string) => dragSelection(selection, id, assetFilter, total),
    [selection, assetFilter, total],
  );

  const dropAssets = (target: AssetDropTarget) => {
    const drag = getCurrentDrag();
    setCurrentDrag(null);
    if (!drag || target.kind === "all") return;
    const run =
      target.kind === "trash"
        ? trashMut.mutateAsync(drag.selection).then(t.selection.countResult.trashed)
        : addMut
            .mutateAsync({ id: target.collectionId, selection: drag.selection })
            .then(t.selection.countResult.added);
    run
      .then((title) => {
        showToast({ kind: "success", title });
        if (drag.fromSelection) setSelection(clearSelection());
      })
      .catch((e) => showToast({ kind: "error", title: errorText(e) }));
  };

  const [batchSel, setBatchSel] = useState<{ selection: Selection; count: number } | null>(null);
  const doReviewBatch = () => {
    const sel = toSelection(selection, assetFilter);
    if (sel) setBatchSel({ selection: sel, count });
  };

  // ---------- 数据集（M3）：从当前选择或当前筛选新建、加入数据集；侧栏集合的菜单中从集合新建 ----------

  const [datasetSources, setDatasetSources] = useState<CreateDatasetSources | null>(null);
  const doCreateDataset = () => {
    const sel = toSelection(selection, assetFilter);
    if (!sel) return;
    setDatasetSources({
      selection: { selection: sel, count },
      filter: { filter: assetFilter, total },
      initial: "selection",
    });
  };
  const doAddToDataset = (datasetId: string, name: string) =>
    runBatch(
      (sel) => datasetAdd.mutateAsync({ id: datasetId, selection: sel }),
      (n) => t.datasets.added(name, n),
    );

  const doAnnotate = () => {
    const sel = toSelection(selection, assetFilter);
    if (sel) setAnnotateSel({ selection: sel, count });
  };
  const doRemove = () => {
    if (scope.kind !== "collection") return;
    runBatch(
      (sel) => removeMut.mutateAsync({ id: scope.collectionId, selection: sel }),
      t.selection.countResult.removed,
    );
  };

  // ---------- 单图视图 ----------

  const openViewer = useCallback(
    (id: string) => {
      const p = new URLSearchParams(location.search);
      p.set("asset", id);
      navigate(`${location.pathname}?${p.toString()}`, { state: { viewerFromLibrary: true } });
    },
    [navigate, location.pathname, location.search],
  );

  const closeViewer = useCallback(() => {
    if ((location.state as { viewerFromLibrary?: boolean } | null)?.viewerFromLibrary) {
      navigate(-1);
    } else {
      const p = new URLSearchParams(location.search);
      p.delete("asset");
      const q = p.toString();
      navigate(`${location.pathname}${q ? `?${q}` : ""}`, { replace: true });
    }
  }, [navigate, location]);

  // 单图视图关闭之后焦点回到网格。不论怎样关闭（Esc、浏览器后退、在未保存提示中丢弃、进入所属集合），
  // 都在 openAssetId 变为空、资源库的 inert 已经去掉之后再聚焦：inert 期间 focus() 不生效。
  // 焦点已经在别处（不是 body）时不抢
  const viewerWasOpen = useRef(!!openAssetId);
  useEffect(() => {
    const open = !!openAssetId;
    if (viewerWasOpen.current && !open) {
      const active = document.activeElement;
      if (!active || active === document.body) grid.current?.focus();
    }
    viewerWasOpen.current = open;
  }, [openAssetId]);

  const switchViewer = useCallback(
    (id: string) => {
      const p = new URLSearchParams(location.search);
      p.set("asset", id);
      navigate(`${location.pathname}?${p.toString()}`, { replace: true, state: location.state });
    },
    [navigate, location],
  );

  // ---------- 键盘 ----------

  const stateRef = useRef({ selection, ids, previewId, count, scope, openAssetId });
  stateRef.current = { selection, ids, previewId, count, scope, openAssetId };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const st = stateRef.current;
      if (st.openAssetId) return; // 单图视图自己处理按键
      if (isTypingTarget(e.target) || (isModalOpen() && !st.previewId)) return;
      const mod = e.ctrlKey || e.metaKey;
      const move = (delta: number) => {
        const next = moveLead(st.selection, st.ids, delta, e.shiftKey);
        setSelection(next);
        const idx = next.lead ? st.ids.indexOf(next.lead) : -1;
        if (idx >= 0) {
          grid.current?.scrollToIndex(idx);
          if (st.previewId && next.lead) setPreviewId(next.lead);
          if (idx >= st.ids.length - cols.current * 2) fetchMore();
        }
      };
      if (st.previewId) {
        if (e.key === " " || e.key === "Escape") {
          e.preventDefault();
          setPreviewId(null);
        } else if (e.key === "ArrowRight" || e.key === "ArrowDown") {
          e.preventDefault();
          move(e.key === "ArrowRight" ? 1 : cols.current);
        } else if (e.key === "ArrowLeft" || e.key === "ArrowUp") {
          e.preventDefault();
          move(e.key === "ArrowLeft" ? -1 : -cols.current);
        }
        return;
      }
      const focusId =
        st.selection.lead ?? st.ids.find((id) => isSelected(st.selection, id)) ?? null;
      // 单键快捷键（Enter、空格、Delete、方向键）只在焦点位于网格（或没有焦点）时生效；
      // 焦点在按钮等控件上时，这些键属于控件本身。Ctrl+A 与 Esc 全局有效
      const target = e.target as Node | null;
      const onGrid =
        target === null || target === document.body || !!grid.current?.contains(target);
      if (!onGrid && !(e.key === "Escape" || ((e.key === "a" || e.key === "A") && mod))) return;
      switch (e.key) {
        case "a":
        case "A":
          if (mod) {
            e.preventDefault();
            setSelection((m) => selectAll(m));
          }
          break;
        case "Escape":
          if (st.count > 0) {
            e.preventDefault();
            setSelection(clearSelection());
          }
          break;
        case "Enter":
          if (focusId && st.count > 0) {
            e.preventDefault();
            openViewer(focusId);
          }
          break;
        case " ":
          if (focusId && st.count > 0) {
            e.preventDefault();
            setPreviewId(focusId);
          }
          break;
        case "ArrowRight":
          e.preventDefault();
          move(1);
          break;
        case "ArrowLeft":
          e.preventDefault();
          move(-1);
          break;
        case "ArrowDown":
          e.preventDefault();
          move(cols.current);
          break;
        case "ArrowUp":
          e.preventDefault();
          move(-cols.current);
          break;
        case "Delete":
        case "Backspace":
          if (st.count > 0 && st.scope.kind !== "trash") {
            e.preventDefault();
            doTrashRef.current();
          }
          break;
        case "/":
          e.preventDefault();
          tagInput.current?.focus();
          break;
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [fetchMore, openViewer]);

  const doTrashRef = useRef(doTrash);
  doTrashRef.current = doTrash;

  const previewAsset = previewId ? items.find((a) => a.asset_id === previewId) : undefined;

  return (
    <div className={s.page}>
      {/* 单图视图盖在资源库上时，被遮住的部分不可交互（Tab、读屏都不进入） */}
      <Sidebar
        scope={scope}
        filter={view.filter}
        onScope={goScope}
        inert={!!openAssetId}
        onDropAssets={dropAssets}
        onCreateDataset={(collectionId) =>
          setDatasetSources({ collection: true, collectionId, initial: "collection" })
        }
      />
      <div className={s.center} inert={!!openAssetId}>
        <FilterBar
          filter={view.filter}
          sort={view.sort}
          total={total}
          loading={pages.isPending}
          thumbSize={thumbSize}
          onFilter={(f) => setFilter(f)}
          onSort={setSort}
          onThumbSize={(n) => {
            setThumbSize(n);
            try {
              localStorage.setItem(THUMB_KEY, String(n));
            } catch {
              // 忽略
            }
          }}
          trash={scope.kind === "trash"}
          onEmptyTrash={() => setConfirmEmpty(true)}
          tagInput={tagInput}
        />
        <div className={s.gridArea}>
          <AssetGrid
            handle={grid}
            items={items}
            total={total}
            hasNextPage={hasNextPage}
            isFetchingNextPage={isFetchingNextPage}
            fetchNextPage={fetchMore}
            thumbSize={thumbSize}
            selection={selection}
            onSelectionChange={setSelection}
            onOpen={openViewer}
            onColumnsChange={(n) => {
              cols.current = n;
            }}
            label={t.library.gridLabel}
            dragPayload={dragPayload}
          />
          {!pages.isPending && total === 0 ? (
            <div className={s.empty}>{t.library.empty}</div>
          ) : null}
          {pages.isError && !pages.isFetchNextPageError ? (
            <div className={s.empty}>{errorText(pages.error)}</div>
          ) : null}
          {paging.failed ? (
            <div className={s.loadMore}>
              <LoadMoreError onRetry={paging.retry} />
            </div>
          ) : null}
          <BatchBar
            count={count}
            total={total}
            trash={scope.kind === "trash"}
            inManualCollection={currentCollection?.kind === "manual"}
            busy={busy}
            onAddTo={doAdd}
            onRemoveFromCollection={doRemove}
            onTrash={doTrash}
            onRestore={doRestore}
            onClear={() => setSelection(clearSelection())}
            onAnnotate={doAnnotate}
            onReviewBatch={doReviewBatch}
            onCreateDataset={doCreateDataset}
            onAddToDataset={doAddToDataset}
          />
        </div>
      </div>
      <Inspector
        inert={!!openAssetId}
        singleId={singleId}
        count={count}
        total={total}
        allMode={selection.mode === "all"}
        loadedSelected={loadedSelected}
        scopeLabel={scopeLabel}
        onSelectAll={() => setSelection((m) => selectAll(m))}
        onClear={() => setSelection(clearSelection())}
        onOpenCollection={(id) => goScope({ kind: "collection", collectionId: id })}
      />
      {openAssetId ? (
        <Suspense fallback={null}>
          <Viewer
            assetId={openAssetId}
            items={items}
            total={total}
            hasNextPage={hasNextPage}
            fetchNextPage={fetchMore}
            queueLabel={scopeLabel}
            onNavigate={switchViewer}
            onClose={closeViewer}
            onOpenCollection={(id) => goScope({ kind: "collection", collectionId: id })}
          />
        </Suspense>
      ) : null}
      {previewAsset ? (
        <QuickPreview asset={previewAsset} onClose={() => setPreviewId(null)} />
      ) : null}
      <AnnotateDialog
        open={annotateSel !== null}
        selection={annotateSel?.selection ?? null}
        count={annotateSel?.count ?? 0}
        onClose={() => setAnnotateSel(null)}
      />
      {batchSel ? (
        <Suspense fallback={null}>
          <CreateBatchDialog
            open
            selection={batchSel.selection}
            count={batchSel.count}
            onClose={() => setBatchSel(null)}
          />
        </Suspense>
      ) : null}
      {datasetSources ? (
        <Suspense fallback={null}>
          <CreateDatasetDialog
            open
            sources={datasetSources}
            onClose={() => setDatasetSources(null)}
          />
        </Suspense>
      ) : null}
      <ConfirmDialog
        open={confirmEmpty}
        title={t.library.emptyTrashConfirmTitle}
        message={t.library.emptyTrashConfirm(stats.data?.trashed ?? total)}
        confirmLabel={t.library.emptyTrash}
        danger
        busy={emptyTrash.isPending}
        onClose={() => setConfirmEmpty(false)}
        onConfirm={() => {
          setConfirmEmpty(false);
          emptyTrash.mutate(undefined, {
            onError: (e) => showToast({ kind: "error", title: errorText(e) }),
          });
        }}
      />
      <span className="visually-hidden" aria-live="polite">
        {count > 0 ? t.selection.selected(count) : formatCount(total)}
      </span>
    </div>
  );
}
