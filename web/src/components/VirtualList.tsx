// 定高行的虚拟列表（问题队列、词表、批次成员）：只渲染视口附近的行，接近末尾时请求下一页。
// 翻页的条件由 usePaging 给出（没有请求进行中、上一次没有失败）；失败时末尾显示「重试」，不自动重发。
import { observeElementRect, useVirtualizer, type Virtualizer } from "@tanstack/react-virtual";
import { type ReactNode, useEffect, useRef } from "react";
import type { Paging } from "../api/paging";
import { LoadMoreError } from "./LoadMoreError";
import s from "./page.module.css";
import { cx } from "./ui";

const FALLBACK_RECT = { width: 800, height: 600 };

export function VirtualList<T>({
  items,
  rowHeight,
  getKey,
  renderRow,
  paging,
  label,
  className,
  rowClassName,
}: {
  items: readonly T[];
  rowHeight: number;
  getKey: (item: T, index: number) => string | number;
  renderRow: (item: T, index: number) => ReactNode;
  /** 翻页：视口接近已加载内容的末尾、且 canLoadMore 时请求下一页 */
  paging?: Paging;
  label: string;
  className?: string;
  /** 行的附加样式（例如选中） */
  rowClassName?: (item: T) => string | false | null | undefined;
}) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: items.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => rowHeight,
    overscan: 12,
    getItemKey: (i) => {
      const item = items[i];
      return item === undefined ? i : getKey(item, i);
    },
    // jsdom 与首次绘制之前没有尺寸：按 800 × 600 的视口估计
    initialRect: FALLBACK_RECT,
    observeElementRect: (instance: Virtualizer<HTMLDivElement, Element>, cb) =>
      observeElementRect(instance, (rect) =>
        cb(rect.width > 0 && rect.height > 0 ? rect : FALLBACK_RECT),
      ),
  });
  const virtualItems = virtualizer.getVirtualItems();
  const last = virtualItems[virtualItems.length - 1];
  const needMore = last !== undefined && last.index >= items.length - 20;
  const canLoadMore = paging?.canLoadMore ?? false;
  const loadMore = paging?.loadMore;
  // 每次请求都会让 canLoadMore 先变为 false 再恢复，所以一页到达后视口仍在末尾时会接着请求；
  // 失败后 canLoadMore 保持 false，直到用户重试
  useEffect(() => {
    if (needMore && canLoadMore) loadMore?.();
  }, [needMore, canLoadMore, loadMore]);
  return (
    <div ref={scrollRef} className={className ?? s.listScroll}>
      <ul
        aria-label={label}
        style={{
          height: virtualizer.getTotalSize(),
          position: "relative",
          margin: 0,
          padding: 0,
          listStyle: "none",
        }}
      >
        {virtualItems.map((v) => {
          const item = items[v.index];
          if (item === undefined) return null;
          return (
            <li
              key={v.key}
              className={cx(s.listRow, rowClassName?.(item))}
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                right: 0,
                height: rowHeight,
                transform: `translateY(${v.start}px)`,
              }}
            >
              {renderRow(item, v.index)}
            </li>
          );
        })}
      </ul>
      {paging?.failed ? <LoadMoreError onRetry={paging.retry} /> : null}
    </div>
  );
}
