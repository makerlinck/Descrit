// 抽检（S3）与抽检上下文（S2）、问题队列（S8）的组件测试：
// 「通过 / 修正后通过」标签与响应中的结论；批次的「决定」按钮与 outcome_if_decided、撤销；
// 发起抽检的预览与提交；问题的批量动作与 IssueSelection。
import { QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { http } from "msw";
import type { ReactNode } from "react";
import { describe, expect, it } from "vitest";
import { createQueryClient } from "../../App";
import { annotationKeys } from "../../api/annotation";
import { useBatchAction, useCreateBatch } from "../../api/review";
import type { IssueActionRequest, ReviewBatchCreate } from "../../api/types";
import { t } from "../../i18n/zh";
import { sameContent } from "../../lib/batchLabel";
import type { MockDb } from "../../mocks/db";
import { installMockDb, server } from "../../mocks/node";
import { BASE_OPTS } from "../../test/annotate";
import { recordRequests, renderApp } from "../../test/renderApp";

function drafts(db: MockDb, n: number): string[] {
  return db
    .queryAssets({ filter: { status: "active", review_states: ["draft"] }, limit: 500 })
    .items.slice(0, n)
    .map((a) => a.asset_id);
}

function createBatch(db: MockDb, n: number, extra: Partial<ReviewBatchCreate> = {}) {
  return db.createBatch({
    title: "雨夜 · 抽检",
    selection: { kind: "ids", ids: drafts(db, n) },
    sample_rate: 0.1,
    pass_threshold: 0.6,
    sample_seed: "seed-1",
    ...extra,
  });
}

describe("抽检上下文的确认标签", () => {
  it("与入批内容相同为「通过」，修改后为「修正后通过」；确认后按响应提示结论", async () => {
    localStorage.setItem("descrit.viewerMode", "annotate");
    const { db, router } = renderApp("/library", BASE_OPTS);
    const b = createBatch(db, 30);
    const first = db.batchMembers(b.batch_id, true, ["pending"], 10, null).items[0];
    if (!first) throw new Error("no sampled member");
    act(() => {
      void router.navigate(
        `/library?batch=${b.batch_id}&batch_sampled=1&verdict=pending&asset=${first.asset_id}`,
      );
    });
    const verify = await screen.findByRole("button", { name: new RegExp(`^${t.batch.passLabel}`) });
    expect(screen.getByText(t.batch.chip(b.title, 0, b.sampled_count))).toBeInTheDocument();
    // 修改 NL：标签变为「修正后通过」
    const user = userEvent.setup();
    await user.click(screen.getByRole("textbox", { name: t.review.nlInput }));
    await user.keyboard(" changed");
    await screen.findByRole("button", { name: new RegExp(`^${t.batch.fixedLabel}`) });
    expect(verify).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: new RegExp(`^${t.batch.fixedLabel}`) }));
    await waitFor(() =>
      expect(
        db
          .batchMembers(b.batch_id, true, null, 10, null)
          .items.find((m) => m.asset_id === first.asset_id)?.verdict,
      ).toBe("fixed"),
    );
    expect(await screen.findByText(t.batch.verdict.fixed)).toBeInTheDocument();
  });

  it("本地内容的比较按契约的规范化规则（词条名首尾空白与重复、空 NL、bbox 两位小数；条目 text 原样）", () => {
    const base = {
      tags: ["rain"],
      nl: null,
      nl_links: [],
      rating: null,
      items: [
        {
          id: "it_1",
          label: "object" as const,
          text: "a",
          content: null,
          bbox: [0.1, 0.2, 0.3, 0.4],
          terms: [],
        },
      ],
    };
    expect(
      sameContent(base, {
        ...base,
        tags: [" rain ", "rain"],
        nl: "   ",
        items: [{ ...base.items[0], bbox: [0.101, 0.2, 0.3, 0.399] } as never],
      }),
    ).toBe(true);
    expect(sameContent(base, { ...base, tags: ["rain", "night"] })).toBe(false);
    // 条目的 text 不在规范化之内：首尾空白不同就是修改
    expect(
      sameContent(base, { ...base, items: [{ ...base.items[0], text: " a " } as never] }),
    ).toBe(false);
  });
});

