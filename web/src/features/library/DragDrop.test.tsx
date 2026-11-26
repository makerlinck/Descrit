// 缩略图拖放（docs/07 S1，F2）：拖到手动集合加入、拖到回收站移入；智能集合与回收站视图不可放置；
// 放置后的请求体（MSW 记录）；拖动不在选择中的卡片不改变选择；空白处按住拖动仍是框选。
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { t } from "../../i18n/zh";
import { ASSET_DRAG_TYPE } from "../../lib/dragDrop";
import { recordRequests, renderApp } from "../../test/renderApp";

/** jsdom 没有 DataTransfer：记录 setData 的最小实现 */
function dataTransfer() {
  const data = new Map<string, string>();
  return {
    data,
    get types() {
      return [...data.keys()];
    },
    setData: (type: string, value: string) => data.set(type, value),
    getData: (type: string) => data.get(type) ?? "",
    setDragImage: () => {},
    effectAllowed: "all",
    dropEffect: "none",
  };
}

async function cards() {
  const grid = await screen.findByRole("listbox", { name: t.library.gridLabel });
  await waitFor(() => expect(within(grid).getAllByRole("option").length).toBeGreaterThan(10));
  return { grid, cards: within(grid).getAllByRole("option") };
}

/** 侧栏中集合的行（可放置的元素是名称所在的行） */
function sidebarRow(name: string): HTMLElement {
  const nameEl = screen
    .getAllByText(name)
    .find((el) => el.closest("aside") && el.closest("li")) as HTMLElement;
  return nameEl.closest("li")?.firstElementChild as HTMLElement;
}

function trashRow(): HTMLElement {
  return screen
    .getAllByRole("button")
    .find(
      (b) => b.textContent?.startsWith(t.library.trash) && !b.getAttribute("aria-label"),
    ) as HTMLElement;
}

describe("缩略图拖放", () => {
  it("选中两张后拖到手动集合：members/add 的请求体为当前选择，之后清除选择", async () => {
    const { db } = renderApp("/library");
    const { cards: list } = await cards();
    const user = userEvent.setup();
    await user.click(list[1] as HTMLElement);
    await user.keyboard("{Control>}");
    await user.click(list[3] as HTMLElement);
    await user.keyboard("{/Control}");
    const ids = [list[1], list[3]].map((c) => c?.getAttribute("data-asset-id"));
    const dt = dataTransfer();
    fireEvent.dragStart(list[3] as HTMLElement, { dataTransfer: dt });
    expect(dt.getData(ASSET_DRAG_TYPE)).toBe("2");
    const target = await waitFor(() => sidebarRow("待清洗"));
    const rec = recordRequests();
    // 可以放置：dragover 被 preventDefault（fireEvent 返回 false）
    expect(fireEvent.dragOver(target, { dataTransfer: dt })).toBe(false);
    fireEvent.drop(target, { dataTransfer: dt });
    await waitFor(() =>
      expect(rec.requests.some((r) => r.path.endsWith("/members/add"))).toBe(true),
    );
    rec.stop();
    const req = rec.requests.find((r) => r.path.endsWith("/members/add"));
    const c = [
      ...(
        db as unknown as { collections: Map<string, { name: string; collection_id: string }> }
      ).collections.values(),
    ].find((x) => x.name === "待清洗");
    expect(req?.path).toBe(`/api/collections/${c?.collection_id}/members/add`);
    expect(req?.body).toEqual({ selection: { kind: "ids", ids } });
    await waitFor(() =>
      expect(screen.queryByRole("toolbar", { name: t.selection.batchLabel })).toBeNull(),
    );
  });

  it("拖动不在选择中的一张到回收站：只移入这一张，选择不变；智能集合不可放置", async () => {
    renderApp("/library");
    const { cards: list } = await cards();
    const user = userEvent.setup();
    await user.click(list[0] as HTMLElement);
    const dragged = list[5]?.getAttribute("data-asset-id");
    const dt = dataTransfer();
    fireEvent.dragStart(list[5] as HTMLElement, { dataTransfer: dt });
    expect(dt.getData(ASSET_DRAG_TYPE)).toBe("1");
    // 智能集合：不响应（dragover 没有 preventDefault）
    expect(fireEvent.dragOver(sidebarRow("PNG 原图"), { dataTransfer: dt })).toBe(true);
    const rec = recordRequests();
    expect(fireEvent.dragOver(trashRow(), { dataTransfer: dt })).toBe(false);
    fireEvent.drop(trashRow(), { dataTransfer: dt });
    await waitFor(() =>
      expect(rec.requests.some((r) => r.path === "/api/assets/trash")).toBe(true),
    );
    rec.stop();
    expect(rec.requests.find((r) => r.path === "/api/assets/trash")?.body).toEqual({
      selection: { kind: "ids", ids: [dragged] },
    });
    // 选择不变
    expect(list[0]).toHaveAttribute("aria-selected", "true");
  });

  it("回收站视图中不能拖向集合与回收站", async () => {
    renderApp("/library/trash");
    const { cards: list } = await cards();
    const dt = dataTransfer();
    fireEvent.dragStart(list[0] as HTMLElement, { dataTransfer: dt });
    expect(fireEvent.dragOver(sidebarRow("待清洗"), { dataTransfer: dt })).toBe(true);
    expect(fireEvent.dragOver(trashRow(), { dataTransfer: dt })).toBe(true);
  });

  it("在空白处按住拖动仍是框选（不开始拖放）", async () => {
    renderApp("/library");
    const { grid } = await cards();
    const dt = dataTransfer();
    // 拖动开始于网格的空白处：不是卡片，取消原生拖动
    expect(fireEvent.dragStart(grid, { dataTransfer: dt })).toBe(false);
    expect(dt.types).toEqual([]);
    // jsdom 没有布局：给网格一个宽度（按下点不在滚动条上）
    Object.defineProperty(grid, "clientWidth", { configurable: true, value: 1200 });
    act(() => {
      fireEvent.pointerDown(grid, { button: 0, clientX: 2, clientY: 2, pointerId: 1 });
      fireEvent.pointerMove(grid, { clientX: 600, clientY: 400, pointerId: 1 });
      fireEvent.pointerUp(grid, { clientX: 600, clientY: 400, pointerId: 1 });
    });
    // 框选选中了卡片
    expect(screen.getByRole("toolbar", { name: t.selection.batchLabel })).toBeInTheDocument();
  });
});
