// 资源库的 M2a 筛选（F2）：词条 chip 输入（自动补全、- 前缀排除）、侧栏的有待审提议与 draft 锁定计数，
// 筛选条件进入地址栏并以 AssetFilter 提交。
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { eventsSync } from "../../api/events";
import { queryKeys } from "../../api/hooks";
import type { AssetQuery } from "../../api/types";
import { t } from "../../i18n/zh";
import { formatCount } from "../../lib/format";
import type { MockDb } from "../../mocks/db";
import { recordRequests, renderApp } from "../../test/renderApp";
import { parseTagToken } from "./TagFilterInput";

const lastFilter = (rec: ReturnType<typeof recordRequests>) =>
  (rec.requests.filter((r) => r.path === "/api/assets/query").pop()?.body as AssetQuery | undefined)
    ?.filter;

describe("资源库 · 词条与审核筛选", () => {
  it("词条 chip 输入：自动补全选择为包含，- 前缀为排除；进入地址栏与 AssetFilter", async () => {
    const { router } = renderApp("/library", { seedJobs: false });
    await screen.findByRole("listbox", { name: t.library.gridLabel });
    const user = userEvent.setup();
    const input = screen.getByRole("combobox", { name: t.library.filters.tagInput });
    const rec = recordRequests();
    await user.click(input);
    await user.keyboard("very_lo");
    const list = await screen.findByRole("listbox", { name: t.library.filters.tagInput });
    await waitFor(() =>
      expect(within(list).getAllByRole("option")[0]).toHaveTextContent(/^very_long_hair/),
    );
    await user.keyboard("{Enter}");
    await waitFor(() => expect(router.state.location.search).toContain("tag=very_long_hair"));
    await user.keyboard("-signature{Enter}");
    await waitFor(() => expect(router.state.location.search).toContain("xtag=signature"));
    await waitFor(() =>
      expect(lastFilter(rec)).toMatchObject({
        tags_include: ["very_long_hair"],
        tags_exclude: ["signature"],
      }),
    );
    // 排除的 chip 用删除线样式，可以移除
    const remove = screen.getByRole("button", { name: t.library.filters.removeTag("signature") });
    expect(remove.parentElement?.className).toMatch(/Exclude/);
    await user.click(remove);
    await waitFor(() => expect(router.state.location.search).not.toContain("xtag="));
    rec.stop();
  });

  it("侧栏：有待审提议及计数、draft 行的锁定计数；点击后按条件筛选", async () => {
    const { db, router } = renderApp("/library", { seedJobs: false });
    const stats = db.stats();
    await screen.findByRole("listbox", { name: t.library.gridLabel });
    const pending = await screen.findByRole("button", {
      name: new RegExp(`^${t.library.pendingProposals}`),
    });
    await waitFor(() =>
      expect(pending).toHaveTextContent(formatCount(stats.with_pending_proposals)),
    );
    const draft = screen
      .getAllByRole("button")
      .find((b) => b.textContent?.startsWith(t.library.reviewState.draft));
    expect(draft).toHaveTextContent(formatCount(stats.draft_protected));
    // derived、sampled 为 0 时不显示
    expect(
      screen
        .getAllByRole("button")
        .some((b) => b.textContent?.startsWith(t.library.reviewState.sampled)),
    ).toBe(false);
    const rec = recordRequests();
    await userEvent.setup().click(pending);
    await waitFor(() => expect(router.state.location.search).toContain("pending=1"));
    await waitFor(() =>
      expect(lastFilter(rec)).toEqual({ status: "active", has_pending_proposals: true }),
    );
    // 筛选栏的结果计数（检查器中也会显示同一计数）
    expect(
      (await screen.findAllByText(t.library.count(stats.with_pending_proposals))).length,
    ).toBeGreaterThan(0);
    rec.stop();
  });
});

describe("资源库 · 以 - 开头的词条名", () => {
  it("解析：- 前缀为排除；反斜杠转义表示名称本身以 - 或反斜杠开头", () => {
    expect(parseTagToken("-sig")).toEqual({ exclude: true, name: "sig" });
    expect(parseTagToken("\\-dash")).toEqual({ exclude: false, name: "-dash" });
    expect(parseTagToken("--dash")).toEqual({ exclude: true, name: "-dash" });
    expect(parseTagToken("\\\\x")).toEqual({ exclude: false, name: "\\x" });
    expect(parseTagToken("-")).toBeNull();
  });

  it("包含以 - 开头的名称（转义输入），点击 chip 的「包含」切换为排除", async () => {
    const { router } = renderApp("/library", { seedJobs: false });
    await screen.findByRole("listbox", { name: t.library.gridLabel });
    const user = userEvent.setup();
    const rec = recordRequests();
    await user.click(screen.getByRole("combobox", { name: t.library.filters.tagInput }));
    await user.keyboard("\\-dash_tag{Enter}");
    await waitFor(() =>
      expect(new URLSearchParams(router.state.location.search).get("tag")).toBe("-dash_tag"),
    );
    await waitFor(() => expect(lastFilter(rec)).toMatchObject({ tags_include: ["-dash_tag"] }));
    await user.click(
      screen.getByRole("button", { name: t.library.filters.toggleMode("-dash_tag") }),
    );
    await waitFor(() =>
      expect(new URLSearchParams(router.state.location.search).get("xtag")).toBe("-dash_tag"),
    );
    expect(new URLSearchParams(router.state.location.search).get("tag")).toBeNull();
    await waitFor(() => expect(lastFilter(rec)).toMatchObject({ tags_exclude: ["-dash_tag"] }));
    rec.stop();
  });
});

