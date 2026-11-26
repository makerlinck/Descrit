// 构建与产物的组件测试（F2）：新建构建（目标多选、强制）；补编译；产物表的筛选；修补的写入、rebase、丢弃；
// 「与上一次对比」；导出表单（根目录、相对路径、参数）与 zip 链接；patch_stale 问题行。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import type { BuildCreate, CompileRunCreate, ExportCreate, PatchWrite } from "../../api/types";
import { t } from "../../i18n/zh";
import type { MockDb } from "../../mocks/db";
import { server } from "../../mocks/node";
import { BASE_OPTS } from "../../test/annotate";
import { buildAndWait, firstOk, seedDataset, verifyWithTags } from "../../test/datasets";
import { recordRequests, renderApp } from "../../test/renderApp";

function buildPath(datasetId: string, buildId: string, query = "") {
  return `/datasets/${datasetId}/builds/${buildId}${query}`;
}

/** 一个修补过期的资源：#1 中写入修补，改基准后 #2 中过期 */
async function stalePatch(db: MockDb) {
  const { dataset, target } = seedDataset(db);
  const b1 = await buildAndWait(db, dataset.dataset_id);
  const run1 = b1.runs[0];
  if (!run1) throw new Error("no run");
  const out = firstOk(db, run1.run_id);
  db.putPatch(target.target_id, out.asset_id, {
    run_id: run1.run_id,
    text: `${out.text ?? ""}, patched_tag`,
    note: null,
  });
  const base = db.getBaseline(out.asset_id);
  verifyWithTags(db, out.asset_id, [...base.content.tags, "extra_rain"]);
  const b2 = await buildAndWait(db, dataset.dataset_id);
  return { dataset, target, b1, b2, assetId: out.asset_id };
}

describe("新建构建", () => {
  it("目标多选与强制重编译：请求带 target_ids 与 force，之后进入构建详情", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, profile, target } = seedDataset(db);
    const second = db.createTarget(dataset.dataset_id, {
      name: "second",
      profile_id: profile.profile_id,
    });
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=builds`);
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.datasets.builds.create }));
    const dialog = await screen.findByRole("dialog", { name: t.datasets.builds.create });
    // 默认全部目标
    expect(within(dialog).getByRole("checkbox", { name: "booru" })).toBeChecked();
    await user.click(within(dialog).getByRole("checkbox", { name: "second" }));
    await user.click(within(dialog).getByRole("checkbox", { name: t.datasets.builds.force }));
    await user.type(within(dialog).getByRole("textbox", { name: t.datasets.builds.label }), "首次");
    const rec = recordRequests();
    await user.click(within(dialog).getByRole("button", { name: t.datasets.builds.createSubmit }));
    await waitFor(() => expect(router.state.location.pathname).toMatch(/\/builds\/[0-9A-Z]{26}$/));
    rec.stop();
    expect(
      rec.requests.find((r) => r.method === "POST" && r.path.endsWith("/builds"))?.body,
    ).toEqual({
      label: "首次",
      note: null,
      target_ids: [target.target_id],
      force: true,
    } satisfies BuildCreate);
    expect(
      await screen.findByRole("heading", { name: t.datasets.builds.title(1, "首次") }),
    ).toBeInTheDocument();
    // 运行完成后显示统计；没有运行的目标可以补编译
    const buildId = router.state.location.pathname.split("/").pop() ?? "";
    await waitFor(() => expect(db.getBuild(buildId).runs[0]?.status).toBe("done"));
    expect(await screen.findByText(t.datasets.run.status.done)).toBeInTheDocument();
    const missing = document.querySelector(
      `[data-missing-run="${second.target_id}"]`,
    ) as HTMLElement;
    expect(missing).not.toBeNull();
    const rec2 = recordRequests();
    await user.click(within(missing).getByRole("button", { name: t.datasets.run.compileTarget }));
    await waitFor(() => expect(db.getBuild(buildId).runs).toHaveLength(2));
    rec2.stop();
    expect(rec2.requests.find((r) => r.path === `/api/builds/${buildId}/runs`)?.body).toEqual({
      target_id: second.target_id,
      force: false,
    } satisfies CompileRunCreate);
    await waitFor(() =>
      expect(document.querySelector(`[data-missing-run="${second.target_id}"]`)).toBeNull(),
    );
  });

  it("有 problems 的目标不能选；已归档的数据集不能新建构建", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db, { preset: "character_lora", targetName: "chara" });
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=builds`);
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.datasets.builds.create }));
    const dialog = await screen.findByRole("dialog", { name: t.datasets.builds.create });
    expect(within(dialog).getByRole("checkbox", { name: "chara" })).toBeDisabled();
    expect(
      within(dialog).getByText(t.datasets.problem.missing_param("entity")),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("button", { name: t.datasets.builds.createSubmit }),
    ).toBeDisabled();
    await user.click(within(dialog).getByRole("button", { name: t.common.cancel }));
    db.patchDataset(dataset.dataset_id, { status: "archived" });
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=overview`);
    });
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=builds`);
    });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: t.datasets.builds.create })).toBeDisabled(),
    );
  });
});

