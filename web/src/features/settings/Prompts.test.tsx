// 设置 · LLM 提示词：内置预设只读、另存为新预设、保存为新版本（相同的正文不产生新版本）、
// 以历史版本为基础编辑、改名与新建时的 409、删除（已在别处删除时同样成功）、未保存的修改（切换与关闭时确认，
// prompts.changed 不覆盖草稿）、保存期间继续输入、服务端拒绝正文时的说明。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { t } from "../../i18n/zh";
import type { MockDb } from "../../mocks/db";
import { server } from "../../mocks/node";
import { BUILTIN_DESCRIPTION_BODY } from "../../mocks/prompts";
import { ui } from "../../shell/uiStore";
import { recordRequests, renderApp } from "../../test/renderApp";

function seededPreset(db: MockDb) {
  const p = db.prompts.list(null).find((x) => !x.builtin);
  if (!p) throw new Error("no seeded preset");
  return p;
}

async function openPrompts(focus: string | null = null) {
  const r = renderApp("/library", { seedJobs: false });
  act(() => ui.openSettings("prompts", focus));
  const dialog = await screen.findByRole("dialog", { name: t.settings.sections.prompts });
  const list = await within(dialog).findByRole("navigation", { name: t.prompts.listLabel });
  await within(list).findByRole("button", { name: /详细描述/ });
  await within(dialog).findByRole("textbox", { name: t.prompts.body });
  return { ...r, dialog, list, user: userEvent.setup() };
}

const body = (dialog: HTMLElement) =>
  within(dialog).getByRole("textbox", { name: t.prompts.body }) as HTMLTextAreaElement;
const button = (dialog: HTMLElement, name: string) =>
  within(dialog).getByRole("button", { name }) as HTMLButtonElement;