describe("资源库 · 地址栏的连续写入", () => {
  // 路由更新以 transition 渲染：点击侧栏之后地址已经变了，React 可能还没有渲染新的地址（继续输入的
  // 离散事件优先处理）。这里不经过 act 派发事件，在新地址渲染之前加入词条
  const flushMicrotasks = async () => {
    for (let i = 0; i < 20; i++) await Promise.resolve();
  };
  const typeRaw = async (input: HTMLInputElement, value: string) => {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    setter?.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await flushMicrotasks();
  };

  it("侧栏切换到 verified 后立即加入词条：基于最新的地址，不丢掉 state", async () => {
    const { router } = renderApp("/library?tag=very_long_hair", { seedJobs: false });
    await screen.findByRole("listbox", { name: t.library.gridLabel });
    const verified = screen
      .getAllByRole("button")
      .find((b) => b.textContent?.startsWith(t.library.reviewState.verified)) as HTMLElement;
    const input = screen.getByRole("combobox", {
      name: t.library.filters.tagInput,
    }) as HTMLInputElement;
    verified.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    await flushMicrotasks();
    expect(router.state.location.search).toBe("?state=verified");
    input.focus();
    await typeRaw(input, "rain");
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await flushMicrotasks();
    await waitFor(() => expect(router.state.location.search).toContain("tag="));
    const p = new URLSearchParams(router.state.location.search);
    expect(p.get("state")).toBe("verified");
    // 侧栏清除了之前的词条，不应被加回来
    expect(p.get("tag")).toBe("rain");
  });

  it("全局搜索去抖期间点了侧栏：搜索写入点击之后的地址，不丢掉侧栏的筛选", async () => {
    const { router } = renderApp("/library?tag=very_long_hair", { seedJobs: false });
    await screen.findByRole("listbox", { name: t.library.gridLabel });
    const search = screen.getByRole("searchbox", { name: t.shell.searchLabel });
    const verified = screen
      .getAllByRole("button")
      .find((b) => b.textContent?.startsWith(t.library.reviewState.verified)) as HTMLElement;
    // 输入之后、去抖到期之前点击侧栏（同步派发，中间不会到期）
    fireEvent.change(search, { target: { value: "neon" } });
    fireEvent.click(verified);
    expect(router.state.location.search).toBe("?state=verified");
    await waitFor(() => expect(router.state.location.search).toContain("q=neon"));
    const p = new URLSearchParams(router.state.location.search);
    expect(p.get("state")).toBe("verified");
    expect(p.get("tag")).toBeNull();
  });
});

describe("资源库 · 词表变化后的刷新", () => {
  const count = (db: MockDb, include: string[], exclude: string[] = []) =>
    db.queryAssets({
      filter: { status: "active", tags_include: include, tags_exclude: exclude },
      limit: 1,
    }).total;

  /** 筛选栏中显示的结果数 */
  const shownTotal = () =>
    [...document.querySelectorAll("[aria-live=polite]")]
      .map((e) => e.textContent ?? "")
      .find((text) => /^[\d,]+ 项$/.test(text));

  /** 一对词条 x、y：有带 x 但不带 y 的资源，x 还不蕴含 y */
  function pickPair(db: MockDb) {
    const names = ["rain", "night", "umbrella", "outdoors", "solo", "dress", "street", "smile"];
    for (const y of names) {
      for (const x of names) {
        const xr = db.terms.byNameRow(x);
        const yr = db.terms.byNameRow(y);
        if (x === y || !xr || !yr || xr.implies.includes(yr.id)) continue;
        if (count(db, [y]) > 0 && count(db, [x], [y]) > 0) return { x: xr, y: yr };
      }
    }
    throw new Error("no term pair");
  }

  it("蕴含关系变化（terms.changed）后：显示中的按词条筛选的列表刷新；未显示的列表再次显示时重新拉取", async () => {
    const { db, router, queryClient } = renderApp("/library", { seedJobs: false });
    const { x, y } = pickPair(db);
    await screen.findByRole("listbox", { name: t.library.gridLabel });
    await waitFor(() => expect(eventsSync().opens).toBeGreaterThan(0));
    await act(() => eventsSync().done);
    act(() => {
      void router.navigate(`/library?tag=${y.name}`);
    });
    const before = count(db, [y.name]);
    await waitFor(() => expect(shownTotal()).toBe(t.library.count(before)));

    // x 蕴含 y：带 x 的资源也算带 y
    act(() => {
      db.patchTerm(x.id, { implies: [...x.implies, y.id] });
    });
    const after = count(db, [y.name]);
    expect(after).toBeGreaterThan(before);
    await waitFor(() => expect(shownTotal()).toBe(t.library.count(after)));

    // 离开这个筛选（列表不再显示），再去掉蕴含：回到筛选时按服务端的结果重新拉取，不用缓存
    act(() => {
      void router.navigate("/library");
    });
    await waitFor(() => expect(router.state.location.search).toBe(""));
    await waitFor(() => expect(shownTotal()).toBe(t.library.count(count(db, []))));
    act(() => {
      db.patchTerm(x.id, { implies: x.implies.filter((id) => id !== y.id) });
    });
    expect(count(db, [y.name])).toBe(before);
    // 事件处理（合并窗口之后）完成：未显示的按词条筛选的列表已标记过期
    await waitFor(() =>
      expect(
        queryClient
          .getQueryCache()
          .findAll({ queryKey: queryKeys.assetsAll })
          .find((q) => (q.queryKey[1] as AssetQuery).filter.tags_include?.includes(y.name))?.state
          .isInvalidated,
      ).toBe(true),
    );
    act(() => {
      void router.navigate(`/library?tag=${y.name}`);
    });
    await waitFor(() => expect(shownTotal()).toBe(t.library.count(before)));
  });
});
