// profile 编辑器的组件测试（F2）：规则的增删改、排序、开关与参数位置；本地校验；保存为新版本（整体提交）；
// 保存冲突（载入最新、基于最新保存）；服务端 400 details.pointer 的定位；预览用未保存的配置；
// profiles.changed：没有本地修改时换成新版本；版本历史只读查看。
// biome-ignore-all lint/suspicious/noTemplateCurlyInString: 参数引用 ${name} 是配置中的字面量
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import type { ProfileConfig, ProfileVersionCreate } from "../../api/types";
import { t } from "../../i18n/zh";
import type { MockDb } from "../../mocks/db";
import { server } from "../../mocks/node";
import { BASE_OPTS } from "../../test/annotate";
import { presetConfig, seedDataset } from "../../test/datasets";
import { recordRequests, renderApp } from "../../test/renderApp";

function setup(preset: "booru_tags" | "character_lora" = "booru_tags") {
  const app = renderApp("/library", BASE_OPTS);
  const p = presetConfig(app.db, preset);
  const profile = app.db.createProfile({ name: p.name, config: p.config });
  act(() => {
    void app.router.navigate(`/profiles/${profile.profile_id}`);
  });
  return { ...app, profile };
}

async function section(name: string) {
  const nav = await screen.findByRole("navigation", { name: t.profiles.title });
  await userEvent.setup().click(within(nav).getByRole("button", { name }));
  return screen.findByRole("region", { name });
}

async function addRule(region: HTMLElement, typeLabel: string) {
  const user = userEvent.setup();
  await user.selectOptions(
    within(region).getByRole("combobox", { name: t.profiles.rule.add }),
    typeLabel,
  );
  await user.click(within(region).getByRole("button", { name: t.profiles.rule.add }));
}

function savedBody(requests: { method: string; path: string; body: unknown }[]) {
  return requests.find((r) => r.method === "POST" && r.path.endsWith("/versions"))
    ?.body as ProfileVersionCreate;
}

function lastVersion(db: MockDb, id: string): ProfileConfig {
  return db.getProfile(id).config;
}

