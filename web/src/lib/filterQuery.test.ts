import { describe, expect, it } from "vitest";
import {
  emptyFilter,
  filterConditions,
  type LibraryView,
  localDateToTimestamp,
  parseFilterParams,
  scopePath,
  toAssetFilter,
  toAssetQuery,
  writeFilterParams,
} from "./filterQuery";

const COLL = "01HZX3N2Q8B7K5M4R6T9V0W1Y2";

function view(patch: Partial<LibraryView> = {}): LibraryView {
  return { scope: { kind: "all" }, filter: emptyFilter, sort: "imported_desc", ...patch };
}

describe("筛选到查询的映射", () => {
  it("全部资源：status=active，没有其它条件", () => {
    expect(toAssetFilter(view())).toEqual({ status: "active" });
  });

  it("回收站：status=trashed", () => {
    expect(toAssetFilter(view({ scope: { kind: "trash" } }))).toEqual({ status: "trashed" });
  });

  it("集合：带 collection_id", () => {
    expect(toAssetFilter(view({ scope: { kind: "collection", collectionId: COLL } }))).toEqual({
      status: "active",
      collection_id: COLL,
    });
  });

  it("各筛选条件映射到 AssetFilter 字段，空值与非法值省略", () => {
    const f = toAssetFilter(
      view({
        filter: {
          text: "  rain  ",
          reviewStates: ["verified", "empty"],
          mimes: ["image/webp", "image/png"],
          origin: "imported",
          importedAfter: "2026-11-01T00:00:00Z",
          importedBefore: null,
          minWidth: 1024.7,
          minHeight: 0,
        },
      }),
    );
    expect(f).toEqual({
      status: "active",
      text: "rain",
      review_states: ["empty", "verified"],
      mime: ["image/png", "image/webp"],
      origin: "imported",
      imported_after: "2026-11-01T00:00:00Z",
      min_width: 1024,
    });
  });

  it("text 截断到 200 字符", () => {
    const f = filterConditions({ ...emptyFilter, text: "x".repeat(300) });
    expect(f.text).toHaveLength(200);
  });

  it("AssetQuery 带排序、分页大小与游标", () => {
    expect(toAssetQuery(view({ sort: "title_asc" }), "abc", 100)).toEqual({
      filter: { status: "active" },
      sort: "title_asc",
      limit: 100,
      cursor: "abc",
    });
    expect(toAssetQuery(view())).not.toHaveProperty("cursor");
  });

  it("地址栏参数往返", () => {
    const filter = {
      ...emptyFilter,
      text: "雨 夜",
      reviewStates: ["draft" as const],
      mimes: ["image/jpeg" as const],
      minHeight: 512,
      importedBefore: "2026-11-20T00:00:00Z",
    };
    const params = writeFilterParams(new URLSearchParams("asset=abc"), filter, "size_desc");
    expect(params.get("asset")).toBe("abc");
    const parsed = parseFilterParams(params);
    expect(parsed.sort).toBe("size_desc");
    expect(parsed.filter).toEqual(filter);
  });

  it("忽略地址栏中的非法值", () => {
    const parsed = parseFilterParams(
      new URLSearchParams("state=bogus,empty&mime=gif&origin=x&minw=-3&sort=nope&after=notadate"),
    );
    expect(parsed.filter.reviewStates).toEqual(["empty"]);
    expect(parsed.filter.mimes).toEqual([]);
    expect(parsed.filter.origin).toBeNull();
    expect(parsed.filter.minWidth).toBeNull();
    expect(parsed.filter.importedAfter).toBeNull();
    expect(parsed.sort).toBe("imported_desc");
  });

  it("默认排序不写入地址栏", () => {
    expect(writeFilterParams(new URLSearchParams(), emptyFilter, "imported_desc").toString()).toBe(
      "",
    );
  });

  it("本地日期转换为 UTC 时间戳", () => {
    const start = localDateToTimestamp("2026-11-01");
    const end = localDateToTimestamp("2026-11-01", true);
    expect(start).toMatch(/Z$/);
    expect(Date.parse(end ?? "") - Date.parse(start ?? "")).toBe(24 * 3600 * 1000);
    expect(localDateToTimestamp("11/01/2026")).toBeNull();
  });

  it("范围到路由", () => {
    expect(scopePath({ kind: "all" })).toBe("/library");
    expect(scopePath({ kind: "trash" })).toBe("/library/trash");
    expect(scopePath({ kind: "collection", collectionId: COLL })).toBe(
      `/library/collections/${COLL}`,
    );
  });
});
