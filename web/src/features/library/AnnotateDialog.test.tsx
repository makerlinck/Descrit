// 「运行标注」弹窗：四种模式、步骤之间的依赖、结果的去向、未配置与凭据缺失、提交时的 409、预计调用量、
// 提供方下拉（按提供方分组）、本机记住的模式与参数；任务按项推进，结束后进入任务队列。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { annotationKeys } from "../../api/annotation";
import type { AnnotateRequest, Job, PromptRef } from "../../api/types";
import { t } from "../../i18n/zh";
import { server } from "../../mocks/node";
import { ui } from "../../shell/uiStore";
import { recordRequests, renderApp } from "../../test/renderApp";
import {
  ANNOTATE_PREFS_KEY,
  ANNOTATE_PREFS_V1_KEY,
  defaultAnnotatePrefs,
  REGION_MERGE_KEY,
} from "./annotatePrefs";

const HUB = "llm:hub-remote/aster-chat-70b";
const VLM = "llm:vlm-local/vision-7b";
const LAB = "llm:lab-remote/lab-vision";
const REGION = "region:locate-local";
/** 测试中另加的区域提供方 */
const DINO = "region:dino-local";

function addDino(db: Parameters<NonNullable<Parameters<typeof renderApp>[2]>>[0]) {
  db.remote.putRegion("dino-local", {
    base_url: "http://127.0.0.1:8101",
    credential: null,
    concurrency: 2,
    timeout_seconds: 60,
    max_image_edge: 1280,
  });
}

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

/** 选两张图并打开弹窗；等到表单出现（数据加载完）。setup 在渲染之前执行（mock 的处理在那时才装好） */
async function openDialog(
  opts: Parameters<typeof renderApp>[1] = {},
  setup?: Parameters<typeof renderApp>[2],
) {
  const r = renderApp("/library", { seedJobs: false, ...opts }, setup);
  const { user, ids } = await selectTwo();
  const bar = screen.getByRole("toolbar", { name: t.selection.batchLabel });
  const trigger = within(bar).getByRole("button", { name: t.selection.runAnnotate });
  await user.click(trigger);
  const dialog = await screen.findByRole("dialog", { name: t.annotateDialog.title(2) });
  await within(dialog).findByRole("tablist", { name: t.annotateDialog.modesLabel });
  return { ...r, user, ids, dialog, trigger, bar };
}

function tab(dialog: HTMLElement, mode: keyof typeof t.annotateDialog.modes) {
  return within(dialog).getByRole("tab", { name: new RegExp(`^${t.annotateDialog.modes[mode]}`) });
}

function runButton(dialog: HTMLElement) {
  return within(dialog).getByRole("button", { name: new RegExp(`^${t.annotateDialog.submit}`) });
}

function estimate(dialog: HTMLElement) {
  return within(dialog).getByText(t.annotateDialog.estimate).nextElementSibling as HTMLElement;
}

function step(dialog: HTMLElement, index: number, key: keyof typeof t.annotateDialog.steps) {
  return within(dialog).getByRole("group", {
    name: t.annotateDialog.stepLegend(index, t.annotateDialog.steps[key]),
  });
}

function storePrefs(patch: (p: ReturnType<typeof defaultAnnotatePrefs>) => void) {
  const p = defaultAnnotatePrefs();
  patch(p);
  localStorage.setItem(ANNOTATE_PREFS_KEY, JSON.stringify(p));
}

/** 设置弹窗打开在这个分区（弹窗的名称为分区的标题，左侧的分区标为当前） */
async function expectSettings(section: "llm" | "regions" | "models" | "autofill") {
  const settings = await screen.findByRole("dialog", { name: t.settings.sections[section] });
  expect(settings.querySelector('[aria-current="true"]')).toHaveTextContent(
    t.settings.sections[section],
  );
}

