// 胶片条：来源列表（筛选结果），缩略图上带审核状态点（protected 带锁）。
import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useRef } from "react";
import { thumbUrl } from "../../api/client";
import type { AssetSummary } from "../../api/types";
import { cx, Kbd, StateDot } from "../../components/ui";
import { t } from "../../i18n/zh";
import s from "./Viewer.module.css";

const FILM_ITEM = 52;
const FILM_GAP = 6;

export function Filmstrip({
  items,
  index,
  position,
  total,
  queueLabel,
  onPick,
  onNeedMore,
}: {
  items: readonly AssetSummary[];
  /** 当前资源在列表中的下标（不在列表中为 -1，不高亮） */
  index: number;
  /** 显示的位置：当前资源刚离开列表时为它原来的位置 */
  position: number;
  total: number;
  queueLabel: string;
  onPick: (id: string) => void;
  onNeedMore: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    horizontal: true,
    count: items.length,
    getScrollElement: () => ref.current,
    estimateSize: () => FILM_ITEM + FILM_GAP,
    overscan: 8,
    initialRect: { width: 1000, height: 72 },
  });
  useEffect(() => {
    if (position >= 0) {
      virtualizer.scrollToIndex(Math.min(position, Math.max(0, items.length - 1)), {
        align: "center",
      });
    }
  }, [position, items.length, virtualizer]);
  const virtualItems = virtualizer.getVirtualItems();
  const last = virtualItems[virtualItems.length - 1]?.index ?? 0;
  useEffect(() => {
    if (last >= items.length - 10) onNeedMore();
  }, [last, items.length, onNeedMore]);

  return (
    <footer className={s.filmstrip}>
      <div className={s.queue}>
        <span className={s.queueLabel}>
          {t.viewer.queue} · {queueLabel}
        </span>
        <span className={s.position}>
          {position >= 0 ? t.viewer.position(position + 1, total) : t.viewer.position(0, total)}
          <Kbd>K</Kbd>
          <Kbd>J</Kbd>
        </span>
      </div>
      <div ref={ref} className={s.film} role="listbox" aria-label={t.viewer.filmstripLabel}>
        <div style={{ width: virtualizer.getTotalSize(), height: "100%", position: "relative" }}>
          {virtualItems.map((v) => {
            const a = items[v.index];
            if (!a) return null;
            return (
              <button
                key={a.asset_id}
                type="button"
                role="option"
                aria-selected={v.index === index}
                aria-label={a.title}
                className={cx(s.filmItem, v.index === index && s.filmCurrent)}
                style={{ transform: `translateX(${v.start}px)` }}
                onClick={() => onPick(a.asset_id)}
              >
                <img src={thumbUrl(a.asset_id)} alt="" draggable={false} loading="lazy" />
                <span className={s.filmDot}>
                  <StateDot state={a.review_state} small locked={a.protected} />
                </span>
              </button>
            );
          })}
        </div>
      </div>
    </footer>
  );
}
