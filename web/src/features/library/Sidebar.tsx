// 资源库侧栏：快捷筛选、手动集合树、智能集合、回收站（docs/07 S1，plan §4.3）。
import {
  ChevronDown,
  ChevronRight,
  Folder,
  FolderOpen,
  Funnel,
  Images,
  Lock,
  MoreHorizontal,
  Plus,
  Trash2,
} from "lucide-react";
import {
  type DragEvent,
  type ReactNode,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { errorText } from "../../api/errorText";
import {
  useCollections,
  useCreateCollection,
  useDeleteCollection,
  useLibraryStats,
  usePatchCollection,
} from "../../api/hooks";
import { type Collection, REVIEW_STATES, type ReviewState } from "../../api/types";
import { ConfirmDialog } from "../../components/Dialog";
import { Popover } from "../../components/Popover";
import { showToast } from "../../components/toast";
import { cx, IconButton, IssueDot, StateDot, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import {
  ASSET_DRAG_TYPE,
  type AssetDropTarget,
  canDropAssets,
  getCurrentDrag,
  subscribeDrag,
} from "../../lib/dragDrop";
import {
  emptyFilter,
  filterConditions,
  type LibraryFilter,
  type LibraryScope,
} from "../../lib/filterQuery";
import { formatCount } from "../../lib/format";
import s from "./Sidebar.module.css";

const DRAG_TYPE = "application/x-descrit-collection";

type Editing =
  | { mode: "rename"; id: string }
  | { mode: "create"; kind: Collection["kind"]; parentId: string | null }
  | null;

interface TreeNode {
  c: Collection;
  children: TreeNode[];
}

function buildTree(list: readonly Collection[]): TreeNode[] {
  const manual = list.filter((c) => c.kind === "manual");
  const ids = new Set(manual.map((c) => c.collection_id));
  const children = new Map<string | null, Collection[]>();
  for (const c of manual) {
    const parent = c.parent_id && ids.has(c.parent_id) ? c.parent_id : null;
    const arr = children.get(parent) ?? [];
    arr.push(c);
    children.set(parent, arr);
  }
  const byName = (a: Collection, b: Collection) => a.name.localeCompare(b.name, "zh-CN");
  const build = (parent: string | null, seen: Set<string>): TreeNode[] =>
    (children.get(parent) ?? [])
      .slice()
      .sort(byName)
      .filter((c) => !seen.has(c.collection_id))
      .map((c) => {
        const next = new Set(seen);
        next.add(c.collection_id);
        return { c, children: build(c.collection_id, next) };
      });
  return build(null, new Set());
}

function descendants(list: readonly Collection[], id: string): Set<string> {
  const out = new Set<string>();
  const walk = (pid: string) => {
    for (const c of list) {
      if (c.parent_id === pid && !out.has(c.collection_id)) {
        out.add(c.collection_id);
        walk(c.collection_id);
      }
    }
  };
  walk(id);
  return out;
}

function NameInput({
  initial,
  onCommit,
  onCancel,
}: {
  initial: string;
  onCommit: (name: string) => void;
  onCancel: () => void;
}) {
  const [value, setValue] = useState(initial);
  const done = useRef(false);
  const commit = () => {
    if (done.current) return;
    done.current = true;
    const name = value.trim().slice(0, 120);
    if (name && name !== initial) onCommit(name);
    else onCancel();
  };
  return (
    <input
      className={cx(u.input, s.nameInput)}
      aria-label={t.library.collectionNameLabel}
      // biome-ignore lint/a11y/noAutofocus: 新建或重命名时直接进入输入
      autoFocus
      value={value}
      maxLength={120}
      onChange={(e) => setValue(e.target.value)}
      onFocus={(e) => e.currentTarget.select()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") commit();
        else if (e.key === "Escape") {
          done.current = true;
          onCancel();
        }
      }}
      onBlur={commit}
    />
  );
}

function RowMenu({ children }: { children: (close: () => void) => ReactNode }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  return (
    <>
      <IconButton
        ref={anchor}
        size="sm"
        label={t.library.collectionActions}
        className={cx(s.rowMenuButton, open && s.rowMenuOpen)}
        onClick={(e) => {
          e.stopPropagation();
          setOpen((v) => !v);
        }}
      >
        <MoreHorizontal />
      </IconButton>
      <Popover
        anchor={anchor}
        open={open}
        onClose={() => setOpen(false)}
        label={t.library.collectionActions}
      >
        <div className={u.menu} role="menu">
          {children(() => setOpen(false))}
        </div>
      </Popover>
    </>
  );
}

function MenuItem({
  onClick,
  children,
  danger,
}: {
  onClick: () => void;
  children: ReactNode;
  danger?: boolean;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      className={cx(u.menuItem, danger && s.danger)}
      onClick={onClick}
    >
      {children}
    </button>
  );
}

export function Sidebar({
  scope,
  filter,
  onScope,
  inert,
  onDropAssets,
  onCreateDataset,
}: {
  scope: LibraryScope;
  filter: LibraryFilter;
  onScope: (scope: LibraryScope, filter?: LibraryFilter) => void;
  /** 单图视图盖在资源库上时不可交互（Tab 不进入被遮住的侧栏） */
  inert?: boolean;
  /** 把拖动的资源放到手动集合或回收站（docs/07 S1） */
  onDropAssets?: (target: AssetDropTarget) => void;
  /** 以该集合的资源新建数据集（docs/07 S1，M3） */
  onCreateDataset?: (collectionId: string) => void;
}) {
  const stats = useLibraryStats();
  const collections = useCollections();
  const create = useCreateCollection();
  const patch = usePatchCollection();
  const remove = useDeleteCollection();
  const [editing, setEditing] = useState<Editing>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [confirmDelete, setConfirmDelete] = useState<Collection | null>(null);
  const [dropTarget, setDropTarget] = useState<string | null>(null);
  const dragging = useRef<string | null>(null);
  // 正在拖动资源：可以放置的目标高亮
  const assetDrag = useSyncExternalStore(subscribeDrag, getCurrentDrag, getCurrentDrag);

  const list = collections.data ?? [];
  const tree = useMemo(() => buildTree(list), [list]);
  const smart = useMemo(
    () =>
      list.filter((c) => c.kind === "smart").sort((a, b) => a.name.localeCompare(b.name, "zh-CN")),
    [list],
  );
  const activeId = scope.kind === "collection" ? scope.collectionId : null;
  const conditions = filterConditions(filter);
  const hasConditions = Object.keys(conditions).length > 0;
  const onError = (e: unknown) => showToast({ kind: "error", title: errorText(e) });

  const quickActive = (state: ReviewState | null) => {
    if (scope.kind !== "all") return false;
    if (state === null) return !hasConditions;
    return (
      filter.reviewStates.length === 1 &&
      filter.reviewStates[0] === state &&
      Object.keys(conditions).length === 1
    );
  };
  const pendingActive =
    scope.kind === "all" &&
    conditions.has_pending_proposals === true &&
    Object.keys(conditions).length === 1;
  const issuesActive =
    scope.kind === "all" && conditions.has_issues === true && Object.keys(conditions).length === 1;

  const commitCreate = (name: string, kind: Collection["kind"], parentId: string | null) => {
    setEditing(null);
    if (kind === "smart") {
      const saved = { ...conditions };
      if (scope.kind === "collection") saved.collection_id = scope.collectionId;
      create.mutate(
        { name, kind: "smart", parent_id: null, filter: saved },
        {
          onSuccess: (c) =>
            onScope({ kind: "collection", collectionId: c.collection_id }, emptyFilter),
          onError,
        },
      );
    } else {
      create.mutate(
        { name, kind: "manual", parent_id: parentId },
        {
          onSuccess: () => {
            if (parentId) {
              setCollapsed((prev) => {
                const next = new Set(prev);
                next.delete(parentId);
                return next;
              });
            }
          },
          onError,
        },
      );
    }
  };

  const moveTo = (id: string, parentId: string | null) => {
    patch.mutate({ id, patch: { parent_id: parentId } }, { onError });
  };

  const dragProps = (c: Collection) => ({
    draggable: editing === null,
    onDragStart: (e: DragEvent) => {
      dragging.current = c.collection_id;
      e.dataTransfer.setData(DRAG_TYPE, c.collection_id);
      e.dataTransfer.effectAllowed = "move";
    },
    onDragEnd: () => {
      dragging.current = null;
      setDropTarget(null);
    },
  });

  const canDropOn = (targetId: string | null): boolean => {
    const src = dragging.current;
    if (!src) return false;
    if (targetId === null) return list.find((c) => c.collection_id === src)?.parent_id !== null;
    if (targetId === src) return false;
    return !descendants(list, src).has(targetId);
  };

  /** 资源的放置目标：可以放置时 preventDefault 并高亮，不可放置的不响应（dropEffect 为 none） */
  const assetDropProps = (key: string, target: AssetDropTarget) => ({
    onDragOver: (e: DragEvent) => {
      if (!e.dataTransfer.types.includes(ASSET_DRAG_TYPE)) return false;
      if (!canDropAssets(target, scope)) {
        e.dataTransfer.dropEffect = "none";
        return true;
      }
      e.preventDefault();
      e.dataTransfer.dropEffect = target.kind === "trash" ? "move" : "copy";
      setDropTarget(key);
      return true;
    },
    onDrop: (e: DragEvent) => {
      if (!e.dataTransfer.types.includes(ASSET_DRAG_TYPE)) return false;
      setDropTarget(null);
      if (canDropAssets(target, scope)) {
        e.preventDefault();
        onDropAssets?.(target);
      }
      return true;
    },
  });
  const canAssetDrop = (target: AssetDropTarget) =>
    assetDrag !== null && canDropAssets(target, scope);

  const dropProps = (targetId: string | null) => ({
    onDragOver: (e: DragEvent) => {
      const c = targetId ? list.find((x) => x.collection_id === targetId) : undefined;
      if (
        c &&
        assetDropProps(c.collection_id, {
          kind: "collection",
          collectionId: c.collection_id,
          collectionKind: c.kind,
        }).onDragOver(e)
      ) {
        return;
      }
      if (!e.dataTransfer.types.includes(DRAG_TYPE) || !canDropOn(targetId)) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = "move";
      setDropTarget(targetId ?? "root");
    },
    onDragLeave: () => setDropTarget((cur) => (cur === (targetId ?? "root") ? null : cur)),
    onDrop: (e: DragEvent) => {
      const c = targetId ? list.find((x) => x.collection_id === targetId) : undefined;
      if (
        c &&
        assetDropProps(c.collection_id, {
          kind: "collection",
          collectionId: c.collection_id,
          collectionKind: c.kind,
        }).onDrop(e)
      ) {
        return;
      }
      const src = e.dataTransfer.getData(DRAG_TYPE);
      setDropTarget(null);
      if (!src || !canDropOn(targetId)) return;
      e.preventDefault();
      moveTo(src, targetId);
    },
  });

  const renderNode = (node: TreeNode, depth: number): ReactNode => {
    const c = node.c;
    const isOpen = !collapsed.has(c.collection_id);
    const isEditing = editing?.mode === "rename" && editing.id === c.collection_id;
    const creatingChild =
      editing?.mode === "create" &&
      editing.kind === "manual" &&
      editing.parentId === c.collection_id;
    return (
      <li key={c.collection_id}>
        <div
          className={cx(
            s.row,
            activeId === c.collection_id && s.active,
            dropTarget === c.collection_id && s.dropTarget,
            canAssetDrop({
              kind: "collection",
              collectionId: c.collection_id,
              collectionKind: c.kind,
            }) && s.dropCandidate,
          )}
          style={{ paddingLeft: 8 + depth * 14 }}
          {...dragProps(c)}
          {...dropProps(c.collection_id)}
        >
          {node.children.length > 0 ? (
            <button
              type="button"
              className={s.twisty}
              aria-label={c.name}
              aria-expanded={isOpen}
              onClick={() =>
                setCollapsed((prev) => {
                  const next = new Set(prev);
                  if (next.has(c.collection_id)) next.delete(c.collection_id);
                  else next.add(c.collection_id);
                  return next;
                })
              }
            >
              {isOpen ? <ChevronDown /> : <ChevronRight />}
            </button>
          ) : (
            <span className={s.twistySpacer} />
          )}
          {isEditing ? (
            <NameInput
              initial={c.name}
              onCancel={() => setEditing(null)}
              onCommit={(name) => {
                setEditing(null);
                patch.mutate({ id: c.collection_id, patch: { name } }, { onError });
              }}
            />
          ) : (
            <button
              type="button"
              className={s.rowButton}
              aria-current={activeId === c.collection_id ? "page" : undefined}
              onClick={() =>
                onScope({ kind: "collection", collectionId: c.collection_id }, emptyFilter)
              }
              onDoubleClick={() => setEditing({ mode: "rename", id: c.collection_id })}
            >
              {activeId === c.collection_id ? (
                <FolderOpen className={s.icon} />
              ) : (
                <Folder className={s.icon} />
              )}
              <span className={s.name}>{c.name}</span>
              <span className={s.count}>{formatCount(c.asset_count)}</span>
            </button>
          )}
          {!isEditing ? (
            <RowMenu>
              {(close) => (
                <>
                  <MenuItem
                    onClick={() => {
                      close();
                      setEditing({ mode: "create", kind: "manual", parentId: c.collection_id });
                    }}
                  >
                    {t.library.newChildCollection}
                  </MenuItem>
                  <MenuItem
                    onClick={() => {
                      close();
                      setEditing({ mode: "rename", id: c.collection_id });
                    }}
                  >
                    {t.common.rename}
                  </MenuItem>
                  {onCreateDataset ? (
                    <MenuItem
                      onClick={() => {
                        close();
                        onCreateDataset(c.collection_id);
                      }}
                    >
                      {t.selection.createDataset}
                    </MenuItem>
                  ) : null}
                  {c.parent_id ? (
                    <MenuItem
                      onClick={() => {
                        close();
                        moveTo(c.collection_id, null);
                      }}
                    >
                      {t.library.moveToRoot}
                    </MenuItem>
                  ) : null}
                  <div className={u.menuSeparator} />
                  <MenuItem
                    danger
                    onClick={() => {
                      close();
                      setConfirmDelete(c);
                    }}
                  >
                    {t.library.deleteCollection}
                  </MenuItem>
                </>
              )}
            </RowMenu>
          ) : null}
        </div>
        {isOpen && (node.children.length > 0 || creatingChild) ? (
          <ul className={s.list}>
            {creatingChild ? (
              <li className={s.row} style={{ paddingLeft: 8 + (depth + 1) * 14 }}>
                <span className={s.twistySpacer} />
                <NameInput
                  initial={t.library.defaultCollectionName}
                  onCancel={() => setEditing(null)}
                  onCommit={(name) => commitCreate(name, "manual", c.collection_id)}
                />
              </li>
            ) : null}
            {node.children.map((child) => renderNode(child, depth + 1))}
          </ul>
        ) : null}
      </li>
    );
  };

  const st = stats.data;
  return (
    <aside className={s.sidebar} inert={inert}>
      <div className={s.scroll}>
        <section className={s.section}>
          <h3 className={s.sectionTitle}>{t.library.quickFilters}</h3>
          <ul className={s.list}>
            <li>
              <button
                type="button"
                className={cx(s.row, s.rowButton, quickActive(null) && s.active)}
                onClick={() => onScope({ kind: "all" }, emptyFilter)}
              >
                <Images className={s.icon} />
                <span className={s.name}>{t.library.allAssets}</span>
                <span className={s.count}>{st ? formatCount(st.active) : ""}</span>
              </button>
            </li>
            {REVIEW_STATES.filter(
              // derived、sampled 计数为 0 时不显示（plan §4.3）
              (state) =>
                !(state === "derived" || state === "sampled") ||
                (st?.by_review_state[state] ?? 0) > 0,
            ).map((state) => (
              <li key={state}>
                <button
                  type="button"
                  className={cx(s.row, s.rowButton, quickActive(state) && s.active)}
                  onClick={() =>
                    onScope({ kind: "all" }, { ...emptyFilter, reviewStates: [state] })
                  }
                >
                  <span className={s.dotSlot}>
                    <StateDot state={state} />
                  </span>
                  <span className={cx(s.name, s.mono)}>
                    {t.library.reviewState[state]}
                    {state === "draft" && st && st.draft_protected > 0 ? (
                      <span className={s.lockCount} title={t.library.protectedLabel}>
                        <Lock aria-hidden="true" />
                        {formatCount(st.draft_protected)}
                      </span>
                    ) : null}
                  </span>
                  <span className={s.count}>
                    {st ? formatCount(st.by_review_state[state]) : ""}
                  </span>
                </button>
              </li>
            ))}
            <li>
              <button
                type="button"
                className={cx(s.row, s.rowButton, pendingActive && s.active)}
                onClick={() =>
                  onScope({ kind: "all" }, { ...emptyFilter, hasPendingProposals: true })
                }
              >
                <span className={s.dotSlot}>
                  <span className={s.pendingIcon} aria-hidden="true" />
                </span>
                <span className={s.name}>{t.library.pendingProposals}</span>
                <span className={s.count}>{st ? formatCount(st.with_pending_proposals) : ""}</span>
              </button>
            </li>
            <li>
              <button
                type="button"
                className={cx(s.row, s.rowButton, issuesActive && s.active)}
                onClick={() => onScope({ kind: "all" }, { ...emptyFilter, hasIssues: true })}
              >
                <span className={s.dotSlot}>
                  <IssueDot count={1} />
                </span>
                <span className={s.name}>{t.library.hasIssues}</span>
                <span className={s.count}>{st ? formatCount(st.with_issues) : ""}</span>
              </button>
            </li>
          </ul>
        </section>

        <section className={s.section}>
          <div
            className={cx(s.sectionHeader, dropTarget === "root" && s.dropTarget)}
            {...dropProps(null)}
          >
            <h3 className={s.sectionTitle}>{t.library.manualCollections}</h3>
            <IconButton
              size="sm"
              label={t.library.newCollection}
              onClick={() => setEditing({ mode: "create", kind: "manual", parentId: null })}
            >
              <Plus />
            </IconButton>
          </div>
          <ul className={s.list}>
            {editing?.mode === "create" &&
            editing.kind === "manual" &&
            editing.parentId === null ? (
              <li className={s.row}>
                <span className={s.twistySpacer} />
                <NameInput
                  initial={t.library.defaultCollectionName}
                  onCancel={() => setEditing(null)}
                  onCommit={(name) => commitCreate(name, "manual", null)}
                />
              </li>
            ) : null}
            {tree.map((n) => renderNode(n, 0))}
          </ul>
        </section>

        <section className={s.section}>
          <div className={s.sectionHeader}>
            <h3 className={s.sectionTitle}>{t.library.smartCollections}</h3>
            <IconButton
              size="sm"
              label={t.library.newSmartCollection}
              disabled={!hasConditions || scope.kind === "trash"}
              onClick={() => setEditing({ mode: "create", kind: "smart", parentId: null })}
            >
              <Plus />
            </IconButton>
          </div>
          <ul className={s.list}>
            {editing?.mode === "create" && editing.kind === "smart" ? (
              <li className={s.row}>
                <span className={s.twistySpacer} />
                <NameInput
                  initial={t.library.defaultSmartName}
                  onCancel={() => setEditing(null)}
                  onCommit={(name) => commitCreate(name, "smart", null)}
                />
              </li>
            ) : null}
            {smart.map((c) => {
              const isEditing = editing?.mode === "rename" && editing.id === c.collection_id;
              return (
                <li key={c.collection_id}>
                  <div className={cx(s.row, activeId === c.collection_id && s.active)}>
                    <span className={s.twistySpacer} />
                    {isEditing ? (
                      <NameInput
                        initial={c.name}
                        onCancel={() => setEditing(null)}
                        onCommit={(name) => {
                          setEditing(null);
                          patch.mutate({ id: c.collection_id, patch: { name } }, { onError });
                        }}
                      />
                    ) : (
                      <button
                        type="button"
                        className={s.rowButton}
                        aria-current={activeId === c.collection_id ? "page" : undefined}
                        onClick={() =>
                          onScope(
                            { kind: "collection", collectionId: c.collection_id },
                            emptyFilter,
                          )
                        }
                        onDoubleClick={() => setEditing({ mode: "rename", id: c.collection_id })}
                      >
                        <Funnel className={s.icon} />
                        <span className={s.name}>{c.name}</span>
                        <span className={s.count}>{formatCount(c.asset_count)}</span>
                      </button>
                    )}
                    {!isEditing ? (
                      <RowMenu>
                        {(close) => (
                          <>
                            <MenuItem
                              onClick={() => {
                                close();
                                setEditing({ mode: "rename", id: c.collection_id });
                              }}
                            >
                              {t.common.rename}
                            </MenuItem>
                            {onCreateDataset ? (
                              <MenuItem
                                onClick={() => {
                                  close();
                                  onCreateDataset(c.collection_id);
                                }}
                              >
                                {t.selection.createDataset}
                              </MenuItem>
                            ) : null}
                            {activeId === c.collection_id && hasConditions ? (
                              <MenuItem
                                onClick={() => {
                                  close();
                                  patch.mutate(
                                    {
                                      id: c.collection_id,
                                      patch: { filter: { ...(c.filter ?? {}), ...conditions } },
                                    },
                                    { onSuccess: () => onScope(scope, emptyFilter), onError },
                                  );
                                }}
                              >
                                {t.library.updateSmartFilter}
                              </MenuItem>
                            ) : null}
                            <div className={u.menuSeparator} />
                            <MenuItem
                              danger
                              onClick={() => {
                                close();
                                setConfirmDelete(c);
                              }}
                            >
                              {t.library.deleteCollection}
                            </MenuItem>
                          </>
                        )}
                      </RowMenu>
                    ) : null}
                  </div>
                </li>
              );
            })}
          </ul>
        </section>
      </div>

      <button
        type="button"
        className={cx(
          s.row,
          s.rowButton,
          s.trash,
          scope.kind === "trash" && s.active,
          dropTarget === "trash" && s.dropTarget,
          canAssetDrop({ kind: "trash" }) && s.dropCandidate,
        )}
        onClick={() => onScope({ kind: "trash" }, emptyFilter)}
        onDragOver={(e) => {
          assetDropProps("trash", { kind: "trash" }).onDragOver(e);
        }}
        onDragLeave={() => setDropTarget((cur) => (cur === "trash" ? null : cur))}
        onDrop={(e) => {
          assetDropProps("trash", { kind: "trash" }).onDrop(e);
        }}
      >
        <Trash2 className={s.icon} />
        <span className={s.name}>{t.library.trash}</span>
        <span className={s.count}>{st ? formatCount(st.trashed) : ""}</span>
      </button>

      <ConfirmDialog
        open={confirmDelete !== null}
        title={t.library.deleteCollection}
        message={
          confirmDelete
            ? t.library.deleteCollectionConfirm(
                confirmDelete.name,
                descendants(list, confirmDelete.collection_id).size,
              )
            : ""
        }
        confirmLabel={t.common.delete}
        danger
        busy={remove.isPending}
        onClose={() => setConfirmDelete(null)}
        onConfirm={() => {
          const c = confirmDelete;
          setConfirmDelete(null);
          if (!c) return;
          remove.mutate(c.collection_id, {
            onSuccess: () => {
              const gone = descendants(list, c.collection_id);
              gone.add(c.collection_id);
              if (activeId && gone.has(activeId)) onScope({ kind: "all" }, emptyFilter);
            },
            onError,
          });
        }}
      />
    </aside>
  );
}
