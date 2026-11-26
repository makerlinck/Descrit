// 资源库缩略图的拖放（docs/07 S1，plan §4.4）：纯函数部分。
// - 一次拖动解析为 Selection：拖动的卡片在选择中 → 当前选择（ids 或 filter + except）；否则只拖这一张，不改变选择；
// - 放置目标的判定：（目标类型，当前范围）→ 是否可以放置；
// - 拖出窗口：DownloadURL（<mime>:<文件名>:<绝对地址>），文件名与服务端的 Content-Disposition 同一规则。
import type { AssetFilter, AssetId, AssetMime, CollectionKind, Selection } from "../api/types";
import type { LibraryScope } from "./filterQuery";
import { isSelected, type SelectionModel, toSelection } from "./selection";

/** 拖动资源时 dataTransfer 中的类型（值为张数；放置时从 currentDrag 取完整的 Selection） */
export const ASSET_DRAG_TYPE = "application/x-descrit-assets";

export interface AssetDrag {
  selection: Selection;
  /** 张数（全选筛选结果时为总数减去排除的） */
  count: number;
  /** 拖动的是不是当前选择（放置成功后清除选择） */
  fromSelection: boolean;
}

/** 一次拖动的 Selection；选择为空或卡片不在选择中时只拖这一张 */
export function dragSelection(
  model: SelectionModel,
  dragged: AssetId,
  filter: AssetFilter,
  total: number,
): AssetDrag {
  if (isSelected(model, dragged)) {
    const selection = toSelection(model, filter);
    if (selection) {
      const count = model.mode === "ids" ? model.ids.size : Math.max(0, total - model.except.size);
      return { selection, count, fromSelection: true };
    }
  }
  return { selection: { kind: "ids", ids: [dragged] }, count: 1, fromSelection: false };
}

export type AssetDropTarget =
  | { kind: "collection"; collectionId: string; collectionKind: CollectionKind }
  | { kind: "trash" }
  | { kind: "all" };

/**
 * 是否可以放置：手动集合（不是当前所在的那个）与回收站可以；智能集合、「全部资源」不可以；
 * 回收站视图中不能拖向集合与回收站（只能拖出）
 */
export function canDropAssets(target: AssetDropTarget, scope: LibraryScope): boolean {
  if (scope.kind === "trash") return false;
  switch (target.kind) {
    case "trash":
      return true;
    case "all":
      return false;
    case "collection":
      return (
        target.collectionKind === "manual" &&
        !(scope.kind === "collection" && scope.collectionId === target.collectionId)
      );
  }
}

const EXT: Record<AssetMime, string> = {
  "image/jpeg": ".jpg",
  "image/png": ".png",
  "image/webp": ".webp",
};

const MAX_NAME_BYTES = 200;

/** 按 UTF-8 截断到 max 字节以内，不切开字符 */
function truncateBytes(s: string, max: number): string {
  const enc = new TextEncoder();
  if (enc.encode(s).length <= max) return s;
  let out = "";
  let bytes = 0;
  for (const ch of s) {
    const n = enc.encode(ch).length;
    if (bytes + n > max) break;
    out += ch;
    bytes += n;
  }
  return out;
}