describe("运行标注 · 画面词条", () => {
  it("提交当前选择、所选模型、类型与阈值；记住模式与参数；任务结果进入任务队列", async () => {
    const { db, dialog, user, ids, bar } = await openDialog();
    // 默认的模式为画面词条，打开时焦点在选中的模式上
    expect(tab(dialog, "tags")).toHaveAttribute("aria-selected", "true");
    expect(tab(dialog, "tags")).toHaveFocus();
    const model = within(dialog).getByRole("combobox", { name: t.annotateDialog.model });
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
    // 去向：主来源为 WD14 时，词条直接填入空白或未保护的草稿，其余待审
    const dest = within(dialog).getByText(t.annotateDialog.destination)
      .parentElement as HTMLElement;
    expect(dest).toHaveTextContent(
      [
        t.annotateDialog.destKind.tags,
        t.annotateDialog.fill,
        t.annotateDialog.condBlank,
        t.annotateDialog.review,
        t.annotateDialog.condRest,
        t.annotateDialog.autofill("builtin:wd14"),
      ].join(""),
    );
    // 取消的类型不列出去向
    expect(dest).not.toHaveTextContent(t.annotateDialog.destKind.rating);
    expect(estimate(dialog)).toHaveTextContent(`${t.annotateDialog.estimateKind.local}2`);
    expect(estimate(dialog)).not.toHaveTextContent(t.annotateDialog.estimateKind.llm);

    const rec = recordRequests();
    await user.click(runButton(dialog));
    await screen.findByText(t.annotateDialog.started(2));
    // 开始标注后选择保持不变，弹窗关闭
    expect(within(bar).getByText(t.selection.selected(2))).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: t.annotateDialog.title(2) })).toBeNull();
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
    const stored = JSON.parse(localStorage.getItem(ANNOTATE_PREFS_KEY) ?? "null");
    expect(stored).toMatchObject({
      v: 2,
      mode: "tags",
      tagger: { modelId: "wd-vit-tagger-v3", kinds: ["tags"], general: 0.5, character: 0.85 },
    });

    // 任务结束：任务队列中显示结果摘要
    const job = await waitFor(() => {
      const j = db.listJobs(["done"], 10, null).items.find((x: Job) => x.kind === "annotate");
      expect(j).toBeDefined();
      return j as Job;
    });
    expect(job.subject).toBe("wd-vit-tagger-v3");
    await user.click(screen.getByRole("button", { name: t.taskQueue.label }));
    const queue = await screen.findByRole("dialog", { name: t.taskQueue.title });
    const r = job.result;
    if (r?.kind !== "annotate") throw new Error("result");
    await waitFor(() =>
      expect(queue).toHaveTextContent(
        t.jobs.annotateResult(r.auto_filled, r.proposed, r.unchanged, r.failed),
      ),
    );
  });

  it("模型列表重新拉取时不覆盖已输入的阈值；换模型时才预填", async () => {
    const { queryClient, db, dialog, user } = await openDialog();
    const general = within(dialog).getByRole("spinbutton", {
      name: t.annotateDialog.generalThreshold,
    });
    await user.clear(general);
    await user.type(general, "0.6");
    const model = within(dialog).getByRole("combobox", {
      name: t.annotateDialog.model,
    }) as HTMLSelectElement;
    db.testModel(model.value, undefined);
    const rec = recordRequests();
    await act(() => queryClient.invalidateQueries({ queryKey: annotationKeys.models }));
    await waitFor(() => expect(rec.requests.some((r) => r.path === "/api/models")).toBe(true));
    await waitFor(() => expect(queryClient.isFetching()).toBe(0));
    rec.stop();
    expect(general).toHaveValue(0.6);
    await user.selectOptions(model, "wd-vit-tagger-v3");
    await waitFor(() => expect(general).toHaveValue(0.35));
  });

  it("提交时模型不可用（409）：弹窗内的警示条给出错误码、模型、问题与「去设置」；列表刷新后换成可用的模型", async () => {
    const { dialog, user, db } = await openDialog();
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
    const model = within(dialog).getByRole("combobox", {
      name: t.annotateDialog.model,
    }) as HTMLSelectElement;
    expect(model.value).toBe("wd-swinv2-tagger-v3");
    // 提交之前就把模型列表的响应换掉：拉取被延迟，先看到被阻止的状态
    let release = () => {};
    const gate = new Promise<void>((r) => {
      release = r;
    });
    server.use(
      http.get("*/api/models", async () => {
        await gate;
        const list = db.modelList();
        return HttpResponse.json({
          ...list,
          items: list.items.map((m) =>
            m.model_id === "wd-swinv2-tagger-v3"
              ? { ...m, status: "unavailable", problem: "files_missing" }
              : m,
          ),
        });
      }),
    );
    await user.click(runButton(dialog));
    const alert = await within(dialog).findByRole("alert");
    expect(alert).toHaveTextContent(t.annotateDialog.blocked);
    expect(alert).toHaveTextContent("model_unavailable");
    expect(alert).toHaveTextContent("wd-swinv2-tagger-v3");
    expect(alert).toHaveTextContent(t.modelProblem.files_missing);
    expect(model).toHaveAttribute("aria-invalid", "true");
    expect(runButton(dialog)).toBeDisabled();
    expect(estimate(dialog)).toHaveTextContent(t.common.none);
    await user.click(
      within(alert).getByRole("button", {
        name: t.annotateDialog.goSettingsLabel(t.settings.sections.models),
      }),
    );
    await expectSettings("models");
    act(() => ui.closeSettings());
    // 重新拉取的模型列表中它已不可用：换成另一个模型，警示条保留，可以用新模型运行
    release();
    await waitFor(() => expect(model.value).toBe("wd-vit-tagger-v3"));
    expect(within(dialog).getByRole("alert")).toHaveTextContent("wd-swinv2-tagger-v3");
    expect(model).not.toHaveAttribute("aria-invalid");
    expect(runButton(dialog)).toBeEnabled();
  });
});

