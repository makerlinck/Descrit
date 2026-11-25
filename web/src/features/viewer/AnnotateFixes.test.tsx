// 评审修复的回归测试（标注模式）：每一项对应 docs/plans/M2a-records/frontend.md「评审修复」中的一行。
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { annotationKeys } from "../../api/annotation";
import { type AssetPages, queryKeys } from "../../api/hooks";
import type { BaselineVerify } from "../../api/types";
import { t } from "../../i18n/zh";
import { draftStore } from "../../lib/draft";
import { setAdvanceAfterConfirm } from "../../lib/reviewPrefs";
import { MockDb } from "../../mocks/db";
import { server } from "../../mocks/node";
import {
  BASE_OPTS,
  openAnnotate,
  pickAsset,
  tagsProposal,
  withTagsProposal,
} from "../../test/annotate";
import { recordRequests, renderApp } from "../../test/renderApp";

const commits = (rec: ReturnType<typeof recordRequests>) =>
  rec.requests.filter((r) => r.method === "POST" && /\/baseline$/.test(r.path));

describe("评审修复 · 条目描述", () => {
  it("输入描述后在输入框中 Ctrl+Enter：提交的内容包含刚输入的文字", async () => {
    const { asset } = pickAsset((a, db) => db.getBaseline(a.asset_id).content.items.length > 0);
    const { db } = await openAnnotate(asset.asset_id);
    setAdvanceAfterConfirm(false);
    const item = db.getBaseline(asset.asset_id).content.items[0];
    if (!item) throw new Error("no item");
    const user = userEvent.setup();
    const input = await screen.findByRole("textbox", { name: `${item.id} ${t.review.itemText}` });
    await user.click(input);
    await user.keyboard("PROBE");
    const rec = recordRequests();
    await user.keyboard("{Control>}{Enter}{/Control}");
    await waitFor(() => expect(db.getBaseline(asset.asset_id).review_state).toBe("verified"));
    rec.stop();
    const body = commits(rec)[0]?.body as BaselineVerify;
    expect(body.content.items.find((x) => x.id === item.id)?.text).toBe(`${item.text}PROBE`);
    expect(db.getBaseline(asset.asset_id).content.items[0]?.text).toBe(`${item.text}PROBE`);
  });

  it("Ctrl+Enter 跳到下一张后：上一张输入的描述不出现在下一张同 id 的条目里，也不写进它的草稿", async () => {
    const { asset, items, index } = pickAsset((a, db, i) => {
      const it = db.getBaseline(a.asset_id).content.items[0];
      const list = db.queryAssets({ filter: { status: "active" }, limit: 200 }).items;
      const n = list[i + 1];
      const nit = n ? db.getBaseline(n.asset_id).content.items[0] : undefined;
      return it?.id === "it_1" && nit?.id === "it_1" && nit.text === it.text;
    });
    const next = items[index + 1]?.asset_id ?? "";
    const { db, router } = await openAnnotate(asset.asset_id);
    const before = db.getBaseline(next).content.items[0]?.text;
    const user = userEvent.setup();
    const input = await screen.findByRole("textbox", { name: `it_1 ${t.review.itemText}` });
    await user.click(input);
    await user.keyboard(" LEAK");
    await user.keyboard("{Control>}{Enter}{/Control}");
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${next}`));
    await waitFor(() =>
      expect(document.querySelector(`[data-annotate-asset="${next}"]`)).not.toBeNull(),
    );
    const input2 = screen.getByRole("textbox", { name: `it_1 ${t.review.itemText}` });
    expect(input2).toHaveValue(before);
    // 焦点离开输入框（原实现在 blur 时把残留的文字写进下一张的草稿）
    await user.click(screen.getByRole("textbox", { name: t.review.nlInput }));
    expect(draftStore.get(next)?.content.items[0]?.text).toBe(before);
    expect(draftStore.isDirty(next)).toBe(false);
    expect(db.getBaseline(asset.asset_id).content.items[0]?.text).toContain("LEAK");
  });

  it("词条输入框中未加入的文字不带到下一张", async () => {
    const { asset, items, index } = pickAsset((a) => a.review_state === "draft");
    const next = items[index + 1]?.asset_id ?? "";
    const { router } = await openAnnotate(asset.asset_id);
    const user = userEvent.setup();
    await user.click(screen.getByRole("combobox", { name: t.review.tagInput }));
    await user.keyboard("half_typ");
    await user.keyboard("{Control>}{Enter}{/Control}");
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${next}`));
    await waitFor(() =>
      expect(document.querySelector(`[data-annotate-asset="${next}"]`)).not.toBeNull(),
    );
    expect(screen.getByRole("combobox", { name: t.review.tagInput })).toHaveValue("");
  });
});