describe("profile 编辑器：规则", () => {
  it("增、改、排序、开关之后保存为新版本：请求为整份配置与 expected_version", async () => {
    const { db, profile } = setup();
    const region = await section(t.profiles.sections.delete);
    const user = userEvent.setup();
    await addRule(region, t.profiles.ruleType.category);
    await addRule(region, t.profiles.ruleType.terms);
    const rules = within(region).getByRole("list", { name: t.profiles.sections.delete });
    expect(within(rules).getAllByRole("listitem")).toHaveLength(2);
    // 词条规则为空：本地校验标出，不能保存
    expect(within(region).getByText(t.profiles.problem.empty)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: t.profiles.save })).toBeDisabled();
    await user.type(
      within(region).getByRole("combobox", { name: t.profiles.rule.addTerm }),
      "signature{Enter}",
    );
    expect(within(region).queryByText(t.profiles.problem.empty)).toBeNull();
    // 分类规则：加上 meta；规则 2 上移到第一；关掉原来的第一条（现在是第二条）
    const cards = within(rules).getAllByRole("listitem");
    await user.click(
      within(cards[0] as HTMLElement).getByRole("button", { name: t.terms.category.meta }),
    );
    await user.click(within(region).getByRole("button", { name: t.profiles.rule.moveUp(1) }));
    const moved = within(rules).getAllByRole("listitem");
    await user.click(
      within(moved[1] as HTMLElement).getByRole("checkbox", { name: t.profiles.rule.enabled }),
    );
    await user.type(
      within(moved[0] as HTMLElement).getByRole("textbox", { name: t.profiles.rule.label }),
      "签名",
    );
    expect(screen.getByText(t.profiles.dirty)).toBeInTheDocument();
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.profiles.save }));
    await waitFor(() => expect(db.getProfile(profile.profile_id).current_version).toBe(2));
    rec.stop();
    const body = savedBody(rec.requests);
    expect(body.expected_version).toBe(1);
    expect(body.config.delete).toEqual([
      { type: "terms", terms: ["signature"], expand_implied: true, enabled: true, label: "签名" },
      { type: "category", categories: ["artist", "meta"], enabled: false },
    ]);
    expect(await screen.findByText(t.profiles.saved(2))).toBeInTheDocument();
    expect(screen.getByText(t.profiles.version(2))).toBeInTheDocument();
    expect(screen.queryByText(t.profiles.dirty)).toBeNull();
    // 删除规则后放弃修改：回到 v2
    await user.click(within(region).getByRole("button", { name: t.profiles.rule.remove(0) }));
    expect(within(rules).getAllByRole("listitem")).toHaveLength(1);
    await user.click(screen.getByRole("button", { name: t.profiles.revert }));
    expect(within(rules).getAllByRole("listitem")).toHaveLength(2);
  });

  it("参数位置：新参数 → 常量插入预先填入 ${trigger}；实体规则只列 entity 参数；改名同时改引用", async () => {
    const { db, profile } = setup();
    const user = userEvent.setup();
    let region = await section(t.profiles.sections.params);
    await user.type(
      within(region).getByRole("textbox", { name: t.profiles.param.newName }),
      "trigger{Enter}",
    );
    await user.type(
      within(region).getByRole("textbox", { name: t.profiles.param.newName }),
      "chara{Enter}",
    );
    const chara = region.querySelector('[data-param="chara"]') as HTMLElement;
    await user.selectOptions(
      within(chara).getByRole("combobox", { name: t.profiles.param.type }),
      "entity",
    );
    await user.click(within(chara).getByRole("checkbox", { name: t.profiles.param.required }));
    region = await section(t.profiles.sections.insert);
    await addRule(region, t.profiles.insertType.constant);
    expect(region.querySelector('[data-chip="${trigger}"]')).not.toBeNull();
    // 参数选择器只列 string 参数
    const pick = within(region).getByRole("combobox", { name: t.profiles.rule.addParam });
    expect([...pick.querySelectorAll("option")].map((o) => o.textContent)).toEqual([
      t.profiles.rule.addParam,
      "${trigger}",
    ]);
    region = await section(t.profiles.sections.delete);
    await addRule(region, t.profiles.ruleType.entity_intrinsics);
    await user.click(within(region).getByRole("radio", { name: t.profiles.rule.listed }));
    expect(region.querySelector('[data-chip="${chara}"]')).not.toBeNull();
    // 改名：引用随之改变
    region = await section(t.profiles.sections.params);
    const name = within(region.querySelector('[data-param="trigger"]') as HTMLElement).getByRole(
      "textbox",
      {
        name: t.profiles.param.name,
      },
    );
    await user.clear(name);
    await user.type(name, "trig");
    await user.tab();
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.profiles.save }));
    await waitFor(() => expect(db.getProfile(profile.profile_id).current_version).toBe(2));
    rec.stop();
    const body = savedBody(rec.requests);
    expect(body.config.params).toEqual({
      trig: { type: "string", required: false },
      chara: { type: "entity", required: true },
    });
    expect(body.config.insert[0]).toMatchObject({
      type: "constant",
      tokens: ["${trig}"],
      position: "head",
    });
    expect(body.config.delete[0]).toMatchObject({
      type: "entity_intrinsics",
      entities: ["${chara}"],
    });
  });

  it("词条规则的补全：输入停止后请求 /api/terms，建议出现在列表中（评审 #7）", async () => {
    setup();
    const region = await section(t.profiles.sections.delete);
    await addRule(region, t.profiles.ruleType.terms);
    const input = within(region).getByRole("combobox", { name: t.profiles.rule.addTerm });
    const rec = recordRequests();
    await userEvent.setup().type(input, "hair");
    await waitFor(() =>
      expect(rec.requests.some((r) => r.path === "/api/terms" && r.search.includes("q=hair"))).toBe(
        true,
      ),
    );
    rec.stop();
    const listId = input.getAttribute("list") ?? "";
    await waitFor(() =>
      expect(document.getElementById(listId)?.querySelectorAll("option").length).toBeGreaterThan(0),
    );
    const names = [...(document.getElementById(listId)?.querySelectorAll("option") ?? [])].map(
      (o) => o.getAttribute("value") ?? "",
    );
    expect(names.every((n) => n.includes("hair"))).toBe(true);
  });

  it("规则编号按 1 起（显示与读屏一致）；排序后卡片里未提交的输入跟着规则走（稳定的 key）；常量 token 可以重复", async () => {
    setup();
    const region = await section(t.profiles.sections.delete);
    await addRule(region, t.profiles.ruleType.terms);
    await addRule(region, t.profiles.ruleType.entity_intrinsics);
    const rules = within(region).getByRole("list", { name: t.profiles.sections.delete });
    const cards = within(rules).getAllByRole("listitem");
    expect(within(cards[0] as HTMLElement).getByText(t.profiles.rule.index(0))).toHaveTextContent(
      "#1",
    );
    expect(
      within(cards[1] as HTMLElement).getByRole("img", { name: t.profiles.rule.drag(1) }),
    ).toBeInTheDocument();
    const user = userEvent.setup();
    // 第二条规则（实体）的实体搜索框中有还没有选择的输入（卡片的本地状态）
    await user.click(
      within(cards[1] as HTMLElement).getByRole("radio", { name: t.profiles.rule.listed }),
    );
    await user.type(
      within(cards[1] as HTMLElement).getByRole("combobox", { name: t.profiles.rule.addEntity }),
      "zzz",
    );
    await user.click(within(region).getByRole("button", { name: t.profiles.rule.moveUp(1) }));
    const moved = within(rules).getAllByRole("listitem");
    expect(
      within(moved[0] as HTMLElement).getByRole("combobox", { name: t.profiles.rule.addEntity }),
    ).toHaveValue("zzz");
    expect(
      within(moved[1] as HTMLElement).queryByRole("combobox", { name: t.profiles.rule.addEntity }),
    ).toBeNull();
    // 常量 token 可以重复（契约没有 uniqueItems）
    const insert = await section(t.profiles.sections.insert);
    await addRule(insert, t.profiles.insertType.constant);
    const token = within(insert).getByRole("textbox", { name: t.profiles.rule.addToken });
    await user.type(token, "x{Enter}");
    await user.type(token, "x{Enter}");
    expect(insert.querySelectorAll('[data-chip="x"]')).toHaveLength(2);
  });

  it("类型与位置不符的引用由本地校验标出（分区导航带红点）", async () => {
    const { db, profile } = setup("character_lora");
    // 把 entity 参数改为 string：删除规则中的 ${entity} 类型不符
    const region = await section(t.profiles.sections.params);
    const row = region.querySelector('[data-param="entity"]') as HTMLElement;
    await userEvent
      .setup()
      .selectOptions(within(row).getByRole("combobox", { name: t.profiles.param.type }), "string");
    const nav = screen.getByRole("navigation", { name: t.profiles.title });
    const deleteNav = within(nav).getByRole("button", { name: t.profiles.sections.delete });
    expect(deleteNav.querySelector("[aria-hidden]")).not.toBeNull();
    expect(screen.getByRole("button", { name: t.profiles.save })).toBeDisabled();
    const del = await section(t.profiles.sections.delete);
    expect(within(del).getByText(t.profiles.problem.param_type)).toBeInTheDocument();
    expect(db.getProfile(profile.profile_id).current_version).toBe(1);
  });
});

