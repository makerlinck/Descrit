// 资源库的组件测试：网格选择（单击、Ctrl 加选、Shift 范围选、Ctrl+A 全选筛选结果）、
// 批量操作提交的 Selection、以及只按需请求分页（F2、F3）。
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { type AssetPages, queryKeys } from "../../api/hooks";
import type { AssetQuery, SelectionRequest } from "../../api/types";
import { t } from "../../i18n/zh";
import { PAGE_SIZE } from "../../lib/filterQuery";
import { recordRequests, renderApp } from "../../test/renderApp";

async function gridCards() {
  const grid = await screen.findByRole("listbox", { name: t.library.gridLabel });
  await waitFor(() => expect(within(grid).getAllByRole("option").length).toBeGreaterThan(10));
  return { grid, cards: within(grid).getAllByRole("option") };
}

function card(cards: HTMLElement[], i: number): HTMLElement {
  const c = cards[i];
  if (!c) throw new Error(`no card ${i}`);
  return c;
}

function batchBar() {
  return screen.getByRole("toolbar", { name: t.selection.batchLabel });
}

describe("资源库选择", () => {
  it("单击单选，Ctrl 加选与减选，Shift 从锚点范围选", async () => {
    renderApp("/library");
    const { cards } = await gridCards();
    const user = userEvent.setup();

    await user.click(card(cards, 2));
    expect(card(cards, 2)).toHaveAttribute("aria-selected", "true");
    expect(within(batchBar()).getByText(t.selection.selected(1))).toBeInTheDocument();

    await user.keyboard("{Control>}");
    await user.click(card(cards, 5));
    await user.click(card(cards, 2));
    await user.keyboard("{/Control}");
    expect(card(cards, 2)).toHaveAttribute("aria-selected", "false");
    expect(card(cards, 5)).toHaveAttribute("aria-selected", "true");
    expect(within(batchBar()).getByText(t.selection.selected(1))).toBeInTheDocument();

    // 锚点是最近一次 Ctrl 单击的 2；Shift 单击 9 选中 2…9
    await user.keyboard("{Shift>}");
    await user.click(card(cards, 9));
    await user.keyboard("{/Shift}");
    const selected = cards.filter((c) => c.getAttribute("aria-selected") === "true");
    expect(selected.map((c) => Number(c.dataset.assetIndex))).toEqual([2, 3, 4, 5, 6, 7, 8, 9]);
    expect(within(batchBar()).getByText(t.selection.selected(8))).toBeInTheDocument();

    await user.keyboard("{Escape}");
    expect(screen.queryByRole("toolbar", { name: t.selection.batchLabel })).toBeNull();
  });

  it("Ctrl+A 全选筛选结果，批量操作以 Selection.filter 提交（含排除项）", async () => {
    const { db } = renderApp("/library");
    const total = db.stats().active;
    const { grid, cards } = await gridCards();
    const user = userEvent.setup();

    grid.focus();
    await user.keyboard("{Control>}a{/Control}");
    // 全选包括尚未加载的部分：数量是筛选结果总数，不是已加载数
    expect(total).toBeGreaterThan(PAGE_SIZE);
    expect(within(batchBar()).getByText(t.selection.selected(total))).toBeInTheDocument();

    // Ctrl 单击排除一项
    const excluded = card(cards, 0).dataset.assetId;
    await user.keyboard("{Control>}");
    await user.click(card(cards, 0));
    await user.keyboard("{/Control}");
    expect(within(batchBar()).getByText(t.selection.selected(total - 1))).toBeInTheDocument();

    const rec = recordRequests();
    await user.click(within(batchBar()).getByRole("button", { name: /移入回收站/ }));
    await screen.findByText(t.selection.countResult.trashed(total - 1));
    rec.stop();

    const trash = rec.requests.find((r) => r.path === "/api/assets/trash");
    expect(trash).toBeDefined();
    const body = trash?.body as SelectionRequest;
    expect(body.selection.kind).toBe("filter");
    if (body.selection.kind === "filter") {
      expect(body.selection.except).toEqual([excluded]);
      expect(body.selection.filter.status).toBe("active");
    }
    expect(db.stats().active).toBe(1);
  });
});