describe("评审修复 · 重复按键", () => {
  it("按住 Enter 产生的重复 keydown 不确认下一张", async () => {
    const { asset, items, index } = pickAsset((a) => a.review_state === "draft");
    const next = items[index + 1]?.asset_id ?? "";
    const { db, router, focusViewer, queryClient } = await openAnnotate(asset.asset_id);
    const before = db.getBaseline(next);
    focusViewer();
    const user = userEvent.setup();
    const rec = recordRequests();
    await user.keyboard("{Enter}");
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${next}`));
    await waitFor(() =>
      expect(document.querySelector(`[data-annotate-asset="${next}"]`)).not.toBeNull(),
    );
    // 第一次 keydown 之后按住不放：浏览器连续发出 repeat 为 true 的 keydown
    act(() => {
      fireEvent.keyDown(document.activeElement ?? document.body, { key: "Enter", repeat: true });
      fireEvent.keyDown(document.activeElement ?? document.body, { key: "Enter", repeat: true });
    });
    // 等所有提交（如果有）结束：已发出的提交只有第一次 Enter 的那一个
    await act(async () => {});
    await waitFor(() => expect(queryClient.isMutating()).toBe(0));
    expect(db.getBaseline(asset.asset_id).review_state).toBe("verified");
    rec.stop();
    expect(commits(rec)).toHaveLength(1);
    expect(db.getBaseline(next).revision).toBe(before.revision);
    expect(router.state.location.search).toContain(`asset=${next}`);
  });

  it("重复的 Delete keydown 不删除选中的条目", async () => {
    const { asset } = pickAsset((a, db) => db.getBaseline(a.asset_id).content.items.length > 0);
    const { db, focusViewer } = await openAnnotate(asset.asset_id);
    const item = db.getBaseline(asset.asset_id).content.items[0];
    if (!item) throw new Error("no item");
    const row = document.querySelector(`li[data-item="${item.id}"]`) as HTMLElement;
    fireEvent.pointerDown(row);
    await screen.findByText(new RegExp(`^已选 ${item.id} `));
    focusViewer();
    act(() => {
      fireEvent.keyDown(document.activeElement ?? document.body, { key: "Delete", repeat: true });
    });
    expect(document.querySelector(`li[data-item="${item.id}"]`)).not.toBeNull();
    // 不是重复的 Delete 照常删除
    act(() => {
      fireEvent.keyDown(document.activeElement ?? document.body, { key: "Delete" });
    });
    await waitFor(() => expect(document.querySelector(`li[data-item="${item.id}"]`)).toBeNull());
  });

  it("词条 chip 上按住 Delete：只删除一个词条，焦点移到的相邻 chip 不被重复按键删除", async () => {
    const { asset } = pickAsset((a, db) => db.getBaseline(a.asset_id).content.tags.length >= 5);
    const { db } = await openAnnotate(asset.asset_id);
    const tags = db.getBaseline(asset.asset_id).content.tags;
    const first = tags[0] ?? "";
    const chip = await screen.findByRole("button", { name: (n) => n.startsWith(`${first} · `) });
    act(() => chip.focus());
    act(() => {
      fireEvent.keyDown(chip, { key: "Delete" });
    });
    // 焦点移到相邻的 chip 之后，按住不放的重复 keydown 落在它上面
    await waitFor(() => {
      const a = document.activeElement;
      expect(a?.tagName).toBe("BUTTON");
      expect(a?.getAttribute("aria-label")?.startsWith(`${first} · `)).toBe(false);
      expect(a?.closest("[data-annotate-asset]")).not.toBeNull();
    });
    const moved = document.activeElement;
    act(() => {
      for (let i = 0; i < 3; i++) {
        fireEvent.keyDown(document.activeElement ?? document.body, { key: "Delete", repeat: true });
      }
    });
    expect(draftStore.get(asset.asset_id)?.content.tags).toHaveLength(tags.length - 1);
    expect(document.activeElement).toBe(moved);
  });
});

describe("评审修复 · 当前图离开筛选结果之后的导航", () => {
  it("按「有待审提议」筛选时确认（不跳转）：列表刷新后当前图不再属于列表，K / J 仍按原来的位置切换", async () => {
    const probe = new MockDb({ assetCount: 300, itemDelayMs: 0, seed: 7, ...BASE_OPTS });
    const pending = probe.queryAssets({
      filter: { status: "active", has_pending_proposals: true },
      limit: 200,
    }).items;
    probe.dispose();
    const [p1, p2, p3] = pending.slice(1, 4).map((a) => a.asset_id);
    if (!p1 || !p2 || !p3) throw new Error("need pending assets");
    localStorage.setItem("descrit.viewerMode", "annotate");
    setAdvanceAfterConfirm(false);
    const { db, router, queryClient } = renderApp(`/library?pending=1&asset=${p2}`, BASE_OPTS);
    const viewer = await screen.findByRole("dialog", { name: db.getAsset(p2).title });
    await waitFor(() =>
      expect(document.querySelector(`[data-annotate-asset="${p2}"]`)).not.toBeNull(),
    );
    await screen.findByText(`3 / ${pending.length}`);
    const user = userEvent.setup();
    // 全部接受后确认：没有待审提议了，刷新后它不再属于「有待审提议」
    act(() => viewer.focus());
    await user.keyboard("a");
    act(() => viewer.focus());
    await user.keyboard("{Enter}");
    await waitFor(() => expect(db.getBaseline(p2).review_state).toBe("verified"));
    const loaded = () =>
      queryClient
        .getQueriesData<AssetPages>({ queryKey: queryKeys.assetsAll })
        .flatMap(([, d]) => d?.pages.flatMap((p) => p.items.map((a) => a.asset_id)) ?? []);
    await waitFor(() => expect(loaded()).not.toContain(p2));
    expect(router.state.location.search).toContain(`asset=${p2}`);
    // 胶片条仍显示原来的位置，不是 0
    expect(screen.getByText(`3 / ${pending.length - 1}`)).toBeInTheDocument();
    act(() => viewer.focus());
    await user.keyboard("k");
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${p1}`));
    act(() => viewer.focus());
    await user.keyboard("j");
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${p3}`));
  });

  it("当前图离开列表后 J 切到原来的下一张", async () => {
    const probe = new MockDb({ assetCount: 300, itemDelayMs: 0, seed: 7, ...BASE_OPTS });
    const pending = probe.queryAssets({
      filter: { status: "active", has_pending_proposals: true },
      limit: 200,
    }).items;
    probe.dispose();
    const [p2, p3] = pending.slice(2, 4).map((a) => a.asset_id);
    if (!p2 || !p3) throw new Error("need pending assets");
    localStorage.setItem("descrit.viewerMode", "annotate");
    setAdvanceAfterConfirm(false);
    const { db, router, queryClient } = renderApp(`/library?pending=1&asset=${p2}`, BASE_OPTS);
    const viewer = await screen.findByRole("dialog", { name: db.getAsset(p2).title });
    await waitFor(() =>
      expect(document.querySelector(`[data-annotate-asset="${p2}"]`)).not.toBeNull(),
    );
    const user = userEvent.setup();
    act(() => viewer.focus());
    await user.keyboard("a");
    act(() => viewer.focus());
    await user.keyboard("{Enter}");
    await waitFor(() => expect(db.getBaseline(p2).review_state).toBe("verified"));
    await waitFor(() =>
      expect(
        queryClient
          .getQueriesData<AssetPages>({ queryKey: queryKeys.assetsAll })
          .flatMap(([, d]) => d?.pages.flatMap((p) => p.items.map((a) => a.asset_id)) ?? []),
      ).not.toContain(p2),
    );
    act(() => viewer.focus());
    await user.keyboard("j");
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${p3}`));
  });
});