describe("运行标注 · 完整采集", () => {
  it("三步的依赖与去向；取消第 1 步后依赖去掉这一步；请求按 tagger → region → description；任务按项推进", async () => {
    storePrefs((p) => {
      p.mode = "full";
    });
    const { db, dialog, user } = await openDialog({ seedRemote: true, remoteDelayMs: 200 });
    expect(tab(dialog, "full")).toHaveAttribute("aria-selected", "true");
    const s1 = step(dialog, 1, "tagger");
    const s2 = step(dialog, 2, "region");
    const s3 = step(dialog, 3, "description");
    // 第 2 步的可定位词条含第 1 步的结果；第 3 步的参考含第 1、2 步的结果
    expect(s2).toHaveTextContent(t.annotateDialog.includes("1"));
    expect(s3).toHaveTextContent(t.annotateDialog.includes("1、2"));
    // 去向：区域条目与 NL 的自动填充未设置，全部待审；分歧为删除词条的提议
    expect(s2).toHaveTextContent(t.annotateDialog.autofill(t.common.noneOption));
    expect(s2).not.toHaveTextContent(t.annotateDialog.fill);
    expect(s3).toHaveTextContent(t.annotateDialog.condDisagreement);
    // 第 1 步收起时显示参数摘要与合在一行的去向
    expect(s1).toHaveTextContent(
      `${t.annotateDialog.destKind.tags} · ${t.annotateDialog.destKind.rating}`,
    );
    expect(estimate(dialog)).toHaveTextContent(
      [
        `${t.annotateDialog.estimateKind.local}2`,
        `${t.annotateDialog.estimateKind.region}2`,
        `${t.annotateDialog.estimateKind.llm}2–4`,
      ].join(""),
    );

    // 取消第 1 步：编号变为虚线、依赖去掉第 1 步，第 2 步改为基准
    const c1 = within(s1).getByRole("checkbox", { name: t.annotateDialog.steps.tagger });
    await user.click(c1);
    expect(s2).not.toHaveTextContent(t.annotateDialog.includes("1"));
    expect(within(s2).getByText(t.annotateDialog.sourceBase)).toBeInTheDocument();
    expect(s3).toHaveTextContent(t.annotateDialog.includes("2"));
    expect(estimate(dialog)).not.toHaveTextContent(t.annotateDialog.estimateKind.local);
    await user.click(c1);

    // 添加一个自定义查询并勾选 watermark
    await user.type(
      within(s2).getByRole("textbox", { name: t.annotateDialog.customInput }),
      "neon sign{Enter}",
    );
    await user.click(within(s2).getByRole("checkbox", { name: "watermark" }));

    const rec = recordRequests();
    await user.click(runButton(dialog));
    await screen.findByText(t.annotateDialog.started(2));
    rec.stop();
    const body = rec.requests.find((r) => r.path === "/api/annotate")?.body as AnnotateRequest;
    expect(body.runs.map((r) => r.type)).toEqual(["tagger", "region", "description"]);
    expect(body.runs[1]).toEqual({
      type: "region",
      provider: REGION,
      queries: { localizable_terms: true, custom: ["neon sign"], fixed: ["watermark"] },
      max_boxes_per_query: 4,
      merge_related: true,
      overlap_iou: 0.8,
    });
    expect(body.runs[2]).toEqual({
      type: "description",
      provider: HUB,
      references: { character: true, localizable: true, other_general: false, regions: true },
      max_reference_terms: 48,
    });

    // 任务按项推进：先看到 1 / 2，再结束；结果为提议（区域条目与 NL 的自动填充未设置）
    await waitFor(
      () => {
        const j = db.listJobs(["running"], 10, null).items.find((x: Job) => x.kind === "annotate");
        expect(j?.progress).toMatchObject({ done: 1, total: 2 });
      },
      { interval: 20 },
    );
    const job = await waitFor(() => {
      const j = db.listJobs(["done"], 10, null).items.find((x: Job) => x.kind === "annotate");
      expect(j).toBeDefined();
      return j as Job;
    });
    if (job.result?.kind !== "annotate") throw new Error("result");
    expect(job.result.proposed).toBeGreaterThan(0);
  });

  it("没有远程提供方：第 2、3 步不可用、不勾选，标出原因并给出设置入口；只运行第 1 步", async () => {
    storePrefs((p) => {
      p.mode = "full";
    });
    const { dialog, user } = await openDialog();
    const s2 = step(dialog, 2, "region");
    const s3 = step(dialog, 3, "description");
    const c2 = within(s2).getByRole("checkbox", { name: t.annotateDialog.steps.region });
    expect(c2).toBeDisabled();
    expect(c2).not.toBeChecked();
    expect(c2).toHaveAccessibleDescription(t.annotateDialog.noRegion);
    expect(
      within(s3).getByRole("checkbox", { name: t.annotateDialog.steps.description }),
    ).toBeDisabled();
    expect(s3).toHaveTextContent(t.annotateDialog.noLlm);
    expect(estimate(dialog)).toHaveTextContent(`${t.annotateDialog.estimateKind.local}2`);
    expect(estimate(dialog)).not.toHaveTextContent(t.annotateDialog.estimateKind.region);

    await user.click(
      within(s3).getByRole("button", {
        name: t.annotateDialog.goSettingsLabel(t.settings.sections.llm),
      }),
    );
    await expectSettings("llm");
  });
});

