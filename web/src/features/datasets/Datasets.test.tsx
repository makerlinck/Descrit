// 数据集的组件测试（F2）：新建数据集的三种成员来源（请求序列）、加入与移除成员、漏斗跳转生成的筛选、
// 目标对话框的绑定表单（缺参数、实体参数）与从预设新建 profile。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import type { SelectionRequest, TargetCreate } from "../../api/types";
import { t } from "../../i18n/zh";
import { server } from "../../mocks/node";
import { BASE_OPTS } from "../../test/annotate";
import { seedDataset } from "../../test/datasets";
import { recordRequests, renderApp } from "../../test/renderApp";

async function gridCards(label = t.library.gridLabel) {
  const grid = await screen.findByRole("listbox", { name: label });
  await waitFor(() => expect(within(grid).getAllByRole("option").length).toBeGreaterThan(2));
  return within(grid).getAllByRole("option");
}

async function openCreateDialog() {
  await userEvent.setup().click(screen.getByRole("button", { name: t.selection.createDataset }));
  return screen.findByRole("dialog", { name: t.datasets.create });
}

async function submitCreate(dialog: HTMLElement, name: string) {
  const user = userEvent.setup();
  await user.type(within(dialog).getByRole("textbox", { name: t.datasets.fields.name }), name);
  const buttons = within(dialog).getAllByRole("button", { name: t.datasets.create });
  await user.click(buttons[buttons.length - 1] as HTMLElement);
}