describe("profile 编辑器：保存", () => {
  it("冲突：409 时保留本地修改并提示，「载入最新」换成服务端的当前版本", async () => {
    const { db, profile } = setup();
    const region = await section(t.profiles.sections.render);
    const user = userEvent.setup();
    await user.click(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    );
    // 别处保存了 v2
    db.saveProfileVersion(profile.profile_id, {
      config: { ...profile.config, render: { ...profile.config.render, separator: " | " } },
      expected_version: 1,
    });
    await user.click(screen.getByRole("button", { name: t.profiles.save }));
    expect(await screen.findByText(t.profiles.conflict(2))).toBeInTheDocument();
    expect(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    ).toBeChecked();
    await user.click(screen.getByRole("button", { name: t.profiles.loadLatest }));
    await waitFor(() => expect(screen.queryByText(t.profiles.conflict(2))).toBeNull());
    expect(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    ).not.toBeChecked();
    expect(within(region).getByRole("textbox", { name: t.profiles.render.separator })).toHaveValue(
      " | ",
    );
    expect(screen.getByText(t.profiles.version(2))).toBeInTheDocument();
  });

  it("冲突：「基于最新保存」以当前版本为 expected_version 再次提交", async () => {
    const { db, profile } = setup();
    const region = await section(t.profiles.sections.render);
    const user = userEvent.setup();
    await user.click(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    );
    db.saveProfileVersion(profile.profile_id, {
      config: { ...profile.config, render: { ...profile.config.render, separator: " | " } },
      expected_version: 1,
    });
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.profiles.save }));
    await user.click(await screen.findByRole("button", { name: t.profiles.saveAnyway }));
    await waitFor(() => expect(db.getProfile(profile.profile_id).current_version).toBe(3));
    rec.stop();
    const posts = rec.requests.filter((r) => r.path.endsWith("/versions") && r.method === "POST");
    expect(posts.map((r) => (r.body as ProfileVersionCreate).expected_version)).toEqual([1, 2]);
    expect(lastVersion(db, profile.profile_id).render.escape_parens).toBe(true);
  });

  it("与当前版本相同时不产生新版本：保存得到 200（created=false），提示与当前版本相同（评审 #12）", async () => {
    const { db, profile } = setup();
    const region = await section(t.profiles.sections.render);
    const user = userEvent.setup();
    // 本地改成与别处保存的 v2 完全相同的配置
    await user.click(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    );
    db.saveProfileVersion(profile.profile_id, {
      config: { ...profile.config, render: { ...profile.config.render, escape_parens: true } },
      expected_version: 1,
    });
    const statuses: number[] = [];
    const listener = ({ request, response }: { request: Request; response: Response }) => {
      if (request.method === "POST" && new URL(request.url).pathname.endsWith("/versions")) {
        statuses.push(response.status);
      }
    };
    server.events.on("response:mocked", listener);
    await user.click(screen.getByRole("button", { name: t.profiles.save }));
    // 409（编辑基于 v1）→ 基于最新保存：与 v2 相同，200，不产生 v3
    await user.click(await screen.findByRole("button", { name: t.profiles.saveAnyway }));
    expect(await screen.findByText(t.profiles.unchanged(2))).toBeInTheDocument();
    server.events.removeListener("response:mocked", listener);
    expect(statuses).toEqual([409, 200]);
    expect(db.getProfile(profile.profile_id).current_version).toBe(2);
    expect(screen.getByText(t.profiles.version(2))).toBeInTheDocument();
    expect(screen.queryByText(t.profiles.dirty)).toBeNull();
  });

  it("409 之后「放弃修改」：换成服务端的当前版本（评审 #8）", async () => {
    const { db, profile } = setup();
    const region = await section(t.profiles.sections.render);
    const user = userEvent.setup();
    await user.click(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    );
    db.saveProfileVersion(profile.profile_id, {
      config: { ...profile.config, render: { ...profile.config.render, separator: " | " } },
      expected_version: 1,
    });
    await user.click(screen.getByRole("button", { name: t.profiles.save }));
    expect(await screen.findByText(t.profiles.conflict(2))).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: t.profiles.revert }));
    await waitFor(() => expect(screen.getByText(t.profiles.version(2))).toBeInTheDocument());
    expect(within(region).getByRole("textbox", { name: t.profiles.render.separator })).toHaveValue(
      " | ",
    );
    expect(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    ).not.toBeChecked();
    expect(screen.queryByText(t.profiles.conflict(2))).toBeNull();
  });

  it("有未保存的修改时离开：询问；取消留下、丢弃离开、保存后离开（评审 E）", async () => {
    const { db, profile, router } = setup();
    const region = await section(t.profiles.sections.render);
    const user = userEvent.setup();
    await user.click(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    );
    // 切换分区不算离开
    await section(t.profiles.sections.params);
    expect(screen.queryByRole("dialog", { name: t.review.leaveTitle })).toBeNull();
    act(() => {
      void router.navigate("/datasets");
    });
    const dialog = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    await user.click(within(dialog).getByRole("button", { name: t.common.cancel }));
    expect(router.state.location.pathname).toBe(`/profiles/${profile.profile_id}`);
    act(() => {
      void router.navigate("/datasets");
    });
    const again = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    await user.click(within(again).getByRole("button", { name: t.profiles.save }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/datasets"));
    expect(db.getProfile(profile.profile_id).current_version).toBe(2);
    // 关闭或刷新页面：有修改时 beforeunload 被拦下
    act(() => {
      void router.navigate(`/profiles/${profile.profile_id}?section=render`);
    });
    const render = await screen.findByRole("region", { name: t.profiles.sections.render });
    const ev = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(ev);
    expect(ev.defaultPrevented).toBe(false);
    await user.click(
      within(render).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    );
    const ev2 = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(ev2);
    expect(ev2.defaultPrevented).toBe(true);
    act(() => {
      void router.navigate("/datasets");
    });
    const third = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    await user.click(within(third).getByRole("button", { name: t.review.discard }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/datasets"));
    expect(db.getProfile(profile.profile_id).current_version).toBe(2);
  });

  it("离开时选择保存：保存进行中不能取消或丢弃，保存成功后离开（评审 N4）", async () => {
    const { db, profile, router } = setup();
    server.use(
      http.post("*/api/profiles/:id/versions", async () => {
        await new Promise((r) => setTimeout(r, 400));
        return undefined;
      }),
    );
    const region = await section(t.profiles.sections.render);
    const user = userEvent.setup();
    await user.click(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    );
    act(() => {
      void router.navigate("/datasets");
    });
    const dialog = await screen.findByRole("dialog", { name: t.review.leaveTitle });
    await user.click(within(dialog).getByRole("button", { name: t.profiles.save }));
    const cancel = within(dialog).getByRole("button", { name: t.common.cancel });
    const discard = within(dialog).getByRole("button", { name: t.review.discard });
    await waitFor(() => expect(cancel).toBeDisabled());
    expect(discard).toBeDisabled();
    // Esc 也不关闭
    await user.keyboard("{Escape}");
    expect(screen.getByRole("dialog", { name: t.review.leaveTitle })).toBeInTheDocument();
    await waitFor(() => expect(router.state.location.pathname).toBe("/datasets"));
    expect(db.getProfile(profile.profile_id).current_version).toBe(2);
  });

  it("服务端 400 details.pointer：切到对应分区并标出字段", async () => {
    const { profile } = setup();
    server.use(
      http.post(`*/api/profiles/${profile.profile_id}/versions`, () =>
        HttpResponse.json(
          {
            error: {
              code: "invalid_request",
              message: "bad",
              details: { pointer: "/render/separator" },
            },
          },
          { status: 400 },
        ),
      ),
    );
    const region = await section(t.profiles.sections.admission);
    const user = userEvent.setup();
    await user.click(within(region).getByRole("button", { name: /draft/i }));
    await user.click(screen.getByRole("button", { name: t.profiles.save }));
    const render = await screen.findByRole("region", { name: t.profiles.sections.render });
    expect(within(render).getByText("/render/separator")).toBeInTheDocument();
  });
});

describe("profile 编辑器：预览与外部变化", () => {
  it("预览用编辑中尚未保存的配置与绑定（profile 形式，去抖）", async () => {
    const { db } = setup();
    seedDataset(db, { name: "预览集", profileName: "另一个" });
    const user = userEvent.setup();
    const region = await section(t.profiles.sections.render);
    await user.selectOptions(
      within(region).getByRole("combobox", { name: t.profiles.render.underscore }),
      "keep",
    );
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.profiles.previewToggle }));
    const panel = await screen.findByRole("complementary", { name: t.datasetPreview.title });
    await waitFor(() => expect(rec.requests.some((r) => r.path.endsWith("/preview"))).toBe(true));
    const req = rec.requests.find((r) => r.path.endsWith("/preview"));
    await waitFor(() => expect(req?.body).not.toBeNull());
    expect(
      (req?.body as { profile: { config: ProfileConfig } } | undefined)?.profile.config.render
        .underscore,
    ).toBe("keep");
    expect(await within(panel).findByText(t.datasetPreview.unsaved)).toBeInTheDocument();
    // 样本与 diff
    const samples = await within(panel).findByRole("list", { name: t.datasetPreview.samples });
    expect(within(samples).getAllByRole("listitem").length).toBeGreaterThan(0);
    await waitFor(() => expect(panel.querySelector("[data-preview-pending]")).toBeNull());
    // 再改一处：去抖等待与请求期间显示进行中，新的请求带新的配置
    await user.click(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    );
    expect(panel.querySelector("[data-preview-pending]")).not.toBeNull();
    await waitFor(() =>
      expect(
        rec.requests.some(
          (r) =>
            r.path.endsWith("/preview") &&
            (r.body as { profile?: { config: ProfileConfig } } | null)?.profile?.config.render
              .escape_parens === true,
        ),
      ).toBe(true),
    );
    rec.stop();
  });

  it("profiles.changed：没有本地修改时换成新版本；有修改时只提示", async () => {
    const { db, profile } = setup();
    const region = await section(t.profiles.sections.render);
    db.saveProfileVersion(profile.profile_id, {
      config: { ...profile.config, render: { ...profile.config.render, separator: " | " } },
      expected_version: 1,
    });
    await waitFor(() => expect(screen.getByText(t.profiles.version(2))).toBeInTheDocument());
    expect(within(region).getByRole("textbox", { name: t.profiles.render.separator })).toHaveValue(
      " | ",
    );
    // 有本地修改：v3 到来时保留修改并提示
    await userEvent
      .setup()
      .click(within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }));
    db.saveProfileVersion(profile.profile_id, {
      config: { ...profile.config, render: { ...profile.config.render, separator: ";" } },
      expected_version: 2,
    });
    expect(await screen.findByText(t.profiles.newer(3))).toBeInTheDocument();
    expect(
      within(region).getByRole("checkbox", { name: t.profiles.render.escapeParens }),
    ).toBeChecked();
    expect(within(region).getByRole("textbox", { name: t.profiles.render.separator })).toHaveValue(
      " | ",
    );
  });

  it("版本历史：列出版本，查看某个版本为只读", async () => {
    const { db, profile } = setup();
    db.saveProfileVersion(profile.profile_id, {
      config: { ...profile.config, render: { ...profile.config.render, separator: " | " } },
      expected_version: 1,
    });
    const region = await section(t.profiles.sections.versions);
    await waitFor(() => expect(region.querySelectorAll("[data-version]")).toHaveLength(2));
    await userEvent
      .setup()
      .click(within(region).getByRole("button", { name: t.profiles.versions.view(1) }));
    const view = await waitFor(() => {
      const el = region.querySelector('[data-version-view="1"]');
      if (!el) throw new Error("no view");
      return el as HTMLElement;
    });
    const sep = within(view).getByRole("textbox", { name: t.profiles.render.separator });
    expect(sep).toHaveValue(", ");
    expect(sep).toBeDisabled();
  });
});
