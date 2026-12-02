// 设置：LLM 提供方、区域提供方、凭据与自动填充来源（nl、items）。
// mock 的远程接口有延迟（保存 40 ms，列出模型与测试 120 ms），测试按真实的先后顺序等待。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { LlmProviderInput } from "../../api/types";
import { t } from "../../i18n/zh";
import { type SettingsSection, ui } from "../../shell/uiStore";
import { recordRequests, renderApp } from "../../test/renderApp";

async function openSection(section: SettingsSection, seedRemote = true) {
  const r = renderApp("/library", { seedRemote });
  act(() => ui.openSettings(section));
  const dialog = await screen.findByRole("dialog");
  return { ...r, dialog, user: userEvent.setup() };
}

async function enterProvider(
  dialog: HTMLElement,
  user: ReturnType<typeof userEvent.setup>,
  name: string,
) {
  await user.click(await within(dialog).findByRole("button", { name: t.providers.edit(name) }));
  await waitFor(() =>
    expect(within(dialog).getByRole("heading", { level: 3 })).toHaveTextContent(name),
  );
}

function modelRow(dialog: HTMLElement, model: string): HTMLElement {
  return within(dialog).getByRole("checkbox", { name: model }).closest("li") as HTMLElement;
}

function navButton(dialog: HTMLElement, section: SettingsSection): HTMLElement {
  const nav = within(dialog).getByRole("navigation");
  return within(nav)
    .getAllByRole("button")
    .find((b) => b.textContent?.startsWith(t.settings.sections[section])) as HTMLElement;
}