describe("运行标注 · 画面描述与区域条目", () => {
  it("未配置：原因（图标 + 文字）与「去设置」；不能运行，预计调用为「—」；模式上有标记", async () => {
    const { dialog, user } = await openDialog();
    await user.click(tab(dialog, "nl"));
    const panel = within(dialog).getByRole("tabpanel");
    expect(within(panel).getByText(t.annotateDialog.noLlm)).toBeInTheDocument();
    expect(tab(dialog, "nl")).toHaveTextContent(t.annotateDialog.noLlm);
    expect(runButton(dialog)).toBeDisabled();
    expect(estimate(dialog)).toHaveTextContent(t.common.none);
    await user.click(tab(dialog, "items"));
    expect(within(panel).getByText(t.annotateDialog.noRegion)).toBeInTheDocument();
    await user.click(
      within(dialog).getByRole("button", {
        name: t.annotateDialog.goSettingsLabel(t.settings.sections.regions),
      }),
    );
    await expectSettings("regions");
  });

  it("记住的提供方凭据缺失：下拉标为无效并说明「凭据缺失」，给出入口，不能运行；换一个提供方后可以运行", async () => {
    storePrefs((p) => {
      p.mode = "nl";
      p.description.provider = LAB;
    });
    const { dialog, user } = await openDialog({ seedRemote: true });
    const picker = within(dialog).getByRole("combobox", { name: t.annotateDialog.provider });
    expect(picker).toHaveTextContent("lab-remote · lab-vision");
    expect(picker).toHaveAttribute("aria-invalid", "true");
    expect(picker).toHaveAccessibleDescription(t.annotateDialog.credentialMissing);
    expect(
      within(dialog).getByRole("button", {
        name: t.annotateDialog.goSettingsLabel(t.settings.sections.llm),
      }),
    ).toBeInTheDocument();
    expect(runButton(dialog)).toBeDisabled();

    // 键盘打开下拉：按提供方分组，缺少凭据的组不可选
    picker.focus();
    await user.keyboard("{ArrowDown}");
    const list = within(dialog).getByRole("listbox");
    const groups = within(list).getAllByRole("group");
    expect(groups.map((g) => g.firstChild?.textContent)).toEqual([
      "hub-remote",
      `lab-remote${t.annotateDialog.credentialMissing}`,
      "local-small",
      "vlm-local",
    ]);
    const lab = within(list).getByRole("option", { name: /lab-vision/ });
    expect(lab).toHaveAttribute("aria-disabled", "true");
    // 当前项从第一个可选的开始；↓ 跳过不可选的项
    expect(picker.getAttribute("aria-activedescendant")).toBe(
      within(list).getByRole("option", { name: /aster\/chat-70b/ }).id,
    );
    await user.keyboard("{ArrowDown}{ArrowDown}{ArrowDown}");
    expect(picker.getAttribute("aria-activedescendant")).toBe(
      within(list).getByRole("option", { name: /small-3b/ }).id,
    );
    // Esc 只收起下拉，不关闭弹窗
    await user.keyboard("{Escape}");
    expect(within(dialog).queryByRole("listbox")).toBeNull();
    expect(screen.getByRole("dialog", { name: t.annotateDialog.title(2) })).toBeInTheDocument();
    expect(picker).toHaveFocus();
    // 重新打开，选 local-small
    await user.keyboard("{ArrowDown}{ArrowDown}{ArrowDown}{ArrowDown}{Enter}");
    expect(picker).toHaveTextContent("local-small · small-3b");
    expect(picker).not.toHaveAttribute("aria-invalid");
    expect(runButton(dialog)).toBeEnabled();
    expect(estimate(dialog)).toHaveTextContent(`${t.annotateDialog.estimateKind.llm}2–4`);
  });

  it("下拉最后一项打开 LLM 提供方的设置", async () => {
    storePrefs((p) => {
      p.mode = "nl";
    });
    const { dialog, user } = await openDialog({ seedRemote: true });
    await user.click(within(dialog).getByRole("combobox", { name: t.annotateDialog.provider }));
    await user.click(within(dialog).getByRole("option", { name: t.annotateDialog.manageLlm }));
    await expectSettings("llm");
  });

  it("提交时凭据缺失（409）：警示条给出错误码、提供方与问题，入口去 LLM 提供方；刷新后的列表仍显示缺失时保留", async () => {
    storePrefs((p) => {
      p.mode = "nl";
      p.description.provider = VLM;
    });
    const { db, dialog, user, queryClient } = await openDialog({ seedRemote: true });
    // 另一个客户端删掉了凭据：提交时 409，之后的提供方列表也显示缺失
    let missing = true;
    server.use(
      http.post("*/api/annotate", () =>
        HttpResponse.json(
          {
            error: {
              code: "llm_unavailable",
              message: "credential missing",
              details: { provider: VLM, problem: "credential_missing" },
            },
          },
          { status: 409 },
        ),
      ),
      http.get("*/api/annotators", () =>
        HttpResponse.json({
          items: db
            .annotators()
            .map((a) =>
              a.provider === VLM && missing
                ? { ...a, available: false, problem: "credential_missing" }
                : a,
            ),
        }),
      ),
    );
    const rec = recordRequests();
    await user.click(runButton(dialog));
    const alert = await within(dialog).findByRole("alert");
    expect(alert).toHaveTextContent("llm_unavailable");
    expect(alert).toHaveTextContent("vlm-local · vision-7b");
    expect(alert).toHaveTextContent(t.annotateDialog.credentialMissing);
    expect(runButton(dialog)).toBeDisabled();
    // 提供方列表随之重新拉取；仍缺失，警示条保留
    await waitFor(() => expect(rec.requests.some((r) => r.path === "/api/annotators")).toBe(true));
    rec.stop();
    await waitFor(() => expect(tab(dialog, "nl")).toHaveTextContent(t.annotateDialog.blocked));
    expect(within(dialog).getByRole("alert")).toBeInTheDocument();
    await user.click(
      within(alert).getByRole("button", {
        name: t.annotateDialog.goSettingsLabel(t.settings.sections.llm),
      }),
    );
    await expectSettings("llm");
    act(() => ui.closeSettings());
    // 凭据补上之后列表刷新：警示条消失，可以再运行
    missing = false;
    await act(() => queryClient.invalidateQueries({ queryKey: annotationKeys.annotators }));
    await waitFor(() => expect(within(dialog).queryByRole("alert")).toBeNull());
    expect(runButton(dialog)).toBeEnabled();
  });

  it("画面描述：自动填充的 nl 来源正是所选模型时直接填入；换成同一来源之外的模型只待审", async () => {
    storePrefs((p) => {
      p.mode = "nl";
      p.description.provider = VLM;
    });
    const { db, dialog, user, queryClient } = await openDialog({ seedRemote: true });
    expect(within(dialog).queryByText(t.annotateDialog.condNl)).toBeNull();
    db.patchSettings({ autofill: { nl: VLM } });
    await act(() => queryClient.invalidateQueries({ queryKey: annotationKeys.settings }));
    await waitFor(() =>
      expect(within(dialog).getByText(t.annotateDialog.condNl)).toBeInTheDocument(),
    );
    expect(within(dialog).getByText(t.annotateDialog.fill)).toBeInTheDocument();

    const picker = within(dialog).getByRole("combobox", { name: t.annotateDialog.provider });
    await user.click(picker);
    await user.click(
      within(within(dialog).getByRole("listbox")).getByRole("option", { name: /aster\/chat-70b/ }),
    );
    expect(picker).toHaveTextContent("hub-remote · aster/chat-70b");
    expect(within(dialog).queryByText(t.annotateDialog.condNl)).toBeNull();
    expect(within(dialog).queryByText(t.annotateDialog.fill)).toBeNull();
    // 自动填充的来源仍是原来的模型
    expect(
      within(dialog).getByRole("button", { name: /vlm-local · vision-7b/ }),
    ).toBeInTheDocument();
  });

  it("区域条目：固定查询、自定义查询（Enter 添加，空输入时 Backspace 移除最后一个，不重复）与框数；自动填充为该提供方时直接填入", async () => {
    storePrefs((p) => {
      p.mode = "items";
    });
    const { db, dialog, user, queryClient } = await openDialog({ seedRemote: true });
    expect(within(dialog).queryByText(t.annotateDialog.condItems)).toBeNull();
    db.patchSettings({ autofill: { items: REGION } });
    // 设置刷新后，去向改为直接填入（整体替换），其余待审
    await act(() => queryClient.invalidateQueries({ queryKey: annotationKeys.settings }));
    await waitFor(() =>
      expect(within(dialog).getByText(t.annotateDialog.condItems)).toBeInTheDocument(),
    );
    const input = within(dialog).getByRole("textbox", { name: t.annotateDialog.customInput });
    await user.type(input, "  neon sign  {Enter}puddle{Enter}neon sign{Enter}");
    // 重复的不添加，输入保留
    expect(input).toHaveValue("neon sign");
    expect(within(dialog).getByText(t.annotateDialog.queryCount(2, 16))).toBeInTheDocument();
    await user.clear(input);
    await user.keyboard("{Backspace}");
    expect(
      within(dialog).queryByRole("button", { name: t.annotateDialog.removeQuery("puddle") }),
    ).toBeNull();
    await user.click(
      within(dialog).getByRole("button", { name: t.annotateDialog.removeQuery("neon sign") }),
    );
    expect(within(dialog).getByText(t.annotateDialog.queryCount(0, 16))).toBeInTheDocument();
    // 不查可定位词条、也没有其它查询时不能运行
    await user.click(
      within(dialog).getByRole("switch", { name: t.annotateDialog.localizableTerms }),
    );
    expect(runButton(dialog)).toBeDisabled();
    await user.click(within(dialog).getByRole("checkbox", { name: "text" }));
    const boxes = within(dialog).getByRole("spinbutton", { name: t.annotateDialog.maxBoxes });
    await user.clear(boxes);
    await user.type(boxes, "17");
    expect(boxes).toHaveAttribute("aria-invalid", "true");
    expect(runButton(dialog)).toBeDisabled();
    await user.clear(boxes);
    await user.type(boxes, "2");
    const rec = recordRequests();
    // Ctrl+Enter 运行
    await user.keyboard("{Control>}{Enter}{/Control}");
    await screen.findByText(t.annotateDialog.started(2));
    rec.stop();
    const body = rec.requests.find((r) => r.path === "/api/annotate")?.body as AnnotateRequest;
    expect(body.runs).toEqual([
      {
        type: "region",
        provider: REGION,
        queries: { localizable_terms: false, custom: [], fixed: ["text"] },
        max_boxes_per_query: 2,
        merge_related: true,
        overlap_iou: 0.8,
      },
    ]);
  });
});

