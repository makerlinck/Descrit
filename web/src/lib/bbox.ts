// 区域条目的几何（plan §4.4「坐标换算」）：
// - 图像像素 (px, py)（左上原点）与 abs_centralized 的换算：x = px − w/2，y = py − h/2；
// - bbox 为 [y_min, x_min, y_max, x_max]，w、h 取 Baseline.reference_size；
// - 屏幕坐标经画布的缩放与平移再换算一次。
import type { BaselineItem, ItemLabel } from "../api/types";

export type Box = [number, number, number, number];
export interface Size {
  width: number;
  height: number;
}
export interface Point {
  x: number;
  y: number;
}
/** 画布上图像左上角的位置（容器坐标，屏幕像素）与缩放（屏幕像素 / 图像像素） */
export interface ViewTransform {
  left: number;
  top: number;
  scale: number;
}

export type Handle = "nw" | "n" | "ne" | "e" | "se" | "s" | "sw" | "w";
export const HANDLES: readonly Handle[] = ["nw", "n", "ne", "e", "se", "s", "sw", "w"];

/** 最小边长（图像像素） */
export const MIN_SIDE = 2;

export const round2 = (v: number) => Math.round(v * 100) / 100;

export function pixelToCentral(p: Point, size: Size): Point {
  return { x: p.x - size.width / 2, y: p.y - size.height / 2 };
}

export function centralToPixel(p: Point, size: Size): Point {
  return { x: p.x + size.width / 2, y: p.y + size.height / 2 };
}

/** 容器坐标（屏幕像素）→ abs_centralized */
export function screenToCentral(p: Point, v: ViewTransform, size: Size): Point {
  return pixelToCentral({ x: (p.x - v.left) / v.scale, y: (p.y - v.top) / v.scale }, size);
}

/** abs_centralized → 容器坐标（屏幕像素） */
export function centralToScreen(p: Point, v: ViewTransform, size: Size): Point {
  const px = centralToPixel(p, size);
  return { x: v.left + px.x * v.scale, y: v.top + px.y * v.scale };
}

export function fullBox(size: Size): Box {
  return [-size.height / 2, -size.width / 2, size.height / 2, size.width / 2].map(round2) as Box;
}

/** border / style 条目固定为整图 */
export function isFixedLabel(label: ItemLabel): boolean {
  return label === "border" || label === "style";
}

function clamp(v: number, lo: number, hi: number) {
  return Math.min(hi, Math.max(lo, v));
}

/** 限制在图像内并保证最小边长 */
export function clampBox(b: Box, size: Size, minSide = MIN_SIDE): Box {
  const hw = size.width / 2;
  const hh = size.height / 2;
  let [y0, x0, y1, x1] = b;
  if (y0 > y1) [y0, y1] = [y1, y0];
  if (x0 > x1) [x0, x1] = [x1, x0];
  y0 = clamp(y0, -hh, hh);
  y1 = clamp(y1, -hh, hh);
  x0 = clamp(x0, -hw, hw);
  x1 = clamp(x1, -hw, hw);
  if (y1 - y0 < minSide) {
    if (y0 + minSide <= hh) y1 = y0 + minSide;
    else y0 = y1 - minSide;
  }
  if (x1 - x0 < minSide) {
    if (x0 + minSide <= hw) x1 = x0 + minSide;
    else x0 = x1 - minSide;
  }
  return [round2(y0), round2(x0), round2(y1), round2(x1)];
}

/** 平移，整体保持在图像内（尺寸不变） */
export function moveBox(b: Box, dx: number, dy: number, size: Size): Box {
  const hw = size.width / 2;
  const hh = size.height / 2;
  const [y0, x0, y1, x1] = b;
  const ddx = clamp(dx, -hw - x0, hw - x1);
  const ddy = clamp(dy, -hh - y0, hh - y1);
  return [round2(y0 + ddy), round2(x0 + ddx), round2(y1 + ddy), round2(x1 + ddx)];
}

/** 按手柄把对应的边移到 p（abs_centralized）；不越过对边，保证最小边长，限制在图像内 */
export function resizeBox(b: Box, handle: Handle, p: Point, size: Size, minSide = MIN_SIDE): Box {
  const hw = size.width / 2;
  const hh = size.height / 2;
  let [y0, x0, y1, x1] = b;
  const px = clamp(p.x, -hw, hw);
  const py = clamp(p.y, -hh, hh);
  if (handle.includes("n")) y0 = Math.min(py, y1 - minSide);
  if (handle.includes("s")) y1 = Math.max(py, y0 + minSide);
  if (handle.includes("w")) x0 = Math.min(px, x1 - minSide);
  if (handle.includes("e")) x1 = Math.max(px, x0 + minSide);
  return clampBox([y0, x0, y1, x1], size, minSide);
}

/** 画框：两个角点（abs_centralized）；小于最小边长时为 null */
export function boxFromPoints(a: Point, b: Point, size: Size, minSide = MIN_SIDE): Box | null {
  const hw = size.width / 2;
  const hh = size.height / 2;
  const x0 = clamp(Math.min(a.x, b.x), -hw, hw);
  const x1 = clamp(Math.max(a.x, b.x), -hw, hw);
  const y0 = clamp(Math.min(a.y, b.y), -hh, hh);
  const y1 = clamp(Math.max(a.y, b.y), -hh, hh);
  if (x1 - x0 < minSide || y1 - y0 < minSide) return null;
  return [round2(y0), round2(x0), round2(y1), round2(x1)];
}

/** 8 个手柄的位置（abs_centralized） */
export function handlePoints(b: Box): { handle: Handle; x: number; y: number }[] {
  const [y0, x0, y1, x1] = b;
  const cx = (x0 + x1) / 2;
  const cy = (y0 + y1) / 2;
  const at: Record<Handle, Point> = {
    nw: { x: x0, y: y0 },
    n: { x: cx, y: y0 },
    ne: { x: x1, y: y0 },
    e: { x: x1, y: cy },
    se: { x: x1, y: y1 },
    s: { x: cx, y: y1 },
    sw: { x: x0, y: y1 },
    w: { x: x0, y: cy },
  };
  return HANDLES.map((h) => ({ handle: h, ...at[h] }));
}

/** 新条目的 id：it_<n>，n = 文档中已有最大数字 + 1（非数字后缀的 id 不参与） */
export function nextItemId(items: readonly Pick<BaselineItem, "id">[]): string {
  let max = 0;
  for (const it of items) {
    const m = /^it_(\d+)$/.exec(it.id);
    if (m) max = Math.max(max, Number(m[1]));
  }
  return `it_${max + 1}`;
}
