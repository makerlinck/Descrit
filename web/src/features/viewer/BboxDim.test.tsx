// 选中区域时暗化框外的画面：选中基准条目或高亮区域提议时出现遮罩，挖空的矩形与叠加层上显示的框一致
// （拖动、调整时实时跟随）；取消选中、整图条目、隐藏图层时没有遮罩；遮罩在所有框之下，不拦截指针。
// jsdom 没有布局：叠加层的位置为 0、宽度为 0，屏幕坐标按 scale 换算（clientX / scale − 宽 / 2）。
import { fireEvent, render } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it } from "vitest";
import type { BaselineItem } from "../../api/types";
import type { Box } from "../../lib/bbox";
import { BboxOverlay } from "./annotate/BboxOverlay";

const SIZE = { width: 200, height: 100 };

function item(id: string, label: BaselineItem["label"], bbox: Box): BaselineItem {
  return { id, label, text: "", content: null, bbox, terms: [] } as BaselineItem;
}

const OBJECT = item("it_1", "object", [-30, -40, 20, 50]);
const MARK = item("it_2", "watermark", [10, 20, 40, 90]);
const BORDER = item("it_3", "border", [-50, -100, 50, 100]);
const PROPOSAL = item("it_p1", "text", [-45, -90, -5, -10]);
const PROPOSED_BORDER = item("it_p2", "border", [-50, -100, 50, 100]);

function Harness({
  initial = null,
  highlightId = null,
  hidden = false,
}: {
  initial?: string | null;
  highlightId?: string | null;
  hidden?: boolean;
}) {
  const [selectedId, setSelectedId] = useState<string | null>(initial);
  const [items, setItems] = useState<readonly BaselineItem[]>([OBJECT, MARK, BORDER]);
  return (
    <BboxOverlay
      items={items}
      size={SIZE}
      scale={1}
      tool="select"
      selectedId={selectedId}
      highlightId={highlightId}
      proposed={[PROPOSAL, PROPOSED_BORDER]}
      hidden={hidden}
      onSelect={setSelectedId}
      onChangeBox={(id, bbox) =>
        setItems((xs) => xs.map((x) => (x.id === id ? { ...x, bbox } : x)))
      }
      onCreate={() => {}}
    />
  );
}

const svgOf = (c: HTMLElement) => c.querySelector("svg") as SVGSVGElement;
const dimOf = (c: HTMLElement) => c.querySelector<SVGPathElement>("path[data-dim]");
const boxRect = (c: HTMLElement, id: string) =>
  c.querySelector(`g[data-item="${id}"] > rect, g[data-proposed="${id}"] > rect`) as Element;

interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** 遮罩 path 的子路径（M x0 y0 H x1 V y1 H x0 Z）按矩形读出：外框在前，挖空在后 */
function subRects(path: SVGPathElement): Rect[] {
  return (path.getAttribute("d") ?? "")
    .split("M")
    .filter(Boolean)
    .map((sub) => {
      const n = (sub.match(/-?\d+(?:\.\d+)?/g) ?? []).map(Number);
      const [x0 = Number.NaN, y0 = Number.NaN, x1 = Number.NaN, y1 = Number.NaN] = n;
      return { x: x0, y: y0, width: x1 - x0, height: y1 - y0 };
    });
}

/** 叠加层上一个框（rect）的位置 */
function rectAttrs(el: Element): Rect {
  const n = (k: string) => Number(el.getAttribute(k));
  return { x: n("x"), y: n("y"), width: n("width"), height: n("height") };
}

const WHOLE: Rect = { x: -100, y: -50, width: 200, height: 100 };

/** 有遮罩、对象为 id，挖空的矩形与该框显示的位置一致；返回挖空的矩形 */
function expectDimOn(c: HTMLElement, id: string): Rect {
  const dim = dimOf(c);
  expect(dim).not.toBeNull();
  if (!dim) throw new Error("no dim");
  expect(dim).toHaveAttribute("data-dim", id);
  const [outer, hole, ...rest] = subRects(dim);
  expect(rest).toEqual([]);
  expect(outer).toEqual(WHOLE);
  expect(hole).toEqual(rectAttrs(boxRect(c, id)));
  return hole as Rect;
}