describe("运行标注 · 区域条目的相关查询合并", () => {
  const related = (scope: HTMLElement) =>
    within(scope).getByRole("checkbox", { name: t.annotateDialog.mergeRelated });
  const iou = (scope: HTMLElement) =>
    within(scope).getByRole("spinbutton", { name: t.annotateDialog.overlapIou });
  /** 在 scope（弹窗或完整采集的第 2 步）中的区域提供方下拉里选一项 */
  const pickRegion = async (
    scope: HTMLElement,
    user: ReturnType<typeof userEvent.setup>,
    name: RegExp,
  ) => {
    await user.click(within(scope).getByRole("combobox", { name: t.annotateDialog.provider }));
    await user.click(within(within(scope).getByRole("listbox")).getByRole("option", { name }));
  };
  const storedMerge = () => JSON.parse(localStorage.getItem(REGION_MERGE_KEY) ?? "null");
  const storeMerge = (value: unknown) =>
    localStorage.setItem(
      REGION_MERGE_KEY,
      typeof value === "string" ? value : JSON.stringify(value),
    );

  it("默认合并、阈值 0.80；阈值越界时不能运行；关闭合并时阈值不可编辑；两个字段随请求发送，按提供方记在单独的键中", async () => {
    storePrefs((p) => {
      p.mode = "items";
      p.region.provider = REGION;
    });
    const { dialog, user } = await openDialog({ seedRemote: true }, addDino);
    expect(related(dialog)).toBeChecked();
    expect(iou(dialog)).toHaveValue(0.8);
    expect(iou(dialog)).toBeEnabled();
    // 0.50–0.95 之外：标为无效，不能运行
    await user.clear(iou(dialog));
    await user.type(iou(dialog), "0.4");
    expect(iou(dialog)).toHaveAttribute("aria-invalid", "true");
    expect(runButton(dialog)).toBeDisabled();
    await user.clear(iou(dialog));
    await user.type(iou(dialog), "0.9");
    expect(iou(dialog)).not.toHaveAttribute("aria-invalid");
    expect(runButton(dialog)).toBeEnabled();
    // 关闭合并：阈值禁用，保留输入的值
    await user.click(related(dialog));
    expect(iou(dialog)).toBeDisabled();
    expect(iou(dialog)).toHaveValue(0.9);

    // 换一个提供方：没有记住的设置，为默认；换回来时是刚才的设置
    await pickRegion(dialog, user, /dino-local/);
    expect(related(dialog)).toBeChecked();
    expect(iou(dialog)).toHaveValue(0.8);
    expect(iou(dialog)).toBeEnabled();
    await pickRegion(dialog, user, /locate-local/);
    expect(related(dialog)).not.toBeChecked();
    expect(iou(dialog)).toHaveValue(0.9);

    const rec = recordRequests();
    await user.click(runButton(dialog));
    await screen.findByText(t.annotateDialog.started(2));
    rec.stop();
    const body = rec.requests.find((r) => r.path === "/api/annotate")?.body as AnnotateRequest;
    expect(body.runs[0]).toMatchObject({
      type: "region",
      provider: REGION,
      merge_related: false,
      overlap_iou: 0.9,
    });
    // 只记住改过的提供方；弹窗的 v2 记忆结构不变
    expect(storedMerge()).toEqual({ v: 1, providers: { [REGION]: { related: false, iou: 0.9 } } });
    const prefs = JSON.parse(localStorage.getItem(ANNOTATE_PREFS_KEY) ?? "null");
    expect(prefs).toMatchObject({ v: 2, mode: "items", region: { provider: REGION } });
    expect(Object.keys(prefs.region).sort()).toEqual(
      Object.keys(defaultAnnotatePrefs().region).sort(),
    );
  });

  it("打开时恢复所选提供方记住的设置；不合法的条目丢弃；完整采集的第 2 步也有这两个选项", async () => {
    storePrefs((p) => {
      p.mode = "full";
      p.region.provider = DINO;
    });
    storeMerge({
      v: 1,
      providers: {
        [DINO]: { related: true, iou: 0.85 },
        [REGION]: { related: false, iou: 0.3 },
        "region:no-flag": { iou: 0.9 },
      },
    });
    const { dialog, user } = await openDialog({ seedRemote: true }, addDino);
    // 第 2 步默认展开
    const s2 = step(dialog, 2, "region");
    expect(related(s2)).toBeChecked();
    expect(iou(s2)).toHaveValue(0.85);
    // 记住的 0.3 不合法：丢弃，回到默认
    await pickRegion(s2, user, /locate-local/);
    expect(related(s2)).toBeChecked();
    expect(iou(s2)).toHaveValue(0.8);
    await waitFor(() =>
      expect(storedMerge()).toEqual({ v: 1, providers: { [DINO]: { related: true, iou: 0.85 } } }),
    );
  });

  it("记住的阈值原样恢复；只是切换提供方不改变记住的顺序，改动设置时把该提供方移到最后", async () => {
    storePrefs((p) => {
      p.mode = "items";
      p.region.provider = REGION;
    });
    storeMerge({
      v: 1,
      providers: {
        [DINO]: { related: true, iou: 0.85 },
        [REGION]: { related: false, iou: 0.875 },
      },
    });
    const { dialog, user } = await openDialog({ seedRemote: true }, addDino);
    expect(related(dialog)).not.toBeChecked();
    expect(iou(dialog)).toHaveValue(0.875);
    expect((iou(dialog) as HTMLInputElement).value).toBe("0.875");
    const order = () => Object.keys(storedMerge().providers);
    await waitFor(() => expect(order()).toEqual([DINO, REGION]));
    // 切换提供方（不改动）：顺序不变
    await pickRegion(dialog, user, /dino-local/);
    expect(iou(dialog)).toHaveValue(0.85);
    await pickRegion(dialog, user, /locate-local/);
    await pickRegion(dialog, user, /dino-local/);
    expect(order()).toEqual([DINO, REGION]);
    // 改动 DINO 的设置：移到最后
    await user.click(related(dialog));
    await waitFor(() => expect(order()).toEqual([REGION, DINO]));
    expect(storedMerge().providers).toEqual({
      [REGION]: { related: false, iou: 0.875 },
      [DINO]: { related: false, iou: 0.85 },
    });
    // 再切回 REGION（不改动）：顺序仍不变
    await pickRegion(dialog, user, /locate-local/);
    expect(order()).toEqual([REGION, DINO]);
  });

  it("单独的键版本不同或不是 JSON 时为默认，弹窗的其它记忆照常读取", async () => {
    for (const value of [
      { v: 2, providers: { [REGION]: { related: false, iou: 0.9 } } },
      { v: 1, providers: [] },
      "{",
    ]) {
      storePrefs((p) => {
        p.mode = "items";
        p.region.provider = REGION;
        p.region.maxBoxes = 3;
      });
      storeMerge(value);
      const r = await openDialog({ seedRemote: true });
      expect(related(r.dialog)).toBeChecked();
      expect(iou(r.dialog)).toHaveValue(0.8);
      expect(
        within(r.dialog).getByRole("spinbutton", { name: t.annotateDialog.maxBoxes }),
      ).toHaveValue(3);
      r.unmount();
    }
  });

  it("记住的合并设置超过上限时保留最近使用的提供方", async () => {
    const old = (i: number) => `region:old-${i}`;
    storePrefs((p) => {
      p.mode = "items";
      p.region.provider = DINO;
    });
    const providers: Record<string, { related: boolean; iou: number }> = {};
    for (let i = 0; i < 64; i++) providers[old(i)] = { related: true, iou: 0.8 };
    providers[REGION] = { related: false, iou: 0.9 };
    storeMerge({ v: 1, providers });
    const { dialog, user } = await openDialog({ seedRemote: true }, addDino);
    await user.click(related(dialog));
    await waitFor(() => {
      const saved = Object.keys(storedMerge().providers);
      expect(saved).toHaveLength(64);
      expect(saved.slice(-2)).toEqual([REGION, DINO]);
      expect(saved).not.toContain(old(0));
      expect(saved).not.toContain(old(1));
    });
  });
});