describe("新建数据集：成员的三种来源", () => {
  it("当前选择：selection 为选中的资源 ID；之后进入数据集详情", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const list = await gridCards();
    const user = userEvent.setup();
    await user.click(list[0] as HTMLElement);
    await user.keyboard("{Control>}");
    await user.click(list[2] as HTMLElement);
    await user.keyboard("{/Control}");
    const ids = [list[0], list[2]].map((c) => c?.getAttribute("data-asset-id"));
    const dialog = await openCreateDialog();
    // 默认来源为当前选择，显示数量
    expect(
      within(dialog).getByRole("button", { name: t.datasets.sources.selection }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(within(dialog).getByText(t.datasets.sourceCount(2))).toBeInTheDocument();
    const rec = recordRequests();
    await submitCreate(dialog, "选择 · 两张");
    await waitFor(() =>
      expect(router.state.location.pathname).toMatch(/^\/datasets\/[0-9A-Z]{26}$/),
    );
    rec.stop();
    const req = rec.requests.find((r) => r.method === "POST" && r.path === "/api/datasets");
    expect(req?.body).toEqual({
      name: "选择 · 两张",
      description: null,
      selection: { kind: "ids", ids: expect.arrayContaining(ids) },
    });
    const id = router.state.location.pathname.split("/").pop() ?? "";
    expect(db.getDataset(id).member_count).toBe(2);
    expect(await screen.findByRole("heading", { name: "选择 · 两张" })).toBeInTheDocument();
  });

  it("当前筛选：selection 为当前视图的 AssetFilter，成员为筛选结果中的 active 资源", async () => {
    const { db, router } = renderApp("/library?state=verified", BASE_OPTS);
    const list = await gridCards();
    await userEvent.setup().click(list[0] as HTMLElement);
    const dialog = await openCreateDialog();
    await userEvent
      .setup()
      .click(within(dialog).getByRole("button", { name: t.datasets.sources.filter }));
    const total = db.queryAssets({
      filter: { status: "active", review_states: ["verified"] },
      limit: 1,
    }).total;
    expect(within(dialog).getByText(t.datasets.sourceCount(total))).toBeInTheDocument();
    const rec = recordRequests();
    await submitCreate(dialog, "全部 verified");
    await waitFor(() => expect(router.state.location.pathname).toMatch(/^\/datasets\//));
    rec.stop();
    expect(rec.requests.find((r) => r.path === "/api/datasets")?.body).toMatchObject({
      selection: { kind: "filter", filter: { status: "active", review_states: ["verified"] } },
    });
    const id = router.state.location.pathname.split("/").pop() ?? "";
    expect(db.getDataset(id).member_count).toBe(total);
  });

  it("集合：侧栏集合菜单「新建数据集…」，selection 为 {kind: filter, filter: {collection_id}}；之后删除集合不影响成员", async () => {
    const { db, router } = renderApp("/library", { seedJobs: false });
    const collection = db.listCollections().find((c) => c.kind === "manual" && c.asset_count > 0);
    if (!collection) throw new Error("no manual collection");
    const user = userEvent.setup();
    const nameEl = (await screen.findAllByText(collection.name)).find((el) => el.closest("aside"));
    const row = nameEl?.closest("li") as HTMLElement;
    await user.click(
      within(row).getAllByRole("button", { name: t.library.collectionActions })[0] as HTMLElement,
    );
    await user.click(await screen.findByRole("menuitem", { name: t.selection.createDataset }));
    const dialog = await screen.findByRole("dialog", { name: t.datasets.create });
    expect(
      within(dialog).getByRole("combobox", { name: t.datasets.fields.collection }),
    ).toHaveValue(collection.collection_id);
    const rec = recordRequests();
    await submitCreate(dialog, "来自集合");
    await waitFor(() => expect(router.state.location.pathname).toMatch(/^\/datasets\//));
    rec.stop();
    expect(rec.requests.find((r) => r.path === "/api/datasets")?.body).toMatchObject({
      selection: { kind: "filter", filter: { collection_id: collection.collection_id } },
    });
    const id = router.state.location.pathname.split("/").pop() ?? "";
    const before = db.getDataset(id).member_count;
    expect(before).toBe(collection.asset_count);
    db.deleteCollection(collection.collection_id);
    expect(db.getDataset(id).member_count).toBe(before);
  });

  it("数据集页新建：可以不带成员（请求中没有 selection）", async () => {
    const { router } = renderApp("/datasets", BASE_OPTS);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.datasets.create }));
    const dialog = await screen.findByRole("dialog", { name: t.datasets.create });
    await user.click(within(dialog).getByRole("button", { name: t.datasets.sources.empty }));
    const rec = recordRequests();
    await submitCreate(dialog, "空的");
    await waitFor(() =>
      expect(router.state.location.pathname).toMatch(/^\/datasets\/[0-9A-Z]{26}$/),
    );
    rec.stop();
    expect(rec.requests.find((r) => r.path === "/api/datasets")?.body).toEqual({
      name: "空的",
      description: null,
    });
  });
});

describe("成员的加入与移除", () => {
  it("资源库「加入数据集…」：members/add 的请求体为当前选择，提示加入的数量", async () => {
    const { db } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db, { filter: { review_states: ["sampled"] } });
    const list = await gridCards();
    const user = userEvent.setup();
    await user.click(list[0] as HTMLElement);
    await user.keyboard("{Shift>}");
    await user.click(list[2] as HTMLElement);
    await user.keyboard("{/Shift}");
    const ids = list.slice(0, 3).map((c) => c.getAttribute("data-asset-id") ?? "");
    const already = ids.filter((id) => db.getBaseline(id).review_state === "sampled").length;
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.selection.addToDataset }));
    await user.click(await screen.findByRole("menuitem", { name: new RegExp(dataset.name) }));
    await waitFor(() =>
      expect(
        rec.requests.some((r) => r.path === `/api/datasets/${dataset.dataset_id}/members/add`),
      ).toBe(true),
    );
    rec.stop();
    const req = rec.requests.find((r) => r.path.endsWith("/members/add"));
    expect((req?.body as SelectionRequest | undefined)?.selection).toEqual({
      kind: "ids",
      ids: expect.arrayContaining(ids),
    });
    expect(
      await screen.findByText(t.datasets.added(dataset.name, 3 - already)),
    ).toBeInTheDocument();
    expect(db.getDataset(dataset.dataset_id).member_count).toBe(dataset.member_count + 3 - already);
  });

  it("成员页签：网格只显示本数据集成员，移除选中的成员（members/remove）", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset } = seedDataset(db);
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=members`);
    });
    const list = await gridCards(t.datasets.members.gridLabel);
    for (const c of list.slice(0, 5)) {
      expect(db.getBaseline(c.getAttribute("data-asset-id") ?? "").review_state).toBe("verified");
    }
    const id = list[0]?.getAttribute("data-asset-id") ?? "";
    const user = userEvent.setup();
    await user.click(list[0] as HTMLElement);
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: t.datasets.members.remove }));
    await waitFor(() =>
      expect(db.getDataset(dataset.dataset_id).member_count).toBe(dataset.member_count - 1),
    );
    rec.stop();
    expect(rec.requests.find((r) => r.path.endsWith("/members/remove"))?.body).toEqual({
      selection: { kind: "ids", ids: [id] },
    });
    expect(await screen.findByText(t.datasets.members.removed(1))).toBeInTheDocument();
    await waitFor(() =>
      expect(
        screen
          .getByRole("listbox", { name: t.datasets.members.gridLabel })
          .querySelector(`[data-asset-id="${id}"]`),
      ).toBeNull(),
    );
  });
});

describe("概览：准入漏斗与跳转", () => {
  it("审核状态一级的阻塞数跳到资源库，带上 dataset 与不在准入集合中的状态；资源库的总数与阻塞数一致", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    // 成员为全部 active 资源：有 empty / draft，审核状态一级会挡下一部分
    const { dataset } = seedDataset(db, { filter: {} });
    const funnel = db.datasetFunnel(dataset.dataset_id);
    const tf = funnel.targets[0];
    if (!tf) throw new Error("no funnel");
    const blocked = funnel.members - tf.state_ok;
    expect(blocked).toBeGreaterThan(0);
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}`);
    });
    const jump = await screen.findByRole("button", {
      name: `${t.datasets.funnel.reason.review_state}${t.datasets.funnel.blocked(blocked)}`,
    });
    await userEvent.setup().click(jump);
    await waitFor(() => expect(router.state.location.pathname).toBe("/library"));
    const params = new URLSearchParams(router.state.location.search);
    expect(params.get("dataset")).toBe(dataset.dataset_id);
    expect(params.get("state")).toBe("empty,draft,derived");
    // 筛选栏显示数据集 chip；结果总数与阻塞数一致
    expect(
      await screen.findByText(t.library.filters.datasetChip(dataset.name)),
    ).toBeInTheDocument();
    expect((await screen.findAllByText(t.library.count(blocked))).length).toBeGreaterThan(0);
  });

  it("分级一级分成两段（没有分级、分级不符），各自的数量取自资源查询；必需字段缺少 tags 的一段", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const preset = db.profilePresets().items.find((p) => p.preset_id === "booru_tags");
    if (!preset) throw new Error("preset");
    const profile = db.createProfile({
      name: "只要 general",
      config: {
        ...preset.config,
        admission: {
          review_states: ["verified", "draft"],
          ratings: ["general"],
          require: ["tags"],
        },
      },
    });
    const dataset = db.createDataset({
      name: "分级",
      description: null,
      selection: { kind: "filter", filter: {} },
    });
    db.createTarget(dataset.dataset_id, {
      name: "g",
      profile_id: profile.profile_id,
    } satisfies TargetCreate);
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}`);
    });
    const ratingStep = await waitFor(() => {
      const el = document.querySelector('[data-funnel-level="rating"]');
      if (!el) throw new Error("no step");
      return el as HTMLElement;
    });
    const missing = db.queryAssets({
      filter: {
        dataset_id: dataset.dataset_id,
        review_states: ["draft", "verified"],
        has_rating: false,
      },
      limit: 1,
    }).total;
    const excluded = db.queryAssets({
      filter: {
        dataset_id: dataset.dataset_id,
        review_states: ["draft", "verified"],
        ratings: ["sensitive", "questionable", "explicit"],
      },
      limit: 1,
    }).total;
    await waitFor(() =>
      expect(
        within(ratingStep).getByRole("button", {
          name: `${t.datasets.funnel.reason.rating_missing}${missing}`,
        }),
      ).toBeInTheDocument(),
    );
    const excludedBtn = within(ratingStep).getByRole("button", {
      name: `${t.datasets.funnel.reason.rating_excluded}${excluded}`,
    });
    await userEvent.setup().click(excludedBtn);
    await waitFor(() => expect(router.state.location.pathname).toBe("/library"));
    const params = new URLSearchParams(router.state.location.search);
    expect(params.get("rating")).toBe("sensitive,questionable,explicit");
    expect(params.get("state")).toBe("draft,verified");
    expect((await screen.findAllByText(t.library.count(excluded))).length).toBeGreaterThan(0);
  });
});

describe("目标：绑定表单", () => {
  it("参数声明还不知道时不能保存，已有的绑定不会被清掉（评审 #1：固定版本的配置在加载中或失败）", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const entity = db.createEntity({ kind: "character", name: "Alice Test" });
    const { dataset, target } = seedDataset(db, { preset: "character_lora" });
    db.patchTarget(target.target_id, {
      profile_version: 1,
      bindings: { entity: entity.entity_id, trigger: "alice_v1" },
    });
    // 固定版本的配置迟迟不到：放行之前 Save 不可用
    let release: () => void = () => {};
    const gate = new Promise<void>((r) => {
      release = r;
    });
    server.use(
      http.get("*/api/profiles/:pid/versions/:v", async () => {
        await gate;
        return undefined;
      }),
    );
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=targets`);
    });
    const user = userEvent.setup();
    const card = await screen.findByRole("region", { name: "booru" });
    await user.click(within(card).getByRole("button", { name: t.datasets.edit }));
    const edit = await screen.findByRole("dialog", { name: t.datasets.targets.editTitle });
    const name = within(edit).getByRole("textbox", { name: t.datasets.targets.name });
    await user.clear(name);
    await user.type(name, "renamed");
    const save = within(edit).getByRole("button", { name: t.datasets.targets.save });
    expect(save).toBeDisabled();
    const rec = recordRequests();
    release();
    await waitFor(() => expect(save).toBeEnabled());
    await user.click(save);
    await waitFor(() => expect(rec.requests.find((r) => r.method === "PATCH")?.body).toBeTruthy());
    rec.stop();
    expect(
      (rec.requests.find((r) => r.method === "PATCH")?.body as { bindings: unknown } | undefined)
        ?.bindings,
    ).toEqual({
      entity: entity.entity_id,
      trigger: "alice_v1",
    });
    expect(db.getDataset(dataset.dataset_id).targets[0]?.bindings).toEqual({
      entity: entity.entity_id,
      trigger: "alice_v1",
    });
  });

  it("固定版本的配置加载失败：不能保存（评审 #1），显示错误与重试；重试成功后可以保存", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const { dataset, target } = seedDataset(db, { preset: "character_lora" });
    db.patchTarget(target.target_id, { profile_version: 1 });
    let fail = true;
    server.use(
      http.get("*/api/profiles/:pid/versions/:v", () =>
        fail
          ? HttpResponse.json({ error: { code: "internal", message: "boom" } }, { status: 500 })
          : undefined,
      ),
    );
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=targets`);
    });
    const user = userEvent.setup();
    const card = await screen.findByRole("region", { name: "booru" });
    await user.click(within(card).getByRole("button", { name: t.datasets.edit }));
    const edit = await screen.findByRole("dialog", { name: t.datasets.targets.editTitle });
    await new Promise((r) => setTimeout(r, 300));
    expect(within(edit).getByRole("button", { name: t.datasets.targets.save })).toBeDisabled();
    // 加载失败显示为错误（不只是不能保存），可以重试
    const error = await waitFor(() => {
      const el = edit.querySelector("[data-params-error]");
      if (!el) throw new Error("no error row");
      return el as HTMLElement;
    });
    fail = false;
    await user.click(within(error).getByRole("button", { name: t.common.retry }));
    await waitFor(() => expect(edit.querySelector("[data-params-error]")).toBeNull());
    await waitFor(() =>
      expect(within(edit).getByRole("button", { name: t.datasets.targets.save })).toBeEnabled(),
    );
  });

  it("角色 LoRA 预设：按参数声明生成 entity（必填）与 trigger；缺 entity 时卡片显示问题，选择实体后请求带 bindings", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const entity = db.createEntity({ kind: "character", name: "Alice Test" });
    const preset = db.profilePresets().items.find((p) => p.preset_id === "character_lora");
    if (!preset) throw new Error("preset");
    db.createProfile({ name: preset.name, config: preset.config });
    const dataset = db.createDataset({
      name: "角色",
      description: null,
      selection: { kind: "filter", filter: { review_states: ["verified"] } },
    });
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=targets`);
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.datasets.targets.create }));
    const dialog = await screen.findByRole("dialog", { name: t.datasets.targets.create });
    await user.type(
      within(dialog).getByRole("textbox", { name: t.datasets.targets.name }),
      "chara",
    );
    // 绑定表单：entity 必填（缺失标红），trigger 可选
    const entityInput = await within(dialog).findByRole("combobox", { name: "entity" });
    await waitFor(() => expect(entityInput.className).toMatch(/invalid/));
    const trigger = within(dialog).getByRole("textbox", { name: "trigger" });
    expect(trigger).not.toHaveAttribute("aria-invalid");
    // 先不绑定 entity 保存：目标有 missing_param 问题
    const rec = recordRequests();
    await user.click(within(dialog).getByRole("button", { name: t.datasets.targets.createSubmit }));
    const card = await screen.findByRole("region", { name: "chara" });
    expect(within(card).getByText(t.datasets.problem.missing_param("entity"))).toBeInTheDocument();
    expect(within(card).getByRole("button", { name: t.datasets.targets.preview })).toBeDisabled();
    // 编辑：选择实体、填写触发词
    await user.click(within(card).getByRole("button", { name: t.datasets.edit }));
    const edit = await screen.findByRole("dialog", { name: t.datasets.targets.editTitle });
    await user.type(within(edit).getByRole("combobox", { name: "entity" }), "Alice");
    await user.click(await within(edit).findByRole("option", { name: /Alice Test/ }));
    expect(within(edit).getByText(/Alice Test/)).toBeInTheDocument();
    await user.type(within(edit).getByRole("textbox", { name: "trigger" }), "alice_v1");
    await user.click(within(edit).getByRole("button", { name: t.datasets.targets.save }));
    await waitFor(() =>
      expect(within(card).queryByText(t.datasets.problem.missing_param("entity"))).toBeNull(),
    );
    rec.stop();
    const create = rec.requests.find((r) => r.method === "POST" && r.path.endsWith("/targets"));
    expect(create?.body).toMatchObject({ name: "chara", profile_version: null, bindings: {} });
    const patch = rec.requests.find(
      (r) => r.method === "PATCH" && r.path.startsWith("/api/targets/"),
    );
    expect(patch?.body).toMatchObject({
      bindings: { entity: entity.entity_id, trigger: "alice_v1" },
      export: {
        exporter: "builtin:folder",
        subdir: null,
        caption_extension: ".txt",
        include_images: true,
      },
    });
    expect(within(card).getByRole("button", { name: t.datasets.targets.preview })).toBeEnabled();
  });

  it("卡片按参数类型显示实体名（像 ULID 的文本参数原样显示）；实体选择器的当前选项为 aria-activedescendant；漏斗的数字按钮有名称", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const entity = db.createEntity({ kind: "character", name: "Alice Test" });
    const ulidLike = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    const { dataset } = seedDataset(db, {
      preset: "character_lora",
      bindings: { entity: entity.entity_id, trigger: ulidLike },
    });
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=targets`);
    });
    const card = await screen.findByRole("region", { name: "booru" });
    expect(await within(card).findByText(/Alice Test/)).toBeInTheDocument();
    expect(within(card).getByText(ulidLike)).toBeInTheDocument();
    // 实体选择器：键盘选中的选项
    const user = userEvent.setup();
    await user.click(within(card).getByRole("button", { name: t.datasets.edit }));
    const edit = await screen.findByRole("dialog", { name: t.datasets.targets.editTitle });
    await user.click(within(edit).getByRole("button", { name: t.datasets.entity.clear }));
    const input = within(edit).getByRole("combobox", { name: "entity" });
    await user.type(input, "Alice");
    const option = await within(edit).findByRole("option", { name: /Alice Test/ });
    expect(input).toHaveAttribute("aria-activedescendant", option.id);
    await user.click(within(edit).getByRole("button", { name: t.common.cancel }));
    // 概览：漏斗中只有数字的按钮带上级别
    await user.click(screen.getByRole("tab", { name: t.datasets.detailTabs.overview }));
    const funnel = db.datasetFunnel(dataset.dataset_id);
    expect(
      await screen.findByRole("button", {
        name: t.datasets.funnel.passLabel(t.datasets.funnel.level.members, funnel.members),
      }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", {
        name: t.datasets.funnel.passLabel(
          t.datasets.funnel.admitted,
          funnel.targets[0]?.admitted ?? -1,
        ),
      }),
    ).toBeInTheDocument();
  });

  it("从预设新建 profile：createProfile 用预设的配置，之后选中它", async () => {
    const { db, router } = renderApp("/library", BASE_OPTS);
    const dataset = db.createDataset({ name: "空", description: null });
    act(() => {
      void router.navigate(`/datasets/${dataset.dataset_id}?tab=targets`);
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.datasets.targets.create }));
    const dialog = await screen.findByRole("dialog", { name: t.datasets.targets.create });
    await user.click(within(dialog).getByRole("button", { name: t.datasets.targets.fromPreset }));
    await waitFor(() =>
      expect(
        within(dialog)
          .getByRole("combobox", { name: t.datasets.targets.preset })
          .querySelectorAll("option").length,
      ).toBe(3),
    );
    const presetSelect = within(dialog).getByRole("combobox", { name: t.datasets.targets.preset });
    await user.selectOptions(presetSelect, "booru_tags");
    const rec = recordRequests();
    const presetRow = presetSelect.closest("div") as HTMLElement;
    await user.click(
      within(presetRow).getByRole("button", { name: t.datasets.targets.createSubmit }),
    );
    await waitFor(() => expect(db.listProfiles().items).toHaveLength(1));
    rec.stop();
    const preset = db.profilePresets().items.find((p) => p.preset_id === "booru_tags");
    expect(rec.requests.find((r) => r.path === "/api/profiles")?.body).toEqual({
      name: preset?.name,
      config: preset?.config,
    });
    const created = db.listProfiles().items[0];
    await waitFor(() =>
      expect(
        within(dialog).getByRole("combobox", { name: t.datasets.targets.profile }),
      ).toHaveValue(created?.profile_id),
    );
  });
});