describe("评审修复 · 接受的提议词条的分类", () => {
  it("接受一条非 unknown 的提议：提交之前 chip 就按条目的分类显示，不归入 unknown", async () => {
    const { asset } = pickAsset(
      (a, db) =>
        withTagsProposal(1)(a, db) &&
        tagsProposal(db, a.asset_id).entries.some(
          (e) => e.category !== "unknown" && e.resolution === "open",
        ),
    );
    const { db } = await openAnnotate(asset.asset_id);
    const e = tagsProposal(db, asset.asset_id).entries.find(
      (x) => x.category !== "unknown" && x.resolution === "open",
    );
    if (!e) throw new Error("entry");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `${t.review.accept} ${e.tag}` }));
    const chip = await screen.findByRole("button", {
      name: t.review.chipLabel(e.tag, t.terms.category[e.category]),
    });
    expect(chip).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: t.review.chipLabel(e.tag, t.terms.category.unknown) }),
    ).toBeNull();
  });
});

describe("评审修复 · 提交进行中的修改", () => {
  it("提交进行中接受的条目不被响应覆盖：留在这张图上，基于新修订继续，再次确认时一并提交", async () => {
    const { asset } = pickAsset(withTagsProposal(3));
    const { db, router, focusViewer } = await openAnnotate(asset.asset_id);
    const [a, b] = tagsProposal(db, asset.asset_id).entries;
    if (!a || !b) throw new Error("entries");
    const before = db.getBaseline(asset.asset_id).revision;
    // 让提交的请求停在服务端之前，直到放行（处理函数不返回响应时交给后面的 mock 处理）
    let release = () => {};
    const gate = new Promise<void>((r) => {
      release = r;
    });
    let held = 0;
    server.use(
      http.post("*/api/assets/:asset_id/baseline", async () => {
        held += 1;
        if (held === 1) await gate;
      }),
    );
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `${t.review.accept} ${a.tag}` }));
    focusViewer();
    await user.keyboard("{Enter}");
    await waitFor(() => expect(held).toBe(1));
    // 请求进行中接受第二条
    await user.click(screen.getByRole("button", { name: `${t.review.accept} ${b.tag}` }));
    release();
    await waitFor(() => expect(db.getBaseline(asset.asset_id).revision).toBe(before + 1));
    await waitFor(() => expect(draftStore.get(asset.asset_id)?.baseRevision).toBe(before + 1));
    // 没有跳转；第二条仍在本地内容中（按基准词条显示），草稿有未保存的修改
    expect(router.state.location.search).toContain(`asset=${asset.asset_id}`);
    expect(draftStore.get(asset.asset_id)?.content.tags).toContain(b.tag);
    expect(draftStore.isDirty(asset.asset_id)).toBe(true);
    expect(screen.queryByRole("button", { name: `${t.review.accept} ${b.tag}` })).toBeNull();
    expect(db.getBaseline(asset.asset_id).content.tags).not.toContain(b.tag);
    // 再次确认：以新修订提交，服务端得到第二条
    setAdvanceAfterConfirm(false);
    focusViewer();
    await user.keyboard("{Enter}");
    await waitFor(() => expect(db.getBaseline(asset.asset_id).content.tags).toContain(b.tag));
    expect(db.getBaseline(asset.asset_id).revision).toBe(before + 2);
  });
});