describe("运行标注 · 弹窗", () => {
  it("模式切换：← → Home End 移动并选中；Esc 关闭后焦点回到触发按钮", async () => {
    const { dialog, user, trigger } = await openDialog({ seedRemote: true });
    expect(tab(dialog, "tags")).toHaveFocus();
    await user.keyboard("{ArrowRight}");
    expect(tab(dialog, "nl")).toHaveAttribute("aria-selected", "true");
    expect(tab(dialog, "nl")).toHaveFocus();
    expect(within(dialog).getByRole("tabpanel")).toHaveAccessibleName(
      new RegExp(`^${t.annotateDialog.modes.nl}`),
    );
    await user.keyboard("{End}");
    expect(tab(dialog, "items")).toHaveAttribute("aria-selected", "true");
    await user.keyboard("{ArrowRight}");
    expect(tab(dialog, "full")).toHaveAttribute("aria-selected", "true");
    await user.keyboard("{ArrowLeft}{Home}");
    expect(tab(dialog, "full")).toHaveFocus();
    // 只有选中的模式在 Tab 顺序中
    expect(tab(dialog, "tags")).toHaveAttribute("tabindex", "-1");
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: t.annotateDialog.title(2) })).toBeNull();
    expect(trigger).toHaveFocus();
    expect(JSON.parse(localStorage.getItem(ANNOTATE_PREFS_KEY) ?? "null")?.mode).toBe("full");
  });

  it("本机记住的值：版本不同或结构不合法时回到默认；记住的提供方已不存在时回到第一个可用的", async () => {
    // 其它版本的值（结构相同）不读
    localStorage.setItem(
      ANNOTATE_PREFS_KEY,
      JSON.stringify({ ...defaultAnnotatePrefs(), v: 3, mode: "nl" }),
    );
    const first = await openDialog({ seedRemote: true });
    expect(tab(first.dialog, "tags")).toHaveAttribute("aria-selected", "true");
    first.unmount();

    storePrefs((p) => {
      p.mode = "nl";
      p.description.provider = "llm:gone/model";
      p.description.maxTerms = 12;
      p.description.otherGeneral = true;
    });
    const { dialog } = await openDialog({ seedRemote: true });
    expect(tab(dialog, "nl")).toHaveAttribute("aria-selected", "true");
    expect(
      within(dialog).getByRole("combobox", { name: t.annotateDialog.provider }),
    ).toHaveTextContent("hub-remote · aster/chat-70b");
    expect(within(dialog).getByRole("spinbutton", { name: t.annotateDialog.maxTerms })).toHaveValue(
      12,
    );
    expect(
      within(dialog).getByRole("checkbox", { name: t.annotateDialog.refs.otherGeneral }),
    ).toBeChecked();
  });

  it("单图视图中打开：标题为资源名，对象为这一张", async () => {
    const { db, router } = renderApp("/library", { seedJobs: false });
    const grid = await screen.findByRole("listbox", { name: t.library.gridLabel });
    await waitFor(() => expect(within(grid).getAllByRole("option").length).toBeGreaterThan(10));
    const card = within(grid).getAllByRole("option")[2] as HTMLElement;
    const id = card.dataset.assetId as string;
    const title = db.getAsset(id).title;
    const user = userEvent.setup();
    await act(() => router.navigate(`/library?asset=${id}`));
    const viewer = await screen.findByRole("dialog", { name: title });
    const open = await within(viewer).findByRole("button", { name: t.selection.runAnnotate });
    await user.click(open);
    const dialog = await screen.findByRole("dialog", { name: t.annotateDialog.titleOne(title) });
    await within(dialog).findByRole("tablist");
    expect(estimate(dialog)).toHaveTextContent(`${t.annotateDialog.estimateKind.local}1`);
    const rec = recordRequests();
    await user.click(runButton(dialog));
    await screen.findByText(t.annotateDialog.started(1));
    rec.stop();
    const body = rec.requests.find((r) => r.path === "/api/annotate")?.body as AnnotateRequest;
    expect(body.selection).toEqual({ kind: "ids", ids: [id] });
    // 弹窗关闭后焦点回到单图视图中的按钮
    expect(open).toHaveFocus();
  });

  it("「自动填充：…」打开设置的自动填充来源", async () => {
    const { dialog, user } = await openDialog();
    await user.click(
      within(dialog).getAllByRole("button", {
        name: new RegExp(t.annotateDialog.autofill("builtin:wd14")),
      })[0] as HTMLElement,
    );
    await expectSettings("autofill");
    act(() => ui.closeSettings());
  });
});