describe("按需分页（F3）", () => {
  it("10 万条资源时首屏只请求一页，滚动到已加载末尾附近才请求下一页", async () => {
    const rec = recordRequests();
    renderApp("/library", { assetCount: 100_000, trashedCount: 0 });
    const { grid } = await gridCards();

    const queries = () => rec.requests.filter((r) => r.path === "/api/assets/query");
    const withCursor = () => queries().filter((r) => (r.body as AssetQuery | null)?.cursor);
    await waitFor(() => expect(queries().length).toBeGreaterThanOrEqual(1));
    // 事件通道连上后会刷新一次（只拉第一页）；等它结束
    await new Promise((r) => setTimeout(r, 600));
    const startup = queries().length;
    expect(startup).toBeLessThanOrEqual(2);
    for (const r of queries()) {
      const body = r.body as AssetQuery;
      expect(body.limit).toBe(PAGE_SIZE);
      expect(body.cursor ?? null).toBeNull();
    }
    // 只渲染可见行附近的卡片
    expect(within(grid).getAllByRole("option").length).toBeLessThan(120);

    // 一页 200 条、每行 7 列 → 29 行，行高 180；滚到第 10 行附近不会触发下一页
    grid.scrollTop = 10 * 180;
    fireEvent.scroll(grid);
    await new Promise((r) => setTimeout(r, 50));
    expect(queries()).toHaveLength(startup);

    // 滚到已加载内容末尾附近 → 请求第二页（带游标）
    grid.scrollTop = 26 * 180;
    fireEvent.scroll(grid);
    await waitFor(() => expect(withCursor()).toHaveLength(1));
    await new Promise((r) => setTimeout(r, 50));
    expect(queries()).toHaveLength(startup + 1);
    rec.stop();
  });

  it("导入进行中：每次刷新只拉取第一页，滚动位置与已加载的内容保留", async () => {
    const { db, queryClient } = renderApp("/library", {
      assetCount: 100_000,
      trashedCount: 0,
      itemDelayMs: 2,
      seedJobs: false,
    });
    const { grid } = await gridCards();
    const rec = recordRequests();
    const queries = () => rec.requests.filter((r) => r.path === "/api/assets/query");

    // 向下滚动，加载 5 页（jsdom 没有布局，scrollHeight 为 0，按虚拟列表内层的高度滚到末尾）
    const innerHeight = () =>
      Number.parseFloat((grid.firstElementChild as HTMLElement).style.height);
    for (let pages = 1; pages < 5; pages++) {
      const h = innerHeight();
      grid.scrollTop = h;
      fireEvent.scroll(grid);
      await waitFor(() => expect(queries()).toHaveLength(pages));
      await waitFor(() => expect(innerHeight()).toBeGreaterThan(h));
    }
    const scrollTop = grid.scrollTop;
    const loaded = () =>
      queryClient
        .getQueriesData<AssetPages>({ queryKey: queryKeys.assetsAll })
        .flatMap(([, d]) => d?.pages.flatMap((p) => p.items.map((a) => a.asset_id)) ?? []);
    const before = loaded();
    expect(before).toHaveLength(5 * PAGE_SIZE);
    const deepId = before[before.length - 1];
    rec.requests.length = 0;

    // 导入 12 张新图片（没有重复）：逐项处理，期间推送 assets.changed（变化的 ID 都是新资源）
    const files = Array.from({ length: 12 }, (_, i) => {
      const b = new Uint8Array(64).fill(i + 1);
      b.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
      new DataView(b.buffer).setUint32(16, 32 + i);
      new DataView(b.buffer).setUint32(20, 24);
      return new File([b], `live_${i}.png`, { type: "image/png" });
    });
    const session = db.createUploadSession(null, files.length);
    db.uploadFiles(session.session_id, files, 1024);
    db.finishUpload(session.session_id);
    await waitFor(() => expect(db.getJob(session.job.job_id).status).toBe("done"), {
      timeout: 5000,
    });
    const result = db.getJob(session.job.job_id).result;
    expect(result?.kind === "import" && result.added).toBe(12);
    // 节流 2 秒后刷新：只拉取第一页（不带游标）
    await waitFor(
      () => expect(queries().some((r) => (r.body as AssetQuery | null)?.cursor == null)).toBe(true),
      { timeout: 6000 },
    );
    await new Promise((r) => setTimeout(r, 300));
    expect(queries().length).toBeLessThanOrEqual(3);
    for (const r of queries()) expect((r.body as AssetQuery | null)?.cursor ?? null).toBeNull();
    rec.stop();

    // 滚动位置不变；已加载的内容都保留（新资源排在最前面）
    expect(grid.scrollTop).toBe(scrollTop);
    const after = loaded();
    expect(after.length).toBeGreaterThan(before.length);
    expect(after).toContain(deepId);
    expect(after.slice(after.length - before.length)).toEqual(before);
  });
});