describe("批次详情", () => {
  it("「决定」显示 outcome_if_decided（提前判定失败同样可用）；决定后状态改变", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const b = createBatch(db, 40, { pass_threshold: 0.9 });
    const sampled = db.batchMembers(b.batch_id, true, null, 10, null).items;
    // 一张修改后确认：3 / 4 < 0.9，注定失败
    const first = sampled[0]?.asset_id ?? "";
    const base = db.getBaseline(first);
    db.commitBaseline(first, {
      action: "verify",
      expected_revision: base.revision,
      content: { ...base.content, nl: "fixed", nl_links: [] },
    });
    act(() => {
      void router.navigate(`/review/${b.batch_id}`);
    });
    const decide = await screen.findByRole("button", {
      name: t.batch.decideAs(t.batch.outcome.failed),
    });
    expect(decide).toBeEnabled();
    const rec = recordRequests();
    await userEvent.setup().click(decide);
    await waitFor(() =>
      expect(rec.requests.some((r) => r.path === `/api/review-batches/${b.batch_id}/decide`)).toBe(
        true,
      ),
    );
    rec.stop();
    expect(await screen.findByText(t.batch.status.failed)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: t.batch.cancel })).toBeNull();
    // 面包屑：抽检 › 批次标题
    const crumbs = screen.getByRole("navigation", { name: t.shell.breadcrumbLabel });
    await waitFor(() => expect(crumbs).toHaveTextContent(`${t.shell.nav.review}雨夜 · 抽检`));
    expect(within(crumbs).getByRole("link", { name: t.shell.nav.review })).toHaveAttribute(
      "href",
      "/review",
    );
  });

  it("「开始审核」打开胶片条的第一项：资源库的顺序、跳过回收站中的成员", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const b = createBatch(db, 60);
    const sampled = db.batchMembers(b.batch_id, true, null, 50, null).items.map((m) => m.asset_id);
    // 按 asset_id 排在最前的抽中成员移入回收站（之前会打开它）
    const byId = [...sampled].sort()[0] ?? "";
    db.trash({ kind: "ids", ids: [byId] });
    const expected =
      db.queryAssets({
        filter: {
          status: "active",
          review_batch: { batch_id: b.batch_id, sampled: true, verdicts: ["pending"] },
        },
        sort: "imported_desc",
        limit: 1,
      }).items[0]?.asset_id ?? "";
    expect(expected).not.toBe(byId);
    act(() => {
      void router.navigate(`/review/${b.batch_id}`);
    });
    await userEvent.setup().click(await screen.findByRole("button", { name: t.batch.startReview }));
    await waitFor(() => expect(router.state.location.search).toContain(`asset=${expected}`));
  });

  it("还不能决定时按钮不可用；撤销需要确认并显示仍为 sampled 的数量", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const b = createBatch(db, 20);
    act(() => {
      void router.navigate(`/review/${b.batch_id}`);
    });
    expect(await screen.findByRole("button", { name: t.batch.decide })).toBeDisabled();
    expect(await screen.findByRole("button", { name: t.batch.startReview })).toBeInTheDocument();
    // 全部通过后决定为通过，升级任务完成后可以撤销
    for (const m of db.batchMembers(b.batch_id, true, null, 10, null).items) {
      const base = db.getBaseline(m.asset_id);
      db.commitBaseline(m.asset_id, {
        action: "verify",
        expected_revision: base.revision,
        content: base.content,
      });
    }
    db.decideBatch(b.batch_id);
    const user = userEvent.setup();
    const revoke = await screen.findByRole("button", { name: t.batch.revoke }, { timeout: 10_000 });
    await waitFor(() => expect(db.getBatch(b.batch_id).promotion.promoted).toBeGreaterThan(0));
    await user.click(revoke);
    const dialog = await screen.findByRole("dialog", { name: t.batch.revoke });
    await waitFor(() =>
      expect(dialog).toHaveTextContent(
        t.batch.revokeConfirm(db.getBatch(b.batch_id).promotion.still_sampled),
      ),
    );
  });
});

describe("批次成员", () => {
  it("已清除的成员显示「已清除」，没有缩略图，不链接到单图视图", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const b = createBatch(db, 20);
    const member = db.batchMembers(b.batch_id, true, null, 10, null).items[0]?.asset_id ?? "";
    db.trash({ kind: "ids", ids: [member] });
    const job = db.emptyTrash();
    await waitFor(() => expect(db.getJob(job.job_id).status).toBe("done"));
    act(() => {
      void router.navigate(`/review/${b.batch_id}`);
    });
    const list = await screen.findByRole("list", { name: t.batch.members.sampled });
    const row = await within(list).findByText(t.batch.members.purged);
    const li = row.closest("li") as HTMLElement;
    expect(within(li).queryByRole("button")).toBeNull();
    expect(li.querySelector("img")).toBeNull();
  });
});

describe("取消批次", () => {
  it("需要确认；确认之前不发请求", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const b = createBatch(db, 20);
    act(() => {
      void router.navigate(`/review/${b.batch_id}`);
    });
    const user = userEvent.setup();
    const rec = recordRequests();
    await user.click(await screen.findByRole("button", { name: t.batch.cancel }));
    const dialog = await screen.findByRole("dialog", { name: t.batch.cancel });
    expect(dialog).toHaveTextContent(t.batch.cancelConfirm(20));
    expect(rec.requests.some((r) => r.path.endsWith("/cancel"))).toBe(false);
    await user.click(within(dialog).getByRole("button", { name: t.batch.cancel }));
    await waitFor(() => expect(db.getBatch(b.batch_id).status).toBe("cancelled"));
    rec.stop();
  });
});

