// 标注模式（F2）：接受与拒绝随提交发送、确认后跳转（开关、列表末尾、存草稿不跳、失败不跳）、
// 冲突横幅的两种操作、J / K 离开时的未保存提示、快捷键作用域、修订号按钮、带 remove 条目的提议。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { BaselineVerify } from "../../api/types";
import { t } from "../../i18n/zh";
import { draftStore } from "../../lib/draft";
import { setAdvanceAfterConfirm } from "../../lib/reviewPrefs";
import { MockDb } from "../../mocks/db";
import {
  BASE_OPTS,
  openAnnotate,
  pickAsset,
  tagsProposal,
  withTagsProposal,
} from "../../test/annotate";
import { recordRequests } from "../../test/renderApp";

const commits = (rec: ReturnType<typeof recordRequests>) =>
  rec.requests.filter((r) => r.method === "POST" && /\/baseline$/.test(r.path));

describe("标注模式 · 提交", () => {
  it("接受一条、拒绝一条，Enter 确认：请求体含完整 content 与 reject，之后跳到下一张", async () => {
    const { asset, items, index } = pickAsset(withTagsProposal(2));
    const { db, router, focusViewer } = await openAnnotate(asset.asset_id);
    const p = tagsProposal(db, asset.asset_id);
    const [a, b] = p.entries;
    if (!a || !b) throw new Error("entries");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `${t.review.accept} ${a.tag}` }));
    await user.click(screen.getByRole("button", { name: `${t.review.reject} ${b.tag}` }));
    // 接受的条目按基准词条显示，拒绝的隐藏
    expect(screen.queryByRole("button", { name: `${t.review.accept} ${a.tag}` })).toBeNull();
    expect(screen.queryByRole("button", { name: `${t.review.reject} ${b.tag}` })).toBeNull();
    const rec = recordRequests();
    focusViewer();
    await user.keyboard("{Enter}");
    const next = items[index + 1]?.asset_id ?? "";
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${next}`));
    rec.stop();
    const body = commits(rec)[0]?.body as BaselineVerify;
    expect(body.action).toBe("verify");
    expect(body.content.tags).toContain(a.tag);
    expect(body.content.tags).not.toContain(b.tag);
    expect(body.reject).toEqual([{ proposal_id: p.proposal_id, keys: [b.key] }]);
    expect(db.getBaseline(asset.asset_id).review_state).toBe("verified");
  });

  it("存草稿不跳转；关掉「确认后跳到下一张」时确认也不跳转", async () => {
    const { asset } = pickAsset((a) => a.review_state === "draft" && !a.protected);
    const { db, router, focusViewer } = await openAnnotate(asset.asset_id);
    const user = userEvent.setup();
    focusViewer();
    await user.keyboard("{Shift>}{Enter}{/Shift}");
    await waitFor(() => expect(db.getBaseline(asset.asset_id).protected).toBe(true));
    expect(router.state.location.search).toContain(`asset=${asset.asset_id}`);
    act(() => setAdvanceAfterConfirm(false));
    focusViewer();
    await user.keyboard("{Enter}");
    await waitFor(() => expect(db.getBaseline(asset.asset_id).review_state).toBe("verified"));
    await new Promise((r) => setTimeout(r, 50));
    expect(router.state.location.search).toContain(`asset=${asset.asset_id}`);
  });

  it("列表的最后一张确认后停在当前图", async () => {
    const probe = pickAsset(() => true, { assetCount: 12, trashedCount: 0 });
    const last = probe.items[probe.items.length - 1]?.asset_id ?? "";
    const { db, router, focusViewer, queryClient } = await openAnnotate(last, {
      assetCount: 12,
      trashedCount: 0,
    });
    const before = db.getBaseline(last);
    const user = userEvent.setup();
    // 改一下分级，保证这次确认产生新修订
    const other = (["general", "sensitive", "questionable", "explicit"] as const).find(
      (r) => r !== before.content.rating,
    );
    await user.click(screen.getByRole("button", { name: new RegExp(`^${other}`) }));
    focusViewer();
    await user.keyboard("{Enter}");
    // 等提交的响应处理完（草稿已基于新修订）：跳转若发生，此时已经发生
    await waitFor(() => expect(draftStore.get(last)?.baseRevision).toBe(before.revision + 1));
    await waitFor(() => expect(queryClient.isMutating()).toBe(0));
    expect(db.getBaseline(last).review_state).toBe("verified");
    expect(router.state.location.search).toContain(`asset=${last}`);
  });

  it("409：不跳转、保留草稿并显示冲突横幅；「基于最新提交」以最新修订重新提交本地内容", async () => {
    const { asset } = pickAsset(withTagsProposal(1));
    const { db, router, focusViewer } = await openAnnotate(asset.asset_id);
    const p = tagsProposal(db, asset.asset_id);
    const a = p.entries[0];
    if (!a) throw new Error("entry");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `${t.review.accept} ${a.tag}` }));
    // 另一个窗口先提交：服务端修订号 +1
    const server = db.getBaseline(asset.asset_id);
    db.commitBaseline(asset.asset_id, {
      action: "save_draft",
      expected_revision: server.revision,
      content: { ...server.content, tags: [...server.content.tags, "other_tab"] },
    });
    const rec = recordRequests();
    focusViewer();
    await user.keyboard("{Enter}");
    const banner = await screen.findByRole("alert");
    expect(banner).toHaveTextContent(t.review.conflict(server.revision + 1));
    expect(router.state.location.search).toContain(`asset=${asset.asset_id}`);
    // 本地草稿仍在：接受的词条没有回到提议
    expect(screen.queryByRole("button", { name: `${t.review.accept} ${a.tag}` })).toBeNull();
    await user.click(within(banner).getByRole("button", { name: t.review.resubmit }));
    await waitFor(() => expect(db.getBaseline(asset.asset_id).revision).toBe(server.revision + 2));
    rec.stop();
    const bodies = commits(rec).map((r) => r.body as BaselineVerify);
    expect(bodies.map((b) => b.expected_revision)).toEqual([server.revision, server.revision + 1]);
    expect(db.getBaseline(asset.asset_id).content.tags).toContain(a.tag);
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("有未保存修改时收到 baseline.changed：提前显示横幅；「载入最新」丢弃本地修改", async () => {
    const { asset } = pickAsset(withTagsProposal(1));
    const { db } = await openAnnotate(asset.asset_id);
    const a = tagsProposal(db, asset.asset_id).entries[0];
    if (!a) throw new Error("entry");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `${t.review.accept} ${a.tag}` }));
    const server = db.getBaseline(asset.asset_id);
    db.commitBaseline(asset.asset_id, {
      action: "save_draft",
      expected_revision: server.revision,
      content: { ...server.content, tags: [...server.content.tags, "from_other_tab"] },
    });
    const banner = await screen.findByRole("alert");
    expect(within(banner).getByRole("button", { name: t.review.rebase })).toBeInTheDocument();
    await user.click(within(banner).getByRole("button", { name: t.review.reloadLatest }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(await screen.findByRole("button", { name: /^from_other_tab/ })).toBeInTheDocument();
    // 本地接受的条目回到提议
    expect(screen.getByRole("button", { name: `${t.review.accept} ${a.tag}` })).toBeInTheDocument();
  });
});

describe("标注模式 · 离开与快捷键", () => {
  it("J 离开有未保存修改的图片：取消留下，存草稿后离开，丢弃后离开", async () => {
    const { asset, items, index } = pickAsset(withTagsProposal(3));
    const { db, router, focusViewer } = await openAnnotate(asset.asset_id);
    const [a, b] = tagsProposal(db, asset.asset_id).entries;
    if (!a || !b) throw new Error("entries");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `${t.review.accept} ${a.tag}` }));
    focusViewer();
    await user.keyboard("j");
    let dialog = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    // 弹窗打开时 J 不生效
    await user.keyboard("j");
    await user.click(within(dialog).getByRole("button", { name: t.common.cancel }));
    expect(router.state.location.search).toContain(`asset=${asset.asset_id}`);

    focusViewer();
    await user.keyboard("j");
    dialog = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    await user.click(within(dialog).getByRole("button", { name: new RegExp(t.review.saveDraft) }));
    const next = items[index + 1]?.asset_id ?? "";
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${next}`));
    // 单图视图已经显示下一张（路由更新以 transition 渲染，地址先变）
    await waitFor(() =>
      expect(document.querySelector(`[data-annotate-asset="${next}"]`)).not.toBeNull(),
    );
    expect(db.getBaseline(asset.asset_id)).toMatchObject({
      review_state: "draft",
      protected: true,
    });
    expect(db.getBaseline(asset.asset_id).content.tags).toContain(a.tag);

    // 回到上一张，修改后丢弃
    focusViewer();
    await user.keyboard("k");
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${asset.asset_id}`));
    await waitFor(() =>
      expect(document.querySelector(`[data-annotate-asset="${asset.asset_id}"]`)).not.toBeNull(),
    );
    await user.click(await screen.findByRole("button", { name: `${t.review.reject} ${b.tag}` }));
    focusViewer();
    await user.keyboard("j");
    dialog = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    const before = db.getBaseline(asset.asset_id).revision;
    await user.click(within(dialog).getByRole("button", { name: t.review.discard }));
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${next}`));
    expect(db.getBaseline(asset.asset_id).revision).toBe(before);
  });

  it("焦点在文本输入中：J 与 Enter 不生效；Ctrl+Enter 确认，Ctrl+Shift+Enter 存草稿", async () => {
    const { asset } = pickAsset((a) => a.review_state === "draft" && !a.protected);
    const { db, router } = await openAnnotate(asset.asset_id);
    setAdvanceAfterConfirm(false);
    const user = userEvent.setup();
    const nl = screen.getByRole("textbox", { name: t.review.nlInput });
    await user.click(nl);
    await user.keyboard("jk");
    await user.keyboard("{Enter}");
    expect(router.state.location.search).toContain(`asset=${asset.asset_id}`);
    expect(nl).toHaveValue(`${db.getBaseline(asset.asset_id).content.nl ?? ""}jk\n`);
    const rev = db.getBaseline(asset.asset_id).revision;
    await user.keyboard("{Control>}{Shift>}{Enter}{/Shift}{/Control}");
    await waitFor(() => expect(db.getBaseline(asset.asset_id).revision).toBe(rev + 1));
    expect(db.getBaseline(asset.asset_id)).toMatchObject({
      review_state: "draft",
      protected: true,
    });
    await user.click(nl);
    await user.keyboard("x{Control>}{Enter}{/Control}");
    await waitFor(() => expect(db.getBaseline(asset.asset_id).review_state).toBe("verified"));
    expect(db.getBaseline(asset.asset_id).content.nl).toMatch(/jkx?$/);
  });

  it("A 接受全部提议；T 聚焦词条输入；1 / 3 切换模式", async () => {
    const { asset } = pickAsset(withTagsProposal(2));
    const { db, focusViewer } = await openAnnotate(asset.asset_id);
    const p = tagsProposal(db, asset.asset_id);
    const user = userEvent.setup();
    // 等提议的 chip 出现后再按 A（否则按键时还没有可接受的条目，断言没有意义）
    for (const e of p.entries) {
      await screen.findByRole("button", { name: `${t.review.accept} ${e.tag}` });
    }
    focusViewer();
    await user.keyboard("a");
    for (const e of p.entries) {
      expect(screen.queryByRole("button", { name: `${t.review.accept} ${e.tag}` })).toBeNull();
    }
    focusViewer();
    await user.keyboard("t");
    expect(screen.getByRole("combobox", { name: t.review.tagInput })).toHaveFocus();
    focusViewer();
    await user.keyboard("1");
    expect(
      await screen.findByRole("heading", { name: new RegExp(t.viewer.historySection) }),
    ).toBeInTheDocument();
    await user.keyboard("3");
    // 切换模式时保留草稿：接受的条目仍不显示为提议
    await screen.findByRole("combobox", { name: t.review.tagInput });
    expect(
      screen.queryByRole("button", { name: `${t.review.accept} ${p.entries[0]?.tag}` }),
    ).toBeNull();
  });

  it("修订号按钮切到查看模式并定位到修订历史", async () => {
    const { asset } = pickAsset((a) => a.revision >= 2);
    await openAnnotate(asset.asset_id);
    const user = userEvent.setup();
    await user.click(
      screen.getByRole("button", {
        name: `${t.viewer.historySection} ${t.viewer.revision(asset.revision)}`,
      }),
    );
    const history = await screen.findByRole("region", {
      name: new RegExp(t.viewer.historySection),
    });
    await waitFor(() => expect(history).toHaveFocus());
    expect(within(history).getAllByRole("button", { expanded: false }).length).toBe(asset.revision);
    expect(screen.queryByRole("combobox", { name: t.review.tagInput })).toBeNull();
  });

  it("展开修订：「回退到此修订」与计数同一行，修订内容读到后显示在它下方（按钮不移动）", async () => {
    const { asset } = pickAsset((a) => a.revision >= 2);
    const { db, focusViewer } = await openAnnotate(asset.asset_id);
    focusViewer();
    const user = userEvent.setup();
    await user.keyboard("1");
    const history = await screen.findByRole("region", {
      name: new RegExp(t.viewer.historySection),
    });
    const r1 = within(history)
      .getAllByRole("button", { expanded: false })
      .find((b) => b.getAttribute("aria-label")?.startsWith(`${t.viewer.revision(1)} `));
    if (!r1) throw new Error("no r1");
    await user.click(r1);
    const revert = await within(history).findByRole("button", { name: t.viewer.revertTo });
    const rev1 = db.listRevisions(asset.asset_id, 100, null).items.find((r) => r.revision === 1);
    expect(revert.parentElement).toHaveTextContent(
      t.viewer.revisionMeta(rev1?.tag_count ?? 0, rev1?.item_count ?? 0),
    );
    // 内容读到之后：摘要在按钮之后
    const body = revert.parentElement?.parentElement as HTMLElement;
    await waitFor(() => expect(body.children.length).toBe(2));
    const summary = body.children[1] as HTMLElement;
    expect(revert.compareDocumentPosition(summary) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("带 remove 条目的提议：红色删除线 chip，接受后从基准中移除", async () => {
    // remove 条目的 fixture 所在的资源只在 MockDb 中确定（同样的种子与参数）
    const probe = new MockDb({ assetCount: 300, itemDelayMs: 0, seed: 7, ...BASE_OPTS });
    const id = probe.removeFixtureAssetId;
    probe.dispose();
    if (!id) throw new Error("no fixture");
    const { db } = await openAnnotate(id);
    const removeEntry = db
      .listProposals(id, null)
      .flatMap((p) => (p.kind === "tags" ? p.entries : []))
      .find((e) => e.op === "remove");
    if (!removeEntry) throw new Error("no remove entry");
    const chip = await screen.findByRole("button", {
      name: new RegExp(`^− ${removeEntry.tag.replace(/[()]/g, "\\$&")} `),
    });
    expect(chip.parentElement?.className).toMatch(/remove/);
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: `${t.review.accept} ${removeEntry.tag}` }));
    expect(screen.queryByRole("button", { name: new RegExp(`^${removeEntry.tag}`) })).toBeNull();
  });
});
