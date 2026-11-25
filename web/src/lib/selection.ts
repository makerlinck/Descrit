// 资源网格的选择模型（纯函数，不依赖 React）。
//
// 两种形态：
// - ids：显式选中的资源；
// - all：「全选当前筛选结果」，只记录被排除的资源（except）。提交给后端时转换为 Selection.filter，
//   因此不需要把全部结果加载到前端。
//
// anchor 是 Shift 范围选的起点；lead 是最近一次交互的资源（键盘移动、空格预览、Enter 打开的对象）。
import type { AssetFilter, AssetId, Selection } from "../api/types";

export type SelectionModel =
  | { mode: "ids"; ids: ReadonlySet<AssetId>; anchor: AssetId | null; lead: AssetId | null }
  | { mode: "all"; except: ReadonlySet<AssetId>; anchor: AssetId | null; lead: AssetId | null };

export interface ClickModifiers {
  /** Ctrl / ⌘：加选或减选 */
  toggle: boolean;
  /** Shift：从 anchor 到当前项的范围 */
  range: boolean;
}

const EMPTY: ReadonlySet<AssetId> = new Set();

export const emptySelection: SelectionModel = {
  mode: "ids",
  ids: EMPTY,
  anchor: null,
  lead: null,
};

export function isSelected(model: SelectionModel, id: AssetId): boolean {
  return model.mode === "ids" ? model.ids.has(id) : !model.except.has(id);
}

/** 选中数量。all 形态需要当前筛选结果的总数。 */
export function selectedCount(model: SelectionModel, total: number): number {
  if (model.mode === "ids") return model.ids.size;
  return Math.max(0, total - model.except.size);
}

function rangeIds(items: readonly AssetId[], from: AssetId, to: AssetId): AssetId[] | null {
  const a = items.indexOf(from);
  const b = items.indexOf(to);
  if (a < 0 || b < 0) return null;
  const [lo, hi] = a <= b ? [a, b] : [b, a];
  return items.slice(lo, hi + 1);
}

function withIds(model: SelectionModel, add: Iterable<AssetId>): SelectionModel {
  if (model.mode === "ids") {
    const ids = new Set(model.ids);
    for (const id of add) ids.add(id);
    return { ...model, ids };
  }
  const except = new Set(model.except);
  for (const id of add) except.delete(id);
  return { ...model, except };
}

/**
 * 单击网格中的资源。
 * @param items 当前已加载的资源 ID，按网格顺序排列（Shift 范围选在其中计算）
 */
export function clickSelect(
  model: SelectionModel,
  id: AssetId,
  items: readonly AssetId[],
  mods: ClickModifiers,
): SelectionModel {
  if (mods.range && model.anchor !== null) {
    const range = rangeIds(items, model.anchor, id);
    if (range) {
      if (mods.toggle) {
        return { ...withIds(model, range), lead: id };
      }
      return { mode: "ids", ids: new Set(range), anchor: model.anchor, lead: id };
    }
  }
  if (mods.toggle) {
    if (model.mode === "ids") {
      const ids = new Set(model.ids);
      if (ids.has(id)) ids.delete(id);
      else ids.add(id);
      return { mode: "ids", ids, anchor: id, lead: id };
    }
    const except = new Set(model.except);
    if (except.has(id)) except.delete(id);
    else except.add(id);
    return { mode: "all", except, anchor: id, lead: id };
  }
  return { mode: "ids", ids: new Set([id]), anchor: id, lead: id };
}

/** Ctrl+A：全选当前筛选结果（包括尚未加载的部分）。 */
export function selectAll(model: SelectionModel): SelectionModel {
  return { mode: "all", except: EMPTY, anchor: model.anchor, lead: model.lead };
}

export function clearSelection(): SelectionModel {
  return emptySelection;
}

/**
 * 框选。
 * @param additive 按住 Ctrl/⌘ 或 Shift 时在原选择上追加
 */
export function boxSelect(
  model: SelectionModel,
  hits: readonly AssetId[],
  additive: boolean,
): SelectionModel {
  const lead = hits.length > 0 ? (hits[hits.length - 1] ?? null) : model.lead;
  if (additive) {
    return { ...withIds(model, hits), lead };
  }
  return { mode: "ids", ids: new Set(hits), anchor: hits[0] ?? null, lead };
}

/**
 * 键盘移动（方向键）。extend 为 true（按住 Shift）时从 anchor 扩展范围。
 * @param delta 在 items 中的位移；越界时停在两端
 */
export function moveLead(
  model: SelectionModel,
  items: readonly AssetId[],
  delta: number,
  extend: boolean,
): SelectionModel {
  if (items.length === 0) return model;
  const current = model.lead !== null ? items.indexOf(model.lead) : -1;
  const nextIndex =
    current < 0 ? (delta >= 0 ? 0 : items.length - 1) : clamp(current + delta, 0, items.length - 1);
  const next = items[nextIndex];
  if (next === undefined) return model;
  if (extend && model.anchor !== null) {
    const range = rangeIds(items, model.anchor, next);
    if (range) return { mode: "ids", ids: new Set(range), anchor: model.anchor, lead: next };
  }
  return { mode: "ids", ids: new Set([next]), anchor: next, lead: next };
}

function clamp(v: number, lo: number, hi: number): number {
  return Math.min(hi, Math.max(lo, v));
}

/**
 * 转换为契约中的 Selection。没有选中任何资源时返回 null。
 * @param filter 当前筛选条件（all 形态提交为 Selection.filter）
 */
export function toSelection(model: SelectionModel, filter: AssetFilter): Selection | null {
  if (model.mode === "ids") {
    if (model.ids.size === 0) return null;
    return { kind: "ids", ids: [...model.ids] };
  }
  if (model.except.size === 0) return { kind: "filter", filter };
  return { kind: "filter", filter, except: [...model.except] };
}

/**
 * 按 Meta.limits.max_selection_ids 把 ids 形态的选择拆成多个请求；filter 形态原样返回。
 */
export function splitSelection(selection: Selection, maxIds: number): Selection[] {
  if (selection.kind === "filter") return [selection];
  if (selection.ids.length <= maxIds) return [selection];
  const out: Selection[] = [];
  for (let i = 0; i < selection.ids.length; i += maxIds) {
    out.push({ kind: "ids", ids: selection.ids.slice(i, i + maxIds) });
  }
  return out;
}
