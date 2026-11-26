// 拖放的纯函数（plan §4.4、F2）：拖动解析为 Selection、放置目标判定、下载文件名与 DownloadURL。
import { describe, expect, it } from "vitest";
import {
  ASSET_DRAG_TYPE,
  canDropAssets,
  downloadFileName,
  downloadUrl,
  dragSelection,
  dragTransferData,
  supportsDownloadUrl,
} from "./dragDrop";
import { emptySelection, type SelectionModel, splitSelection } from "./selection";

const A = "a".repeat(64);
const B = "b".repeat(64);
const C = "c".repeat(64);
const filter = { status: "active" as const, tags_include: ["rain"] };

describe("拖动解析为 Selection", () => {
  it("拖动的卡片在选择中：拖动整个选择（ids）", () => {
    const sel: SelectionModel = { mode: "ids", ids: new Set([A, B]), anchor: A, lead: B };
    expect(dragSelection(sel, B, filter, 100)).toEqual({
      selection: { kind: "ids", ids: [A, B] },
      count: 2,
      fromSelection: true,
    });
  });

  it("拖动的卡片不在选择中：只拖这一张，不是当前选择", () => {
    const sel: SelectionModel = { mode: "ids", ids: new Set([A, B]), anchor: A, lead: B };
    expect(dragSelection(sel, C, filter, 100)).toEqual({
      selection: { kind: "ids", ids: [C] },
      count: 1,
      fromSelection: false,
    });
    expect(dragSelection(emptySelection, C, filter, 100).selection).toEqual({
      kind: "ids",
      ids: [C],
    });
  });

  it("全选筛选结果：Selection.filter 带 except，张数为总数减去排除的", () => {
    const sel: SelectionModel = { mode: "all", except: new Set([C]), anchor: null, lead: null };
    expect(dragSelection(sel, A, filter, 100)).toEqual({
      selection: { kind: "filter", filter, except: [C] },
      count: 99,
      fromSelection: true,
    });
    // 被排除的卡片不在选择中
    expect(dragSelection(sel, C, filter, 100).selection).toEqual({ kind: "ids", ids: [C] });
  });

  it("ids 超过 max_selection_ids 时拆分（与批量操作条相同）", () => {
    const ids = Array.from({ length: 5 }, (_, i) => String(i).repeat(64));
    const sel: SelectionModel = { mode: "ids", ids: new Set(ids), anchor: null, lead: null };
    const drag = dragSelection(sel, ids[0] ?? "", filter, 5);
    expect(
      splitSelection(drag.selection, 2).map((s) => (s.kind === "ids" ? s.ids.length : 0)),
    ).toEqual([2, 2, 1]);
  });
});

describe("放置目标", () => {
  const manual = { kind: "collection", collectionId: "M1", collectionKind: "manual" } as const;
  const smart = { kind: "collection", collectionId: "S1", collectionKind: "smart" } as const;
  it("手动集合与回收站可以；智能集合、全部资源、当前所在的手动集合不可以", () => {
    const all = { kind: "all" } as const;
    expect(canDropAssets(manual, all)).toBe(true);
    expect(canDropAssets({ kind: "trash" }, all)).toBe(true);
    expect(canDropAssets(smart, all)).toBe(false);
    expect(canDropAssets({ kind: "all" }, all)).toBe(false);
    expect(canDropAssets(manual, { kind: "collection", collectionId: "M1" })).toBe(false);
    expect(canDropAssets(manual, { kind: "collection", collectionId: "M2" })).toBe(true);
  });

  it("回收站视图中不能拖向集合与回收站", () => {
    expect(canDropAssets(manual, { kind: "trash" })).toBe(false);
    expect(canDropAssets({ kind: "trash" }, { kind: "trash" })).toBe(false);
  });
});