describe("设置 · LLM 提供方", () => {
  it("表格：名称、协议、base_url、模型数与状态；凭据缺失为文字并在分区上标出", async () => {
    const { dialog } = await openSection("llm");
    const table = await within(dialog).findByRole("table");
    await waitFor(() => expect(within(table).getAllByRole("row")).toHaveLength(5));
    const row = (name: string) => within(table).getByText(name).closest("tr") as HTMLElement;
    expect(row("hub-remote")).toHaveTextContent(t.providers.protocol.openai);
    expect(row("hub-remote")).toHaveTextContent("https://hub.example.net/v1");
    expect(row("hub-remote")).toHaveTextContent(t.providers.modelCount(3));
    expect(row("hub-remote")).not.toHaveTextContent(t.providers.credentialMissing);
    expect(row("lab-remote")).toHaveTextContent(t.providers.credentialMissing);
    expect(row("vlm-local")).toHaveTextContent(t.providers.modelCount(2));
    await waitFor(() =>
      expect(navButton(dialog, "llm")).toHaveTextContent(t.settings.sectionAttention),
    );
    expect(navButton(dialog, "regions")).not.toHaveTextContent(t.settings.sectionAttention);
  });

  it("子页：获取模型列表后分组与筛选，勾选即启用（整体替换的 PUT），焦点留在该模型上", async () => {
    const { dialog, user, db } = await openSection("llm");
    await enterProvider(dialog, user, "hub-remote");
    expect(
      within(dialog).getByRole("button", { name: t.providers.back(t.settings.sections.llm) }),
    ).toHaveFocus();
    expect(within(dialog).getByRole("group", { name: t.providers.enabledCount(3) })).toBeVisible();
    // 获取前没有「未启用」分组
    expect(within(dialog).queryByRole("group", { name: /^未启用/ })).toBeNull();
    const fetch = within(dialog).getByRole("button", { name: t.providers.fetchModels });
    await user.click(fetch);
    expect(fetch).toBeDisabled();
    const listed = await within(dialog).findByRole("group", {
      name: t.providers.disabledCount(115),
    });
    expect(fetch).toBeEnabled();
    expect(within(dialog).getByText(/^118 个 · \d\d:\d\d:\d\d$/)).toBeVisible();
    const filter = within(dialog).getByRole("textbox", { name: t.providers.filterLabel });
    expect(filter).toHaveAttribute("placeholder", t.providers.filter(118));

    // 筛选：两个分组都只显示匹配的模型，分组的数目随之变化
    await user.type(filter, "chat-8");
    expect(listed).toHaveAccessibleName(t.providers.disabledCount(1));
    expect(
      within(listed)
        .getAllByRole("checkbox")
        .map((c) => c.dataset.modelId),
    ).toEqual(["aster/chat-8b"]);
    const enabled = within(dialog).getByRole("group", { name: t.providers.enabledCount(0) });
    expect(within(enabled).queryAllByRole("checkbox")).toHaveLength(0);

    const rec = recordRequests();
    const box = within(listed).getByRole("checkbox", { name: "aster/chat-8b" });
    await user.click(box);
    // 保存期间显示勾选后的状态
    expect(box).toBeChecked();
    expect(box).toHaveAttribute("aria-disabled", "true");
    await waitFor(() => expect(enabled).toHaveAccessibleName(t.providers.enabledCount(1)));
    rec.stop();
    const moved = within(enabled).getByRole("checkbox", { name: "aster/chat-8b" });
    await waitFor(() => expect(moved).toHaveFocus());
    const puts = rec.requests.filter((r) => r.method === "PUT");
    expect(puts.map((r) => r.path)).toEqual(["/api/llm/providers/hub-remote"]);
    const body = puts[0]?.body as LlmProviderInput;
    expect(body.base_url).toBe("https://hub.example.net/v1");
    expect(body.credential).toBe("llm-remote");
    expect(body.models?.map((m) => [m.key, m.model])).toEqual([
      ["aster-chat-70b", "aster/chat-70b"],
      ["aster-vision-l", "aster/vision-l"],
      ["aster-vision-s", "aster/vision-s"],
      [undefined, "aster/chat-8b"],
    ]);
    expect(
      db.remote
        .listLlm()
        .find((p) => p.name === "hub-remote")
        ?.models.map((m) => m.key),
    ).toContain("aster-chat-8b");
    expect(listed).toHaveAccessibleName(t.providers.disabledCount(0));
    expect(within(dialog).getByText(t.providers.enabledCount(4))).toBeVisible();
    await user.clear(filter);
    expect(listed).toHaveAccessibleName(t.providers.disabledCount(114));
  });

  it("连续勾选：同一提供方的保存依次执行，每次都基于上一次保存的结果", async () => {
    const { dialog, user, db } = await openSection("llm");
    await enterProvider(dialog, user, "vlm-local");
    await user.click(within(dialog).getByRole("button", { name: t.providers.fetchModels }));
    const listed = await within(dialog).findByRole("group", {
      name: t.providers.disabledCount(3),
    });
    const rec = recordRequests();
    // 不等第一次保存完成就勾选第二个
    await user.click(within(listed).getByRole("checkbox", { name: "llama3:8b" }));
    await user.click(within(listed).getByRole("checkbox", { name: "nomic-embed" }));
    await waitFor(() =>
      expect(
        db.remote
          .listLlm()
          .find((p) => p.name === "vlm-local")
          ?.models.map((m) => m.model),
      ).toEqual(["llama3:8b", "nomic-embed", "qwen2.5vl:7b", "vision-7b"]),
    );
    rec.stop();
    const bodies = rec.requests
      .filter((r) => r.method === "PUT")
      .map((r) => (r.body as LlmProviderInput).models?.map((m) => m.model));
    expect(bodies).toEqual([
      ["qwen2.5vl:7b", "vision-7b", "llama3:8b"],
      ["llama3:8b", "qwen2.5vl:7b", "vision-7b", "nomic-embed"],
    ]);
    await waitFor(() =>
      expect(
        within(dialog).getByRole("group", { name: t.providers.enabledCount(4) }),
      ).toBeVisible(),
    );
  });

  it("键盘：↑ ↓ 在模型之间移动，→ ← 展开、收起参数；返回后焦点回到进入的那一行", async () => {
    const { dialog, user } = await openSection("llm");
    await enterProvider(dialog, user, "hub-remote");
    const first = within(dialog).getByRole("checkbox", { name: "aster/chat-70b" });
    first.focus();
    await user.keyboard("{ArrowDown}");
    expect(within(dialog).getByRole("checkbox", { name: "aster/vision-l" })).toHaveFocus();
    await user.keyboard("{ArrowRight}");
    expect(
      within(dialog).getByRole("button", { name: t.providers.expandParams("aster/vision-l") }),
    ).toHaveAttribute("aria-expanded", "true");
    expect(within(modelRow(dialog, "aster/vision-l")).getByLabelText(t.providers.key)).toHaveValue(
      "aster-vision-l",
    );
    await user.keyboard("{ArrowLeft}");
    expect(within(dialog).queryByLabelText(t.providers.key)).toBeNull();
    await user.click(
      within(dialog).getByRole("button", { name: t.providers.back(t.settings.sections.llm) }),
    );
    await waitFor(() =>
      expect(
        within(dialog).getByRole("button", { name: t.providers.edit("hub-remote") }),
      ).toHaveFocus(),
    );
  });

  it("按模型测试：视觉、JSON 与耗时；不支持图像时视觉未通过；表格状态取最近一次请求", async () => {
    const { dialog, user } = await openSection("llm");
    await enterProvider(dialog, user, "hub-remote");
    const chat = modelRow(dialog, "aster/chat-70b");
    expect(chat).toHaveTextContent(t.common.none);
    const testChat = within(chat).getByRole("button", {
      name: t.providers.testModel("aster/chat-70b"),
    });
    await user.click(testChat);
    expect(testChat).toBeDisabled();
    await waitFor(() =>
      expect(chat).toHaveTextContent(`${t.providers.vision}${t.providers.failed}`),
    );
    expect(chat).toHaveTextContent(`${t.providers.json}${t.common.none}`);

    await user.click(
      within(dialog).getByRole("button", { name: t.providers.back(t.settings.sections.llm) }),
    );
    const table = within(dialog).getByRole("table");
    const hub = within(table).getByText("hub-remote").closest("tr") as HTMLElement;
    expect(hub).toHaveTextContent(t.providers.llmError.vision_unsupported);
    expect(hub).toHaveTextContent("400");

    await enterProvider(dialog, user, "hub-remote");
    const vision = modelRow(dialog, "aster/vision-l");
    await user.click(
      within(vision).getByRole("button", { name: t.providers.testModel("aster/vision-l") }),
    );
    await waitFor(() => expect(vision).toHaveTextContent(`${t.providers.vision}${t.providers.ok}`));
    expect(vision).toHaveTextContent(`${t.providers.json}${t.providers.ok}`);
    expect(vision).toHaveTextContent(/\d+ ms/);
    // 另一个模型的结果仍在
    expect(modelRow(dialog, "aster/chat-70b")).toHaveTextContent(
      `${t.providers.vision}${t.providers.failed}`,
    );
    await user.click(
      within(dialog).getByRole("button", { name: t.providers.back(t.settings.sections.llm) }),
    );
    const hub2 = within(within(dialog).getByRole("table")).getByText("hub-remote").closest("tr");
    expect(hub2).toHaveTextContent(t.providers.ok);
    expect(hub2).toHaveTextContent(/\d+ ms/);
  });

  it("获取失败：模型区顶部的警示行（类别与时间），已启用的模型不受影响", async () => {
    const { dialog, user } = await openSection("llm");
    await enterProvider(dialog, user, "local-small");
    await user.click(within(dialog).getByRole("button", { name: t.providers.fetchModels }));
    const alert = await within(dialog).findByRole("alert");
    expect(alert).toHaveTextContent(t.providers.llmError.not_supported);
    expect(alert).toHaveTextContent("not_supported");
    expect(alert).toHaveTextContent(/\d\d:\d\d:\d\d/);
    expect(within(dialog).getByRole("checkbox", { name: "small-3b" })).toBeChecked();
    expect(within(dialog).queryByRole("group", { name: /^未启用/ })).toBeNull();
  });

  it("自动填充来源正在使用的模型：取消勾选与删除提供方都为 409，原因显示在行内与确认框中", async () => {
    const r = renderApp("/library", { seedRemote: true });
    r.db.patchSettings({ autofill: { nl: "llm:vlm-local/vision-7b" } });
    act(() => ui.openSettings("llm"));
    const dialog = await screen.findByRole("dialog");
    const user = userEvent.setup();
    await enterProvider(dialog, user, "vlm-local");
    const box = within(dialog).getByRole("checkbox", { name: "vision-7b" });
    await user.click(box);
    const row = modelRow(dialog, "vision-7b");
    expect(await within(row).findByRole("alert")).toHaveTextContent(
      t.providers.usedByAutofill(t.settings.autofillKind.nl),
    );
    expect(box).toBeChecked();
    expect(box).toHaveAttribute("aria-invalid", "true");
    expect(
      r.db.remote
        .listLlm()
        .find((p) => p.name === "vlm-local")
        ?.models.map((m) => m.key),
    ).toEqual(["qwen2.5vl-7b", "vision-7b"]);

    await user.click(within(dialog).getByRole("button", { name: t.providers.deleteProvider }));
    const confirm = await screen.findByRole("dialog", { name: t.providers.deleteProvider });
    await user.click(within(confirm).getByRole("button", { name: t.common.delete }));
    expect(await within(confirm).findByRole("alert")).toHaveTextContent(
      t.providers.usedByAutofill(t.settings.autofillKind.nl),
    );
    expect(r.db.remote.listLlm().some((p) => p.name === "vlm-local")).toBe(true);
  });

  it("模型参数：展开后修改立即保存；不合法的值显示在行内且不保存", async () => {
    const { dialog, user, db } = await openSection("llm");
    await enterProvider(dialog, user, "vlm-local");
    await user.click(
      within(dialog).getByRole("button", { name: t.providers.expandParams("vision-7b") }),
    );
    const row = modelRow(dialog, "vision-7b");
    const tokens = within(row).getByLabelText(t.providers.maxOutputTokens);
    expect(tokens).toHaveValue(4096);
    const rec = recordRequests();
    await user.clear(tokens);
    await user.type(tokens, "8192{Enter}");
    await waitFor(() =>
      expect(
        db.remote
          .listLlm()
          .find((p) => p.name === "vlm-local")
          ?.models.find((m) => m.key === "vision-7b")?.max_output_tokens,
      ).toBe(8192),
    );
    rec.stop();
    const body = rec.requests.find((x) => x.method === "PUT")?.body as LlmProviderInput;
    expect(body.models?.find((m) => m.key === "vision-7b")?.max_output_tokens).toBe(8192);
    expect(body.models?.find((m) => m.key === "qwen2.5vl-7b")?.max_output_tokens).toBe(4096);

    await user.selectOptions(within(row).getByLabelText(t.providers.jsonMode), "none");
    await waitFor(() =>
      expect(
        db.remote
          .listLlm()
          .find((p) => p.name === "vlm-local")
          ?.models.find((m) => m.key === "vision-7b")?.json_mode,
      ).toBe("none"),
    );

    await user.clear(tokens);
    await user.type(tokens, "100{Enter}");
    expect(await within(row).findByRole("alert")).toBeVisible();
    expect(tokens).toHaveValue(100);
    expect(
      db.remote
        .listLlm()
        .find((p) => p.name === "vlm-local")
        ?.models.find((m) => m.key === "vision-7b")?.max_output_tokens,
    ).toBe(8192);
  });

  it("换协议被拒（有模型的结构化输出不兼容）：原因显示在协议下，下拉回到原值", async () => {
    const { dialog, user, db } = await openSection("llm");
    await enterProvider(dialog, user, "local-small");
    await user.click(
      within(dialog).getByRole("button", { name: t.providers.expandParams("small-3b") }),
    );
    await user.selectOptions(
      within(modelRow(dialog, "small-3b")).getByLabelText(t.providers.jsonMode),
      "json_object",
    );
    const stored = () => db.remote.listLlm().find((p) => p.name === "local-small");
    await waitFor(() => expect(stored()?.models[0]?.json_mode).toBe("json_object"));

    const protocol = within(dialog).getByLabelText(t.providers.fields.protocol);
    const rec = recordRequests();
    await user.selectOptions(protocol, "anthropic");
    const alert = await within(dialog).findByRole("alert");
    rec.stop();
    expect(rec.requests.filter((r) => r.method === "PUT")).toHaveLength(1);
    expect(alert).toHaveTextContent(
      t.providers.jsonModeUnsupported(t.providers.protocol.anthropic, "small-3b", "json_object"),
    );
    expect(protocol).toHaveValue("openai");
    expect(protocol).toHaveAttribute("aria-invalid", "true");
    expect(protocol).toHaveAccessibleDescription(alert.textContent ?? "");
    expect(stored()?.protocol).toBe("openai");

    // 改回兼容的值之后再换：成功，原因消失
    await user.selectOptions(
      within(modelRow(dialog, "small-3b")).getByLabelText(t.providers.jsonMode),
      "json_schema",
    );
    await waitFor(() => expect(stored()?.models[0]?.json_mode).toBe("json_schema"));
    await user.selectOptions(protocol, "anthropic");
    await waitFor(() => expect(stored()?.protocol).toBe("anthropic"));
    await waitFor(() => expect(protocol).toHaveValue("anthropic"));
    expect(within(dialog).queryByRole("alert")).toBeNull();
    expect(protocol).not.toHaveAttribute("aria-invalid");
  });

  it("手动添加：列不出模型的端点也能启用；已启用的 id 不能重复添加", async () => {
    const { dialog, user, db } = await openSection("llm");
    await enterProvider(dialog, user, "local-small");
    const input = within(dialog).getByRole("textbox", { name: t.providers.manualAdd });
    const add = within(dialog).getByRole("button", { name: t.providers.addModel });
    expect(add).toBeDisabled();
    await user.type(input, "small-3b");
    expect(add).toBeDisabled();
    expect(input).toHaveAccessibleDescription(t.providers.alreadyEnabled);
    await user.clear(input);
    await user.type(input, "custom/model-x{Enter}");
    await waitFor(() =>
      expect(within(dialog).getByRole("checkbox", { name: "custom/model-x" })).toBeChecked(),
    );
    expect(input).toHaveValue("");
    expect(
      db.remote
        .listLlm()
        .find((p) => p.name === "local-small")
        ?.models.map((m) => [m.key, m.model]),
    ).toEqual([
      ["custom-model-x", "custom/model-x"],
      ["small-3b", "small-3b"],
    ]);
  });

  it("新建：校验名称（保留字、重复），「创建」后进入新提供方的子页；字段修改的 400 显示在字段下", async () => {
    const { dialog, user, db } = await openSection("llm");
    await user.click(await within(dialog).findByRole("button", { name: t.providers.add }));
    expect(within(dialog).getByRole("heading", { level: 3 })).toHaveTextContent(
      t.providers.newProvider,
    );
    expect(
      within(dialog).getByRole("button", { name: t.providers.back(t.settings.sections.llm) }),
    ).toHaveFocus();
    const name = within(dialog).getByLabelText(t.providers.fields.name);
    const url = within(dialog).getByLabelText(t.providers.fields.base_url);
    const create = within(dialog).getByRole("button", { name: t.providers.create });
    const rec = recordRequests();
    await user.type(name, "models");
    await user.type(url, "http://10.0.0.5:8000/v1");
    await user.click(create);
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      t.providers.invalid(t.providers.fields.name),
    );
    await user.clear(name);
    await user.type(name, "hub-remote");
    await user.click(create);
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(t.providers.nameTaken);
    expect(rec.requests.filter((r) => r.method === "PUT")).toHaveLength(0);

    await user.clear(name);
    await user.type(name, "new-llm");
    await user.click(create);
    await waitFor(() =>
      expect(within(dialog).getByRole("heading", { level: 3 })).toHaveTextContent("new-llm"),
    );
    rec.stop();
    expect(rec.requests.find((r) => r.method === "PUT")).toMatchObject({
      path: "/api/llm/providers/new-llm",
      body: {
        protocol: "openai",
        base_url: "http://10.0.0.5:8000/v1",
        credential: null,
        models: [],
      },
    });
    expect(db.remote.listLlm().some((p) => p.name === "new-llm")).toBe(true);

    const editUrl = within(dialog).getByLabelText(t.providers.fields.base_url);
    await user.clear(editUrl);
    await user.type(editUrl, "ftp://example.com{Enter}");
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      t.providers.invalid(t.providers.fields.base_url),
    );
    expect(editUrl).toHaveAttribute("aria-invalid", "true");
    expect(db.remote.listLlm().find((p) => p.name === "new-llm")?.base_url).toBe(
      "http://10.0.0.5:8000/v1",
    );
  });

  it("删除提供方：确认后回到表格，行与会话中的结果一起消失", async () => {
    const { dialog, user, db } = await openSection("llm");
    await enterProvider(dialog, user, "local-small");
    await user.click(within(dialog).getByRole("button", { name: t.providers.fetchModels }));
    await within(dialog).findByRole("alert");
    await user.click(within(dialog).getByRole("button", { name: t.providers.deleteProvider }));
    const confirm = await screen.findByRole("dialog", { name: t.providers.deleteProvider });
    await user.click(within(confirm).getByRole("button", { name: t.common.delete }));
    await waitFor(() => expect(within(dialog).getByRole("table")).toBeVisible());
    expect(within(dialog).queryByText("local-small")).toBeNull();
    expect(within(dialog).getByRole("button", { name: t.providers.add })).toHaveFocus();
    expect(db.remote.listLlm().some((p) => p.name === "local-small")).toBe(false);
  });
});