describe("产物表", () => {
  it("按状态筛选：status / patch 查询参数；行显示状态与产物文本；点击打开产物详情", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db, { filter: {} });
    const b = await buildAndWait(db, dataset.dataset_id);
    const run = b.runs[0];
    if (!run) throw new Error("run");
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b.build_id));
    });
    const list = await screen.findByRole("list", { name: t.datasets.outputs.listLabel });
    await waitFor(() => expect(within(list).getAllByRole("button").length).toBeGreaterThan(3));
    const rec = recordRequests();
    const user = userEvent.setup();
    await user.click(
      screen.getByRole("tab", { name: new RegExp(`^${t.datasets.outputs.filter.skipped}`) }),
    );
    await waitFor(() =>
      expect(
        rec.requests.some(
          (r) =>
            r.path === `/api/runs/${run.run_id}/outputs` && r.search.includes("status=skipped"),
        ),
      ).toBe(true),
    );
    expect(router.state.location.search).toContain("filter=skipped");
    const skipped = db.listOutputs(run.run_id, ["skipped"], null, 1, null).items[0];
    if (!skipped?.skip_reason) throw new Error("no skipped");
    await waitFor(() =>
      expect(
        within(screen.getByRole("list", { name: t.datasets.outputs.listLabel })).getAllByText(
          `${t.compile.outputStatus.skipped} · ${t.compile.skipReason[skipped.skip_reason as "review_state"]}`,
        ).length,
      ).toBeGreaterThan(0),
    );
    await user.click(
      screen.getByRole("tab", { name: new RegExp(`^${t.datasets.outputs.filter.stale}`) }),
    );
    await waitFor(() =>
      expect(rec.requests.some((r) => r.search.includes("patch=stale"))).toBe(true),
    );
    await user.click(
      screen.getByRole("tab", { name: new RegExp(`^${t.datasets.outputs.filter.ok}`) }),
    );
    await waitFor(() =>
      expect(rec.requests.some((r) => r.search.includes("status=ok"))).toBe(true),
    );
    rec.stop();
    const ok = firstOk(db, run.run_id);
    const row = await screen.findByText(ok.text ?? "");
    await user.click(row);
    const panel = await screen.findByRole("complementary", { name: t.datasets.output.title });
    expect(
      within(panel).getByText(db.getOutput(run.run_id, ok.asset_id).input_fingerprint),
    ).toBeInTheDocument();
    expect(router.state.location.search).toContain(`asset=${ok.asset_id}`);
  });
});

describe("修补", () => {
  it("写入：文本框初始为当前产物，保存为 PUT（run_id、text），产物改为已修补；丢弃需要确认", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, target } = seedDataset(db);
    const b = await buildAndWait(db, dataset.dataset_id);
    const run = b.runs[0];
    if (!run) throw new Error("run");
    const out = firstOk(db, run.run_id);
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b.build_id, `?asset=${out.asset_id}`));
    });
    const text = await screen.findByRole("textbox", { name: t.datasets.patch.text });
    expect(text).toHaveValue(out.text);
    const user = userEvent.setup();
    expect(screen.getByRole("button", { name: t.datasets.patch.save })).toBeDisabled();
    await user.type(text, ", night_rain");
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.datasets.patch.save }));
    await waitFor(() => expect(db.getOutput(run.run_id, out.asset_id).status).toBe("patched"));
    expect(rec.requests.find((r) => r.method === "PUT")?.body).toEqual({
      run_id: run.run_id,
      text: `${out.text}, night_rain`,
      note: null,
    } satisfies PatchWrite);
    expect(rec.requests.find((r) => r.method === "PUT")?.path).toBe(
      `/api/targets/${target.target_id}/patches/${out.asset_id}`,
    );
    expect(await screen.findByText(t.datasets.patch.saved)).toBeInTheDocument();
    // 产物表中的行随之变为已修补（产物页按事件或写入后重新拉取）
    await waitFor(() =>
      expect(
        within(screen.getByRole("list", { name: t.datasets.outputs.listLabel })).getAllByText(
          t.compile.outputStatus.patched,
        ).length,
      ).toBeGreaterThan(0),
    );
    // 丢弃：确认后 DELETE
    await user.click(await screen.findByRole("button", { name: t.datasets.patch.discard }));
    const confirm = await screen.findByRole("dialog", { name: t.datasets.patch.discardTitle });
    await user.click(within(confirm).getByRole("button", { name: t.datasets.patch.discard }));
    await waitFor(() => expect(rec.requests.some((r) => r.method === "DELETE")).toBe(true));
    rec.stop();
    expect(db.listPatches(target.target_id, null, 10, null).items).toHaveLength(0);
  });

  it("过期：显示新的编译结果与修补文本，「沿用修补」为 rebase（本次运行），问题随之解决", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, target, b2, assetId } = await stalePatch(db);
    const run2 = b2.runs[0];
    if (!run2) throw new Error("run");
    expect(db.getOutput(run2.run_id, assetId).patch).toBe("stale");
    expect(db.issueStats().open_by_kind.patch_stale).toBe(1);
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b2.build_id, `?asset=${assetId}`));
    });
    const panel = await screen.findByRole("complementary", { name: t.datasets.output.title });
    await waitFor(() => expect(panel.querySelector("[data-patch-stale]")).not.toBeNull());
    expect(within(panel).getByText(t.datasets.patch.compiledNow)).toBeInTheDocument();
    const patch = db.listPatches(target.target_id, true, 10, null).items[0];
    expect(within(panel).getByText(patch?.text ?? "")).toBeInTheDocument();
    const rec = recordRequests();
    await userEvent
      .setup()
      .click(within(panel).getByRole("button", { name: t.datasets.patch.rebase }));
    await waitFor(() => expect(db.getOutput(run2.run_id, assetId).status).toBe("patched"));
    rec.stop();
    const req = rec.requests.find((r) => r.path.endsWith("/rebase"));
    expect(req?.body).toEqual({ run_id: run2.run_id });
    expect(db.issueStats().open_by_kind.patch_stale).toBe(0);
    await waitFor(() => expect(panel.querySelector("[data-patch-stale]")).toBeNull());
  });

  it("问题队列的修补过期：数据集 › 目标 · #构建，「打开」进入该构建的产物详情", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, target, b2, assetId } = await stalePatch(db);
    act(() => {
      void router.navigate("/issues?kind=patch_stale");
    });
    const row = (
      await screen.findByText(t.issues.patchStaleSubject(dataset.name, target.name, b2.seq))
    ).closest("li") as HTMLElement;
    expect(within(row).getByText(t.issues.kind.patch_stale)).toBeInTheDocument();
    expect(within(row).getByText(db.getAsset(assetId).title)).toBeInTheDocument();
    await userEvent.setup().click(within(row).getByRole("button", { name: t.issues.open }));
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(buildPath(dataset.dataset_id, b2.build_id)),
    );
    const params = new URLSearchParams(router.state.location.search);
    expect(params.get("target")).toBe(target.target_id);
    expect(params.get("asset")).toBe(assetId);
    expect(
      await screen.findByRole("button", { name: t.datasets.patch.rebase }),
    ).toBeInTheDocument();
    // 已解决的问题（可能指向已删除的构建）不提供「打开」
    db.deletePatch(target.target_id, assetId);
    act(() => {
      void router.navigate("/issues?kind=patch_stale&status=resolved");
    });
    const resolved = (
      await screen.findByText(t.issues.patchStaleSubject(dataset.name, target.name, b2.seq))
    ).closest("li") as HTMLElement;
    expect(within(resolved).queryByRole("button", { name: t.issues.open })).toBeNull();
  });
});

