// 单图视图的画布：缩放、平移、适应窗口、1:1；标注模式在图像上叠加 bbox 图层（overlay）。
import {
  type ReactNode,
  type PointerEvent as ReactPointerEvent,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { originalUrl, thumbUrl } from "../../api/client";
import { cx } from "../../components/ui";
import s from "./Viewer.module.css";

export const MIN_SCALE = 0.02;
export const MAX_SCALE = 16;

export interface ViewState {
  /** 缩放比例；null 表示「适应窗口」 */
  scale: number | null;
  /** 图像中心相对画布中心的偏移（屏幕像素） */
  x: number;
  y: number;
}

export function clampScale(v: number) {
  return Math.min(MAX_SCALE, Math.max(MIN_SCALE, v));
}

export function fitScale(asset: { width: number; height: number }, cw: number, ch: number): number {
  const margin = 32;
  return Math.min(
    1,
    Math.max(MIN_SCALE, Math.min((cw - margin) / asset.width, (ch - margin) / asset.height)),
  );
}

export function Canvas({
  asset,
  cursor,
  panOnPrimary,
  zoomOnClick,
  view,
  onView,
  onSize,
  overlay,
}: {
  asset: { asset_id: string; width: number; height: number };
  cursor: "pan" | "zoom" | "select" | "draw";
  /** 左键拖动平移（查看模式与平移工具）；中键始终平移 */
  panOnPrimary: boolean;
  zoomOnClick: boolean;
  view: ViewState;
  onView: (v: ViewState) => void;
  onSize: (w: number, h: number) => void;
  /** 叠加在图像上的图层（按缩放比例绘制） */
  overlay?: (scale: number) => ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 800, h: 600 });
  const [loaded, setLoaded] = useState<string | null>(null);
  const drag = useRef<{ x: number; y: number; vx: number; vy: number; moved: boolean } | null>(
    null,
  );

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const update = () => {
      if (el.clientWidth > 0 && el.clientHeight > 0) {
        setSize({ w: el.clientWidth, h: el.clientHeight });
        onSize(el.clientWidth, el.clientHeight);
      }
    };
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, [onSize]);

  const fit = fitScale(asset, size.w, size.h);
  const scale = view.scale ?? fit;
  const w = asset.width * scale;
  const h = asset.height * scale;
  const left = size.w / 2 - w / 2 + view.x;
  const top = size.h / 2 - h / 2 + view.y;

  const zoomAt = (factor: number, clientX: number, clientY: number) => {
    const rect = ref.current?.getBoundingClientRect();
    const next = clampScale(scale * factor);
    const k = next / scale;
    // 以光标为中心缩放
    const px = clientX - (rect?.left ?? 0) - size.w / 2;
    const py = clientY - (rect?.top ?? 0) - size.h / 2;
    onView({ scale: next, x: px - (px - view.x) * k, y: py - (py - view.y) * k });
  };

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const factor = Math.exp(-e.deltaY * (e.deltaMode === 1 ? 0.05 : 0.0015));
      zoomAt(factor, e.clientX, e.clientY);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  });

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (!(e.button === 1 || (e.button === 0 && panOnPrimary))) return;
    drag.current = { x: e.clientX, y: e.clientY, vx: view.x, vy: view.y, moved: false };
    e.currentTarget.setPointerCapture?.(e.pointerId);
  };
  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    if (!d.moved && Math.abs(dx) + Math.abs(dy) < 3) return;
    d.moved = true;
    onView({ scale, x: d.vx + dx, y: d.vy + dy });
  };
  const onPointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    drag.current = null;
    if (d && !d.moved && zoomOnClick) zoomAt(e.altKey ? 1 / 1.5 : 1.5, e.clientX, e.clientY);
  };

  return (
    <div
      ref={ref}
      className={cx(
        s.canvas,
        cursor === "zoom" && s.zoomCursor,
        cursor === "pan" && s.panCursor,
        cursor === "draw" && s.drawCursor,
      )}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={() => {
        drag.current = null;
      }}
      onDoubleClick={(e) => {
        if (e.target === e.currentTarget || panOnPrimary) onView({ scale: null, x: 0, y: 0 });
      }}
    >
      <div className={s.imageBox} style={{ left, top, width: w, height: h }}>
        <img className={s.layer} src={thumbUrl(asset.asset_id, 512)} alt="" draggable={false} />
        <img
          className={cx(s.layer, loaded !== asset.asset_id && s.hidden)}
          src={originalUrl(asset.asset_id)}
          alt=""
          draggable={false}
          onLoad={() => setLoaded(asset.asset_id)}
        />
        {overlay?.(scale)}
      </div>
    </div>
  );
}
