// 资源库的单键快捷键（Enter、空格、Delete、方向键）只在焦点位于网格时生效；
// 焦点在按钮上时按键属于按钮本身。Ctrl+A 与 Esc 全局有效。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { t } from "../../i18n/zh";
import { recordRequests, renderApp } from "../../test/renderApp";

async function selectTwo() {
  const grid = await screen.findByRole("listbox", { name: t.library.gridLabel });
  await waitFor(() => expect(within(grid).getAllByRole("option").length).toBeGreaterThan(10));
  const cards = within(grid).getAllByRole("option");
  const user = userEvent.setup();
  await user.click(cards[1] as HTMLElement);
  await user.keyboard("{Control>}");
  await user.click(cards[3] as HTMLElement);
  await user.keyboard("{/Control}");
  expect(screen.getByRole("toolbar", { name: t.selection.batchLabel })).toHaveTextContent(
    t.selection.selected(2),
  );
  return { user, grid };
}

const sidebarTrash = () =>
  screen
    .getAllByRole("button")
    .find((b) => b.textContent?.startsWith(t.library.trash) && !b.getAttribute("aria-label"));

describe("单键快捷键只在网格中生效", () => {
  it("焦点在 Logo 按钮上：Enter 打开菜单，不打开单图视图", async () => {
    const { router } = renderApp("/library");
    const { user } = await selectTwo();
    act(() => screen.getByRole("button", { name: t.shell.logoMenu }).focus());
    await user.keyboard("{Enter}");
    expect(await screen.findByRole("menu")).toBeInTheDocument();
    expect(router.state.location.search).not.toContain("asset=");
  });

  it("焦点在「回收站」上：空格切换到回收站而不是快速预览；Delete 不移入回收站", async () => {
    const { router } = renderApp("/library");
    const { user } = await selectTwo();
    const rec = recordRequests();
    act(() => sidebarTrash()?.focus());
    await user.keyboard("{Delete}");
    await user.keyboard("{Backspace}");
    await user.keyboard("{ArrowRight}");
    expect(screen.getByRole("toolbar", { name: t.selection.batchLabel })).toHaveTextContent(
      t.selection.selected(2),
    );
    await user.keyboard(" ");
    await waitFor(() => expect(router.state.location.pathname).toBe("/library/trash"));
    expect(screen.queryByRole("dialog", { name: t.preview.label })).toBeNull();
    rec.stop();
    expect(rec.requests.some((r) => r.path === "/api/assets/trash")).toBe(false);
  });

  it("批量操作条可以用键盘操作：焦点在「加入集合」上，Enter 打开集合菜单", async () => {
    renderApp("/library");
    const { user } = await selectTwo();
    const bar = screen.getByRole("toolbar", { name: t.selection.batchLabel });
    const add = within(bar).getByRole("button", { name: new RegExp(t.selection.addToCollection) });
    act(() => add.focus());
    await user.keyboard("{Enter}");
    expect(
      await screen.findByRole("dialog", { name: t.selection.addToCollection }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: t.preview.label })).toBeNull();
  });

  it("焦点在网格中时空格、Enter 照常生效；Esc 在按钮上也清除选择", async () => {
    const { router } = renderApp("/library");
    const { user, grid } = await selectTwo();
    act(() => grid.focus());
    await user.keyboard(" ");
    expect(await screen.findByRole("dialog", { name: t.preview.label })).toBeInTheDocument();
    await user.keyboard(" ");
    await user.keyboard("{Enter}");
    await waitFor(() => expect(router.state.location.search).toContain("asset="));
    // 单图视图按需加载：出现后再按 Esc
    await screen.findByRole("listbox", { name: t.viewer.filmstripLabel });
    await user.keyboard("{Escape}");
    await waitFor(() => expect(router.state.location.search).not.toContain("asset="));

    act(() => screen.getByRole("button", { name: t.shell.logoMenu }).focus());
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("toolbar", { name: t.selection.batchLabel })).toBeNull();
  });
});
