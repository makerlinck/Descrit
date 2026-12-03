// 任务队列浮层的组件测试：四组分组（done 且有失败项归入「失败」）、24 小时窗口、
// 清除已处理、重试失败项、取消（任务分组）。
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import type { ApiError } from "../api/types";
import { t } from "../i18n/zh";
import { server } from "../mocks/node";
import { recordRequests, renderApp } from "../test/renderApp";

function group(name: string) {
  return screen.queryByRole("region", { name });
}

function rows(name: string): HTMLElement[] {
  const g = group(name);
  return g ? within(g).getAllByRole("listitem") : [];
}

async function openQueue() {
  const user = userEvent.setup();
  await user.click(await screen.findByRole("button", { name: t.taskQueue.label }));
  await screen.findByRole("region", { name: t.taskQueue.groups.failed });
  return user;
}

describe("任务队列浮层", () => {
  it("按处理中 / 已提交 / 失败 / 已处理分组；部分失败的已完成任务在失败组", async () => {
    // 预置：完成、部分失败（done 且 failed > 0）、整体失败、超过 24 小时的已处理任务，外加一个运行中的导入
    renderApp("/library", { seedRunningJob: true, itemDelayMs: 60_000 });
    await openQueue();
    const g = t.taskQueue.groups;

    await waitFor(() => expect(rows(g.running)).toHaveLength(1));
    expect(group(g.queued)).toBeNull();
    expect(rows(g.failed)).toHaveLength(2);
    // 超过 24 小时的清空回收站任务不在浮层中
    expect(rows(g.processed)).toHaveLength(1);
    expect(
      within(group(g.processed) as HTMLElement).queryByText(t.jobs.kind.trash_purge),
    ).toBeNull();

    const failed = rows(g.failed);
    // 部分失败：可以重试失败项；整体失败：重试整个任务
    expect(
      failed.some((r) => within(r).queryByRole("button", { name: t.taskQueue.retryFailed })),
    ).toBe(true);
    expect(
      failed.some((r) => within(r).queryByRole("button", { name: t.taskQueue.retryJob })),
    ).toBe(true);
    expect(screen.getByText(t.taskQueue.summary(1, 0, 2))).toBeInTheDocument();
  });

  it("重试失败项后任务进入已提交组，取消运行中的任务，清除已处理", async () => {
    renderApp("/library", { seedRunningJob: true, itemDelayMs: 60_000 });
    const user = await openQueue();
    const g = t.taskQueue.groups;
    await waitFor(() => expect(rows(g.running)).toHaveLength(1));

    const partial = rows(g.failed).find((r) =>
      within(r).queryByRole("button", { name: t.taskQueue.retryFailed }),
    );
    if (!partial) throw new Error("no partially failed job");
    await user.click(within(partial).getByRole("button", { name: t.taskQueue.retryFailed }));
    // 已有任务在运行，重试的任务排队
    await waitFor(() => expect(rows(g.queued)).toHaveLength(1));
    expect(rows(g.failed)).toHaveLength(1);
    expect(
      within(rows(g.queued)[0] as HTMLElement).getByText(t.taskQueue.queuePosition(1)),
    ).toBeInTheDocument();

    const rec = recordRequests();
    await user.click(
      within(group(g.processed) as HTMLElement).getByRole("button", { name: t.taskQueue.clear }),
    );
    await waitFor(() => expect(group(g.processed)).toBeNull());
    expect(rec.requests.some((r) => r.method === "DELETE" && r.path === "/api/jobs/finished")).toBe(
      true,
    );

    const running = rows(g.running)[0] as HTMLElement;
    await user.click(within(running).getByRole("button", { name: t.jobs.cancel }));
    rec.stop();
    expect(
      rec.requests.some((r) => r.method === "POST" && /\/api\/jobs\/[^/]+\/cancel$/.test(r.path)),
    ).toBe(true);
  });

  it("移除已结束的任务（失败组与已处理组）", async () => {
    renderApp("/library", { itemDelayMs: 60_000 });
    const user = await openQueue();
    const g = t.taskQueue.groups;
    await waitFor(() => expect(rows(g.processed)).toHaveLength(1));
    const failedBefore = rows(g.failed).length;
    const rec = recordRequests();

    await user.click(
      within(rows(g.processed)[0] as HTMLElement).getByRole("button", { name: t.taskQueue.remove }),
    );
    await waitFor(() => expect(group(g.processed)).toBeNull());
    await user.click(
      within(rows(g.failed)[0] as HTMLElement).getByRole("button", { name: t.taskQueue.remove }),
    );
    await waitFor(() => expect(rows(g.failed)).toHaveLength(failedBefore - 1));
    rec.stop();
    expect(
      rec.requests.filter(
        (r) => r.method === "DELETE" && /^\/api\/jobs\/[0-9A-Z]{26}$/.test(r.path),
      ),
    ).toHaveLength(2);
  });

  it("只剩不可重试的失败项时不显示「重试失败项」；操作失败时按错误码提示", async () => {
    renderApp("/library", { itemDelayMs: 0 });
    const user = await openQueue();
    const g = t.taskQueue.groups;
    const scans = () =>
      rows(g.failed).find((r) => within(r).queryByText("/mnt/nas/pictures/scans")) as HTMLElement;
    await waitFor(() => expect(scans()).toBeDefined());

    // 重试被拒绝（例如另一个窗口已经重试过）：轻提示显示错误码的文案
    server.use(
      http.post(
        "*/api/jobs/:job_id/retry",
        () =>
          HttpResponse.json<ApiError>(
            { error: { code: "conflict", message: "x" } },
            { status: 409 },
          ),
        { once: true },
      ),
    );

    await user.click(within(scans()).getByRole("button", { name: t.taskQueue.retryFailed }));
    expect(
      (await screen.findAllByRole("status")).some((s) =>
        s.textContent?.includes(t.errors.byCode.conflict),
      ),
    ).toBe(true);

    // 正常重试：可重试的读取错误成功，只剩不支持的格式；仍在失败组，不再显示「重试失败项」
    await user.click(within(scans()).getByRole("button", { name: t.taskQueue.retryFailed }));
    await waitFor(() =>
      expect(within(scans()).queryByRole("button", { name: t.taskQueue.retryFailed })).toBeNull(),
    );
    expect(within(scans()).getByRole("button", { name: t.taskQueue.remove })).toBeInTheDocument();
  });

  it("抽检升级任务不提供「取消」（契约 63e3fe3：review_promote 与 review_revoke 不能取消）", async () => {
    const { db } = renderApp("/library", { seedJobs: false, itemDelayMs: 60_000 });
    const ids = db
      .queryAssets({ filter: { status: "active", review_states: ["draft"] }, limit: 20 })
      .items.map((a) => a.asset_id);
    const b = db.createBatch({
      title: "雨夜",
      selection: { kind: "ids", ids },
      sample_rate: 0.05,
      pass_threshold: 0.5,
    });
    for (const m of db.batchMembers(b.batch_id, true, null, 10, null).items) {
      const base = db.getBaseline(m.asset_id);
      db.commitBaseline(m.asset_id, {
        action: "verify",
        expected_revision: base.revision,
        content: base.content,
      });
    }
    db.decideBatch(b.batch_id);
    await userEvent.setup().click(await screen.findByRole("button", { name: t.taskQueue.label }));
    const g = t.taskQueue.groups;
    const promote = await waitFor(() => {
      const row = [...rows(g.running), ...rows(g.queued)].find((r) =>
        r.textContent?.includes(t.jobs.kind.review_promote),
      );
      expect(row).toBeDefined();
      return row as HTMLElement;
    });
    expect(within(promote).queryByRole("button", { name: t.jobs.cancel })).toBeNull();
  });

  it("远程提供方的错误：失败行带「去设置」，按错误中的提供方打开对应的设置分区，关闭后焦点回到任务队列", async () => {
    const { db } = renderApp("/library", { seedJobs: false, seedRemote: true, remoteDelayMs: 0 });
    const ids = db
      .queryAssets({ filter: { status: "active" }, limit: 2 })
      .items.map((a) => a.asset_id);
    db.setAnnotateFailure({ code: "llm_unavailable", scope: "job" });
    db.annotate({
      selection: { kind: "ids", ids: ids.slice(0, 1) },
      runs: [
        {
          type: "description",
          provider: "llm:vlm-local/vision-7b",
          references: { character: true, localizable: true, other_general: false, regions: true },
          max_reference_terms: 48,
        },
      ],
    });
    await waitFor(() => expect(db.listJobs(["failed"], 10, null).items).toHaveLength(1));
    // 同一任务中有区域与画面描述，被拒的是区域提供方：去区域提供方
    db.setAnnotateFailure({ code: "provider_refused", scope: "items", run: "region" });
    db.annotate({
      selection: { kind: "ids", ids: ids.slice(1, 2) },
      runs: [
        {
          type: "region",
          provider: "region:locate-local",
          queries: { localizable_terms: true, custom: [], fixed: ["text"] },
          max_boxes_per_query: 4,
          merge_related: true,
          overlap_iou: 0.8,
        },
        {
          type: "description",
          provider: "llm:vlm-local/vision-7b",
          references: { character: true, localizable: true, other_general: false, regions: true },
          max_reference_terms: 48,
        },
      ],
    });
    await waitFor(() =>
      expect(db.listJobs(["done"], 10, null).items.some((j) => j.progress.failed > 0)).toBe(true),
    );
    const user = await openQueue();
    const g = t.taskQueue.groups;
    await waitFor(() => expect(rows(g.failed)).toHaveLength(2));
    const llm = t.jobs.goSettingsLabel(t.settings.sections.llm);
    const regions = t.jobs.goSettingsLabel(t.settings.sections.regions);
    expect(screen.getByRole("button", { name: regions })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: llm }));
    const settings = await screen.findByRole("dialog", { name: t.settings.sections.llm });
    expect(settings.querySelector('[aria-current="true"]')).toHaveTextContent(
      t.settings.sections.llm,
    );
    // 浮层已关闭；关闭设置后焦点回到任务队列的指示按钮
    expect(group(g.failed)).toBeNull();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.settings.sections.llm })).toBeNull(),
    );
    expect(screen.getByRole("button", { name: t.taskQueue.label })).toHaveFocus();
  });

  it("其它错误码的失败行没有「去设置」", async () => {
    renderApp("/library", { seedRunningJob: true, itemDelayMs: 60_000 });
    await openQueue();
    await waitFor(() => expect(rows(t.taskQueue.groups.failed).length).toBeGreaterThan(0));
    expect(screen.queryByRole("button", { name: /^去设置/ })).toBeNull();
  });
});
