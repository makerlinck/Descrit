// bbox 叠加层（SVG）：按条目类型着色，显示 id 与类型标签；选中后可拖动、用 8 个手柄调整大小；
// 画框工具拖出新条目。viewBox 直接使用 abs_centralized 坐标，屏幕尺寸恒定的元素按缩放比例换算。
// 拖动中的框只是本组件的局部状态，松开时才写入草稿（一步撤销），拖动时不重绘面板。
// 选中一个条目（或高亮一个区域提议）时暗化框外的画面，挖空的矩形与显示的框一致（拖动中实时跟随）。
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type Ref,
  useImperativeHandle,
  useRef,
  useState,
} from "react";
import type { BaselineItem } from "../../../api/types";
import { cx } from "../../../components/ui";
import { t } from "../../../i18n/zh";
import {
  type Box,
  boxFromPoints,
  fullBox,
  type Handle,
  handlePoints,
  isFixedLabel,
  moveBox,
  type Point,
  resizeBox,
  type Size,
  screenToCentral,
} from "../../../lib/bbox";
import s from "./Annotate.module.css";

export type AnnotateTool = "select" | "draw" | "pan";

type DragState =
  | { mode: "move"; id: string; from: Point; box: Box; current: Box }
  | { mode: "resize"; id: string; handle: Handle; box: Box; current: Box }
  | { mode: "draw"; from: Point; current: Box | null };

export interface OverlayHandle {
  /** Esc 依次为：取消正在画的框 → …；返回是否处理了 */
  cancelDrawing: () => boolean;
  focus: () => void;
}

const NO_ITEMS: readonly BaselineItem[] = [];

/** 矩形的子路径（abs_centralized，与框的 rect 同一坐标系） */
const rectPath = ([y0, x0, y1, x1]: Box) => `M${x0} ${y0}H${x1}V${y1}H${x0}Z`;

