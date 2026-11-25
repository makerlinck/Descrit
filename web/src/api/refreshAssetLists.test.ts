// 资源列表的增量刷新：新的第一页接上已加载的部分（spliceFirstPage）。
import { describe, expect, it } from "vitest";
import { type AssetPages, spliceFirstPage } from "./hooks";
import type { AssetPage, AssetSummary } from "./types";

function asset(n: number): AssetSummary {
  return {
    asset_id: n.toString(16).padStart(64, "0"),
    kind: "image",
    title: `a${n}`,
    mime: "image/png",
    width: 10,
    height: 10,
    byte_size: 100,
    imported_at: "2026-11-25T00:00:00Z",
    status: "active",
    trashed_at: null,
    origin: "imported",
    review_state: "empty",
    revision: 0,
    issue_count: 0,
  } as AssetSummary;
}

function page(ids: number[], next: string | null, total: number): AssetPage {
  return { items: ids.map(asset), next_cursor: next, total };
}

const range = (from: number, to: number) => Array.from({ length: to - from }, (_, i) => from + i);

/** 已加载 3 页：0–3、4–7、8–11，后面还有 */
const loaded: AssetPages = {
  pages: [page(range(0, 4), "c4", 20), page(range(4, 8), "c8", 20), page(range(8, 12), "c12", 20)],
  pageParams: [null, "c4", "c8"],
};
const ids = (d: AssetPages) =>
  d.pages.flatMap((p) => p.items.map((a) => Number.parseInt(a.asset_id, 16)));

describe("spliceFirstPage", () => {
  it("顶部新增两项：新第一页接上已加载内容中它最后一项之后的部分，保留原分页，游标沿用原最后一页", () => {
    const first = page([100, 101, 0, 1], "c1", 22);
    const out = spliceFirstPage(loaded, first);
    expect(ids(out)).toEqual([100, 101, 0, 1, ...range(2, 12)]);
    expect(out.pages[out.pages.length - 1]?.next_cursor).toBe("c12");
    expect(out.pages[out.pages.length - 1]?.total).toBe(22);
    // 原来的分页边界保留：页数仍与条数相符，「从头重新拉取」时条数不会变少
    expect(out.pages.map((p) => p.items.length)).toEqual([4, 2, 4, 4]);
    expect(out.pageParams).toEqual([null, "c1", "c4", "c8"]);
  });

  it("去掉已知移出的资源", () => {
    const first = page([0, 1, 2, 3], "c3", 18);
    const out = spliceFirstPage(loaded, first, new Set([5, 9].map((n) => asset(n).asset_id)));
    expect(ids(out)).toEqual([0, 1, 2, 3, 4, 6, 7, 8, 10, 11]);
  });

  it("新第一页的最后一项不在已加载内容中：只保留第一页", () => {
    const first = page([0, 1, 2, 999], "c999", 21);
    const out = spliceFirstPage(loaded, first);
    expect(ids(out)).toEqual([0, 1, 2, 999]);
    expect(out.pages).toHaveLength(1);
    expect(out.pages[0]?.next_cursor).toBe("c999");
  });

  it("结果只有一页（没有下一页）：只保留第一页", () => {
    const out = spliceFirstPage(loaded, page([0, 1], null, 2));
    expect(ids(out)).toEqual([0, 1]);
    expect(out.pages[0]?.next_cursor).toBeNull();
  });

  it("新第一页覆盖了已加载的全部内容：只保留第一页，继续用它的游标", () => {
    const out = spliceFirstPage(loaded, page(range(0, 12), "c12", 20));
    expect(out.pages).toHaveLength(1);
    expect(out.pages[0]?.next_cursor).toBe("c12");
  });
});
