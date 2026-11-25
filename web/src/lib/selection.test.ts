import { describe, expect, it } from "vitest";
import type { AssetFilter } from "../api/types";
import {
  boxSelect,
  clickSelect,
  emptySelection,
  isSelected,
  moveLead,
  type SelectionModel,
  selectAll,
  selectedCount,
  splitSelection,
  toSelection,
} from "./selection";

const id = (n: number) => n.toString(16).padStart(64, "0");
/** 已加载项中被选中的资源，按网格顺序（断言用） */
const selectedLoaded = (m: SelectionModel, list: readonly string[]) =>
  list.filter((x) => isSelected(m, x));
const items = Array.from({ length: 10 }, (_, i) => id(i));
const none = { toggle: false, range: false };
const ctrl = { toggle: true, range: false };
const shift = { toggle: false, range: true };
const ctrlShift = { toggle: true, range: true };
const filter: AssetFilter = { status: "active", mime: ["image/png"] };

describe("选择模型", () => {
  it("单击只选中一项并设置锚点", () => {
    let m = clickSelect(emptySelection, id(2), items, none);
    m = clickSelect(m, id(5), items, none);
    expect(selectedLoaded(m, items)).toEqual([id(5)]);
    expect(m.anchor).toBe(id(5));
  });

  it("Ctrl/⌘ 单击切换选中", () => {
    let m = clickSelect(emptySelection, id(1), items, none);
    m = clickSelect(m, id(3), items, ctrl);
    expect(selectedLoaded(m, items)).toEqual([id(1), id(3)]);
    m = clickSelect(m, id(1), items, ctrl);
    expect(selectedLoaded(m, items)).toEqual([id(3)]);
  });

  it("Shift 单击从锚点选到当前项，锚点不变", () => {
    let m = clickSelect(emptySelection, id(2), items, none);
    m = clickSelect(m, id(6), items, shift);
    expect(selectedLoaded(m, items)).toEqual([id(2), id(3), id(4), id(5), id(6)]);
    expect(m.anchor).toBe(id(2));
    // 反方向：替换为新的范围
    m = clickSelect(m, id(0), items, shift);
    expect(selectedLoaded(m, items)).toEqual([id(0), id(1), id(2)]);
    expect(m.lead).toBe(id(0));
  });

  it("Ctrl+Shift 单击把范围追加到原选择", () => {
    let m = clickSelect(emptySelection, id(8), items, none);
    m = clickSelect(m, id(1), items, ctrl);
    m = clickSelect(m, id(3), items, ctrlShift);
    expect(selectedLoaded(m, items)).toEqual([id(1), id(2), id(3), id(8)]);
  });

  it("没有锚点时 Shift 单击等同单击", () => {
    const m = clickSelect(emptySelection, id(4), items, shift);
    expect(selectedLoaded(m, items)).toEqual([id(4)]);
  });

  it("Ctrl+A 全选转换为 Selection.filter", () => {
    const m = selectAll(clickSelect(emptySelection, id(1), items, none));
    expect(m.mode).toBe("all");
    expect(selectedCount(m, 100_000)).toBe(100_000);
    expect(isSelected(m, id(9))).toBe(true);
    expect(toSelection(m, filter)).toEqual({ kind: "filter", filter });
  });

  it("全选后 Ctrl 单击排除个别资源，提交为 except", () => {
    let m = selectAll(emptySelection);
    m = clickSelect(m, id(3), items, ctrl);
    m = clickSelect(m, id(7), items, ctrl);
    expect(isSelected(m, id(3))).toBe(false);
    expect(selectedCount(m, 1000)).toBe(998);
    expect(toSelection(m, filter)).toEqual({ kind: "filter", filter, except: [id(3), id(7)] });
    // 再次 Ctrl 单击恢复选中
    m = clickSelect(m, id(3), items, ctrl);
    expect(toSelection(m, filter)).toEqual({ kind: "filter", filter, except: [id(7)] });
  });

  it("全选后普通单击回到显式选择", () => {
    const m = clickSelect(selectAll(emptySelection), id(2), items, none);
    expect(m.mode).toBe("ids");
    expect(toSelection(m, filter)).toEqual({ kind: "ids", ids: [id(2)] });
  });

  it("全选后 Shift 范围选替换为显式范围", () => {
    let m = clickSelect(emptySelection, id(1), items, none);
    m = selectAll(m);
    m = clickSelect(m, id(3), items, shift);
    expect(toSelection(m, filter)).toEqual({ kind: "ids", ids: [id(1), id(2), id(3)] });
  });

  it("空选择不产生 Selection", () => {
    expect(toSelection(emptySelection, filter)).toBeNull();
  });

  it("框选：替换或追加", () => {
    let m = clickSelect(emptySelection, id(0), items, none);
    m = boxSelect(m, [id(4), id(5)], false);
    expect(selectedLoaded(m, items)).toEqual([id(4), id(5)]);
    m = boxSelect(m, [id(8)], true);
    expect(selectedLoaded(m, items)).toEqual([id(4), id(5), id(8)]);
    // 全选状态下追加框选：从 except 中移除
    let all = clickSelect(selectAll(emptySelection), id(6), items, ctrl);
    all = boxSelect(all, [id(6)], true);
    expect(isSelected(all, id(6))).toBe(true);
  });

  it("方向键移动，Shift 扩展范围", () => {
    let m = clickSelect(emptySelection, id(4), items, none);
    m = moveLead(m, items, 1, false);
    expect(selectedLoaded(m, items)).toEqual([id(5)]);
    m = moveLead(m, items, 2, true);
    expect(selectedLoaded(m, items)).toEqual([id(5), id(6), id(7)]);
    m = moveLead(m, items, 100, false);
    expect(m.lead).toBe(id(9));
    expect(moveLead(emptySelection, items, -1, false).lead).toBe(id(9));
  });

  it("按 max_selection_ids 拆分 ids 选择", () => {
    const many = Array.from({ length: 25 }, (_, i) => id(i));
    const parts = splitSelection({ kind: "ids", ids: many }, 10);
    expect(parts).toHaveLength(3);
    expect(parts.map((p) => (p.kind === "ids" ? p.ids.length : 0))).toEqual([10, 10, 5]);
    const f = { kind: "filter" as const, filter };
    expect(splitSelection(f, 10)).toEqual([f]);
  });
});
