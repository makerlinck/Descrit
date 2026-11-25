// 深度滚动列表的刷新回退（F6，plan §4.4）：不能安全接上、且已加载超过 3 页时，用 limit=500 依次重拉到
// 视口之后一页（最多 10 个请求），并按视口中第一个可见资源恢复滚动位置。
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { eventsSync } from "../../api/events";
import { type AssetPages, DEEP_MAX_REQUESTS, DEEP_PAGE_LIMIT, queryKeys } from "../../api/hooks";
import type { AssetQuery } from "../../api/types";
import { t } from "../../i18n/zh";
import { PAGE_SIZE } from "../../lib/filterQuery";
import { recordRequests, renderApp } from "../../test/renderApp";

const COLS = 7;
const ROW = 180;
const PAD = 24;
const VIEWPORT = 800;

describe("深度滚动列表的刷新回退", () => {
  it("标题 A→Z、已加载 5 页、视口在第 4 页时收到变化：重拉不超过 10 个请求，第一个可见资源仍在视口内", async () => {
    const { db, queryClient } = renderApp("/library?sort=title_asc", {
      assetCount: 3000,
      trashedCount: 0,
      seedJobs: false,
      seedCollections: false,
    });
    const grid = await screen.findByRole("listbox", { name: t.library.gridLabel });
    await waitFor(() => expect(within(grid).getAllByRole("option").length).toBeGreaterThan(10));

    const rec = recordRequests();
    const queries = () => rec.requests.filter((r) => r.path === "/api/assets/query");
    const innerHeight = () =>
      Number.parseFloat((grid.firstElementChild as HTMLElement).style.height);
    // 事件通道连上后的刷新先结束（否则它可能在加载了几页之后才发生）
    await waitFor(() => expect(eventsSync().opens).toBeGreaterThan(0));
    await act(() => eventsSync().done);
    await waitFor(() => expect(queryClient.isFetching()).toBe(0));
    rec.requests.length = 0;
    for (let pages = 1; pages < 5; pages++) {
      const h = innerHeight();
      grid.scrollTop = h;
      fireEvent.scroll(grid);
      await waitFor(() => expect(queries()).toHaveLength(pages));
      await waitFor(() => expect(innerHeight()).toBeGreaterThan(h));
    }
    const loaded = () =>
      queryClient
        .getQueriesData<AssetPages>({ queryKey: queryKeys.assetsAll })
        .flatMap(([, d]) => d?.pages.flatMap((p) => p.items.map((a) => a.asset_id)) ?? []);
    const before = loaded();
    expect(before).toHaveLength(5 * PAGE_SIZE);

    // 视口在第 4 页（第 700 项所在的行）
    const row = Math.floor(700 / COLS);
    grid.scrollTop = PAD + row * ROW;
    fireEvent.scroll(grid);
    const firstVisible = before[row * COLS] as string;
    rec.requests.length = 0;

    // 其它窗口把视口之前的 60 个资源改名，排到末尾（标题 A→Z 下位置移动，不能接上）
    for (const id of before.slice(100, 160)) db.patchAsset(id, `zzzz_${id.slice(0, 6)}`);

    await waitFor(
      () =>
        expect(
          queries().some((r) => (r.body as AssetQuery | null)?.limit === DEEP_PAGE_LIMIT),
        ).toBe(true),
      { timeout: 6000 },
    );
    // 等深度重拉的结果写入列表：第一个可见资源仍已加载，位置前移（它前面少了 60 项）
    await waitFor(() => {
      const now = loaded();
      expect(now.indexOf(firstVisible)).toBeGreaterThanOrEqual(0);
      expect(now.indexOf(firstVisible)).toBeLessThan(row * COLS);
    });
    const after = loaded();
    const index = after.indexOf(firstVisible);
    rec.stop();
    const deep = queries().filter((r) => (r.body as AssetQuery | null)?.limit === DEEP_PAGE_LIMIT);
    expect(deep.length).toBeGreaterThan(0);
    expect(queries().length).toBeLessThanOrEqual(DEEP_MAX_REQUESTS);
    const top = PAD + Math.floor(index / COLS) * ROW;
    await waitFor(() => {
      expect(top).toBeGreaterThanOrEqual(grid.scrollTop - ROW);
      expect(top).toBeLessThan(grid.scrollTop + VIEWPORT);
    });
    // 已加载的条数覆盖到视口之后一页
    expect(after.length).toBeGreaterThanOrEqual(index + PAGE_SIZE);
  });
});