describe("修补只针对最近一次的运行（5b6bcc6，评审 #9 / #10）", () => {
  it("较早的运行只读：显示修补的状态与文本、链接到最近一次的运行；没有写入、沿用与丢弃", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, target, b1, b2, assetId } = await stalePatch(db);
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b1.build_id, `?asset=${assetId}`));
    });
    const panel = await screen.findByRole("complementary", { name: t.datasets.output.title });
    await waitFor(() => expect(panel.querySelector("[data-patch-readonly]")).not.toBeNull());
    const patch = db.listPatches(target.target_id, null, 10, null).items[0];
    expect(panel.querySelector("[data-patch-text]")?.textContent).toBe(patch?.text);
    expect(within(panel).getByText(t.datasets.patch.applied)).toBeInTheDocument();
    for (const name of [t.datasets.patch.save, t.datasets.patch.rebase, t.datasets.patch.discard]) {
      expect(within(panel).queryByRole("button", { name })).toBeNull();
    }
    expect(within(panel).queryByRole("textbox", { name: t.datasets.patch.text })).toBeNull();
    await userEvent
      .setup()
      .click(within(panel).getByRole("link", { name: t.datasets.patch.latestRun }));
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(buildPath(dataset.dataset_id, b2.build_id)),
    );
    expect(new URLSearchParams(router.state.location.search).get("asset")).toBe(assetId);
    expect(
      await screen.findByRole("button", { name: t.datasets.patch.rebase }),
    ).toBeInTheDocument();
  });

  it("修补的基线构建被删除（8ceaadc）：最近一次的运行上显示修补过期，可以沿用", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, target } = seedDataset(db);
    const b1 = await buildAndWait(db, dataset.dataset_id);
    const b2 = await buildAndWait(db, dataset.dataset_id);
    const run2 = b2.runs[0];
    const run1 = b1.runs[0];
    if (!run1 || !run2) throw new Error("run");
    const out = firstOk(db, run2.run_id);
    db.putPatch(target.target_id, out.asset_id, {
      run_id: run2.run_id,
      text: `${out.text}, hand`,
      note: null,
    });
    db.deleteBuild(b2.build_id);
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b1.build_id, `?asset=${out.asset_id}`));
    });
    const panel = await screen.findByRole("complementary", { name: t.datasets.output.title });
    await waitFor(() => expect(panel.querySelector("[data-patch-stale]")).not.toBeNull());
    const user = userEvent.setup();
    await user.click(within(panel).getByRole("button", { name: t.datasets.patch.rebase }));
    await waitFor(() =>
      expect(db.listPatches(target.target_id, null, 10, null).items[0]?.stale).toBe(false),
    );
    expect(db.getOutput(run1.run_id, out.asset_id)).toMatchObject({ status: "patched" });
  });

  it("产物详情的 latest_run 与正在看的运行不同：修补编辑器只读，链接到 latest_run 的构建（1d90d29）", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, target } = seedDataset(db);
    const b = await buildAndWait(db, dataset.dataset_id);
    const run = b.runs[0];
    if (!run) throw new Error("run");
    const out = firstOk(db, run.run_id);
    db.putPatch(target.target_id, out.asset_id, { run_id: run.run_id, text: "hand", note: null });
    // 服务端报告的最近一次运行在另一个构建上（只由 latest_run 决定，不另外查找）
    const other = {
      run_id: "01ARZ3NDEKTSV4RRFFQ69G5FC9",
      build_id: "01ARZ3NDEKTSV4RRFFQ69G5FB9",
      build_seq: 7,
    };
    server.use(
      http.get(`*/api/runs/${run.run_id}/outputs/${out.asset_id}`, () =>
        HttpResponse.json({ ...db.getOutput(run.run_id, out.asset_id), latest_run: other }),
      ),
    );
    const rec = recordRequests();
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b.build_id, `?asset=${out.asset_id}`));
    });
    const panel = await screen.findByRole("complementary", { name: t.datasets.output.title });
    await waitFor(() => expect(panel.querySelector("[data-patch-readonly]")).not.toBeNull());
    expect(panel.querySelector("[data-patch-text]")?.textContent).toBe("hand");
    for (const name of [t.datasets.patch.save, t.datasets.patch.rebase, t.datasets.patch.discard]) {
      expect(within(panel).queryByRole("button", { name })).toBeNull();
    }
    expect(within(panel).queryByRole("textbox", { name: t.datasets.patch.text })).toBeNull();
    const link = within(panel).getByRole("link", { name: t.datasets.patch.latestRun });
    expect(link.getAttribute("href")).toBe(
      `/datasets/${dataset.dataset_id}/builds/${other.build_id}?target=${target.target_id}&asset=${out.asset_id}`,
    );
    rec.stop();
    // 不再逐个运行查找最近一次的运行：只请求正在看的这次运行的产物详情
    expect(
      rec.requests.some(
        (r) =>
          r.path.endsWith(`/outputs/${out.asset_id}`) &&
          !r.path.startsWith(`/api/runs/${run.run_id}/`),
      ),
    ).toBe(false);
  });

  it("写入时 409（已不是最近一次的运行）：重新拉取产物详情，转为只读", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db);
    const b1 = await buildAndWait(db, dataset.dataset_id);
    const run1 = b1.runs[0];
    if (!run1) throw new Error("run");
    const out = firstOk(db, run1.run_id);
    // 写入之前，产物详情一直报告这次运行就是最近一次的（模拟详情还没刷新）；写入请求之后恢复真实的 latest_run
    let pretend = true;
    const b1Ref = { run_id: run1.run_id, build_id: b1.build_id, build_seq: b1.seq };
    server.use(
      http.get(`*/api/runs/${run1.run_id}/outputs/${out.asset_id}`, () =>
        pretend
          ? HttpResponse.json({ ...db.getOutput(run1.run_id, out.asset_id), latest_run: b1Ref })
          : undefined,
      ),
      http.put("*/api/targets/:target_id/patches/:asset_id", () => {
        pretend = false;
        return undefined;
      }),
    );
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b1.build_id, `?asset=${out.asset_id}`));
    });
    const text = await screen.findByRole("textbox", { name: t.datasets.patch.text });
    const b2 = db.createBuild(dataset.dataset_id, { force: false });
    await waitFor(() => expect(db.getBuild(b2.build_id).runs[0]?.status).toBe("done"));
    expect(screen.getByRole("textbox", { name: t.datasets.patch.text })).toBe(text);
    const user = userEvent.setup();
    await user.type(text, ", late");
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.datasets.patch.save }));
    const panel = screen.getByRole("complementary", { name: t.datasets.output.title });
    await waitFor(() => expect(panel.querySelector("[data-patch-readonly]")).not.toBeNull());
    rec.stop();
    const put = rec.requests.findIndex((r) => r.method === "PUT");
    expect(put).toBeGreaterThanOrEqual(0);
    expect(
      rec.requests
        .slice(put + 1)
        .some(
          (r) =>
            r.method === "GET" && r.path === `/api/runs/${run1.run_id}/outputs/${out.asset_id}`,
        ),
    ).toBe(true);
    expect(
      within(panel).getByRole("link", { name: t.datasets.patch.latestRun }).getAttribute("href"),
    ).toContain(`/builds/${b2.build_id}?`);
    // 没有写入的文本仍显示（只读），不悄悄丢掉
    const unsaved = panel.querySelector("[data-patch-unsaved]") as HTMLElement | null;
    expect(unsaved).not.toBeNull();
    expect(within(unsaved as HTMLElement).getByText(t.datasets.patch.unsaved)).toBeInTheDocument();
    expect(unsaved?.textContent).toContain(", late");
    expect(screen.queryByRole("textbox", { name: t.datasets.patch.text })).toBeNull();
  });

  it("打开之后有了更新的运行：转为只读（datasets.changed 让产物详情失效）", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db);
    const b1 = await buildAndWait(db, dataset.dataset_id);
    const run1 = b1.runs[0];
    if (!run1) throw new Error("run");
    const out = firstOk(db, run1.run_id);
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b1.build_id, `?asset=${out.asset_id}`));
    });
    expect(await screen.findByRole("textbox", { name: t.datasets.patch.text })).toBeInTheDocument();
    await buildAndWait(db, dataset.dataset_id);
    const panel = screen.getByRole("complementary", { name: t.datasets.output.title });
    await waitFor(() => expect(panel.querySelector("[data-patch-readonly]")).not.toBeNull());
    expect(within(panel).queryByRole("button", { name: t.datasets.patch.save })).toBeNull();
  });

  it("文本与备注取自同一个来源：应用了修补的运行取修补记录；丢弃之后最近一次的运行回到编译结果，较早的运行中仍为已修补（修补已丢弃，0e865cf）", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, target } = seedDataset(db);
    const b1 = await buildAndWait(db, dataset.dataset_id);
    const run1 = b1.runs[0];
    if (!run1) throw new Error("run");
    const out = firstOk(db, run1.run_id);
    db.putPatch(target.target_id, out.asset_id, {
      run_id: run1.run_id,
      text: `${out.text}, hand`,
      note: "手改",
    });
    // #2 中应用修补，成为最近一次的运行
    const b2 = await buildAndWait(db, dataset.dataset_id);
    const run2 = b2.runs[0];
    if (!run2) throw new Error("run");
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b2.build_id, `?asset=${out.asset_id}`));
    });
    const text = await screen.findByRole("textbox", { name: t.datasets.patch.text });
    expect(text).toHaveValue(`${out.text}, hand`);
    expect(screen.getByRole("textbox", { name: t.datasets.patch.note })).toHaveValue("手改");
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: t.datasets.patch.discard }));
    const confirm = await screen.findByRole("dialog", { name: t.datasets.patch.discardTitle });
    await user.click(within(confirm).getByRole("button", { name: t.datasets.patch.discard }));
    // 对话框在请求结束之后才关闭（不能重复丢弃）
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.datasets.patch.discardTitle })).toBeNull(),
    );
    const panel = screen.getByRole("complementary", { name: t.datasets.output.title });
    // 最近一次的运行：产物回到编译结果，编辑器中是编译结果，没有「修补已丢弃」
    expect(db.getOutput(run2.run_id, out.asset_id)).toMatchObject({
      status: "ok",
      patch: "none",
      patch_record: null,
    });
    await waitFor(() =>
      expect(within(panel).getByRole("textbox", { name: t.datasets.patch.text })).toHaveValue(
        out.text ?? "",
      ),
    );
    expect(panel.querySelector("[data-patch-discarded]")).toBeNull();
    expect(within(panel).getByRole("textbox", { name: t.datasets.patch.note })).toHaveValue("");
    expect(within(panel).queryByRole("button", { name: t.datasets.patch.discard })).toBeNull();
    // 较早的运行：应用过的修补保留（历史），标「修补已丢弃」
    expect(db.getOutput(run1.run_id, out.asset_id)).toMatchObject({
      status: "patched",
      patch: "applied",
      patch_record: null,
    });
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b1.build_id, `?asset=${out.asset_id}`));
    });
    await waitFor(() =>
      expect(
        screen
          .getByRole("complementary", { name: t.datasets.output.title })
          .querySelector("[data-patch-discarded]"),
      ).not.toBeNull(),
    );
  });
});