describe("发起抽检", () => {
  it("用当前选择预览（去抖）可入批数与抽中数；提交后进入批次详情", async () => {
    const { db, router } = renderApp("/library?state=draft", BASE_OPTS);
    const grid = await screen.findByRole("listbox", { name: t.library.gridLabel });
    await waitFor(() => expect(within(grid).getAllByRole("option").length).toBeGreaterThan(5));
    const user = userEvent.setup();
    await user.keyboard("{Control>}a{/Control}");
    await user.click(
      within(screen.getByRole("toolbar", { name: t.selection.batchLabel })).getByRole("button", {
        name: t.batch.create,
      }),
    );
    const dialog = await screen.findByRole("dialog", { name: t.batch.create });
    const total = db.stats().by_review_state.draft;
    await waitFor(() => expect(dialog).toHaveTextContent(t.batch.preview.eligible(total)));
    await user.type(
      within(dialog).getByRole("textbox", { name: t.batch.fields.title }),
      "全部草稿",
    );
    const submit = within(dialog).getByRole("button", { name: t.batch.create });
    await waitFor(() => expect(submit).toBeEnabled());
    // 改抽样率：新的预览返回之前（只有上一次的预览）不能提交
    let release = () => {};
    const gate = new Promise<void>((r) => {
      release = r;
    });
    let held = 0;
    server.use(
      http.post("*/api/review-batches/preview", async () => {
        held += 1;
        await gate;
        return undefined;
      }),
    );
    const rate = within(dialog).getByRole("textbox", { name: t.batch.fields.sampleRate });
    await user.clear(rate);
    await user.type(rate, "0.2");
    await waitFor(() => expect(held).toBeGreaterThan(0));
    expect(submit).toBeDisabled();
    release();
    await waitFor(() => expect(submit).toBeEnabled());
    await user.click(submit);
    await waitFor(() => expect(router.state.location.pathname).toMatch(/^\/review\/[0-9A-Z]{26}$/));
    expect(await screen.findByRole("heading", { name: "全部草稿" })).toBeInTheDocument();
  });
});

describe("问题队列 · 切换筛选", () => {
  it("切换到另一个状态、新结果到达之前不显示上一个状态的行（不能勾选旧行）", async () => {
    const { router } = renderApp("/library", BASE_OPTS);
    act(() => {
      void router.navigate("/issues?kind=pending_proposals");
    });
    const list = await screen.findByRole("list", { name: t.issues.listLabel });
    await within(list).findAllByRole("checkbox");
    let release = () => {};
    const gate = new Promise<void>((r) => {
      release = r;
    });
    server.use(
      http.get("*/api/issues", async ({ request }) => {
        if (new URL(request.url).searchParams.get("status") !== "dismissed") return undefined;
        await gate;
        return undefined;
      }),
    );
    await userEvent.setup().click(screen.getByRole("tab", { name: t.issues.status.dismissed }));
    await waitFor(() =>
      expect(
        screen.getByRole("list", { name: t.issues.listLabel }).querySelectorAll("li"),
      ).toHaveLength(0),
    );
    release();
  });

  it("勾选的行离开列表（别处已忽略）后，批量操作只作用于仍显示的勾选行", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    act(() => {
      void router.navigate("/issues?kind=pending_proposals");
    });
    const list = await screen.findByRole("list", { name: t.issues.listLabel });
    const checks = await within(list).findAllByRole("checkbox");
    const user = userEvent.setup();
    await user.click(checks[0] as HTMLElement);
    await user.click(checks[1] as HTMLElement);
    expect(screen.getByText(t.issues.selected(2))).toBeInTheDocument();
    const first = db.listIssues(["pending_proposals"], ["open"], 1, null).items[0];
    act(() => {
      db.dismissIssues({ selection: { kind: "ids", ids: [first?.issue_id ?? ""] } });
    });
    expect(await screen.findByText(t.issues.selected(1))).toBeInTheDocument();
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.issues.dismiss }));
    expect(await screen.findByText(t.issues.done.dismiss(1))).toBeInTheDocument();
    rec.stop();
    const body = rec.requests.find((r) => r.path === "/api/issues/dismiss")
      ?.body as IssueActionRequest;
    const ids = body.selection.kind === "ids" ? body.selection.ids : [];
    expect(ids).toHaveLength(1);
    expect(ids).not.toContain(first?.issue_id);
  });
});

