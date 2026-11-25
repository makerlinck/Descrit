// 单图视图的 J / K：越过已加载内容的末尾时加载下一页后前进；不在已加载列表中的资源不跳到第一项。
import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { AssetFilter } from "../../api/types";
import { PAGE_SIZE } from "../../lib/filterQuery";
import { renderApp } from "../../test/renderApp";

const ACTIVE: AssetFilter = { status: "active" };

/** 资源库默认视图（未删除、导入时间倒序）中第 i 项的 ID */
function idAt(db: ReturnType<typeof renderApp>["db"], i: number): string {
  const all = db.queryAssets({ filter: ACTIVE, sort: "imported_desc", limit: 500 }).items;
  const id = all[i]?.asset_id;
  if (!id) throw new Error(`no asset ${i}`);
  return id;
}

describe("单图视图 J / K", () => {
  it("在已加载内容的最后一项按 J：加载下一页，然后前进到下一项", async () => {
    // 先用临时实例得到排序后的 ID；renderApp 用同样的种子与数量重新生成
    const probe = renderApp("/library", { assetCount: 260, trashedCount: 0, seedJobs: false });
    const last = idAt(probe.db, PAGE_SIZE - 1);
    const next = idAt(probe.db, PAGE_SIZE);
    probe.unmount();

    const { router } = renderApp(`/library?asset=${last}`, {
      assetCount: 260,
      trashedCount: 0,
      seedJobs: false,
    });
    await screen.findByRole("listbox", { name: "胶片条" });
    await waitFor(() => expect(screen.getByText(`${PAGE_SIZE} / 260`)).toBeInTheDocument());
    const user = userEvent.setup();
    await user.keyboard("j");
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${next}`));
  });

  it("资源不在已加载的列表中（通过链接打开）：J / K 不跳到第一项", async () => {
    const probe = renderApp("/library", { assetCount: 260, trashedCount: 0, seedJobs: false });
    const deep = idAt(probe.db, PAGE_SIZE + 20);
    probe.unmount();

    const { router } = renderApp(`/library?asset=${deep}`, {
      assetCount: 260,
      trashedCount: 0,
      seedJobs: false,
    });
    await screen.findByRole("listbox", { name: "胶片条" });
    const user = userEvent.setup();
    await user.keyboard("j");
    await user.keyboard("k");
    await new Promise((r) => setTimeout(r, 100));
    expect(router.state.location.search).toContain(`asset=${deep}`);
  });
});
