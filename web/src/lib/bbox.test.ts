// bbox 几何（plan §4.4「坐标换算」）：屏幕 ↔ abs_centralized、限制在图内、8 个手柄、最小尺寸、
// border / style 整图、新条目的 id。
import { describe, expect, it } from "vitest";
import {
  type Box,
  boxFromPoints,
  centralToScreen,
  clampBox,
  fullBox,
  HANDLES,
  handlePoints,
  isFixedLabel,
  MIN_SIDE,
  moveBox,
  nextItemId,
  pixelToCentral,
  resizeBox,
  screenToCentral,
} from "./bbox";

const SIZE = { width: 1000, height: 600 };

describe("bbox 几何", () => {
  it("图像像素与 abs_centralized：x = px − w/2，y = py − h/2", () => {
    expect(pixelToCentral({ x: 0, y: 0 }, SIZE)).toEqual({ x: -500, y: -300 });
    expect(pixelToCentral({ x: 500, y: 300 }, SIZE)).toEqual({ x: 0, y: 0 });
  });

  it("屏幕坐标经缩放与平移换算，往返一致", () => {
    const view = { left: 40, top: 20, scale: 0.5 };
    // 图像左上角在屏幕 (40, 20)，中心在 (40 + 250, 20 + 150)
    expect(screenToCentral({ x: 40, y: 20 }, view, SIZE)).toEqual({ x: -500, y: -300 });
    expect(screenToCentral({ x: 290, y: 170 }, view, SIZE)).toEqual({ x: 0, y: 0 });
    const p = { x: 123.5, y: -45.25 };
    const back = screenToCentral(centralToScreen(p, view, SIZE), view, SIZE);
    expect(back.x).toBeCloseTo(p.x);
    expect(back.y).toBeCloseTo(p.y);
  });

  it("限制在图像内，保证最小边长", () => {
    expect(clampBox([-400, -600, 400, 600], SIZE)).toEqual([-300, -500, 300, 500]);
    expect(clampBox([10, 10, 10.5, 10.5], SIZE)).toEqual([10, 10, 10 + MIN_SIDE, 10 + MIN_SIDE]);
    // 贴着下 / 右边缘时向内扩展
    expect(clampBox([300, 500, 300, 500], SIZE)).toEqual([298, 498, 300, 500]);
  });

  it("平移时整体保持在图像内、尺寸不变", () => {
    const b: Box = [-10, -10, 10, 10];
    expect(moveBox(b, 1000, 1000, SIZE)).toEqual([280, 480, 300, 500]);
    expect(moveBox(b, -1000, 0, SIZE)).toEqual([-10, -500, 10, -480]);
  });

  it("8 个手柄各自移动对应的边，不越过对边，保持最小边长", () => {
    const b: Box = [-100, -100, 100, 100];
    expect(handlePoints(b).map((h) => h.handle)).toEqual(HANDLES);
    expect(resizeBox(b, "nw", { x: -150, y: -120 }, SIZE)).toEqual([-120, -150, 100, 100]);
    expect(resizeBox(b, "n", { x: 999, y: -120 }, SIZE)).toEqual([-120, -100, 100, 100]);
    expect(resizeBox(b, "ne", { x: 150, y: -120 }, SIZE)).toEqual([-120, -100, 100, 150]);
    expect(resizeBox(b, "e", { x: 150, y: 0 }, SIZE)).toEqual([-100, -100, 100, 150]);
    expect(resizeBox(b, "se", { x: 150, y: 120 }, SIZE)).toEqual([-100, -100, 120, 150]);
    expect(resizeBox(b, "s", { x: 0, y: 120 }, SIZE)).toEqual([-100, -100, 120, 100]);
    expect(resizeBox(b, "sw", { x: -150, y: 120 }, SIZE)).toEqual([-100, -150, 120, 100]);
    expect(resizeBox(b, "w", { x: -150, y: 0 }, SIZE)).toEqual([-100, -150, 100, 100]);
    // 拖过对边：停在最小边长
    expect(resizeBox(b, "w", { x: 500, y: 0 }, SIZE)).toEqual([-100, 100 - MIN_SIDE, 100, 100]);
    // 拖出图像：限制在图内
    expect(resizeBox(b, "se", { x: 9999, y: 9999 }, SIZE)).toEqual([-100, -100, 300, 500]);
  });

  it("画框：两点围成的框，小于最小边长时为 null", () => {
    expect(boxFromPoints({ x: 10, y: 20 }, { x: -5, y: -6 }, SIZE)).toEqual([-6, -5, 20, 10]);
    expect(boxFromPoints({ x: 0, y: 0 }, { x: 1, y: 50 }, SIZE)).toBeNull();
    expect(boxFromPoints({ x: 400, y: 200 }, { x: 900, y: 900 }, SIZE)).toEqual([
      200, 400, 300, 500,
    ]);
  });

  it("border / style 固定为整图", () => {
    expect(isFixedLabel("border")).toBe(true);
    expect(isFixedLabel("style")).toBe(true);
    expect(isFixedLabel("object")).toBe(false);
    expect(fullBox(SIZE)).toEqual([-300, -500, 300, 500]);
    expect(fullBox({ width: 101, height: 33 })).toEqual([-16.5, -50.5, 16.5, 50.5]);
  });

  it("新条目的 id：已有最大数字 + 1", () => {
    expect(nextItemId([])).toBe("it_1");
    expect(nextItemId([{ id: "it_01" }, { id: "it_7" }, { id: "it_abc" }])).toBe("it_8");
  });
});