describe("暗化框外的画面", () => {
  it("选中基准条目时出现遮罩：外框为整张图，evenodd 挖空选中的框；遮罩在所有框之下", () => {
    const { container } = render(<Harness initial="it_1" />);
    expect(expectDimOn(container, "it_1")).toEqual({ x: -40, y: -30, width: 90, height: 50 });
    const dim = dimOf(container);
    expect(dim).toHaveAttribute("fill-rule", "evenodd");
    expect(svgOf(container).firstElementChild).toBe(dim);
  });

  it("遮罩不拦截指针：pointer-events 为 none", () => {
    const { container } = render(<Harness initial="it_1" />);
    expect(dimOf(container)).toHaveAttribute("pointer-events", "none");
  });

  it("点击框选中时出现，换选另一个框时挖空跟着换，在框外点击取消选中后消失", () => {
    const { container } = render(<Harness />);
    expect(dimOf(container)).toBeNull();

    fireEvent.pointerDown(boxRect(container, "it_2"), { button: 0, clientX: 160, clientY: 80 });
    fireEvent.pointerUp(svgOf(container), { clientX: 160, clientY: 80 });
    expect(expectDimOn(container, "it_2")).toEqual({ x: 20, y: 10, width: 70, height: 30 });

    fireEvent.pointerDown(boxRect(container, "it_1"), { button: 0, clientX: 100, clientY: 50 });
    fireEvent.pointerUp(svgOf(container), { clientX: 100, clientY: 50 });
    expectDimOn(container, "it_1");

    fireEvent.pointerDown(svgOf(container), { button: 0, clientX: 5, clientY: 95 });
    fireEvent.pointerUp(svgOf(container), { clientX: 5, clientY: 95 });
    expect(dimOf(container)).toBeNull();
  });

  it("拖动与调整选中的框时，挖空在松开之前就跟着走", () => {
    const { container } = render(<Harness initial="it_1" />);
    const svg = svgOf(container);
    // 移动：按在框内 (0, 0)，拖到 (10, 10)
    fireEvent.pointerDown(boxRect(container, "it_1"), { button: 0, clientX: 100, clientY: 50 });
    fireEvent.pointerMove(svg, { clientX: 110, clientY: 60 });
    expect(expectDimOn(container, "it_1")).toEqual({ x: -30, y: -20, width: 90, height: 50 });
    fireEvent.pointerUp(svg, { clientX: 110, clientY: 60 });
    expectDimOn(container, "it_1");

    // 调整：右下角手柄拖到 (90, 45)
    const se = container.querySelector('[data-handle="se"]') as Element;
    fireEvent.pointerDown(se, { button: 0, clientX: 160, clientY: 80 });
    fireEvent.pointerMove(svg, { clientX: 190, clientY: 95 });
    expect(expectDimOn(container, "it_1")).toEqual({ x: -30, y: -20, width: 120, height: 65 });
    fireEvent.pointerUp(svg, { clientX: 190, clientY: 95 });
    expectDimOn(container, "it_1");
  });

  it("高亮区域提议时出现遮罩，挖空为提议的框；同时有选中的条目时取选中的那个", () => {
    const highlighted = render(<Harness highlightId="it_p1" />);
    expect(expectDimOn(highlighted.container, "it_p1")).toEqual({
      x: -90,
      y: -45,
      width: 80,
      height: 40,
    });
    highlighted.unmount();

    const both = render(<Harness initial="it_2" highlightId="it_p1" />);
    expectDimOn(both.container, "it_2");
    both.unmount();

    // 片段链接指向基准条目时的高亮只加粗框，不暗化
    const linked = render(<Harness highlightId="it_1" />);
    expect(dimOf(linked.container)).toBeNull();
  });

  it("整图条目（border）被选中或其提议被高亮时不暗化；选中 border 时高亮的提议也不顶替", () => {
    const selected = render(<Harness initial="it_3" />);
    expect(dimOf(selected.container)).toBeNull();
    selected.unmount();

    const proposed = render(<Harness highlightId="it_p2" />);
    expect(dimOf(proposed.container)).toBeNull();
    proposed.unmount();

    const both = render(<Harness initial="it_3" highlightId="it_p1" />);
    expect(dimOf(both.container)).toBeNull();
  });

  it("隐藏图层时不暗化", () => {
    const { container } = render(<Harness initial="it_1" hidden />);
    expect(dimOf(container)).toBeNull();
  });
});