describe("运行标注 · 画面描述的提示词", () => {
  const BUILTIN = "builtin:acquire.description";
  const presetSelect = (dialog: HTMLElement) =>
    within(dialog).getByRole("combobox", {
      name: t.annotateDialog.promptPreset,
    }) as HTMLSelectElement;
  const versionSelect = (dialog: HTMLElement) =>
    within(dialog).getByRole("combobox", {
      name: t.annotateDialog.promptVersion,
    }) as HTMLSelectElement;
  const descriptionRun = (rec: ReturnType<typeof recordRequests>) =>
    (rec.requests.find((r) => r.path === "/api/annotate")?.body as AnnotateRequest | undefined)
      ?.runs[0];

  it("默认为内置预设、跟随最新（提交时省略）；选择预设与固定的版本后提交带 prompt，并按提供方记住", async () => {
    storePrefs((p) => {
      p.mode = "nl";
    });
    const { db, dialog, user } = await openDialog({ seedRemote: true });
    const user1 = db.prompts.list(null).find((p) => !p.builtin);
    if (!user1) throw new Error("no seeded preset");
    expect(presetSelect(dialog).value).toBe(BUILTIN);
    // 内置预设只有一个版本：版本不可选
    expect(versionSelect(dialog)).toBeDisabled();
    expect(
      within(presetSelect(dialog))
        .getAllByRole("option")
        .map((o) => o.textContent),
    ).toEqual([t.annotateDialog.promptBuiltin("默认"), "详细描述"]);

    await user.selectOptions(presetSelect(dialog), user1.preset_id);
    expect(versionSelect(dialog)).toBeEnabled();
    expect(
      within(versionSelect(dialog))
        .getAllByRole("option")
        .map((o) => o.textContent),
    ).toEqual([t.annotateDialog.promptLatest(3), "v3", "v2", "v1"]);
    await user.selectOptions(versionSelect(dialog), "2");
    const rec = recordRequests();
    await user.click(runButton(dialog));
    await screen.findByText(t.annotateDialog.started(2));
    rec.stop();
    expect(descriptionRun(rec)).toMatchObject({
      type: "description",
      provider: HUB,
      prompt: { preset: user1.preset_id, version: 2 },
    });
    expect(
      JSON.parse(localStorage.getItem(ANNOTATE_PREFS_KEY) ?? "null").description.prompts,
    ).toEqual({ [HUB]: { preset: user1.preset_id, version: 2 } });
  });

  it("换提供方时换成该提供方记住的提示词；记住的预设已不存在时回到内置预设，提交时省略 prompt", async () => {
    storePrefs((p) => {
      p.mode = "nl";
      p.description.provider = VLM;
      p.description.prompts = {
        [VLM]: { preset: "01JZZZZZZZZZZZZZZZZZZZZZZZ", version: 1 },
        [HUB]: { preset: BUILTIN, version: null },
      };
    });
    const { db, dialog, user } = await openDialog({ seedRemote: true });
    const seeded = db.prompts.list(null).find((p) => !p.builtin);
    if (!seeded) throw new Error("no seeded preset");
    expect(presetSelect(dialog).value).toBe(BUILTIN);
    await user.selectOptions(presetSelect(dialog), seeded.preset_id);
    expect(versionSelect(dialog).value).toBe("");

    // 换到 HUB：它记住的是内置预设
    const picker = within(dialog).getByRole("combobox", { name: t.annotateDialog.provider });
    await user.click(picker);
    await user.click(
      within(within(dialog).getByRole("listbox")).getByRole("option", { name: /aster\/chat-70b/ }),
    );
    expect(presetSelect(dialog).value).toBe(BUILTIN);
    // 换回 VLM：刚才的选择
    await user.click(picker);
    await user.click(
      within(within(dialog).getByRole("listbox")).getByRole("option", { name: /vision-7b/ }),
    );
    expect(presetSelect(dialog).value).toBe(seeded.preset_id);

    // 所选的预设在别处被删除：回到内置预设，提交时省略 prompt
    act(() => db.prompts.delete(seeded.preset_id));
    await waitFor(() => expect(presetSelect(dialog).value).toBe(BUILTIN));
    const rec = recordRequests();
    await user.click(runButton(dialog));
    await screen.findByText(t.annotateDialog.started(2));
    rec.stop();
    const run = descriptionRun(rec);
    expect(run).toMatchObject({ type: "description", provider: VLM });
    expect(run && "prompt" in run).toBe(false);
  });

  it("本机记住的值从 v1 迁移：参数保留，提示词为内置预设；保存时写 v2 并删去 v1", async () => {
    const v1 = { ...defaultAnnotatePrefs(), v: 1, mode: "nl" } as Record<string, unknown>;
    const { prompts: _prompts, ...description } = defaultAnnotatePrefs().description;
    v1.description = { ...description, maxTerms: 12 };
    localStorage.setItem(ANNOTATE_PREFS_V1_KEY, JSON.stringify(v1));
    const { dialog } = await openDialog({ seedRemote: true });
    expect(tab(dialog, "nl")).toHaveAttribute("aria-selected", "true");
    expect(within(dialog).getByRole("spinbutton", { name: t.annotateDialog.maxTerms })).toHaveValue(
      12,
    );
    expect(presetSelect(dialog).value).toBe(BUILTIN);
    await waitFor(() => expect(localStorage.getItem(ANNOTATE_PREFS_V1_KEY)).toBeNull());
    expect(JSON.parse(localStorage.getItem(ANNOTATE_PREFS_KEY) ?? "null")).toMatchObject({
      v: 2,
      mode: "nl",
      description: { maxTerms: 12, prompts: {} },
    });
  });

  it("「管理」打开设置 · LLM 提示词并定位到所选的预设；提交时预设刚被删除（400）：提示、刷新列表并回到内置预设", async () => {
    storePrefs((p) => {
      p.mode = "nl";
    });
    const { db, dialog, user } = await openDialog({ seedRemote: true });
    const seeded = db.prompts.list(null).find((p) => !p.builtin);
    if (!seeded) throw new Error("no seeded preset");
    await user.selectOptions(presetSelect(dialog), seeded.preset_id);
    await user.click(
      within(dialog).getByRole("button", { name: t.annotateDialog.managePromptsLabel }),
    );
    const settings = await screen.findByRole("dialog", { name: t.settings.sections.prompts });
    const item = await within(settings).findByRole("button", { name: /详细描述/ });
    expect(item).toHaveAttribute("aria-current", "true");
    act(() => ui.closeSettings());

    // 提交的同时预设被删除（列表还没刷新）：服务端 400 指向 runs[0].prompt
    server.use(
      http.post(
        "*/api/annotate",
        () => {
          db.prompts.delete(seeded.preset_id);
        },
        { once: true },
      ),
    );
    const rec = recordRequests();
    await user.click(runButton(dialog));
    await screen.findByText(t.annotateDialog.promptGone);
    expect(screen.getByRole("dialog", { name: t.annotateDialog.title(2) })).toBeInTheDocument();
    // 列表刷新：预设已不在，选择回到内置预设
    await waitFor(() =>
      expect(
        within(presetSelect(dialog))
          .getAllByRole("option")
          .map((o) => (o as HTMLOptionElement).value),
      ).toEqual([BUILTIN]),
    );
    expect(presetSelect(dialog).value).toBe(BUILTIN);
    // 再次提交：省略 prompt
    await user.click(runButton(dialog));
    await screen.findByText(t.annotateDialog.started(2));
    rec.stop();
    const runs = rec.requests
      .filter((r) => r.path === "/api/annotate")
      .map((r) => (r.body as AnnotateRequest).runs[0]);
    expect(runs).toHaveLength(2);
    expect(runs[0]).toMatchObject({ prompt: { preset: seeded.preset_id, version: null } });
    expect(runs[1] && "prompt" in runs[1]).toBe(false);
  });

  it("提示词预设读取失败：弹窗照常可用，画面描述只提供内置预设并说明；其它模式不受影响；记住的选择不清除", async () => {
    const remembered = { preset: "01JZZZZZZZZZZZZZZZZZZZZZZZ", version: 2 };
    storePrefs((p) => {
      p.mode = "tags";
      p.description.provider = VLM;
      p.description.prompts = { [VLM]: remembered };
    });
    const { dialog, user } = await openDialog({ seedRemote: true }, () =>
      server.use(
        http.get("*/api/prompts", () =>
          HttpResponse.json({ error: { code: "internal", message: "boom" } }, { status: 500 }),
        ),
      ),
    );
    // 画面词条：与平常一样
    expect(tab(dialog, "tags")).toHaveAttribute("aria-selected", "true");
    expect(within(dialog).queryByText(t.annotateDialog.promptsLoadFailed)).toBeNull();
    expect(runButton(dialog)).toBeEnabled();

    // 画面描述：只有内置预设，提示词一行说明读取失败
    await user.click(tab(dialog, "nl"));
    expect(
      within(presetSelect(dialog))
        .getAllByRole("option")
        .map((o) => [(o as HTMLOptionElement).value, o.textContent]),
    ).toEqual([[BUILTIN, t.annotateDialog.promptBuiltin("默认")]]);
    expect(within(dialog).getByText(t.annotateDialog.promptsLoadFailed)).toBeInTheDocument();
    const rec = recordRequests();
    await user.click(runButton(dialog));
    await screen.findByText(t.annotateDialog.started(2));
    rec.stop();
    const run = descriptionRun(rec);
    expect(run).toMatchObject({ type: "description", provider: VLM });
    expect(run && "prompt" in run).toBe(false);
    expect(
      JSON.parse(localStorage.getItem(ANNOTATE_PREFS_KEY) ?? "null").description.prompts,
    ).toEqual({ [VLM]: remembered });
  });

  it("记住的提示词超过上限时保留最近使用的提供方", async () => {
    const old = (i: number) => `llm:old-${i}/m`;
    storePrefs((p) => {
      p.mode = "nl";
      p.description.provider = VLM;
      const prompts: Record<string, PromptRef> = {};
      for (let i = 0; i < 64; i++) prompts[old(i)] = { preset: BUILTIN, version: null };
      prompts[HUB] = { preset: BUILTIN, version: null };
      p.description.prompts = prompts;
    });
    const { db, dialog, user } = await openDialog({ seedRemote: true });
    const seeded = db.prompts.list(null).find((p) => !p.builtin);
    if (!seeded) throw new Error("no seeded preset");
    await user.selectOptions(presetSelect(dialog), seeded.preset_id);
    await waitFor(() => {
      const saved = Object.keys(
        JSON.parse(localStorage.getItem(ANNOTATE_PREFS_KEY) ?? "null").description.prompts,
      );
      expect(saved).toHaveLength(64);
      expect(saved.slice(-2)).toEqual([HUB, VLM]);
      expect(saved).not.toContain(old(0));
      expect(saved).not.toContain(old(1));
    });
  });
});