describe("设置 · 区域提供方", () => {
  it("测试后显示 /info（模型、适配器、查询上限），表格的模型与状态随之更新", async () => {
    const { dialog, user } = await openSection("regions");
    const table = await within(dialog).findByRole("table");
    const row = () => within(table).getByText("locate-local").closest("tr") as HTMLElement;
    await waitFor(() => expect(row()).toHaveTextContent("http://127.0.0.1:8100"));
    expect(row()).not.toHaveTextContent("LocateAnything-3B");
    await enterProvider(dialog, user, "locate-local");
    const test = within(dialog).getByRole("button", { name: t.providers.regionTest });
    await user.click(test);
    expect(test).toBeDisabled();
    const info = await within(dialog).findByText("LocateAnything-3B");
    const dl = info.closest("dl") as HTMLElement;
    expect(dl).toHaveTextContent("locate-anything-ref 0.1");
    expect(dl).toHaveTextContent(`${t.providers.regionInfo.max_queries}32`);
    await user.click(
      within(dialog).getByRole("button", { name: t.providers.back(t.settings.sections.regions) }),
    );
    const table2 = within(dialog).getByRole("table");
    const r2 = within(table2).getByText("locate-local").closest("tr") as HTMLElement;
    expect(r2).toHaveTextContent("LocateAnything-3B");
    expect(r2).toHaveTextContent(t.providers.ok);
    expect(navButton(dialog, "regions")).not.toHaveTextContent(t.settings.sectionAttention);
  });

  it("新建后测试：不是 descrit.region.v1 时显示类别，分区上标出", async () => {
    const { dialog, user, db } = await openSection("regions");
    await user.click(await within(dialog).findByRole("button", { name: t.providers.add }));
    await user.type(within(dialog).getByLabelText(t.providers.fields.name), "old-region");
    await user.type(
      within(dialog).getByLabelText(t.providers.fields.base_url),
      "http://legacy.example.com",
    );
    await user.click(within(dialog).getByRole("button", { name: t.providers.create }));
    await waitFor(() =>
      expect(within(dialog).getByRole("heading", { level: 3 })).toHaveTextContent("old-region"),
    );
    expect(db.remote.listRegion().map((p) => p.name)).toEqual(["locate-local", "old-region"]);
    await user.click(within(dialog).getByRole("button", { name: t.providers.regionTest }));
    const alert = await within(dialog).findByRole("alert");
    expect(alert).toHaveTextContent(t.providers.regionError.protocol_unsupported);
    expect(alert).toHaveTextContent("protocol_unsupported");
    await waitFor(() =>
      expect(navButton(dialog, "regions")).toHaveTextContent(t.settings.sectionAttention),
    );
  });
});