export function BboxOverlay({
  items,
  size,
  scale,
  tool,
  selectedId,
  highlightId = null,
  proposed = NO_ITEMS,
  hidden,
  onSelect,
  onChangeBox,
  onCreate,
  handle,
}: {
  items: readonly BaselineItem[];
  size: Size;
  scale: number;
  tool: AnnotateTool;
  selectedId: string | null;
  /** 从别处指向的条目（例如悬停的片段链接或提议行）：加粗显示 */
  highlightId?: string | null;
  /** 待审的区域条目提议：虚线框，不能选中或拖动 */
  proposed?: readonly BaselineItem[];
  hidden: boolean;
  onSelect: (id: string | null) => void;
  onChangeBox: (id: string, box: Box, coalesce?: string) => void;
  onCreate: (box: Box) => void;
  handle?: Ref<OverlayHandle>;
}) {
  const ref = useRef<SVGSVGElement>(null);
  const [drag, setDrag] = useState<DragState | null>(null);
  const dragRef = useRef<DragState | null>(null);
  dragRef.current = drag;

  useImperativeHandle(handle, () => ({
    cancelDrawing: () => {
      if (dragRef.current?.mode === "draw") {
        setDrag(null);
        return true;
      }
      return false;
    },
    focus: () => ref.current?.focus({ preventScroll: true }),
  }));

  /** 屏幕坐标 → abs_centralized：叠加层与图像重合，按它在屏幕上的位置与缩放换算 */
  const toCentral = (e: { clientX: number; clientY: number }): Point => {
    const rect = ref.current?.getBoundingClientRect();
    const k = rect && rect.width > 0 ? rect.width / size.width : scale;
    return screenToCentral(
      { x: e.clientX, y: e.clientY },
      { left: rect?.left ?? 0, top: rect?.top ?? 0, scale: k },
      size,
    );
  };

  const capture = (e: ReactPointerEvent) => {
    ref.current?.setPointerCapture?.(e.pointerId);
  };

  const onBackgroundDown = (e: ReactPointerEvent<SVGSVGElement>) => {
    if (e.button !== 0 || tool === "pan") return;
    e.stopPropagation();
    ref.current?.focus({ preventScroll: true });
    if (tool === "draw") {
      capture(e);
      setDrag({ mode: "draw", from: toCentral(e), current: null });
    } else {
      onSelect(null);
    }
  };

  const onItemDown = (e: ReactPointerEvent, item: BaselineItem) => {
    if (e.button !== 0 || tool !== "select") return;
    e.stopPropagation();
    ref.current?.focus({ preventScroll: true });
    onSelect(item.id);
    if (isFixedLabel(item.label)) return;
    capture(e);
    const box = item.bbox as Box;
    setDrag({ mode: "move", id: item.id, from: toCentral(e), box, current: box });
  };

  const onHandleDown = (e: ReactPointerEvent, item: BaselineItem, h: Handle) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    capture(e);
    const box = item.bbox as Box;
    setDrag({ mode: "resize", id: item.id, handle: h, box, current: box });
  };

  const onMove = (e: ReactPointerEvent) => {
    const d = dragRef.current;
    if (!d) return;
    const p = toCentral(e);
    if (d.mode === "move") {
      setDrag({ ...d, current: moveBox(d.box, p.x - d.from.x, p.y - d.from.y, size) });
    } else if (d.mode === "resize") {
      setDrag({ ...d, current: resizeBox(d.box, d.handle, p, size) });
    } else {
      setDrag({ ...d, current: boxFromPoints(d.from, p, size) });
    }
  };

  const onUp = () => {
    const d = dragRef.current;
    setDrag(null);
    if (!d) return;
    if (d.mode === "draw") {
      if (d.current) onCreate(d.current);
      return;
    }
    if (d.current.some((v, i) => v !== d.box[i])) onChangeBox(d.id, d.current);
  };

  /** 方向键微调选中的框（Shift 每次 10 像素） */
  const onKeyDown = (e: ReactKeyboardEvent<SVGSVGElement>) => {
    const item = items.find((it) => it.id === selectedId);
    if (!item || isFixedLabel(item.label)) return;
    const step = e.shiftKey ? 10 : 1;
    const delta: Record<string, [number, number]> = {
      ArrowLeft: [-step, 0],
      ArrowRight: [step, 0],
      ArrowUp: [0, -step],
      ArrowDown: [0, step],
    };
    const dxy = delta[e.key];
    if (!dxy) return;
    e.preventDefault();
    e.stopPropagation();
    onChangeBox(item.id, moveBox(item.bbox as Box, dxy[0], dxy[1], size), "nudge");
  };

  const px = (v: number) => v / scale;
  const shown = (it: BaselineItem): Box => {
    const d = drag;
    if (d && d.mode !== "draw" && d.id === it.id) return d.current;
    return it.bbox as Box;
  };
  const selected = items.find((it) => it.id === selectedId);
  // 暗化的对象：选中的条目优先，其次是高亮的区域提议；整图条目（border / style）挖空即整图，不暗化
  const focused = selected ?? proposed.find((it) => it.id === highlightId);
  const dim =
    !hidden && focused && !isFixedLabel(focused.label)
      ? { id: focused.id, box: shown(focused) }
      : null;

  return (
    <svg
      ref={ref}
      className={cx(
        s.overlay,
        tool === "pan" && s.overlayPassive,
        tool === "draw" && s.overlayDraw,
        hidden && s.overlayHidden,
      )}
      viewBox={`${-size.width / 2} ${-size.height / 2} ${size.width} ${size.height}`}
      preserveAspectRatio="none"
      // biome-ignore lint/a11y/noNoninteractiveTabindex: 画布需要获得焦点，以接收方向键微调与 Del
      tabIndex={0}
      role="application"
      aria-label={t.review.canvasLabel}
      onPointerDown={onBackgroundDown}
      onPointerMove={onMove}
      onPointerUp={onUp}
      onPointerCancel={() => setDrag(null)}
      onKeyDown={onKeyDown}
    >
      {dim ? (
        // 在所有框之下：框、标签与手柄不被暗化；不拦截指针，点击落到下面的框或背景上
        <path
          className={s.dim}
          data-dim={dim.id}
          d={`${rectPath(fullBox(size))}${rectPath(dim.box)}`}
          fillRule="evenodd"
          pointerEvents="none"
        />
      ) : null}
      {proposed.map((it) => {
        const [y0 = 0, x0 = 0, y1 = 0, x1 = 0] = it.bbox;
        const on = it.id === highlightId;
        return (
          <g
            key={`p:${it.id}`}
            className={cx(s.item, s.itemProposed, on && s.itemProposedOn)}
            data-label={it.label}
            data-proposed={it.id}
            data-highlighted={on || undefined}
          >
            <rect
              className={s.itemRect}
              x={x0}
              y={y0}
              width={x1 - x0}
              height={y1 - y0}
              vectorEffect="non-scaling-stroke"
            />
          </g>
        );
      })}
      {items.map((it) => {
        const [y0, x0, y1, x1] = shown(it);
        const isSel = it.id === selectedId;
        const fixed = isFixedLabel(it.label);
        const tag = `${it.id} ${t.itemLabel[it.label]}`;
        const tagW = px(tag.length * 6.6 + 10);
        const tagH = px(16);
        const tagY = y0 - tagH >= -size.height / 2 ? y0 - tagH : y0;
        return (
          <g
            key={it.id}
            className={cx(
              s.item,
              isSel && s.itemSelected,
              it.id === highlightId && s.itemHighlighted,
            )}
            data-label={it.label}
            data-item={it.id}
            data-highlighted={it.id === highlightId || undefined}
          >
            <rect
              className={cx(s.itemRect, fixed && s.itemFixed)}
              x={x0}
              y={y0}
              width={x1 - x0}
              height={y1 - y0}
              vectorEffect="non-scaling-stroke"
              onPointerDown={(e) => onItemDown(e, it)}
            />
            <g className={s.itemTag} onPointerDown={(e) => onItemDown(e, it)}>
              <rect x={x0} y={tagY} width={tagW} height={tagH} />
              <text x={x0 + px(5)} y={tagY + px(12)} fontSize={px(11)}>
                {tag}
              </text>
            </g>
          </g>
        );
      })}
      {selected && !isFixedLabel(selected.label) && tool === "select"
        ? handlePoints(shown(selected)).map((hp) => (
            <rect
              key={hp.handle}
              className={s.handle}
              data-handle={hp.handle}
              x={hp.x - px(4)}
              y={hp.y - px(4)}
              width={px(8)}
              height={px(8)}
              vectorEffect="non-scaling-stroke"
              onPointerDown={(e) => onHandleDown(e, selected, hp.handle)}
            />
          ))
        : null}
      {drag?.mode === "draw" && drag.current ? (
        <rect
          className={s.drawing}
          x={drag.current[1]}
          y={drag.current[0]}
          width={drag.current[3] - drag.current[1]}
          height={drag.current[2] - drag.current[0]}
          vectorEffect="non-scaling-stroke"
        />
      ) : null}
    </svg>
  );
}
