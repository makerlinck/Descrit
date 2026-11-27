// 浮层的键盘操作：打开时焦点在第一项，↑ / ↓ / Home / End 移动，Esc / Tab 关闭并还给锚点。
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useRef, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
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

/** 打开之后内容才到达的菜单（top-start） */
function Grow({ items }: { items: readonly string[] }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  return (
    <>
      <button ref={anchor} type="button" onClick={() => setOpen(true)}>
        anchor
      </button>
      <Popover
        anchor={anchor}
        open={open}
        onClose={() => setOpen(false)}
        placement="top-start"
        label="grow"
      >
        <div role="menu">
          {items.map((x) => (
            <button key={x} type="button" role="menuitem">
              {x}
            </button>
          ))}
        </div>
      </Popover>
    </>
  );
}

describe("浮层的定位", () => {
  const innerHeight = window.innerHeight;
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    Object.defineProperty(window, "innerHeight", { configurable: true, value: innerHeight });
  });

  it("内容在打开之后变高（菜单数据加载完成）时重新定位：top-start 的浮层仍在锚点上方、不长出视口（联调）", async () => {
    // jsdom 没有排版：锚点放在视口底部，浮层的高度由测试控制；ResizeObserver 由测试触发
    let height = 20;
    const observers: (() => void)[] = [];
    vi.stubGlobal(
      "ResizeObserver",
      class {
        cb: () => void;
        constructor(cb: () => void) {
          this.cb = cb;
          observers.push(cb);
        }
        observe() {}
        unobserve() {}
        disconnect() {}
      },
    );
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 1000 });
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (
      this: HTMLElement,
    ) {
      return this.getAttribute("role") === "dialog" ? height : 0;
    });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (
      this: HTMLElement,
    ) {
      const top = this.textContent === "anchor" ? 900 : 0;
      return {
        top,
        bottom: top + 30,
        left: 100,
        right: 200,
        width: 100,
        height: 30,
        x: 100,
        y: top,
      } as DOMRect;
    });
    const view = render(<Grow items={[]} />);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "anchor" }));
    const pop = await screen.findByRole("dialog", { name: "grow" });
    // 打开时高 20：放在锚点（top 900）上方 4px
    await waitFor(() => expect(pop.style.top).toBe("876px"));
    // 数据到达后高 300（不点浮层外面，否则浮层关闭）：重新定位到 900 − 300 − 4
    height = 300;
    view.rerender(<Grow items={["a", "b", "c", "d", "e"]} />);
    expect(screen.getAllByRole("menuitem")).toHaveLength(5);
    expect(observers.length).toBeGreaterThan(0);
    act(() => {
      for (const cb of observers) cb();
    });
    await waitFor(() => expect(pop.style.top).toBe("596px"));
  });
});