describe("设置 · 凭据", () => {
  it("只写：新建、替换只在请求体中带明文，明文不进缓存与浏览器存储；被引用的不能删除", async () => {
    const { dialog, user, queryClient } = await openSection("credentials");
    const table = await within(dialog).findByRole("table");
    const row = (name: string) => within(table).getByText(name).closest("tr") as HTMLElement;
    await waitFor(() => expect(row("llm-remote")).toHaveTextContent("LLM · hub-remote"));
    expect(
      within(row("llm-remote")).getByRole("button", { name: /^删除 llm-remote/ }),
    ).toBeDisabled();

    const rec = recordRequests();
    await user.click(within(dialog).getByRole("button", { name: t.credentials.add }));
    await user.type(within(dialog).getByRole("textbox", { name: t.credentials.name }), "new-key");
    const secret = within(dialog).getByLabelText(t.credentials.secret);
    // 密码输入框（读屏不读出明文），但不建议强密码、让密码管理器忽略
    expect(secret).toHaveAttribute("type", "password");
    expect(secret).toHaveAttribute("autocomplete", "off");
    expect(secret).toHaveAttribute("data-1p-ignore");
    expect(secret).toHaveAttribute("data-lpignore", "true");
    await user.type(secret, "s3cret-value-1");
    await user.click(within(dialog).getByRole("button", { name: t.credentials.save }));
    await waitFor(() => expect(within(table).getByText("new-key")).toBeVisible());
    expect(within(dialog).queryByLabelText(t.credentials.secret)).toBeNull();

    await user.click(within(row("region-key")).getByRole("button", { name: "替换 region-key" }));
    const replace = within(dialog).getByLabelText(`${t.credentials.secret} · region-key`);
    await user.type(replace, "s3cret-value-2{Enter}");
    await waitFor(() =>
      expect(within(dialog).queryByLabelText(`${t.credentials.secret} · region-key`)).toBeNull(),
    );
    rec.stop();
    const puts = rec.requests.filter((r) => r.method === "PUT");
    expect(puts.map((r) => [r.path, r.search, r.body])).toEqual([
      ["/api/credentials/new-key", "", { secret: "s3cret-value-1" }],
      ["/api/credentials/region-key", "", { secret: "s3cret-value-2" }],
    ]);
    const cached = JSON.stringify([
      queryClient
        .getQueryCache()
        .getAll()
        .map((q) => q.state.data),
      queryClient
        .getMutationCache()
        .getAll()
        .map((m) => m.state.variables),
    ]);
    for (const v of ["s3cret-value-1", "s3cret-value-2"]) {
      expect(cached).not.toContain(v);
      expect(JSON.stringify({ ...localStorage })).not.toContain(v);
      expect(JSON.stringify({ ...sessionStorage })).not.toContain(v);
      expect(document.body.innerHTML).not.toContain(v);
    }

    await user.click(within(row("new-key")).getByRole("button", { name: "删除 new-key" }));
    const confirm = await screen.findByRole("dialog", { name: t.credentials.deleteTitle });
    await user.click(within(confirm).getByRole("button", { name: t.common.delete }));
    await waitFor(() => expect(within(table).queryByText("new-key")).toBeNull());
  });

  it("提供方中的凭据：缺失时标出；「新建凭据…」在行内保存后，提供方恢复", async () => {
    const { dialog, user, db } = await openSection("llm");
    await enterProvider(dialog, user, "lab-remote");
    const select = within(dialog).getByLabelText(t.providers.fields.credential);
    await waitFor(() =>
      expect((select as HTMLSelectElement).selectedOptions[0]?.textContent).toBe(
        `lab-key · ${t.providers.credentialMissing}`,
      ),
    );
    expect(select).toHaveAttribute("aria-invalid", "true");
    await user.selectOptions(select, t.providers.newCredential);
    await user.type(within(dialog).getByRole("textbox", { name: t.credentials.name }), "lab-key");
    await user.type(within(dialog).getByLabelText(t.credentials.secret), "lab-secret{Enter}");
    await waitFor(() =>
      expect((select as HTMLSelectElement).selectedOptions[0]?.textContent).toBe("lab-key"),
    );
    expect(db.remote.listLlm().find((p) => p.name === "lab-remote")?.problem).toBeNull();
    await user.click(
      within(dialog).getByRole("button", { name: t.providers.back(t.settings.sections.llm) }),
    );
    const lab = within(within(dialog).getByRole("table")).getByText("lab-remote").closest("tr");
    await waitFor(() => expect(lab).not.toHaveTextContent(t.providers.credentialMissing));
    await waitFor(() =>
      expect(navButton(dialog, "llm")).not.toHaveTextContent(t.settings.sectionAttention),
    );
  });

  it("新建提供方时「新建凭据…」：行内输入不嵌套表单；Enter 只保存凭据，不提交提供方", async () => {
    const { dialog, user, db } = await openSection("regions");
    await user.click(await within(dialog).findByRole("button", { name: t.providers.add }));
    await user.type(within(dialog).getByLabelText(t.providers.fields.name), "edge-region");
    await user.type(
      within(dialog).getByLabelText(t.providers.fields.base_url),
      "http://10.0.0.9:8100",
    );
    const select = within(dialog).getByLabelText(t.providers.fields.credential);
    await user.selectOptions(select, t.providers.newCredential);
    expect(dialog.querySelector("form form")).toBeNull();
    const rec = recordRequests();
    await user.type(within(dialog).getByRole("textbox", { name: t.credentials.name }), "edge-key");
    await user.type(within(dialog).getByLabelText(t.credentials.secret), "edge-secret{Enter}");
    await waitFor(() => expect(select).toHaveValue("edge-key"));
    rec.stop();
    expect(rec.requests.filter((r) => r.method === "PUT").map((r) => r.path)).toEqual([
      "/api/credentials/edge-key",
    ]);
    expect(within(dialog).getByRole("heading", { level: 3 })).toHaveTextContent(
      t.providers.newProvider,
    );
    expect(db.remote.listRegion().some((x) => x.name === "edge-region")).toBe(false);
    // 提供方的「创建」照常提交外层表单
    await user.click(within(dialog).getByRole("button", { name: t.providers.create }));
    await waitFor(() =>
      expect(within(dialog).getByRole("heading", { level: 3 })).toHaveTextContent("edge-region"),
    );
    expect(db.remote.listRegion().find((x) => x.name === "edge-region")?.credential).toBe(
      "edge-key",
    );
  });
});