describe("评审修复 · 提议读到之前不能提交", () => {
  it("提议还在读取时 Enter 不提交、按钮不可用；读到之后照常提交", async () => {
    const { asset, items, index } = pickAsset((_a, db, i) => {
      const list = db.queryAssets({ filter: { status: "active" }, limit: 200 }).items;
      return i + 2 < list.length && (list[i + 2]?.pending_proposals ?? 0) > 0;
    });
    const target = items[index + 2]?.asset_id ?? "";
    setAdvanceAfterConfirm(false);
    const { db, router, focusViewer } = await openAnnotate(asset.asset_id);
    // 两张之后那张图的提议读取停住，直到放行（不在当前图的预取范围内，切过去时才读取）
    let release = () => {};
    const gate = new Promise<void>((r) => {
      release = r;
    });
    server.use(
      http.get(`*/api/assets/${target}/proposals`, async () => {
        await gate;
      }),
    );
    const user = userEvent.setup();
    focusViewer();
    await user.keyboard("j");
    await waitFor(() =>
      expect(router.state.location.search).toContain(`asset=${items[index + 1]?.asset_id}`),
    );
    focusViewer();
    await user.keyboard("j");
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${target}`));
    await waitFor(() =>
      expect(document.querySelector(`[data-annotate-asset="${target}"]`)).not.toBeNull(),
    );
    const before = db.getBaseline(target).revision;
    expect(screen.getByRole("button", { name: new RegExp(`^${t.review.verify}`) })).toBeDisabled();
    const rec = recordRequests();
    focusViewer();
    await user.keyboard("{Enter}");
    await act(async () => {});
    expect(commits(rec)).toHaveLength(0);
    release();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: new RegExp(`^${t.review.verify}`) })).toBeEnabled(),
    );
    focusViewer();
    await user.keyboard("{Enter}");
    await waitFor(() => expect(commits(rec)).toHaveLength(1));
    rec.stop();
    const body = commits(rec)[0]?.body as BaselineVerify | undefined;
    expect(body?.expected_revision).toBe(before);
  });

  it("提议读取失败：显示原因与重试，仍可确认（不带 reject）；重试成功后显示提议", async () => {
    const { asset } = pickAsset((a, db) => a.review_state === "draft" && withTagsProposal()(a, db));
    localStorage.setItem("descrit.viewerMode", "annotate");
    setAdvanceAfterConfirm(false);
    // 先打开资源库，装好读取失败的处理之后再打开单图视图（renderApp 会重置处理函数）
    const { db, queryClient, router } = renderApp("/library", BASE_OPTS);
    let failing = true;
    server.use(
      http.get(`*/api/assets/${asset.asset_id}/proposals`, () =>
        failing
          ? HttpResponse.json({ code: "internal", message: "probe" }, { status: 500 })
          : undefined,
      ),
    );
    act(() => {
      void router.navigate(`/library?asset=${asset.asset_id}`);
    });
    // 重试用尽之后显示原因
    const alert = await screen.findByRole("alert", {
      name: (_, el) =>
        el.textContent?.includes(t.review.proposalsFailed(t.errors.byCode.internal)) ?? false,
    });
    const verify = screen.getByRole("button", { name: new RegExp(`^${t.review.verify}`) });
    expect(verify).toBeEnabled();
    const rec = recordRequests();
    const user = userEvent.setup();
    await user.click(verify);
    await waitFor(() => expect(db.getBaseline(asset.asset_id).review_state).toBe("verified"));
    rec.stop();
    const body = commits(rec)[0]?.body as BaselineVerify | undefined;
    expect(body?.action).toBe("verify");
    expect(body && "reject" in body).toBe(false);
    // 重试：读到之后提示消失
    failing = false;
    await user.click(within(alert).getByRole("button", { name: t.review.retry }));
    await waitFor(() => expect(alert).not.toBeInTheDocument());
    expect(queryClient.getQueryState(annotationKeys.proposals(asset.asset_id))?.status).toBe(
      "success",
    );
  });
});

describe("评审修复 · 分级提议的键盘操作", () => {
  it("焦点在建议的分级上按 Delete：拒绝该提议，提交时随 reject 发送", async () => {
    const { asset } = pickAsset((a, db) =>
      db.listProposals(a.asset_id, null).some((p) => p.kind === "rating" && p.entries.length > 0),
    );
    const { db, focusViewer } = await openAnnotate(asset.asset_id);
    setAdvanceAfterConfirm(false);
    const p = db.listProposals(asset.asset_id, null).find((x) => x.kind === "rating");
    if (p?.kind !== "rating") throw new Error("no rating proposal");
    const suggested = p.entries[0]?.rating ?? "general";
    const reject = await screen.findByRole("button", {
      name: `${t.review.reject} ${t.rating[suggested]}`,
    });
    // 分段控件中建议的分级（描述为提议的内容）
    const option = within(screen.getByRole("group", { name: t.review.rating })).getByRole(
      "button",
      { name: t.rating[suggested] },
    );
    expect(option).toHaveAccessibleDescription(
      new RegExp(`${t.rating[suggested]} ${t.review.confidence(p.entries[0]?.confidence ?? 0)}`),
    );
    expect(reject).toBeInTheDocument();
    act(() => option.focus());
    const user = userEvent.setup();
    await user.keyboard("{Delete}");
    expect(
      screen.queryByRole("button", { name: `${t.review.reject} ${t.rating[suggested]}` }),
    ).toBeNull();
    expect(draftStore.get(asset.asset_id)?.rejects.get(p.proposal_id)).toEqual(new Set(["set"]));
    const rec = recordRequests();
    focusViewer();
    await user.keyboard("{Enter}");
    await waitFor(() => expect(commits(rec)).toHaveLength(1));
    rec.stop();
    expect((commits(rec)[0]?.body as BaselineVerify | undefined)?.reject).toContainEqual({
      proposal_id: p.proposal_id,
      keys: ["set"],
    });
  });
});

describe("评审修复 · 离开页面与应用内跳转的未保存提示", () => {
  it("有未保存修改时关闭或刷新页面：beforeunload 被拦下；没有修改时不拦", async () => {
    const { asset } = pickAsset(withTagsProposal(1));
    const { db } = await openAnnotate(asset.asset_id);
    const unload = () => {
      const e = new Event("beforeunload", { cancelable: true });
      window.dispatchEvent(e);
      return e.defaultPrevented;
    };
    expect(unload()).toBe(false);
    const e = tagsProposal(db, asset.asset_id).entries[0];
    await userEvent
      .setup()
      .click(await screen.findByRole("button", { name: `${t.review.accept} ${e?.tag}` }));
    expect(unload()).toBe(true);
  });

  it("查看模式中点「所属」集合：有未保存修改时询问；取消留下，丢弃后进入集合", async () => {
    const opts = { seedCollections: true };
    const { asset } = pickAsset(
      (a, db) => withTagsProposal(1)(a, db) && db.getAsset(a.asset_id).collections.length > 0,
      opts,
    );
    const { db, router, focusViewer, viewer } = await openAnnotate(asset.asset_id, opts);
    const e = tagsProposal(db, asset.asset_id).entries[0];
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `${t.review.accept} ${e?.tag}` }));
    // 切到查看模式（草稿保留），点所属集合
    focusViewer();
    await user.keyboard("1");
    const collection = db.getAsset(asset.asset_id).collections[0];
    if (!collection) throw new Error("no collection");
    await user.click(await within(viewer).findByRole("button", { name: collection.name }));
    let dialog = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    await user.click(within(dialog).getByRole("button", { name: t.common.cancel }));
    expect(router.state.location.search).toContain(`asset=${asset.asset_id}`);
    expect(draftStore.isDirty(asset.asset_id)).toBe(true);
    // 应用内其它跳转同样被拦下（例如顶栏、浏览器后退）
    act(() => {
      void router.navigate("/jobs");
    });
    dialog = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    await user.click(within(dialog).getByRole("button", { name: t.common.cancel }));
    expect(router.state.location.pathname).toBe("/library");
    await user.click(within(viewer).getByRole("button", { name: collection.name }));
    dialog = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    await user.click(within(dialog).getByRole("button", { name: t.review.discard }));
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(
        `/library/collections/${collection.collection_id}`,
      ),
    );
  });
});

describe("评审修复 · 单图视图下的资源库不可交互", () => {
  it("单图视图打开时侧栏、网格与检查器 inert，Tab 不进入；关闭后恢复", async () => {
    const { asset } = pickAsset(() => true);
    const { router, focusViewer } = await openAnnotate(asset.asset_id);
    const grid = screen.getByRole("listbox", { name: t.library.gridLabel, hidden: true });
    const inspector = screen.getByRole("complementary", { name: t.inspector.label, hidden: true });
    const sidebarTrash = screen
      .getAllByRole("button", { hidden: true })
      .find((b) => b.textContent?.startsWith(t.library.trash));
    for (const el of [grid, inspector, sidebarTrash]) expect(el?.closest("[inert]")).not.toBeNull();
    focusViewer();
    const user = userEvent.setup();
    await user.keyboard("{Escape}");
    await waitFor(() => expect(router.state.location.search).not.toContain("asset="));
    for (const el of [grid, inspector, sidebarTrash]) expect(el?.closest("[inert]")).toBeNull();
    // 关闭之后焦点回到网格（inert 去掉之后才能聚焦）
    await waitFor(() => expect(grid).toHaveFocus());
  });

  it("从网格打开的单图视图：Esc、浏览器后退、在未保存提示中丢弃之后焦点都回到网格", async () => {
    localStorage.setItem("descrit.viewerMode", "annotate");
    const { router } = renderApp("/library", BASE_OPTS);
    const grid = await screen.findByRole("listbox", { name: t.library.gridLabel });
    await waitFor(() => expect(within(grid).getAllByRole("option").length).toBeGreaterThan(10));
    const user = userEvent.setup();
    await user.click(within(grid).getAllByRole("option")[1] as HTMLElement);
    act(() => grid.focus());
    const open = async () => {
      await waitFor(() => expect(grid).toHaveFocus());
      await user.keyboard("{Enter}");
      await waitFor(() => expect(router.state.location.search).toContain("asset="));
      await screen.findByRole("button", { name: new RegExp(`^${t.review.verify}`) });
      await waitFor(() => expect(grid.closest("[inert]")).not.toBeNull());
    };
    const closed = async () => {
      await waitFor(() => expect(router.state.location.search).not.toContain("asset="));
      await waitFor(() => expect(grid).toHaveFocus());
    };

    // Esc：从网格打开时关闭即为后退一步
    await open();
    await user.keyboard("{Escape}");
    await closed();

    // 浏览器后退
    await open();
    act(() => {
      void router.navigate(-1);
    });
    await closed();

    // 有未保存修改时后退：在提示中丢弃
    await open();
    await user.click(screen.getByRole("textbox", { name: t.review.nlInput }));
    await user.keyboard(" edit");
    act(() => {
      void router.navigate(-1);
    });
    const dialog = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    await user.click(within(dialog).getByRole("button", { name: t.review.discard }));
    await closed();
  });
});
