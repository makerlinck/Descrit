// 资源网格：按行虚拟化（TanStack Virtual），滚动到已加载内容末尾时才请求下一页（游标分页）。
// 支持单击、Ctrl/⌘ 加选、Shift 范围选、框选、双击打开。框选按几何位置计算，不依赖 DOM，因此对虚拟化有效。
import { observeElementRect, useVirtualizer, type Virtualizer } from "@tanstack/react-virtual";
import { Check, GitBranch } from "lucide-react";
import {
  memo,
  type PointerEvent as ReactPointerEvent,
  type Ref,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import { thumbUrl } from "../../api/client";
import type { AssetSummary } from "../../api/types";
import { cx, IssueDot, StateDot } from "../../components/ui";
import { t } from "../../i18n/zh";
import {
  type AssetDrag,
  dragTransferData,
  setCurrentDrag,
  supportsDownloadUrl,
} from "../../lib/dragDrop";
import { formatCount, formatDimensions, formatMime } from "../../lib/format";
import { boxSelect, clickSelect, isSelected, type SelectionModel } from "../../lib/selection";
import s from "./AssetGrid.module.css";

export const GRID_PADDING = 24;
export const GRID_GAP = 12;
export const CAPTION_HEIGHT = 32;
/** 末尾留给批量操作条的空间 */
const BOTTOM_SPACE = 88;
/** 距离已加载内容末尾多少行时请求下一页 */
const PREFETCH_ROWS = 4;
/** jsdom 等没有布局的环境中使用的尺寸 */
const FALLBACK_RECT = { width: 1200, height: 800 };

export interface GridHandle {
  scrollToIndex: (index: number) => void;
  /** 滚动到让第 index 项所在的行位于顶部 */
  scrollToIndexStart: (index: number) => void;
  /** 视口中可见的第一项与最后一项（按位置计算，不依赖 DOM） */
  visibleRange: () => { first: number; last: number };
  focus: () => void;
  getScrollTop: () => number;
  /** 节点是否在网格内（用于判断按键是否来自网格） */
  contains: (node: Node | null) => boolean;
}

export interface AssetGridProps {
  items: readonly AssetSummary[];
  total: number;
  hasNextPage: boolean;
  isFetchingNextPage: boolean;
  fetchNextPage: () => void;
  thumbSize: number;
  selection: SelectionModel;
  onSelectionChange: (m: SelectionModel) => void;
  onOpen: (id: string) => void;
  onColumnsChange?: (cols: number) => void;
  handle?: Ref<GridHandle>;
  label: string;
  /** 在卡片上按住拖动：解析为 Selection（docs/07 S1）；不提供时卡片不能拖动 */
  dragPayload?: (assetId: string) => AssetDrag;
}

/** 拖动图像：最多三张缩略图叠放，右上角为张数（放在视口之外，截取后移除） */
function dragImage(imgs: readonly HTMLImageElement[], count: number): HTMLElement {
  const box = document.createElement("div");
  box.className = s.dragImage ?? "";
  imgs.slice(0, 3).forEach((img, i) => {
    const c = img.cloneNode() as HTMLImageElement;
    c.className = s.dragThumb ?? "";
    c.style.transform = `translate(${i * 6}px, ${i * 6}px)`;
    box.append(c);
  });
  const badge = document.createElement("span");
  badge.className = s.dragCount ?? "";
  badge.textContent = formatCount(count);
  box.append(badge);
  document.body.append(box);
  return box;
}

export function gridColumns(width: number, size: number): number {
  return Math.max(1, Math.floor((width - 2 * GRID_PADDING + GRID_GAP) / (size + GRID_GAP)));
}

interface Marquee {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
  additive: boolean;
  base: SelectionModel;
  moved: boolean;
}

const Card = memo(function Card({
  asset,
  index,
  size,
  selected,
  lead,
}: {
  asset: AssetSummary;
  index: number;
  size: number;
  selected: boolean;
  lead: boolean;
}) {
  const hiRes = size * (globalThis.devicePixelRatio || 1) > 256;
  return (
    <div
      className={cx(s.card, selected && s.selected, lead && s.lead)}
      role="option"
      aria-selected={selected}
      tabIndex={-1}
      draggable
      data-asset-index={index}
      data-asset-id={asset.asset_id}
      style={{ width: size }}
    >
      <div className={s.thumb} style={{ height: size }}>
        <img
          src={thumbUrl(asset.asset_id, hiRes ? 512 : 256)}
          alt=""
          loading="lazy"
          decoding="async"
          draggable={false}
        />
        <span className={s.hoverInfo}>
          <span>
            {formatDimensions(asset.width, asset.height)} · {formatMime(asset.mime)}
          </span>
          {asset.tags_preview.length > 0 ? (
            <span className={s.hoverTags}>
              {t.library.hoverTags(asset.tags_preview, asset.tag_count - asset.tags_preview.length)}
            </span>
          ) : null}
        </span>
        {selected ? (
          <span className={s.check} aria-hidden="true">
            <Check />
          </span>
        ) : null}
        {asset.issue_count > 0 ? (
          <span className={s.issue}>
            <IssueDot count={asset.issue_count} />
          </span>
        ) : null}
        {asset.origin === "derived" ? (
          <span className={s.derived}>
            <GitBranch aria-hidden="true" />
            {t.library.derivedBadge}
          </span>
        ) : null}
      </div>
      <div className={s.caption}>
        <StateDot state={asset.review_state} small locked={asset.protected} />
        <span className={s.title} title={asset.title}>
          {asset.title}
        </span>
        <span className={s.revision}>{t.library.revision(asset.revision)}</span>
      </div>
    </div>
  );
});

export function AssetGrid({
  items,
  total,
  hasNextPage,
  isFetchingNextPage,
  fetchNextPage,
  thumbSize,
  selection,
  onSelectionChange,
  onOpen,
  onColumnsChange,
  handle,
  label,
  dragPayload,
}: AssetGridProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(FALLBACK_RECT.width);
  const cols = gridColumns(width, thumbSize);
  const rowHeight = thumbSize + CAPTION_HEIGHT + GRID_GAP;
  const loadedRows = Math.ceil(items.length / cols);
  const rowCount = hasNextPage ? loadedRows + 1 : loadedRows;
  const ids = useMemo(() => items.map((a) => a.asset_id), [items]);

  useEffect(() => onColumnsChange?.(cols), [cols, onColumnsChange]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const update = () => {
      if (el.clientWidth > 0) setWidth(el.clientWidth);
    };
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const virtualizer = useVirtualizer({
    count: rowCount,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => rowHeight,
    overscan: 3,
    paddingStart: GRID_PADDING,
    paddingEnd: BOTTOM_SPACE,
    initialRect: FALLBACK_RECT,
    observeElementRect: (instance: Virtualizer<HTMLDivElement, Element>, cb) =>
      observeElementRect(instance, (rect) =>
        cb(rect.width > 0 && rect.height > 0 ? rect : FALLBACK_RECT),
      ),
  });

  // 行高随缩略图尺寸变化
  // biome-ignore lint/correctness/useExhaustiveDependencies: rowHeight 变化时重新测量
  useEffect(() => {
    virtualizer.measure();
  }, [virtualizer, rowHeight]);

  const virtualRows = virtualizer.getVirtualItems();
  const lastVisible =
    virtualRows.length > 0 ? (virtualRows[virtualRows.length - 1]?.index ?? 0) : 0;

  // 只按需请求下一页
  useEffect(() => {
    if (hasNextPage && !isFetchingNextPage && lastVisible >= loadedRows - PREFETCH_ROWS) {
      fetchNextPage();
    }
  }, [hasNextPage, isFetchingNextPage, lastVisible, loadedRows, fetchNextPage]);

  useImperativeHandle(
    handle,
    () => ({
      scrollToIndex: (index: number) => {
        virtualizer.scrollToIndex(Math.floor(index / cols), { align: "auto" });
      },
      scrollToIndexStart: (index: number) => {
        // 直接按行高计算：刚替换列表数据时虚拟列表的总高度可能还没更新，scrollToIndex 会被截到旧的高度
        const el = scrollRef.current;
        if (el) el.scrollTop = GRID_PADDING + Math.floor(index / cols) * rowHeight;
      },
      visibleRange: () => {
        const el = scrollRef.current;
        const top = el?.scrollTop ?? 0;
        const height = el && el.clientHeight > 0 ? el.clientHeight : FALLBACK_RECT.height;
        const firstRow = Math.max(0, Math.floor((top - GRID_PADDING) / rowHeight));
        const lastRow = Math.max(firstRow, Math.floor((top + height - GRID_PADDING) / rowHeight));
        return { first: firstRow * cols, last: (lastRow + 1) * cols - 1 };
      },
      focus: () => scrollRef.current?.focus({ preventScroll: true }),
      getScrollTop: () => scrollRef.current?.scrollTop ?? 0,
      contains: (node: Node | null) => !!node && !!scrollRef.current?.contains(node),
    }),
    [virtualizer, cols, rowHeight],
  );

  // ---------- 鼠标 ----------

  const marquee = useRef<Marquee | null>(null);
  const [marqueeRect, setMarqueeRect] = useState<Marquee | null>(null);

  const contentPoint = (e: { clientX: number; clientY: number }) => {
    const el = scrollRef.current;
    const r = el?.getBoundingClientRect();
    return {
      x: e.clientX - (r?.left ?? 0) + (el?.scrollLeft ?? 0),
      y: e.clientY - (r?.top ?? 0) + (el?.scrollTop ?? 0),
    };
  };

  const hitsIn = useCallback(
    (m: Marquee): string[] => {
      const left = Math.min(m.x0, m.x1);
      const right = Math.max(m.x0, m.x1);
      const top = Math.min(m.y0, m.y1);
      const bottom = Math.max(m.y0, m.y1);
      const cardH = thumbSize + CAPTION_HEIGHT;
      const firstRow = Math.max(0, Math.floor((top - GRID_PADDING) / rowHeight));
      const lastRow = Math.min(loadedRows - 1, Math.floor((bottom - GRID_PADDING) / rowHeight));
      const hits: string[] = [];
      for (let r = firstRow; r <= lastRow; r++) {
        const y0 = GRID_PADDING + r * rowHeight;
        if (y0 > bottom || y0 + cardH < top) continue;
        for (let c = 0; c < cols; c++) {
          const i = r * cols + c;
          const id = ids[i];
          if (id === undefined) break;
          const x0 = GRID_PADDING + c * (thumbSize + GRID_GAP);
          if (x0 > right || x0 + thumbSize < left) continue;
          hits.push(id);
        }
      }
      return hits;
    },
    [thumbSize, rowHeight, loadedRows, cols, ids],
  );

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const target = e.target as HTMLElement;
    const card = target.closest<HTMLElement>("[data-asset-index]");
    scrollRef.current?.focus({ preventScroll: true });
    if (card) return;
    // 点在滚动条上时不开始框选
    const el = scrollRef.current;
    if (el && e.clientX - el.getBoundingClientRect().left > el.clientWidth) return;
    const p = contentPoint(e);
    marquee.current = {
      x0: p.x,
      y0: p.y,
      x1: p.x,
      y1: p.y,
      additive: e.ctrlKey || e.metaKey || e.shiftKey,
      base: selection,
      moved: false,
    };
    e.currentTarget.setPointerCapture?.(e.pointerId);
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const m = marquee.current;
    if (!m) return;
    const p = contentPoint(e);
    const el = scrollRef.current;
    // 拖到边缘时自动滚动
    if (el) {
      const r = el.getBoundingClientRect();
      if (e.clientY > r.bottom - 24) el.scrollTop += 24;
      else if (e.clientY < r.top + 24) el.scrollTop -= 24;
    }
    m.x1 = p.x;
    m.y1 = p.y;
    if (!m.moved && Math.abs(m.x1 - m.x0) + Math.abs(m.y1 - m.y0) < 4) return;
    m.moved = true;
    setMarqueeRect({ ...m });
    onSelectionChange(boxSelect(m.base, hitsIn(m), m.additive));
  };

  const onPointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const m = marquee.current;
    if (!m) return;
    marquee.current = null;
    setMarqueeRect(null);
    e.currentTarget.releasePointerCapture?.(e.pointerId);
    if (!m.moved && !m.additive) onSelectionChange(boxSelect(m.base, [], false));
  };

  const onClick = (e: React.MouseEvent<HTMLDivElement>) => {
    const card = (e.target as HTMLElement).closest<HTMLElement>("[data-asset-index]");
    if (!card) return;
    const id = card.dataset.assetId;
    if (!id) return;
    onSelectionChange(
      clickSelect(selection, id, ids, { toggle: e.ctrlKey || e.metaKey, range: e.shiftKey }),
    );
  };

  // ---------- 拖放（docs/07 S1） ----------

  const onDragStart = (e: React.DragEvent<HTMLDivElement>) => {
    const card = (e.target as HTMLElement).closest<HTMLElement>("[data-asset-index]");
    const id = card?.dataset.assetId;
    if (!card || !id || !dragPayload) {
      e.preventDefault();
      return;
    }
    marquee.current = null;
    setMarqueeRect(null);
    const drag = dragPayload(id);
    const asset = items.find((a) => a.asset_id === id) ?? null;
    const dt = e.dataTransfer;
    for (const [type, value] of Object.entries(
      dragTransferData(drag, asset, globalThis.location?.origin ?? "", supportsDownloadUrl()),
    )) {
      dt.setData(type, value);
    }
    dt.effectAllowed = "copyMove";
    // 拖动图像：缩略图叠放加张数角标
    const imgs: HTMLImageElement[] = [];
    const own = card.querySelector("img");
    if (own) imgs.push(own);
    if (drag.fromSelection) {
      for (const el of scrollRef.current?.querySelectorAll<HTMLElement>(
        "[aria-selected=true] img",
      ) ?? []) {
        if (imgs.length >= 3) break;
        if (el !== own) imgs.push(el as HTMLImageElement);
      }
    }
    const image = dragImage(imgs, drag.count);
    dt.setDragImage?.(image, 28, 28);
    // 浏览器在 dragstart 结束时截取拖动图像，之后即可移除
    requestAnimationFrame(() => image.remove());
    setCurrentDrag(drag);
  };

  const onDragEnd = () => setCurrentDrag(null);

  const onDoubleClick = (e: React.MouseEvent<HTMLDivElement>) => {
    const card = (e.target as HTMLElement).closest<HTMLElement>("[data-asset-index]");
    const id = card?.dataset.assetId;
    if (id) onOpen(id);
  };

  return (
    <div
      ref={scrollRef}
      className={s.scroller}
      role="listbox"
      aria-label={label}
      aria-multiselectable="true"
      tabIndex={0}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerUp}
      onClick={onClick}
      onDoubleClick={onDoubleClick}
      onDragStart={onDragStart}
      onDragEnd={onDragEnd}
    >
      <div className={s.inner} style={{ height: virtualizer.getTotalSize() }}>
        {virtualRows.map((row) => {
          const start = row.index * cols;
          const cells = [];
          for (let c = 0; c < cols; c++) {
            const i = start + c;
            const asset = items[i];
            if (asset) {
              cells.push(
                <Card
                  key={asset.asset_id}
                  asset={asset}
                  index={i}
                  size={thumbSize}
                  selected={isSelected(selection, asset.asset_id)}
                  lead={selection.lead === asset.asset_id}
                />,
              );
            } else if (hasNextPage && i < total) {
              cells.push(
                <div
                  key={`placeholder-${i}`}
                  className={s.placeholder}
                  style={{ width: thumbSize, height: thumbSize + CAPTION_HEIGHT }}
                />,
              );
            }
          }
          return (
            <div
              key={row.key}
              className={s.row}
              style={{
                transform: `translateY(${row.start}px)`,
                height: thumbSize + CAPTION_HEIGHT,
                gridTemplateColumns: `repeat(${cols}, ${thumbSize}px)`,
              }}
            >
              {cells}
            </div>
          );
        })}
        {marqueeRect ? (
          <div
            className={s.marquee}
            style={{
              left: Math.min(marqueeRect.x0, marqueeRect.x1),
              top: Math.min(marqueeRect.y0, marqueeRect.y1),
              width: Math.abs(marqueeRect.x1 - marqueeRect.x0),
              height: Math.abs(marqueeRect.y1 - marqueeRect.y0),
            }}
          />
        ) : null}
      </div>
    </div>
  );
}