describe("设置 · 自动填充来源（nl、items）", () => {
  it("nl 的候选为启用的 LLM 模型（按提供方分组）；选定后显示状态行与门槛，门槛修改后 PATCH", async () => {
    const { dialog, user, db } = await openSection("autofill");
    const nl = await within(dialog).findByRole("combobox", { name: t.settings.autofillKind.nl });
    await waitFor(() => expect(within(nl).getAllByRole("option").length).toBeGreaterThan(1));
    expect(
      within(nl)
        .getAllByRole("group")
        .map((g) => g.getAttribute("label")),
    ).toEqual(["hub-remote", "lab-remote", "local-small", "vlm-local"]);
    expect(within(nl).getByRole("option", { name: "hub-remote · aster/vision-l" })).toHaveValue(
      "llm:hub-remote/aster-vision-l",
    );
    expect(
      within(nl).getByRole("option", {
        name: `lab-remote · lab-vision · ${t.providers.credentialMissing}`,
      }),
    ).toBeInTheDocument();
    expect(within(dialog).queryByText(t.settings.nlGateStatus)).toBeNull();

    const rec = recordRequests();
    await user.selectOptions(nl, "llm:hub-remote/aster-vision-l");
    expect(await within(dialog).findByText(t.settings.nlGateStatus)).toBeVisible();
    const min = within(dialog).getByLabelText(t.settings.nlGate.min_chars);
    expect(min).toHaveValue(db.settings().nl_gate.min_chars);
    await user.clear(min);
    await user.type(min, "25{Enter}");
    await waitFor(() => expect(db.settings().nl_gate.min_chars).toBe(25));
    rec.stop();
    expect(rec.requests.filter((r) => r.method === "PATCH").map((r) => r.body)).toEqual([
      { autofill: { nl: "llm:hub-remote/aster-vision-l" } },
      { nl_gate: { min_chars: 25 } },
    ]);

    const items = within(dialog).getByRole("combobox", { name: t.settings.autofillKind.items });
    expect(within(dialog).queryByText(t.settings.itemsReplaceNote)).toBeNull();
    await user.selectOptions(items, "region:locate-local");
    expect(await within(dialog).findByText(t.settings.itemsReplaceNote)).toBeVisible();
    await waitFor(() => expect(db.settings().autofill.items).toBe("region:locate-local"));
  });

  it("门槛不合法：错误显示在输入下，不保存", async () => {
    const r = renderApp("/library", { seedRemote: true });
    r.db.patchSettings({ autofill: { nl: "llm:hub-remote/aster-vision-l" } });
    act(() => ui.openSettings("autofill"));
    const dialog = await screen.findByRole("dialog");
    const user = userEvent.setup();
    const ratio = await within(dialog).findByLabelText(t.settings.nlGate.max_unaligned_ratio);
    const before = r.db.settings().nl_gate.max_unaligned_ratio;
    await user.clear(ratio);
    await user.type(ratio, "2{Enter}");
    expect(await within(dialog).findByRole("alert")).toBeVisible();
    expect(ratio).toHaveAttribute("aria-invalid", "true");
    expect(r.db.settings().nl_gate.max_unaligned_ratio).toBe(before);
  });
});
