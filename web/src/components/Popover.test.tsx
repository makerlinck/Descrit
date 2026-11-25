// 浮层的键盘操作：打开时焦点在第一项，↑ / ↓ / Home / End 移动，Esc / Tab 关闭并还给锚点。
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useRef, useState } from "react";
import { describe, expect, it } from "vitest";
import { t } from "../i18n/zh";
import { ui } from "../shell/uiStore";
import { renderApp } from "../test/renderApp";
import { Popover } from "./Popover";

function Menu() {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  return (
    <>
      <button ref={anchor} type="button" onClick={() => setOpen((v) => !v)}>
        anchor
      </button>
      <Popover anchor={anchor} open={open} onClose={() => setOpen(false)} label="menu">
        <div role="menu">
          {["one", "two", "three"].map((name) => (
            <button key={name} type="button" role="menuitem" onClick={() => setOpen(false)}>
              {name}
            </button>
          ))}
          <button type="button" role="menuitem" disabled>
            off
          </button>
        </div>
      </Popover>
    </>
  );
}

function Panel() {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  return (
    <>
      <button ref={anchor} type="button" onClick={() => setOpen((v) => !v)}>
        anchor
      </button>
      <Popover anchor={anchor} open={open} onClose={() => setOpen(false)} label="panel">
        <button type="button">first</button>
        <input aria-label="field" />
        <button type="button">last</button>
      </Popover>
    </>
  );
}

const item = (name: string) => screen.getByRole("menuitem", { name });

describe("浮层菜单的键盘操作", () => {
  it("打开时焦点在第一项；↑ / ↓ / Home / End 移动（跳过禁用项，首尾循环）", async () => {
    render(<Menu />);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "anchor" }));
    await waitFor(() => expect(item("one")).toHaveFocus());
    await user.keyboard("{ArrowDown}");
    expect(item("two")).toHaveFocus();
    await user.keyboard("{End}");
    expect(item("three")).toHaveFocus();
    await user.keyboard("{ArrowDown}");
    expect(item("one")).toHaveFocus();
    await user.keyboard("{ArrowUp}");
    expect(item("three")).toHaveFocus();
    await user.keyboard("{Home}");
    expect(item("one")).toHaveFocus();
  });

  it("Esc、Tab、Shift+Tab 关闭并把焦点还给锚点；选择一项后焦点同样回到锚点", async () => {
    render(<Menu />);
    const user = userEvent.setup();
    const anchor = screen.getByRole("button", { name: "anchor" });
    for (const key of ["{Escape}", "{Tab}", "{Shift>}{Tab}{/Shift}", "{Enter}"]) {
      await user.click(anchor);
      await waitFor(() => expect(item("one")).toHaveFocus());
      await user.keyboard(key);
      expect(screen.queryByRole("menu")).toBeNull();
      expect(anchor).toHaveFocus();
    }
  });

  it("非菜单浮层：焦点在第一个控件；输入框中的方向键不被拦截；Tab 在内部移动，越过末尾时关闭", async () => {
    render(<Panel />);
    const user = userEvent.setup();
    const anchor = screen.getByRole("button", { name: "anchor" });
    await user.click(anchor);
    await waitFor(() => expect(screen.getByRole("button", { name: "first" })).toHaveFocus());
    await user.keyboard("{ArrowDown}");
    const field = screen.getByRole("textbox", { name: "field" });
    expect(field).toHaveFocus();
    await user.type(field, "ab{ArrowLeft}c");
    expect(field).toHaveValue("acb");
    expect(field).toHaveFocus();
    await user.keyboard("{Tab}");
    expect(screen.getByRole("button", { name: "last" })).toHaveFocus();
    await user.keyboard("{Tab}");
    expect(screen.queryByRole("dialog", { name: "panel" })).toBeNull();
    expect(anchor).toHaveFocus();
  });
});

describe("Logo 菜单只用键盘", () => {
  it("Enter 打开、方向键移到「设置」、Enter 打开设置弹窗；按键不影响背后的网格", async () => {
    renderApp("/library");
    const user = userEvent.setup();
    const logo = await screen.findByRole("button", { name: t.shell.logoMenu });
    act(() => logo.focus());
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(screen.getByRole("menuitem", { name: new RegExp(t.shell.menuImport) })).toHaveFocus(),
    );
    while (!screen.getByRole("menuitem", { name: t.shell.menuSettings }).matches(":focus")) {
      await user.keyboard("{ArrowDown}");
    }
    // 菜单里的方向键不传给资源库：网格的选择不变
    expect(screen.queryByRole("toolbar", { name: t.selection.batchLabel })).toBeNull();
    await user.keyboard("{Enter}");
    expect(ui.get().settingsOpen).toBe(true);
  });
});