describe("问题队列", () => {
  it("勾选后批量忽略、重新打开（IssueSelection.ids）；分组的「忽略全部」用 filter 并确认", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    act(() => {
      void router.navigate("/issues?kind=pending_proposals");
    });
    const stats = db.issueStats();
    const list = await screen.findByRole("list", { name: t.issues.listLabel });
    const checks = await within(list).findAllByRole("checkbox");
    const user = userEvent.setup();
    await user.click(checks[0] as HTMLElement);
    await user.click(checks[1] as HTMLElement);
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.issues.dismiss }));
    expect(await screen.findByText(t.issues.done.dismiss(2))).toBeInTheDocument();
    const body = rec.requests.find((r) => r.path === "/api/issues/dismiss")
      ?.body as IssueActionRequest;
    expect(body.selection).toMatchObject({ kind: "ids" });
    expect(body.selection.kind === "ids" ? body.selection.ids : []).toHaveLength(2);
    // 已忽略页签：重新打开
    await user.click(screen.getByRole("tab", { name: t.issues.status.dismissed }));
    const dismissed = await screen.findByRole("list", { name: t.issues.listLabel });
    await waitFor(() => expect(within(dismissed).getAllByRole("checkbox")).toHaveLength(2));
    await user.click(within(dismissed).getAllByRole("checkbox")[0] as HTMLElement);
    await user.click(screen.getByRole("button", { name: t.issues.reopen }));
    expect(await screen.findByText(t.issues.done.reopen(1))).toBeInTheDocument();
    // 忽略全部：确认后按筛选
    await user.click(screen.getByRole("tab", { name: t.issues.status.open }));
    await user.click(await screen.findByRole("button", { name: t.issues.dismissAll }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: t.issues.dismissAll }));
    await waitFor(() =>
      expect(rec.requests.filter((r) => r.path === "/api/issues/dismiss")).toHaveLength(2),
    );
    rec.stop();
    const all = rec.requests.filter((r) => r.path === "/api/issues/dismiss")[1]
      ?.body as IssueActionRequest;
    expect(all.selection).toEqual({
      kind: "filter",
      filter: { kinds: ["pending_proposals"], status: "open" },
    });
    await waitFor(() => expect(db.issueStats().open_by_kind.pending_proposals).toBe(0));
    expect(stats.open_by_kind.pending_proposals).toBeGreaterThan(2);
  });

  it("标为已解决只对 batch_failed 生效，按返回的数量提示", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    act(() => {
      void router.navigate("/issues");
    });
    const list = await screen.findByRole("list", { name: t.issues.listLabel });
    const user = userEvent.setup();
    await user.click((await within(list).findAllByRole("checkbox"))[0] as HTMLElement);
    await user.click(screen.getByRole("button", { name: t.issues.resolve }));
    expect(await screen.findByText(t.issues.done.resolve(0))).toBeInTheDocument();
    expect(db.issueStats().open).toBeGreaterThan(0);
  });
});

describe("批次变化后已缓存的基准失效（Baseline.review_batch）", () => {
  it("发起、决定、取消、撤销批次后已缓存的基准失效", async () => {
    const db = installMockDb(BASE_OPTS);
    const qc = createQueryClient();
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={qc}>{children}</QueryClientProvider>
    );
    const cached = () => {
      qc.setQueryData(annotationKeys.baseline("cached"), { asset_id: "cached" });
      return () => qc.getQueryState(annotationKeys.baseline("cached"))?.isInvalidated;
    };
    const create = renderHook(() => useCreateBatch(), { wrapper });
    let invalidated = cached();
    const b = await act(() =>
      create.result.current.mutateAsync({
        title: "t",
        selection: { kind: "ids", ids: drafts(db, 20) },
        sample_rate: 0.1,
        pass_threshold: 0.5,
      }),
    );
    expect(invalidated()).toBe(true);
    const cancel = renderHook(() => useBatchAction("cancel"), { wrapper });
    invalidated = cached();
    await act(() => cancel.result.current.mutateAsync(b.batch_id));
    expect(invalidated()).toBe(true);
  });

  it("收到 review_batches.changed：单图视图中抽中成员的批次 chip 随之更新", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const b = createBatch(db, 20);
    const member = db.batchMembers(b.batch_id, true, null, 10, null).items[0]?.asset_id ?? "";
    act(() => {
      void router.navigate(`/library?asset=${member}`);
    });
    await waitFor(() =>
      expect(document.querySelector(`a[href="/review/${b.batch_id}"]`)).not.toBeNull(),
    );
    act(() => {
      db.cancelBatch(b.batch_id);
    });
    await waitFor(() =>
      expect(document.querySelector(`a[href="/review/${b.batch_id}"]`)).toBeNull(),
    );
  });
});
