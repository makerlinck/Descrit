// 资源列表增量刷新的正确性（复核中发现的回归）：刷新后继续向下滚动到底，显示的内容必须与服务端一致，
// 不缺、不多、不重复。场景来自评审的探针：非默认排序下新资源落在已加载范围内或之后（真实后端
// 「导入时间 ↑」导入 50 张、mock「标题 A→Z」）、其它窗口移入回收站、刷新时列表正在加载下一页。
import { InfiniteQueryObserver, QueryClient } from "@tanstack/react-query";
import { delay, http } from "msw";
import { describe, expect, it } from "vitest";
import type { MockDb } from "../mocks/db";
import { installMockDb, server } from "../mocks/node";
import { recordRequests } from "../test/renderApp";
import { api, unwrap } from "./client";
import { type AssetPages, queryKeys, type RefreshHint, refreshAssetLists } from "./hooks";
import type { AssetPage, AssetQuery } from "./types";

function png(w: number, salt: number): Uint8Array<ArrayBuffer> {
  const b = new Uint8Array(64);
  b.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
  const dv = new DataView(b.buffer);
  dv.setUint32(16, w);
  dv.setUint32(20, 48);
  b[60] = salt & 255;
  b[61] = (salt >> 8) & 255;
  return b;
}

/** 通过上传导入新资源，返回新资源的 ID */
async function importFiles(db: MockDb, names: string[]): Promise<string[]> {
  const before = new Set(
    db
      .queryAssets({ filter: { status: "active" }, sort: "imported_desc", limit: 500 })
      .items.map((a) => a.asset_id),
  );
  const s = db.createUploadSession(null, names.length);
  db.uploadFiles(
    s.session_id,
    names.map((n, k) => new File([png(64 + k, 7000 + k)], `${n}.png`, { type: "image/png" })),
    10,
  );
  db.finishUpload(s.session_id);
  for (let i = 0; i < 400 && !["done", "failed"].includes(db.getJob(s.job.job_id).status); i++) {
    await new Promise((r) => setTimeout(r, 5));
  }
  return db
    .queryAssets({ filter: { status: "active" }, sort: "imported_desc", limit: names.length })
    .items.map((a) => a.asset_id)
    .filter((id) => !before.has(id));
}

async function setup(
  sort: AssetQuery["sort"],
  assetCount: number,
  pages: number,
  before?: (db: MockDb) => void,
) {
  const db = installMockDb({ assetCount, trashedCount: 0, seedJobs: false, itemDelayMs: 0 });
  before?.(db);
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: 60_000 } } });
  const query: AssetQuery = { filter: { status: "active" }, sort, limit: 200 };
  const obs = new InfiniteQueryObserver(qc, {
    queryKey: queryKeys.assets(query),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam }) =>
      unwrap(
        api.POST("/api/assets/query", {
          body: pageParam ? { ...query, cursor: pageParam } : query,
        }),
      ),
    getNextPageParam: (last: AssetPage) => last.next_cursor,
  });
  const unsubscribe = obs.subscribe(() => {});
  await obs.refetch();
  for (let i = 1; i < pages; i++) await obs.fetchNextPage();
  const data = () => qc.getQueryData<AssetPages>(queryKeys.assets(query));
  const shown = () => (data()?.pages ?? []).flatMap((p) => p.items.map((a) => a.asset_id));
  /** 继续向下滚动直到没有下一页 */
  const scrollToEnd = async () => {
    for (let i = 0; i < 50 && obs.getCurrentResult().hasNextPage; i++) await obs.fetchNextPage();
  };
  /** 服务端当前的完整结果 */
  const truth = async () => {
    const out: string[] = [];
    let cursor: string | null = null;
    do {
      const p: AssetPage = await unwrap(
        api.POST("/api/assets/query", { body: cursor ? { ...query, cursor } : query }),
      );
      out.push(...p.items.map((a) => a.asset_id));
      cursor = p.next_cursor;
    } while (cursor);
    return out;
  };
  return { db, qc, obs, query, shown, data, scrollToEnd, truth, unsubscribe };
}

async function expectMatchesServer(ctx: Awaited<ReturnType<typeof setup>>) {
  await ctx.scrollToEnd();
  const shown = ctx.shown();
  const truth = await ctx.truth();
  expect(new Set(shown).size).toBe(shown.length); // 不重复
  expect(shown).toEqual(truth); // 不缺、不多、顺序一致
  expect(ctx.data()?.pages.at(-1)?.total).toBe(truth.length);
}

