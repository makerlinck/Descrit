// 「运行标注」对话框：请求体（当前 Selection、模型、类型、阈值），记住上次的模型；任务结束后
// 任务队列显示「标注 · <subject>」与结果摘要。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { annotationKeys } from "../../api/annotation";
import type { AnnotateRequest, Job } from "../../api/types";
import { t } from "../../i18n/zh";
import { recordRequests, renderApp } from "../../test/renderApp";

async function selectTwo() {
  const grid = await screen.findByRole("listbox", { name: t.library.gridLabel });
  await waitFor(() => expect(within(grid).getAllByRole("option").length).toBeGreaterThan(10));
  const cards = within(grid).getAllByRole("option");
  const user = userEvent.setup();
  await user.click(cards[1] as HTMLElement);
  await user.keyboard("{Control>}");
  await user.click(cards[3] as HTMLElement);
  await user.keyboard("{/Control}");
  return {
    user,
    ids: [cards[1]?.dataset.assetId, cards[3]?.dataset.assetId] as string[],
  };
}

describe("运行标注", () => {
  it("提交当前选择、所选模型、类型与阈值；记住模型；任务结果进入任务队列", async () => {
    const { db } = renderApp("/library", { seedJobs: false });
    const { user, ids } = await selectTwo();
    const bar = screen.getByRole("toolbar", { name: t.selection.batchLabel });
    await user.click(within(bar).getByRole("button", { name: t.selection.runAnnotate }));
    const dialog = await screen.findByRole("dialog", { name: t.annotateDialog.title });
    const model = await within(dialog).findByRole("combobox", { name: t.annotateDialog.model });
    // 只列出可用的模型
    expect(
      within(model)
        .getAllByRole("option")
        .map((o) => (o as HTMLOptionElement).value),
    ).toEqual(["wd-swinv2-tagger-v3", "wd-vit-tagger-v3"]);
    await user.selectOptions(model, "wd-vit-tagger-v3");
    const general = within(dialog).getByRole("spinbutton", {
      name: t.annotateDialog.generalThreshold,
    });
    await waitFor(() => expect(general).toHaveValue(0.35));
    await user.clear(general);
    await user.type(general, "0.5");
    await user.click(within(dialog).getByRole("checkbox", { name: t.annotateDialog.kind.rating }));
    const rec = recordRequests();
    await user.click(within(dialog).getByRole("button", { name: t.annotateDialog.submit }));
    await screen.findByText(t.annotateDialog.started(2));
    // 开始标注后选择保持不变
    expect(within(bar).getByText(t.selection.selected(2))).toBeInTheDocument();
    rec.stop();
    const req = rec.requests.find((r) => r.path === "/api/annotate");
    expect(req?.body as AnnotateRequest).toEqual({
      selection: { kind: "ids", ids: expect.arrayContaining(ids) },
      runs: [
        {
          type: "tagger",
          provider: "builtin:wd14",
          model_id: "wd-vit-tagger-v3",
          kinds: ["tags"],
          general_threshold: 0.5,
          character_threshold: 0.85,
        },
      ],
    });
    expect(localStorage.getItem("descrit.annotateModel")).toBe("wd-vit-tagger-v3");

    // 任务结束：任务队列中显示「标注 · wd-vit-tagger-v3」与结果摘要
    const job = await waitFor(() => {
      const j = db.listJobs(["done"], 10, null).items.find((x: Job) => x.kind === "annotate");
      expect(j).toBeDefined();
      return j as Job;
    });
    expect(job.subject).toBe("wd-vit-tagger-v3");
    await user.click(screen.getByRole("button", { name: t.taskQueue.label }));
    const queue = await screen.findByRole("dialog", { name: t.taskQueue.title });
    expect(await within(queue).findByText(/标注/)).toBeInTheDocument();
    const r = job.result;
    if (r?.kind !== "annotate") throw new Error("result");
    expect(queue).toHaveTextContent(
      t.jobs.annotateResult(r.auto_filled, r.proposed, r.unchanged, r.failed),
    );
  });

  it("提交时模型不可用：按错误码提示（含 problem 的文案），对话框保留", async () => {
    renderApp("/library", { seedJobs: false });
    const { user } = await selectTwo();
    const bar = screen.getByRole("toolbar", { name: t.selection.batchLabel });
    await user.click(within(bar).getByRole("button", { name: t.selection.runAnnotate }));
    const dialog = await screen.findByRole("dialog", { name: t.annotateDialog.title });
    await within(dialog).findByRole("combobox", { name: t.annotateDialog.model });
    // 另一个客户端把模型目录删掉了：服务端返回 409 model_unavailable
    const { http, HttpResponse } = await import("msw");
    const { server } = await import("../../mocks/node");
    server.use(
      http.post("*/api/annotate", () =>
        HttpResponse.json(
          {
            error: {
              code: "model_unavailable",
              message: "gone",
              details: { problem: "files_missing" },
            },
          },
          { status: 409 },
        ),
      ),
    );
    await user.click(within(dialog).getByRole("button", { name: t.annotateDialog.submit }));
    expect(
      await screen.findByText(
        `${t.errors.byCode.model_unavailable} · ${t.modelProblem.files_missing}`,
      ),
    ).toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: t.annotateDialog.title })).toBeInTheDocument();
  });

  it("模型列表重新拉取时不覆盖已输入的阈值；换模型时才预填", async () => {
    const { queryClient, db } = renderApp("/library", { seedJobs: false });
    const { user } = await selectTwo();
    const bar = screen.getByRole("toolbar", { name: t.selection.batchLabel });
    await user.click(within(bar).getByRole("button", { name: t.selection.runAnnotate }));
    const dialog = await screen.findByRole("dialog", { name: t.annotateDialog.title });
    const general = within(dialog).getByRole("spinbutton", {
      name: t.annotateDialog.generalThreshold,
    });
    await waitFor(() => expect(general).toHaveValue(0.35));
    await user.clear(general);
    await user.type(general, "0.6");
    // 模型状态变化（例如另一个窗口测试推理时加载了它）后模型列表重新拉取
    const selected = (
      within(dialog).getByRole("combobox", { name: t.annotateDialog.model }) as HTMLSelectElement
    ).value;
    db.testModel(selected, undefined);
    const rec = recordRequests();
    await act(() => queryClient.invalidateQueries({ queryKey: annotationKeys.models }));
    await waitFor(() => expect(rec.requests.some((r) => r.path === "/api/models")).toBe(true));
    await waitFor(() => expect(queryClient.isFetching()).toBe(0));
    rec.stop();
    expect(general).toHaveValue(0.6);
    // 换模型：预填该模型的默认值
    await user.selectOptions(
      within(dialog).getByRole("combobox", { name: t.annotateDialog.model }),
      "wd-vit-tagger-v3",
    );
    await waitFor(() => expect(general).toHaveValue(0.35));
  });
});
