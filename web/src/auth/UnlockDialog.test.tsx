// 鉴权的组件测试：启动时用 #token= 换取会话并移出地址栏；遇到 401 显示解锁对话框，
// token 无效时提示，有效时关闭并重新拉取数据（plan §4.3 鉴权）。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";
import { t } from "../i18n/zh";
import { installMockDb } from "../mocks/node";
import { renderApp } from "../test/renderApp";
import { authStore } from "./authStore";
import { exchangeTokenFromHash } from "./session";

async function gridCardCount(): Promise<number> {
  const grid = await screen.findByRole("listbox", { name: t.library.gridLabel });
  return within(grid).queryAllByRole("option").length;
}

describe("解锁对话框", () => {
  it("没有会话时显示；token 无效时提示，有效时关闭并加载资源", async () => {
    const { db } = renderApp("/library", { authenticated: false });
    const dialog = await screen.findByRole("dialog", { name: t.auth.title });
    expect(await gridCardCount()).toBe(0);

    const user = userEvent.setup();
    const input = within(dialog).getByLabelText(t.auth.tokenLabel);
    const submit = within(dialog).getByRole("button", { name: t.auth.submit });
    expect(submit).toBeDisabled();

    await user.type(input, "wrong-token");
    await user.click(submit);
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(t.auth.invalid);
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(authStore.get()).toBe("locked");

    await user.clear(input);
    await user.type(input, `${db.token}{Enter}`);
    await waitFor(() => expect(screen.queryByRole("dialog", { name: t.auth.title })).toBeNull());
    expect(authStore.get()).toBe("ok");
    await waitFor(async () => expect(await gridCardCount()).toBeGreaterThan(10));
  });

  it("会话失效后的下一次请求触发解锁", async () => {
    const { db, queryClient } = renderApp("/library");
    await waitFor(async () => expect(await gridCardCount()).toBeGreaterThan(10));
    expect(screen.queryByRole("dialog", { name: t.auth.title })).toBeNull();

    db.deleteSession();
    await act(() => queryClient.invalidateQueries());
    await screen.findByRole("dialog", { name: t.auth.title });
  });
});

describe("启动 token", () => {
  afterEach(() => window.history.replaceState(null, "", "/"));

  it("#token= 换取会话，并从地址栏移除片段", async () => {
    const db = installMockDb({ authenticated: false });
    window.history.replaceState(null, "", `/library?x=1#token=${db.token}`);
    await exchangeTokenFromHash();
    expect(window.location.hash).toBe("");
    expect(window.location.pathname + window.location.search).toBe("/library?x=1");
    expect(db.authenticated).toBe(true);
    expect(authStore.get()).toBe("ok");
  });

  it("token 无效时锁定，片段同样被移除", async () => {
    const db = installMockDb({ authenticated: false });
    window.history.replaceState(null, "", "/library#token=nope");
    await exchangeTokenFromHash();
    expect(window.location.hash).toBe("");
    expect(db.authenticated).toBe(false);
    expect(authStore.get()).toBe("locked");
  });
});