describe("增量刷新后显示的内容与服务端一致", () => {
  it("标题 A→Z：新资源落在已加载范围内（第一页之后）", async () => {
    const ctx = await setup("title_asc", 3000, 5);
    const loaded = ctx.shown();
    const titleAt = (i: number) =>
      ctx
        .data()
        ?.pages.flatMap((p) => p.items)
        .find((a) => a.asset_id === loaded[i])?.title;
    const ids = await importFiles(
      ctx.db,
      [450, 600, 750, 900].map((i) => `${titleAt(i)}~zz`),
    );
    expect(ids).toHaveLength(4);
    await refreshAssetLists(ctx.qc, { changed: ids });
    await expectMatchesServer(ctx);
    ctx.unsubscribe();
  });

  it("导入时间 ↑：已加载到底（3 页），新导入的 50 张排在最后", async () => {
    const ctx = await setup("imported_asc", 450, 3);
    expect(ctx.data()?.pages.at(-1)?.next_cursor).toBeNull();
    const ids = await importFiles(
      ctx.db,
      Array.from({ length: 50 }, (_, i) => `asc_${i}`),
    );
    await refreshAssetLists(ctx.qc, { changed: ids });
    const shown = ctx.shown();
    for (const id of ids) expect(shown).toContain(id);
    await expectMatchesServer(ctx);
    ctx.unsubscribe();
  });

  it("导入时间 ↑：已加载 5 页且到底，新导入的排在最后", async () => {
    const ctx = await setup("imported_asc", 900, 5);
    expect(ctx.data()?.pages.at(-1)?.next_cursor).toBeNull();
    const ids = await importFiles(
      ctx.db,
      Array.from({ length: 50 }, (_, i) => `asc5_${i}`),
    );
    await refreshAssetLists(ctx.qc, { changed: ids });
    await expectMatchesServer(ctx);
    for (const id of ids) expect(ctx.shown()).toContain(id);
    ctx.unsubscribe();
  });

  it("标题 A→Z：其它窗口把已加载范围深处的资源移入回收站（只知道变化的 ID）", async () => {
    const ctx = await setup("title_asc", 3000, 5);
    const loaded = ctx.shown();
    const gone = [500, 700, 950].map((i) => loaded[i] as string);
    ctx.db.trash({ kind: "ids", ids: gone });
    await refreshAssetLists(ctx.qc, { changed: gone });
    await expectMatchesServer(ctx);
    for (const id of gone) expect(ctx.shown()).not.toContain(id);
    ctx.unsubscribe();
  });

  it("导入时间 ↓：其它窗口移入回收站的资源在深处，变化未落在第一页时不接上", async () => {
    const ctx = await setup("imported_desc", 3000, 5);
    const gone = [ctx.shown()[650] as string];
    ctx.db.trash({ kind: "ids", ids: gone });
    await refreshAssetLists(ctx.qc, { changed: gone });
    expect(ctx.shown()).not.toContain(gone[0]);
    await expectMatchesServer(ctx);
    ctx.unsubscribe();
  });

  it("导入时间 ↓：新资源都在第一页时接上已加载的部分，只发一个请求", async () => {
    const ctx = await setup("imported_desc", 3000, 5);
    const before = ctx.shown();
    const ids = await importFiles(ctx.db, ["top_a", "top_b", "top_c"]);
    const rec = recordRequests();
    await refreshAssetLists(ctx.qc, { changed: ids });
    rec.stop();
    expect(rec.requests.filter((r) => r.path === "/api/assets/query")).toHaveLength(1);
    const after = ctx.shown();
    expect(after.slice(0, 3).sort()).toEqual([...ids].sort());
    expect(after.slice(3)).toEqual(before); // 已加载的内容都保留
    await expectMatchesServer(ctx);
    ctx.unsubscribe();
  });

  it("导入时间 ↓：已加载范围内的资源合并了来源（导入重复文件）时仍接上，只重新读取这一个资源", async () => {
    const ctx = await setup("imported_desc", 3000, 5);
    const before = ctx.shown();
    const merged = before[640] as string; // 服务端只是给它加了来源，列表中的位置与内容不变
    const rec = recordRequests();
    await refreshAssetLists(ctx.qc, { changed: [merged] });
    rec.stop();
    expect(rec.requests.filter((r) => r.path === "/api/assets/query")).toHaveLength(1);
    expect(rec.requests.filter((r) => r.path === `/api/assets/${merged}`)).toHaveLength(1);
    expect(ctx.shown()).toEqual(before); // 没有截断，滚动位置不变
    await expectMatchesServer(ctx);
    ctx.unsubscribe();
  });

  it("导入时间 ↓：其它窗口修改了已加载范围内资源的标题，接上后显示新标题", async () => {
    const ctx = await setup("imported_desc", 3000, 5);
    const id = ctx.shown()[720] as string;
    ctx.db.patchAsset(id, "renamed_elsewhere");
    await refreshAssetLists(ctx.qc, { changed: [id] });
    const items = ctx.data()?.pages.flatMap((p) => p.items) ?? [];
    expect(items).toHaveLength(1000);
    expect(items.find((a) => a.asset_id === id)?.title).toBe("renamed_elsewhere");
    await expectMatchesServer(ctx);
    ctx.unsubscribe();
  });

  it("导入时间 ↓：变化的资源排在已加载范围之后（更早导入）时接上，不截断", async () => {
    const ctx = await setup("imported_desc", 3000, 5);
    const before = ctx.shown();
    const far = (await ctx.truth())[2500] as string; // 没有加载
    expect(before).not.toContain(far);
    const rec = recordRequests();
    await refreshAssetLists(ctx.qc, { changed: [far] });
    rec.stop();
    expect(rec.requests.filter((r) => r.path === "/api/assets/query")).toHaveLength(1);
    expect(rec.requests.filter((r) => r.path === `/api/assets/${far}`)).toHaveLength(1);
    expect(ctx.shown()).toEqual(before);
    await expectMatchesServer(ctx);
    ctx.unsubscribe();
  });

  it("导入时间 ↓：其它窗口恢复的资源导入时间落在已加载范围内时不接上", async () => {
    let restored = "";
    const ctx = await setup("imported_desc", 3000, 5, (db) => {
      restored = db.queryAssets({ filter: { status: "active" }, sort: "imported_desc", limit: 500 })
        .items[450]?.asset_id as string;
      db.trash({ kind: "ids", ids: [restored] });
    });
    expect(ctx.shown()).not.toContain(restored);
    ctx.db.restore({ kind: "ids", ids: [restored] });
    await refreshAssetLists(ctx.qc, { changed: [restored] });
    await expectMatchesServer(ctx);
    expect(ctx.shown()).toContain(restored);
    ctx.unsubscribe();
  });

  it("连续两次接上：保留原来的分页，已加载的条数不会变少", async () => {
    const ctx = await setup("imported_desc", 3000, 5);
    for (const batch of [["n1_a", "n1_b"], ["n2_a"]]) {
      const ids = await importFiles(ctx.db, batch);
      const before = ctx.shown().length;
      await refreshAssetLists(ctx.qc, { changed: ids });
      expect(ctx.shown().length).toBe(before + ids.length);
      expect(ctx.data()?.pages.length).toBeGreaterThanOrEqual(5);
    }
    await expectMatchesServer(ctx);
    ctx.unsubscribe();
  });

  it("变化未知（事件中 asset_ids 为空）时不接上", async () => {
    const ctx = await setup("imported_desc", 3000, 5);
    const gone = [ctx.shown()[700] as string];
    ctx.db.trash({ kind: "ids", ids: gone });
    const hint: RefreshHint = { changed: null };
    await refreshAssetLists(ctx.qc, hint);
    await expectMatchesServer(ctx);
    ctx.unsubscribe();
  });

  it("刷新时列表正在加载下一页：等它结束后再刷新，不丢失", async () => {
    const ctx = await setup("imported_desc", 3000, 4);
    server.use(
      http.post("*/api/assets/query", async ({ request }) => {
        const body = (await request.clone().json()) as AssetQuery;
        if (body.cursor) await delay(200);
        return undefined;
      }),
    );
    const paging = ctx.obs.fetchNextPage();
    await new Promise((r) => setTimeout(r, 20));
    const ids = await importFiles(ctx.db, ["during_a", "during_b"]);
    await Promise.all([paging, refreshAssetLists(ctx.qc, { changed: ids })]);
    for (const id of ids) expect(ctx.shown()).toContain(id);
    await expectMatchesServer(ctx);
    ctx.unsubscribe();
  });
});