describe("下载文件名（与服务端同一规则）", () => {
  it("标题加扩展名；中文原样", () => {
    expect(downloadFileName("雨夜街景", "image/png", A)).toBe("雨夜街景.png");
    expect(downloadFileName("img_0001", "image/jpeg", A)).toBe("img_0001.jpg");
  });

  it("非法字符与控制字符换成 _，去掉首尾空白与末尾的点", () => {
    expect(downloadFileName(' a/b\\c:d*e?f"g<h>i|j\u0001 ', "image/webp", A)).toBe(
      "a_b_c_d_e_f_g_h_i_j_.webp",
    );
    expect(downloadFileName("name...", "image/png", A)).toBe("name.png");
  });

  it("标题已以扩展名结尾时不重复", () => {
    expect(downloadFileName("photo.jpg", "image/jpeg", A)).toBe("photo.jpg");
    expect(downloadFileName("photo.png", "image/jpeg", A)).toBe("photo.png.jpg");
  });

  it("截断到 200 字节以内（不切开字符）", () => {
    const name = downloadFileName("字".repeat(100), "image/png", A);
    const stem = name.slice(0, -4);
    expect(new TextEncoder().encode(stem).length).toBeLessThanOrEqual(200);
    expect(stem).toBe("字".repeat(66));
  });

  it("处理后为空时用 asset_id 的前 12 位", () => {
    expect(downloadFileName(" ... ", "image/png", A)).toBe(`${A.slice(0, 12)}.png`);
  });

  // 1cc23da 的完整规则；后端加入同样的向量，联调时对照
  it("反复去掉首尾空白与末尾的点，直到不再变化", () => {
    expect(downloadFileName("a . .", "image/png", A)).toBe("a.png");
    expect(downloadFileName(" . a . . 　", "image/png", A)).toBe(". a.png");
  });

  it("Unicode Cc（含 U+0080–U+009F）换成 _；U+0085 虽是空白也先被换掉", () => {
    expect(downloadFileName("a\u0085b", "image/png", A)).toBe("a_b.png");
    expect(downloadFileName("\u0085a\u009f", "image/png", A)).toBe("_a_.png");
  });

  it("U+FEFF 不算空白：首尾的 U+FEFF 保留", () => {
    expect(downloadFileName("﻿name﻿", "image/png", A)).toBe("﻿name﻿.png");
  });

  it("Windows 保留名（第一个点之前，不区分大小写）前面加 _", () => {
    expect(downloadFileName("CON", "image/png", A)).toBe("_CON.png");
    expect(downloadFileName("con.backup", "image/png", A)).toBe("_con.backup.png");
    expect(downloadFileName("Lpt9.x", "image/png", A)).toBe("_Lpt9.x.png");
    expect(downloadFileName("CONSOLE", "image/png", A)).toBe("CONSOLE.png");
  });

  it("保留名补全（ae4426f）：COM0 / LPT0、上标数字，点之前的部分先去掉末尾空白", () => {
    expect(downloadFileName("CON .txt", "image/png", A)).toBe("_CON .txt.png");
    expect(downloadFileName("com0", "image/png", A)).toBe("_com0.png");
    expect(downloadFileName("LPT\u00b9", "image/png", A)).toBe("_LPT\u00b9.png");
    expect(downloadFileName("Lpt\u00b2.x", "image/png", A)).toBe("_Lpt\u00b2.x.png");
    expect(downloadFileName("COM\u00b3", "image/png", A)).toBe("_COM\u00b3.png");
    // 上标 4 与普通的两位数不是保留名
    expect(downloadFileName("COM\u2074", "image/png", A)).toBe("COM\u2074.png");
    expect(downloadFileName("COM10", "image/png", A)).toBe("COM10.png");
  });

  it("扩展名不区分大小写；jpeg 另外接受 .jpeg", () => {
    expect(downloadFileName("photo.JPEG", "image/jpeg", A)).toBe("photo.JPEG");
    expect(downloadFileName("photo.JPG", "image/jpeg", A)).toBe("photo.JPG");
    expect(downloadFileName("photo.jpeg", "image/png", A)).toBe("photo.jpeg.png");
  });

  it("多字节标题截断在 200 字节的字符边界，截断后再去一次首尾空白与末尾的点", () => {
    // 199 个 ASCII 之后是 3 字节的字符：放不下，截在 199 字节
    expect(downloadFileName(`${"a".repeat(199)}雨`, "image/png", A)).toBe(`${"a".repeat(199)}.png`);
    // 截断后末尾是空白与点：再去掉
    expect(downloadFileName(`${"b".repeat(197)} .雨`, "image/png", A)).toBe(
      `${"b".repeat(197)}.png`,
    );
  });
});

describe("拖出：DownloadURL", () => {
  const asset = { asset_id: A, title: "雨夜", mime: "image/png" as const };
  it("格式为 <mime>:<文件名>:<绝对地址>/media/originals/<id>?download=true", () => {
    expect(downloadUrl(asset, "http://localhost:3000")).toBe(
      `image/png:雨夜.png:http://localhost:3000/media/originals/${A}?download=true`,
    );
  });

  it("只拖一张、且浏览器支持时才有；多张或不支持时只有应用内的类型", () => {
    const one = { selection: { kind: "ids" as const, ids: [A] }, count: 1, fromSelection: false };
    const two = { selection: { kind: "ids" as const, ids: [A, B] }, count: 2, fromSelection: true };
    expect(dragTransferData(one, asset, "http://h", true)).toEqual({
      [ASSET_DRAG_TYPE]: "1",
      DownloadURL: `image/png:雨夜.png:http://h/media/originals/${A}?download=true`,
    });
    expect(dragTransferData(two, asset, "http://h", true)).toEqual({ [ASSET_DRAG_TYPE]: "2" });
    expect(dragTransferData(one, asset, "http://h", false)).toEqual({ [ASSET_DRAG_TYPE]: "1" });
    expect(supportsDownloadUrl("Mozilla/5.0 Chrome/120.0 Safari/537.36")).toBe(true);
    expect(supportsDownloadUrl("Mozilla/5.0 Firefox/120.0")).toBe(false);
  });
});