/** 换成 _ 的字符：\ / : * ? " < > | 与 Unicode 通用类别 Cc（含 U+0080–U+009F） */
const FORBIDDEN = /[\\/:*?"<>|\p{Cc}]/gu;
/** 首尾的空白（Unicode White_Space 属性）。不用 String.prototype.trim：它还去掉 U+FEFF，这里 U+FEFF 不算空白 */
const EDGE_SPACE = /^\p{White_Space}+|\p{White_Space}+$/gu;
const TRAILING_DOTS = /\.+$/u;
/**
 * Windows 保留名（ae4426f）：CON、PRN、AUX、NUL、COM0–COM9、LPT0–LPT9，以及上标数字的 COM¹ COM² COM³、LPT¹ LPT² LPT³；
 * 与第一个点之前的部分（去掉末尾空白后）不区分大小写比较
 */
const RESERVED = /^(con|prn|aux|nul|com[0-9\u00b9\u00b2\u00b3]|lpt[0-9\u00b9\u00b2\u00b3])$/iu;
const TRAILING_SPACE = /\p{White_Space}+$/u;

/** 第一个点之前的部分（去掉末尾空白后）是否为 Windows 保留名 */
function isReserved(name: string): boolean {
  return RESERVED.test((name.split(".")[0] ?? "").replace(TRAILING_SPACE, ""));
}

/** 反复去掉首尾空白与末尾的点，直到不再变化 */
function trimName(s: string): string {
  let cur = s;
  for (;;) {
    const next = cur.replace(EDGE_SPACE, "").replace(TRAILING_DOTS, "");
    if (next === cur) return cur;
    cur = next;
  }
}

/** 名称是否已以 mime 的扩展名结尾（不区分大小写；jpeg 另外接受 .jpeg） */
function hasExtension(name: string, mime: AssetMime): boolean {
  const lower = name.toLowerCase();
  if (lower.endsWith(EXT[mime])) return true;
  return mime === "image/jpeg" && lower.endsWith(".jpeg");
}

/**
 * 下载文件名（契约 getOriginal 的 download 参数，前后端同一规则）：
 * 1. 标题中的 \ / : * ? " < > | 与 Cc 控制字符换成 _；
 * 2. 反复去掉首尾空白（White_Space）与末尾的点；
 * 3. 截断到 200 字节以内（不切开字符），再做一次第 2 步；
 * 4. 为空时用 asset_id 的前 12 位；
 * 5. 第一个点之前的部分去掉末尾空白后是 Windows 保留名时前面加 _；
 * 6. 加上按 mime 的扩展名，已以它结尾时不再添加。
 */
export function downloadFileName(title: string, mime: AssetMime, assetId: string): string {
  let name = trimName(title.replace(FORBIDDEN, "_"));
  name = trimName(truncateBytes(name, MAX_NAME_BYTES));
  if (!name) name = assetId.slice(0, 12);
  if (isReserved(name)) name = `_${name}`;
  return hasExtension(name, mime) ? name : `${name}${EXT[mime]}`;
}

/** Content-Disposition 的 ASCII 回退名：非 ASCII 字符换成 _ */
export function asciiFallbackName(name: string): string {
  return name.replace(/[^\x20-\x7e]/g, "_");
}

/** Chrome / Edge 的 DownloadURL：<mime>:<文件名>:<绝对地址>/media/originals/<asset_id>?download=true */
export function downloadUrl(
  asset: { asset_id: AssetId; title: string; mime: AssetMime },
  origin: string,
): string {
  const name = downloadFileName(asset.title, asset.mime, asset.asset_id);
  return `${asset.mime}:${name}:${origin}/media/originals/${asset.asset_id}?download=true`;
}

/**
 * 拖动开始时写入 dataTransfer 的数据：资源类型（值为张数）；只拖一张、且浏览器支持 DownloadURL（Chromium）时
 * 另带 DownloadURL，可以拖出窗口导出原图。多张或不支持的浏览器不提供拖出
 */
export function dragTransferData(
  drag: AssetDrag,
  asset: { asset_id: AssetId; title: string; mime: AssetMime } | null,
  origin: string,
  chromium: boolean,
): Record<string, string> {
  const out: Record<string, string> = { [ASSET_DRAG_TYPE]: String(drag.count) };
  if (drag.count === 1 && asset && chromium) out.DownloadURL = downloadUrl(asset, origin);
  return out;
}

/** 浏览器是否支持 DownloadURL（Chrome / Edge 等 Chromium 内核） */
export function supportsDownloadUrl(ua = globalThis.navigator?.userAgent ?? ""): boolean {
  return /Chrome\/|Edg\//.test(ua);
}

// ---------- 进行中的拖动 ----------
// dragover 时读不到 dataTransfer 中的数据，完整的 Selection 放在这里，drop 时取用；
// 侧栏据此高亮可以放置的目标。

let current: AssetDrag | null = null;
const listeners = new Set<() => void>();

export function setCurrentDrag(d: AssetDrag | null) {
  current = d;
  for (const l of listeners) l();
}

export function getCurrentDrag(): AssetDrag | null {
  return current;
}

export function subscribeDrag(cb: () => void): () => void {
  listeners.add(cb);
  return () => {
    listeners.delete(cb);
  };
}