describe("删除", () => {
  it("删除构建与数据集：确认对话框保留到请求结束、连点只发一次；之后离开，不再以 404 拉取已删除的对象", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db);
    const b = await buildAndWait(db, dataset.dataset_id);
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b.build_id));
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.datasets.builds.delete }));
    const dialog = await screen.findByRole("dialog", { name: t.datasets.builds.delete });
    const rec = recordRequests();
    const confirm = within(dialog).getByRole("button", { name: t.datasets.builds.delete });
    await user.dblClick(confirm);
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/datasets/${dataset.dataset_id}`),
    );
    // 等过事件的合并窗口（服务端随删除推送的 datasets.changed 也不再拉取已删除的构建）
    await new Promise((r) => setTimeout(r, 700));
    expect(rec.requests.filter((r) => r.method === "DELETE")).toHaveLength(1);
    const deleteAt = rec.requests.findIndex((r) => r.method === "DELETE");
    expect(
      rec.requests
        .slice(deleteAt + 1)
        .some((r) => r.method === "GET" && r.path.startsWith(`/api/builds/${b.build_id}`)),
    ).toBe(false);
    // 数据集
    await user.click(await screen.findByRole("button", { name: t.datasets.delete }));
    const dsDialog = await screen.findByRole("dialog", { name: t.datasets.deleteTitle });
    const mark = rec.requests.length;
    await user.dblClick(within(dsDialog).getByRole("button", { name: t.datasets.delete }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/datasets"));
    await new Promise((r) => setTimeout(r, 700));
    rec.stop();
    const after = rec.requests.slice(mark);
    expect(after.filter((r) => r.method === "DELETE")).toHaveLength(1);
    const dsDeleteAt = after.findIndex((r) => r.method === "DELETE");
    expect(
      after
        .slice(dsDeleteAt + 1)
        .some(
          (r) => r.method === "GET" && r.path.startsWith(`/api/datasets/${dataset.dataset_id}`),
        ),
    ).toBe(false);
  });
});

describe("本客户端删除了的对象（评审 N1）", () => {
  it("服务端的 datasets.changed 比 DELETE 的响应先到：不以 404 拉取已删除的构建；之后返回它的页面显示不存在，不请求", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db);
    const b = await buildAndWait(db, dataset.dataset_id);
    server.use(
      http.delete("*/api/builds/:id", async ({ params }) => {
        // 先在服务端删除（推送 datasets.changed），响应晚到
        db.deleteBuild(String(params.id));
        await new Promise((r) => setTimeout(r, 900));
        return new HttpResponse(null, { status: 204 });
      }),
    );
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b.build_id));
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.datasets.builds.delete }));
    const dialog = await screen.findByRole("dialog", { name: t.datasets.builds.delete });
    const rec = recordRequests();
    await user.click(within(dialog).getByRole("button", { name: t.datasets.builds.delete }));
    await waitFor(() =>
      expect(router.state.location.pathname).toBe(`/datasets/${dataset.dataset_id}`),
    );
    await new Promise((r) => setTimeout(r, 700));
    // 返回（缓存中还有它的详情，staleTime 之内）
    act(() => {
      void router.navigate(-1);
    });
    expect(await screen.findByText(t.errors.byCode.not_found)).toBeInTheDocument();
    await new Promise((r) => setTimeout(r, 300));
    rec.stop();
    const del = rec.requests.findIndex((r) => r.method === "DELETE");
    expect(del).toBeGreaterThanOrEqual(0);
    expect(
      rec.requests.some(
        (r) => r.method === "GET" && r.path.startsWith(`/api/builds/${b.build_id}`),
      ),
    ).toBe(false);
    expect(screen.queryByRole("button", { name: t.datasets.builds.delete })).toBeNull();
  });

  it("删除失败（409）：不记为已删除；请求期间被跳过的事件补上（构建重新拉取），之后的事件照常刷新", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db);
    const b = await buildAndWait(db, dataset.dataset_id);
    server.use(
      http.delete("*/api/builds/:id", async ({ params }) => {
        // 请求期间服务端修改了这个构建（推送 datasets.changed，此时被跳过），之后删除被拒绝
        db.patchBuild(String(params.id), { label: "during" });
        await new Promise((r) => setTimeout(r, 900));
        return HttpResponse.json({ error: { code: "conflict", message: "busy" } }, { status: 409 });
      }),
    );
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b.build_id));
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.datasets.builds.delete }));
    const dialog = await screen.findByRole("dialog", { name: t.datasets.builds.delete });
    await user.click(within(dialog).getByRole("button", { name: t.datasets.builds.delete }));
    await screen.findAllByText(t.errors.byCode.conflict);
    expect(router.state.location.pathname).toBe(buildPath(dataset.dataset_id, b.build_id));
    expect(
      await screen.findByRole("heading", { name: t.datasets.builds.title(b.seq, "during") }),
    ).toBeInTheDocument();
    const rec = recordRequests();
    act(() => {
      db.patchBuild(b.build_id, { note: "after" });
    });
    await waitFor(() =>
      expect(
        rec.requests.some((r) => r.method === "GET" && r.path === `/api/builds/${b.build_id}`),
      ).toBe(true),
    );
    rec.stop();
  });
});

describe("与上一次对比", () => {
  it("可用与否按构建历史判断；未变化只是统计（不是按钮）；地址栏中不在对比里的运行不发 against 为空的请求；「全部」计数不含失败项", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db);
    const b1 = await buildAndWait(db, dataset.dataset_id);
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b1.build_id));
    });
    const compare = await screen.findByRole("button", { name: t.datasets.builds.compare });
    await waitFor(() => expect(compare).toBeDisabled());
    const run = db.getBuild(b1.build_id).runs[0];
    if (!run) throw new Error("run");
    const st = run.stats;
    expect(
      screen.getByRole("tab", { name: new RegExp(`^${t.datasets.outputs.filter.all}`) }),
    ).toHaveTextContent(
      String(st.ok + st.patched + Object.values(st.skipped).reduce((n, v) => n + v, 0)),
    );
    const b2 = await buildAndWait(db, dataset.dataset_id);
    const rec = recordRequests();
    act(() => {
      void router.navigate(
        buildPath(
          dataset.dataset_id,
          b2.build_id,
          "?view=compare&change=01ARZ3NDEKTSV4RRFFQ69G5FAV:changed",
        ),
      );
    });
    expect(await screen.findByText(t.datasets.compare.against(1))).toBeInTheDocument();
    await new Promise((r) => setTimeout(r, 300));
    rec.stop();
    expect(
      rec.requests.some((r) => r.path.endsWith("/compare") && r.search.includes("against=&")),
    ).toBe(false);
    expect(
      rec.requests.some((r) => r.path.startsWith("/api/runs/") && r.path.endsWith("/compare")),
    ).toBe(false);
    expect(
      screen.queryByRole("button", { name: new RegExp(t.datasets.compare.unchanged) }),
    ).toBeNull();
    expect(screen.getAllByText(t.datasets.compare.unchanged).length).toBeGreaterThan(0);
  });

  it("摘要计数：成员的修订变化与产物变化；点击进入列表，产物变化并排显示前后文本", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, b2, assetId } = await stalePatch(db);
    const summary = db.compareBuilds(b2.build_id, null);
    expect(summary.members.revised).toBe(1);
    act(() => {
      void router.navigate(buildPath(dataset.dataset_id, b2.build_id));
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.datasets.builds.compare }));
    expect(await screen.findByText(t.datasets.compare.against(1))).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: `1${t.datasets.compare.change.revised}` }));
    const members = await screen.findByRole("list", { name: t.datasets.compare.listLabel });
    expect(await within(members).findByText(db.getAsset(assetId).title)).toBeInTheDocument();
    const tc = summary.targets[0];
    if (!tc) throw new Error("target compare");
    await user.click(
      screen.getByRole("button", {
        name: `${tc.changed}${t.datasets.compare.outputChange.changed}`,
      }),
    );
    expect(router.state.location.search).toContain(`change=${tc.run_id}%3Achanged`);
    const change = db.outputChanges(tc.run_id, tc.against_run_id, ["changed"], 10, null).items[0];
    const outputs = await screen.findByRole("list", { name: t.datasets.compare.listLabel });
    expect(await within(outputs).findByText(change?.against_text ?? "")).toBeInTheDocument();
    expect(within(outputs).getByText(change?.text ?? "")).toBeInTheDocument();
  });
});

describe("导出", () => {
  it("导出到服务器目录：根目录 + 相对路径与参数（预填目标的默认值）；zip 链接带导出器与参数；导出记录", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db, {
      export: {
        exporter: "builtin:folder",
        subdir: "10_rain",
        caption_extension: ".txt",
        include_images: true,
      },
    });
    const b = await buildAndWait(db, dataset.dataset_id);
    const run = b.runs[0];
    if (!run) throw new Error("run");
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=exports`);
    });
    const user = userEvent.setup();
    const subdir = await screen.findByRole("textbox", { name: t.datasets.exportParams.subdir });
    await waitFor(() => expect(subdir).toHaveValue("10_rain"));
    const zip = screen.getByRole("link", { name: t.datasets.exports.download });
    expect(zip).toHaveAttribute("download");
    expect(zip.getAttribute("href")).toBe(
      `/api/runs/${run.run_id}/export.zip?exporter=builtin%3Afolder&subdir=10_rain&caption_extension=.txt&include_images=true`,
    );
    await user.selectOptions(
      screen.getByRole("combobox", { name: t.datasets.exportParams.captionExtension }),
      ".caption",
    );
    expect(zip.getAttribute("href")).toContain("caption_extension=.caption");
    await user.selectOptions(
      screen.getByRole("combobox", { name: t.datasets.exports.root }),
      "/mnt/nas/datasets",
    );
    await user.type(screen.getByRole("textbox", { name: t.datasets.exports.path }), "rain/v1");
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.datasets.exports.toServer }));
    await waitFor(() => expect(db.listExports(dataset.dataset_id, 10, null).items).toHaveLength(1));
    rec.stop();
    expect(rec.requests.find((r) => r.path === `/api/runs/${run.run_id}/exports`)?.body).toEqual({
      path: "/mnt/nas/datasets/rain/v1",
      export: {
        exporter: "builtin:folder",
        subdir: "10_rain",
        caption_extension: ".caption",
        include_images: true,
      },
    } satisfies ExportCreate);
    // 导出记录：路径与状态（任务完成后为完成）
    const records = await screen.findByRole("list", { name: t.datasets.exports.records });
    expect(await within(records).findByText("/mnt/nas/datasets/rain/v1")).toBeInTheDocument();
    await waitFor(() =>
      expect(within(records).getByText(t.datasets.exports.status.done)).toBeInTheDocument(),
    );
    // 换成 JSONL：只有「包含图片」
    await user.selectOptions(
      screen.getByRole("combobox", { name: t.datasets.targets.exporter }),
      "builtin:jsonl",
    );
    expect(screen.queryByRole("textbox", { name: t.datasets.exportParams.subdir })).toBeNull();
    expect(zip.getAttribute("href")).toBe(
      `/api/runs/${run.run_id}/export.zip?exporter=builtin%3Ajsonl&include_images=true`,
    );
  });

  it("zip 链接总是带导出器与表单中的全部参数：清空子目录即没有子目录（5b6bcc6，评审 #4）", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db, {
      export: {
        exporter: "builtin:folder",
        subdir: "10_rain",
        caption_extension: ".txt",
        include_images: false,
      },
    });
    const b = await buildAndWait(db, dataset.dataset_id);
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=exports`);
    });
    const subdir = await screen.findByRole("textbox", { name: t.datasets.exportParams.subdir });
    await waitFor(() => expect(subdir).toHaveValue("10_rain"));
    await userEvent.setup().clear(subdir);
    const zip = screen.getByRole("link", { name: t.datasets.exports.download });
    const href = zip.getAttribute("href") ?? "";
    expect(href).toBe(
      `/api/runs/${b.runs[0]?.run_id}/export.zip?exporter=builtin%3Afolder&caption_extension=.txt&include_images=false`,
    );
    // 服务端（mock）按查询参数整体取导出参数：目标上的子目录不再出现
    const res = await fetch(new URL(href, window.location.origin));
    const names = new TextDecoder().decode(new Uint8Array(await res.arrayBuffer()));
    expect(names).not.toContain("10_rain/");
    expect(names).toContain(".txt");
  });

  it("默认的构建与目标只取一次：别的运行完成、数据集重新拉取时不改变用户看到的选择与参数（评审 #2）", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const {
      dataset,
      profile,
      target: second,
    } = seedDataset(db, {
      targetName: "zz_second",
      export: {
        exporter: "builtin:folder",
        subdir: "B_SUB",
        caption_extension: ".txt",
        include_images: true,
      },
    });
    const build = await buildAndWait(db, dataset.dataset_id, { target_ids: [second.target_id] });
    const first = db.createTarget(dataset.dataset_id, {
      name: "aa_first",
      profile_id: profile.profile_id,
      export: { exporter: "builtin:jsonl", include_images: false },
    });
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=exports`);
    });
    const runSelect = (await screen.findByRole("combobox", {
      name: t.datasets.exports.target,
    })) as HTMLSelectElement;
    expect(runSelect.selectedOptions[0]?.textContent).toBe("zz_second");
    const user = userEvent.setup();
    const subdir = await screen.findByRole("textbox", { name: t.datasets.exportParams.subdir });
    // 预填的是该目标上的参数
    await waitFor(() => expect(subdir).toHaveValue("B_SUB"));
    await user.clear(subdir);
    await user.type(subdir, "mine");
    await user.type(screen.getByRole("textbox", { name: t.datasets.exports.path }), "out1");
    // 另一个目标在同一构建上补编译完成；之后数据集被修改（datasets.changed 让它重新拉取）
    db.createCompileRun(build.build_id, { target_id: first.target_id, force: false });
    await waitFor(() =>
      expect(db.getBuild(build.build_id).runs.every((r) => r.status === "done")).toBe(true),
    );
    db.patchDataset(dataset.dataset_id, { description: "changed" });
    await waitFor(() =>
      expect(
        (screen.getByRole("combobox", { name: t.datasets.exports.target }) as HTMLSelectElement)
          .options,
      ).toHaveLength(2),
    );
    await new Promise((r) => setTimeout(r, 500));
    expect(
      (screen.getByRole("combobox", { name: t.datasets.exports.target }) as HTMLSelectElement)
        .selectedOptions[0]?.textContent,
    ).toBe("zz_second");
    expect(screen.getByRole("textbox", { name: t.datasets.exportParams.subdir })).toHaveValue(
      "mine",
    );
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.datasets.exports.toServer }));
    await waitFor(() =>
      expect(rec.requests.find((r) => r.path.endsWith("/exports"))?.body).toBeTruthy(),
    );
    rec.stop();
    const runB = db.getBuild(build.build_id).runs.find((r) => r.target_id === second.target_id);
    const req = rec.requests.find((r) => r.path.endsWith("/exports"));
    expect(req?.path).toBe(`/api/runs/${runB?.run_id}/exports`);
    expect((req?.body as ExportCreate | undefined)?.export).toMatchObject({ subdir: "mine" });
  });

  it("与进行中的导出路径冲突（409 details.export_id，0e865cf）：标在路径输入框上，路径改变后消失", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db);
    const b = await buildAndWait(db, dataset.dataset_id);
    const run = b.runs[0];
    if (!run) throw new Error("run");
    const busy = db.createExport(run.run_id, { path: "/srv/descrit/data/exports/busy" });
    // 服务端认为 busy 仍在进行（mock 的导出很快结束，这里直接给出 409）
    server.use(
      http.post("*/api/runs/:id/exports", () =>
        HttpResponse.json(
          {
            error: {
              code: "conflict",
              message: "export in progress",
              details: { export_id: busy.export_id },
            },
          },
          { status: 409 },
        ),
      ),
    );
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=exports`);
    });
    const user = userEvent.setup();
    const path = await screen.findByRole("textbox", { name: t.datasets.exports.path });
    await screen.findByText(busy.path);
    await user.type(path, "busy/inner");
    await user.click(screen.getByRole("button", { name: t.datasets.exports.toServer }));
    const error = await screen.findByText(t.datasets.exports.pathBusy(busy.path));
    expect(path).toHaveAttribute("aria-invalid", "true");
    expect(path.getAttribute("aria-describedby")).toBe(error.id);
    await user.type(path, "2");
    expect(screen.queryByText(t.datasets.exports.pathBusy(busy.path))).toBeNull();
    expect(path).not.toHaveAttribute("aria-invalid");
  });

  it("默认的构建被删除、选中的运行的目标被删除：重新取默认的构建与运行，表单不消失（评审 N3）", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, profile } = seedDataset(db, { targetName: "aa_first" });
    const other = db.createTarget(dataset.dataset_id, {
      name: "zz_second",
      profile_id: profile.profile_id,
    });
    const b1 = await buildAndWait(db, dataset.dataset_id);
    const b2 = await buildAndWait(db, dataset.dataset_id);
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=exports`);
    });
    await screen.findByRole("textbox", { name: t.datasets.exports.path });
    const buildSelect = () =>
      screen.getByRole("combobox", { name: t.datasets.exports.build }) as HTMLSelectElement;
    const runSelect = () =>
      screen.getByRole("combobox", { name: t.datasets.exports.target }) as HTMLSelectElement;
    await waitFor(() => expect(buildSelect().value).toBe(b2.build_id));
    // 默认的构建（最新的）在别处被删除
    act(() => {
      db.deleteBuild(b2.build_id);
    });
    await waitFor(() => expect(buildSelect().value).toBe(b1.build_id));
    const runsOfB1 = db.getBuild(b1.build_id).runs;
    await waitFor(() => expect(runsOfB1.map((r) => r.run_id)).toContain(runSelect().value));
    expect(screen.getByRole("textbox", { name: t.datasets.exports.path })).toBeInTheDocument();
    // 选中第二个目标的运行，然后这个目标被删除
    const user = userEvent.setup();
    const secondRun = runsOfB1.find((r) => r.target_id === other.target_id);
    const firstRun = runsOfB1.find((r) => r.target_id !== other.target_id);
    await user.selectOptions(runSelect(), secondRun?.run_id ?? "");
    act(() => {
      db.deleteTarget(other.target_id);
    });
    await waitFor(() => expect(runSelect().value).toBe(firstRun?.run_id));
    expect(runSelect().options).toHaveLength(1);
    expect(screen.getByRole("textbox", { name: t.datasets.exports.path })).toBeInTheDocument();
  });
});
