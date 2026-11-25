// 模态弹窗：焦点移入与还原、Tab 只在弹窗内循环、弹窗之外 inert、叠放时只有最上层响应。
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it } from "vitest";
import { t } from "../i18n/zh";
import { ui } from "../shell/uiStore";
import { renderApp } from "../test/renderApp";
import { Dialog } from "./Dialog";
import { showToast } from "./toast";

function Harness({ nested = false }: { nested?: boolean }) {
  const [a, setA] = useState(false);
  const [b, setB] = useState(false);
  return (
    <>
      <button type="button" onClick={() => setA(true)}>
        open
      </button>
      <button type="button">behind</button>
      <Dialog open={a} onClose={() => setA(false)} title="A">
        <input aria-label="a-first" />
        <button type="button" onClick={() => setB(true)}>
          a-middle
        </button>
        <button type="button">a-last</button>
      </Dialog>
      {nested ? (
        <Dialog open={b} onClose={() => setB(false)} title="B">
          <button type="button">b-only</button>
        </Dialog>
      ) : null}
    </>
  );
}

const isInert = (el: Element | null) => el?.closest("[inert]") !== null && el !== null;

describe("模态弹窗", () => {
  it("焦点移入第一个控件；Tab / Shift+Tab 在弹窗内循环；外部 inert；Esc 关闭后焦点与 inert 还原", async () => {
    render(<Harness />);
    const user = userEvent.setup();
    const opener = screen.getByRole("button", { name: "open" });
    await user.click(opener);
    const dialog = screen.getByRole("dialog", { name: "A" });
    const first = within(dialog).getByRole("textbox", { name: "a-first" });
    expect(first).toHaveFocus();
    expect(isInert(screen.getByRole("button", { name: "behind", hidden: true }))).toBe(true);
    expect(isInert(dialog)).toBe(false);

    // 按 DOM 中的实际顺序（含头部的关闭按钮）：最后一个之后回到第一个
    const order = [...dialog.querySelectorAll<HTMLElement>("input, button")];
    act(() => order[order.length - 1]?.focus());
    await user.tab();
    expect(order[0]).toHaveFocus();
    await user.tab({ shift: true });
    expect(order[order.length - 1]).toHaveFocus();

    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "A" })).toBeNull();
    expect(opener).toHaveFocus();
    expect(isInert(screen.getByRole("button", { name: "behind" }))).toBe(false);
  });

  it("叠放：下层弹窗 inert，Esc 只关闭最上层", async () => {
    render(<Harness nested />);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "open" }));
    await user.click(screen.getByRole("button", { name: "a-middle" }));
    const b = screen.getByRole("dialog", { name: "B" });
    expect(within(b).getByRole("button", { name: "b-only" })).toHaveFocus();
    expect(isInert(screen.getByRole("dialog", { name: "A", hidden: true }))).toBe(true);

    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "B" })).toBeNull();
    const a = screen.getByRole("dialog", { name: "A" });
    expect(isInert(a)).toBe(false);
    expect(within(a).getByRole("button", { name: "a-middle" })).toHaveFocus();

    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "A" })).toBeNull();
  });
});

describe("弹窗打开时的轻提示", () => {
  it("轻提示不在 inert 范围内，仍可点击、aria-live 仍会播报", async () => {
    renderApp("/library");
    await screen.findByRole("listbox", { name: t.library.gridLabel });
    act(() => ui.openImport());
    await screen.findByRole("dialog", { name: t.import.title });
    act(() => {
      showToast({ kind: "error", title: "toast-under-modal" });
    });
    const toast = await screen.findByText("toast-under-modal");
    expect(toast.closest("[inert]")).toBeNull();
    expect(toast.closest("[aria-live]")).not.toBeNull();
    // 应用本身仍是 inert
    expect(isInert(screen.getByRole("listbox", { name: t.library.gridLabel, hidden: true }))).toBe(
      true,
    );
    const user = userEvent.setup();
    await user.click(
      within(toast.closest("[role=status]") as HTMLElement).getByRole("button", {
        name: t.toast.dismiss,
      }),
    );
    expect(screen.queryByText("toast-under-modal")).toBeNull();
  });
});

describe("设置弹窗与单图视图", () => {
  it("设置弹窗：焦点在当前分区，应用内容 inert，Tab 不离开弹窗", async () => {
    renderApp("/library");
    const user = userEvent.setup();
    await screen.findByRole("listbox", { name: t.library.gridLabel });
    act(() => ui.openSettings("about"));
    const dialog = await screen.findByRole("dialog", { name: t.settings.sections.about });
    // 设置弹窗按需加载：焦点在挂载后的 effect 中移入
    await waitFor(() =>
      expect(within(dialog).getByRole("button", { name: t.settings.sections.about })).toHaveFocus(),
    );
    expect(isInert(screen.getByRole("listbox", { name: t.library.gridLabel, hidden: true }))).toBe(
      true,
    );
    for (let i = 0; i < 8; i++) {
      await user.tab();
      expect(dialog.contains(document.activeElement)).toBe(true);
    }
  });

  it("单图视图打开时焦点移入视图", async () => {
    renderApp("/library");
    const user = userEvent.setup();
    const grid = await screen.findByRole("listbox", { name: t.library.gridLabel });
    await waitFor(() => expect(within(grid).getAllByRole("option").length).toBeGreaterThan(3));
    const card = within(grid).getAllByRole("option")[1] as HTMLElement;
    await user.dblClick(card);
    const title = card.querySelector("[title]")?.getAttribute("title") ?? "";
    const viewer = await screen.findByRole("dialog", { name: title });
    await waitFor(() => expect(viewer.contains(document.activeElement)).toBe(true));
  });
});
