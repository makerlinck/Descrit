// 批量操作条：加入集合、运行标注、移出当前集合（位于手动集合时）、移入回收站；回收站中为恢复（plan §4.3）。
import {
  CircleCheck,
  ClipboardCheck,
  Folder,
  FolderMinus,
  FolderPlus,
  RotateCcw,
  Sparkles,
  Trash2,
} from "lucide-react";
import { useMemo, useRef, useState } from "react";
import { useCollections } from "../../api/hooks";
import type { Collection } from "../../api/types";
import { Popover } from "../../components/Popover";
import { Button, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatCount } from "../../lib/format";
import s from "./BatchBar.module.css";

function manualOptions(list: readonly Collection[]): { c: Collection; depth: number }[] {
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

export function BatchBar({
  count,
  total,
  trash,
  inManualCollection,
  busy,
  onAddTo,
  onRemoveFromCollection,
  onTrash,
  onRestore,
  onClear,
  onAnnotate,
  onReviewBatch,
}: {
  count: number;
  total: number;
  trash: boolean;
  inManualCollection: boolean;
  busy: boolean;
  onAddTo: (collectionId: string) => void;
  onRemoveFromCollection: () => void;
  onTrash: () => void;
  onRestore: () => void;
  onClear: () => void;
  onAnnotate: () => void;
  /** 发起抽检（M2b） */
  onReviewBatch: () => void;
}) {
  const collections = useCollections();
  const options = useMemo(() => manualOptions(collections.data ?? []), [collections.data]);
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  if (count === 0) return null;
  return (
    <div className={s.bar} role="toolbar" aria-label={t.selection.batchLabel}>
      <span className={s.count}>
        <CircleCheck className={s.countIcon} aria-hidden="true" />
        <strong>{t.selection.selected(count)}</strong>
        <span className={s.total}>{t.selection.ofTotal(total)}</span>
      </span>
      <span className={s.divider} />
      {trash ? (
        <Button size="sm" variant="ghost" icon={<RotateCcw />} onClick={onRestore} disabled={busy}>
          {t.selection.restore}
        </Button>
      ) : (
        <>
          <Button
            ref={anchor}
            size="sm"
            variant="ghost"
            icon={<FolderPlus />}
            onClick={() => setOpen((v) => !v)}
            disabled={busy}
            aria-expanded={open}
          >
            {t.selection.addToCollection}
          </Button>
          <Popover
            anchor={anchor}
            open={open}
            onClose={() => setOpen(false)}
            placement="top-start"
            label={t.selection.addToCollection}
          >
            <div className={s.menu} role="menu">
              {options.map(({ c, depth }) => (
                <button
                  key={c.collection_id}
                  type="button"
                  role="menuitem"
                  className={u.menuItem}
                  style={{ paddingLeft: 8 + depth * 14 }}
                  onClick={() => {
                    setOpen(false);
                    onAddTo(c.collection_id);
                  }}
                >
                  <Folder />
                  <span className={s.menuName}>{c.name}</span>
                  <span className={u.menuItemMeta}>{formatCount(c.asset_count)}</span>
                </button>
              ))}
            </div>
          </Popover>
          <Button
            size="sm"
            variant="ghost"
            icon={<Sparkles />}
            onClick={onAnnotate}
            disabled={busy}
          >
            {t.selection.runAnnotate}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            icon={<ClipboardCheck />}
            onClick={onReviewBatch}
            disabled={busy}
          >
            {t.batch.create}
          </Button>
          {inManualCollection ? (
            <Button
              size="sm"
              variant="ghost"
              icon={<FolderMinus />}
              onClick={onRemoveFromCollection}
              disabled={busy}
            >
              {t.selection.removeFromCollection}
            </Button>
          ) : null}
          <Button
            size="sm"
            variant="ghost"
            danger
            icon={<Trash2 />}
            kbd="Del"
            onClick={onTrash}
            disabled={busy}
          >
            {t.selection.moveToTrash}
          </Button>
        </>
      )}
      <span className={s.divider} />
      <Button size="sm" variant="ghost" kbd="Esc" onClick={onClear}>
        {t.selection.clear}
      </Button>
    </div>
  );
}