describe("设置 · LLM 提示词", () => {
  it("内置预设只读：只能另存为新预设；新预设出现在列表中并选中，正文为内置的正文", async () => {
    const { dialog, list, user, db } = await openPrompts();
    // 默认选中内置预设：带锁，排在用途分组的最前
    const items = within(list).getAllByRole("button");
    expect(items[0]).toHaveAttribute("aria-current", "true");
    expect(within(items[0] as HTMLElement).getByRole("img")).toHaveAccessibleName(
      t.prompts.builtinReadonly,
    );
    await waitFor(() => expect(body(dialog).value).toBe(BUILTIN_DESCRIPTION_BODY));
    expect(body(dialog)).toHaveAttribute("readonly");
    expect(button(dialog, t.prompts.saveVersion)).toBeDisabled();
    expect(button(dialog, t.prompts.rename)).toBeDisabled();
    expect(button(dialog, t.prompts.delete)).toBeDisabled();
    // 输出约定只读显示
    expect(within(dialog).getByRole("group", { name: t.prompts.outputContract })).toHaveTextContent(
      '"nl"',
    );

    await user.click(button(dialog, t.prompts.saveAs));
    const nameDialog = await screen.findByRole("dialog", { name: t.prompts.saveAs });
    const input = within(nameDialog).getByRole("textbox", { name: t.prompts.name });
    expect(input).toHaveValue(t.prompts.copyName("默认"));
    await user.clear(input);
    await user.type(input, "  我的预设 ");
    const rec = recordRequests();
    await user.click(within(nameDialog).getByRole("button", { name: t.prompts.create }));
    await screen.findByText(t.prompts.created("我的预设"));
    rec.stop();
    expect(
      rec.requests.find((r) => r.method === "POST" && r.path === "/api/prompts")?.body,
    ).toEqual({
      purpose: "acquire.description",
      name: "我的预设",
      body: BUILTIN_DESCRIPTION_BODY,
    });
    const created = db.prompts.list(null).find((p) => p.name === "我的预设");
    expect(created).toBeDefined();
    // 新预设立即被选中（不会因为列表还在刷新而跳回内置预设）
    const item = await within(list).findByRole("button", { name: /我的预设/ });
    await waitFor(() => expect(item).toHaveAttribute("aria-current", "true"));
    expect(body(dialog)).not.toHaveAttribute("readonly");
    expect(button(dialog, t.prompts.rename)).toBeEnabled();
  });

  it("保存为新版本：只有正文与最新版本不同时可用；版本历史；以历史版本为基础编辑", async () => {
    const { dialog, list, user, db } = await openPrompts();
    const preset = seededPreset(db);
    await user.click(within(list).getByRole("button", { name: /详细描述/ }));
    const v3 = db.prompts.get(preset.preset_id).versions[0];
    await waitFor(() => expect(body(dialog).value).toBe(v3?.body));
    const save = button(dialog, t.prompts.saveVersion);
    expect(save).toBeDisabled();
    // 只差首尾空白：规范化之后与最新版本相同，不能保存
    await user.type(body(dialog), "   ");
    expect(save).toBeDisabled();
    await user.type(body(dialog), "{Backspace}{Backspace}{Backspace}\nMention the weather.");
    expect(within(dialog).getByText(t.prompts.dirty)).toBeInTheDocument();
    expect(save).toBeEnabled();
    await user.click(save);
    await screen.findByText(t.prompts.savedVersion(4));
    const versions = db.prompts.get(preset.preset_id).versions;
    expect(versions[0]?.body).toBe(`${v3?.body}\nMention the weather.`);
    await waitFor(() => expect(save).toBeDisabled());

    // 版本历史：最新在前；点开 v1 查看正文，以它为基础编辑
    const history = within(dialog).getByRole("region", { name: t.prompts.versions });
    const rows = within(history).getAllByRole("button", { name: /^查看 v/ });
    expect(rows.map((b) => b.getAttribute("aria-label"))).toEqual(
      [4, 3, 2, 1].map((v) => t.prompts.viewVersion(v)),
    );
    expect(rows[0]).toHaveTextContent(versions[0]?.sha256.slice(0, 8) ?? "?");
    await user.click(within(history).getByRole("button", { name: t.prompts.viewVersion(1) }));
    const v1 = versions.find((v) => v.version === 1);
    expect(history).toHaveTextContent(v1?.body.slice(0, 40) ?? "?");
    await user.click(within(history).getByRole("button", { name: t.prompts.editFrom }));
    expect(body(dialog).value).toBe(v1?.body);
    expect(within(dialog).getByText(t.prompts.basedOn(1))).toBeInTheDocument();
    await user.click(save);
    await screen.findByText(t.prompts.savedVersion(5));
    expect(db.prompts.get(preset.preset_id).versions[0]?.body).toBe(v1?.body);
  });

  it("服务端认为正文与最新版本相同（200）：提示没有产生新版本", async () => {
    const { dialog, list, user, db } = await openPrompts();
    const preset = seededPreset(db);
    await user.click(within(list).getByRole("button", { name: /详细描述/ }));
    await waitFor(() => expect(body(dialog)).not.toHaveAttribute("readonly"));
    server.use(
      http.post("*/api/prompts/:preset_id/versions", () =>
        HttpResponse.json(db.prompts.get(preset.preset_id), { status: 200 }),
      ),
    );
    await user.type(body(dialog), " x");
    await user.click(button(dialog, t.prompts.saveVersion));
    await screen.findByText(t.prompts.unchanged);
    expect(db.prompts.get(preset.preset_id).versions.length).toBe(3);
  });

  it("名称：新建与改名时同名为 409（含内置预设的名称），在对话框中说明；删除之后回到内置预设", async () => {
    const { dialog, list, user, db } = await openPrompts();
    const preset = seededPreset(db);
    await user.click(within(list).getByRole("button", { name: /详细描述/ }));
    await waitFor(() => expect(button(dialog, t.prompts.rename)).toBeEnabled());

    await user.click(button(dialog, t.prompts.rename));
    let nameDialog = await screen.findByRole("dialog", { name: t.prompts.rename });
    let input = within(nameDialog).getByRole("textbox", { name: t.prompts.name });
    await user.clear(input);
    await user.type(input, "默认{Enter}");
    expect(await within(nameDialog).findByRole("alert")).toHaveTextContent(t.prompts.nameTaken);
    expect(input).toHaveAttribute("aria-invalid", "true");
    await user.clear(input);
    await user.type(input, "雨天{Enter}");
    await screen.findByText(t.prompts.renamed("雨天"));
    expect(db.prompts.nameOf(preset.preset_id)).toBe("雨天");
    await within(list).findByRole("button", { name: /雨天/ });

    await user.click(button(dialog, t.prompts.saveAs));
    nameDialog = await screen.findByRole("dialog", { name: t.prompts.saveAs });
    input = within(nameDialog).getByRole("textbox", { name: t.prompts.name });
    await user.clear(input);
    await user.type(input, "雨天");
    await user.click(within(nameDialog).getByRole("button", { name: t.prompts.create }));
    expect(await within(nameDialog).findByRole("alert")).toHaveTextContent(t.prompts.nameTaken);
    await user.click(within(nameDialog).getByRole("button", { name: t.common.cancel }));

    await user.click(button(dialog, t.prompts.delete));
    const confirm = await screen.findByRole("dialog", { name: t.prompts.deleteTitle });
    await user.click(within(confirm).getByRole("button", { name: t.prompts.delete }));
    await screen.findByText(t.prompts.deletedToast("雨天"));
    await waitFor(() => expect(within(list).queryByRole("button", { name: /雨天/ })).toBeNull());
    expect(within(list).getAllByRole("button")[0]).toHaveAttribute("aria-current", "true");
    await waitFor(() => expect(body(dialog)).toHaveAttribute("readonly"));
  });

  it("未保存的修改：切换预设与关闭设置时确认；其它地方保存了新版本时草稿保留，并提示有更新的版本", async () => {
    const { dialog, list, user, db } = await openPrompts();
    const preset = seededPreset(db);
    await user.click(within(list).getByRole("button", { name: /详细描述/ }));
    await waitFor(() => expect(body(dialog)).not.toHaveAttribute("readonly"));
    await user.type(body(dialog), "\nDraft line.");
    const draft = body(dialog).value;

    // 切换预设：确认；取消时留在原处
    await user.click(within(list).getAllByRole("button")[0] as HTMLElement);
    let confirm = await screen.findByRole("dialog", { name: t.prompts.discardTitle });
    await user.click(within(confirm).getByRole("button", { name: t.common.cancel }));
    expect(body(dialog).value).toBe(draft);

    // 其它客户端保存了新版本：列表与详情刷新，编辑中的正文不被覆盖
    act(() => {
      db.prompts.saveVersion(preset.preset_id, { body: "Another body from elsewhere." });
    });
    await within(dialog).findByText(t.prompts.newer(4));
    expect(body(dialog).value).toBe(draft);

    // 关闭设置：确认放弃之后才关闭
    await user.click(within(dialog).getByRole("button", { name: t.common.close }));
    confirm = await screen.findByRole("dialog", { name: t.prompts.discardTitle });
    expect(screen.getByRole("dialog", { name: t.settings.sections.prompts })).toBeInTheDocument();
    await user.click(within(confirm).getByRole("button", { name: t.prompts.discard }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.settings.sections.prompts })).toBeNull(),
    );
    // 草稿已放弃，没有保存
    expect(db.prompts.get(preset.preset_id).versions.length).toBe(4);
  });

  it("从其它地方定位到某个预设打开（标注弹窗的「管理」）", async () => {
    const r = renderApp("/library", { seedJobs: false });
    const preset = seededPreset(r.db);
    act(() => ui.openSettings("prompts", preset.preset_id));
    const dialog = await screen.findByRole("dialog", { name: t.settings.sections.prompts });
    const list = await within(dialog).findByRole("navigation", { name: t.prompts.listLabel });
    const item = await within(list).findByRole("button", { name: /详细描述/ });
    expect(item).toHaveAttribute("aria-current", "true");
    expect(within(list).getAllByRole("button")[0]).not.toHaveAttribute("aria-current");
    await waitFor(() => expect(body(dialog)).not.toHaveAttribute("readonly"));
    expect(body(dialog).value).toBe(r.db.prompts.get(preset.preset_id).versions[0]?.body);
    expect(within(dialog).getByRole("heading", { name: preset.name })).toBeInTheDocument();
  });

  it("保存期间继续输入：保存的是发出时的正文，之后的输入保留，基于刚保存的版本", async () => {
    const { dialog, list, user, db } = await openPrompts();
    const preset = seededPreset(db);
    await user.click(within(list).getByRole("button", { name: /详细描述/ }));
    const v3 = db.prompts.get(preset.preset_id).versions[0]?.body ?? "";
    await waitFor(() => expect(body(dialog).value).toBe(v3));
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    // 先挂起，放行之后交给默认的处理
    server.use(
      http.post("*/api/prompts/:preset_id/versions", async () => {
        await gate;
      }),
    );
    await user.type(body(dialog), "\nFirst.");
    await user.click(button(dialog, t.prompts.saveVersion));
    await waitFor(() => expect(button(dialog, t.prompts.saveVersion)).toBeDisabled());
    await user.type(body(dialog), "\nSecond.");
    act(() => release());
    await screen.findByText(t.prompts.savedVersion(4));
    expect(db.prompts.get(preset.preset_id).versions[0]?.body).toBe(`${v3}\nFirst.`);
    expect(body(dialog).value).toBe(`${v3}\nFirst.\nSecond.`);
    await waitFor(() => expect(button(dialog, t.prompts.saveVersion)).toBeEnabled());
    expect(within(dialog).getByText(t.prompts.dirty)).toBeInTheDocument();
    expect(within(dialog).queryByText(t.prompts.newer(4))).toBeNull();
    await user.click(button(dialog, t.prompts.saveVersion));
    await screen.findByText(t.prompts.savedVersion(5));
    expect(db.prompts.get(preset.preset_id).versions[0]?.body).toBe(`${v3}\nFirst.\nSecond.`);
  });

  it("服务端拒绝正文（400，path 为 body）而本地判断不出原因：显示服务端的消息", async () => {
    const { dialog, list, user } = await openPrompts();
    await user.click(within(list).getByRole("button", { name: /详细描述/ }));
    await waitFor(() => expect(body(dialog)).not.toHaveAttribute("readonly"));
    server.use(
      http.post("*/api/prompts/:preset_id/versions", () =>
        HttpResponse.json(
          {
            error: {
              code: "invalid_request",
              message: "body has a byte order mark",
              details: { path: "body" },
            },
          },
          { status: 400 },
        ),
      ),
    );
    await user.type(body(dialog), "\nMore.");
    await user.click(button(dialog, t.prompts.saveVersion));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      t.prompts.bodyRejected("body has a byte order mark"),
    );
    expect(body(dialog)).toHaveAttribute("aria-invalid", "true");
  });

  it("删除时预设已在别处被删除（404）：同样算删除成功，回到内置预设", async () => {
    const { dialog, list, user, db } = await openPrompts();
    const preset = seededPreset(db);
    await user.click(within(list).getByRole("button", { name: /详细描述/ }));
    await waitFor(() => expect(button(dialog, t.prompts.delete)).toBeEnabled());
    server.use(
      http.delete("*/api/prompts/:preset_id", () =>
        HttpResponse.json(
          { error: { code: "not_found", message: "preset not found" } },
          { status: 404 },
        ),
      ),
    );
    await user.click(button(dialog, t.prompts.delete));
    const confirm = await screen.findByRole("dialog", { name: t.prompts.deleteTitle });
    await user.click(within(confirm).getByRole("button", { name: t.prompts.delete }));
    await screen.findByText(t.prompts.deletedToast(preset.name));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.prompts.deleteTitle })).toBeNull(),
    );
    expect(within(list).getAllByRole("button")[0]).toHaveAttribute("aria-current", "true");
  });
});
