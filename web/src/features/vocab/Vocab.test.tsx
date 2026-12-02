// 词表（S9）的组件测试：参考词库的导入表单、分类映射与排序；等价的添加与移除；
// 统一对话框（预览、同时弃用）；实体编辑器的分类限制；名称原样显示。
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import type {
  EquivalenceCreate,
  ReferenceVocabularyPatch,
  TermUnifyRequest,
} from "../../api/types";
import { t } from "../../i18n/zh";
import { setUnderscoreAsSpace } from "../../lib/reviewPrefs";
import { server } from "../../mocks/node";
import { BASE_OPTS } from "../../test/annotate";
import { recordRequests, renderApp } from "../../test/renderApp";
import { installFetchXhr } from "../../test/xhrOverFetch";
import { formatOf } from "./ReferencesTab";

// 导入参考词库用 FormData 经 XMLHttpRequest 发送：测试中换成按 RFC 7578 编码的 fetch（同上传）
installFetchXhr();

function open(path: string) {
  const r = renderApp("/library", BASE_OPTS);
  act(() => {
    void r.router.navigate(path);
  });
  return r;
}

describe("词表 · 参考词库", () => {
  it("导入表单：文件、格式与 CSV 选项、分类预设；导入后进入分类映射并可以修改映射", async () => {
    const { db } = open("/vocab?tab=references");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.vocab.import }));
    const dialog = await screen.findByRole("dialog", { name: t.vocab.importTitle });
    const file = new File(["name,cat\nbokeh_light,0\nmy_char,4\n"], "extra.csv", {
      type: "text/csv",
    });
    await user.upload(within(dialog).getByLabelText(t.vocab.file), file);
    expect(within(dialog).getByDisplayValue("extra")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("checkbox", { name: t.vocab.hasHeader }));
    const rec = recordRequests();
    await user.click(within(dialog).getByRole("button", { name: t.vocab.doImport }));
    await waitFor(() =>
      expect(rec.requests.some((r) => r.path === "/api/reference-vocabularies")).toBe(true),
    );
    const detail = await screen.findByRole("complementary", { name: "extra" });
    const vocab = [...db.terms.refs.vocabs.values()].find((v) => v.name === "extra");
    expect(vocab?.terms.map((r) => r.name)).toEqual(["bokeh_light", "my_char"]);
    // 映射表：0 → general、4 → character（booru 预设）；改为 meta 后保存
    const select = within(detail).getByRole("combobox", { name: `${t.vocab.mapsTo} 0` });
    expect(select).toHaveValue("general");
    fireEvent.change(select, { target: { value: "meta" } });
    await user.click(within(detail).getByRole("button", { name: t.vocab.saveMapping }));
    await waitFor(() =>
      expect(
        rec.requests.find((r) => r.method === "PATCH")?.body as ReferenceVocabularyPatch,
      ).toEqual({
        category_map: { "0": "meta", "4": "character" },
      }),
    );
    rec.stop();
    expect(vocab?.map.get("0")).toBe("meta");
  });

  it("导入：每次换文件都按扩展名重新判断格式（不区分大小写），名称跟着自动填的换", async () => {
    expect([formatOf("a.JSON"), formatOf("b.txt"), formatOf("c.Csv"), formatOf("d.dat")]).toEqual([
      "json",
      "lines",
      "csv",
      null,
    ]);
    open("/vocab?tab=references");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.vocab.import }));
    const dialog = await screen.findByRole("dialog", { name: t.vocab.importTitle });
    const input = within(dialog).getByLabelText(t.vocab.file);
    const format = within(dialog).getByRole("combobox", { name: t.vocab.format });
    await user.upload(input, new File(["[]"], "first.JSON", { type: "application/json" }));
    expect(format).toHaveValue("json");
    expect(within(dialog).getByDisplayValue("first")).toBeInTheDocument();
    await user.upload(input, new File(["a,0\n"], "second.csv", { type: "text/csv" }));
    expect(format).toHaveValue("csv");
    expect(within(dialog).getByDisplayValue("second")).toBeInTheDocument();
  });

  it("分类映射有未保存的修改时，重新拉取不覆盖它", async () => {
    const { db } = open("/vocab?tab=references");
    const user = userEvent.setup();
    const list = await screen.findByRole("list", { name: t.vocab.referenceListLabel });
    const row = await waitFor(() => {
      const b = within(list)
        .getAllByRole("button")
        .find((x) => x.textContent?.startsWith("danbooru-2024"));
      expect(b).toBeDefined();
      return b as HTMLElement;
    });
    await user.click(row);
    const detail = await screen.findByRole("complementary", { name: "danbooru-2024" });
    const select = within(detail).getByRole("combobox", { name: `${t.vocab.mapsTo} 3` });
    fireEvent.change(select, { target: { value: "meta" } });
    // 别处修改参考词库：reference_vocabularies.changed → 重新拉取
    const other = db.terms.refs.ordered().find((v) => v.name === "my-tags");
    act(() => {
      db.patchReferenceVocabulary(other?.id ?? "", { name: "my-tags-2" });
    });
    await within(list).findByText("my-tags-2");
    await waitFor(() =>
      expect(within(detail).getByRole("combobox", { name: `${t.vocab.mapsTo} 3` })).toHaveValue(
        "meta",
      ),
    );
    expect(within(detail).getByRole("button", { name: t.vocab.saveMapping })).toBeEnabled();
  });

  it("调整顺序失败：回滚并重新拉取列表", async () => {
    const { db } = open("/vocab?tab=references");
    const list = await screen.findByRole("list", { name: t.vocab.referenceListLabel });
    await waitFor(() => expect(within(list).getAllByRole("listitem")).toHaveLength(4));
    const names = db.terms.refs.ordered().map((v) => v.name);
    server.use(
      http.post("*/api/reference-vocabularies/order", () =>
        HttpResponse.json({ error: { code: "conflict", message: "x" } }, { status: 409 }),
      ),
    );
    const rec = recordRequests();
    await userEvent
      .setup()
      .click(within(list).getByRole("button", { name: t.vocab.moveDown(names[0] ?? "") }));
    await waitFor(() =>
      expect(
        rec.requests.some(
          (r, i) =>
            r.method === "GET" &&
            r.path === "/api/reference-vocabularies" &&
            rec.requests.slice(0, i).some((x) => x.path === "/api/reference-vocabularies/order"),
        ),
      ).toBe(true),
    );
    rec.stop();
    await waitFor(() =>
      expect(
        within(list)
          .getAllByRole("listitem")
          .map((li) => names.find((n) => li.textContent?.includes(n))),
      ).toEqual(names),
    );
  });

  it("上下按钮调整顺序：提交完整的顺序；启用开关", async () => {
    const { db } = open("/vocab?tab=references");
    const list = await screen.findByRole("list", { name: t.vocab.referenceListLabel });
    await waitFor(() => expect(within(list).getAllByRole("listitem")).toHaveLength(4));
    const names = db.terms.refs.ordered().map((v) => v.name);
    const user = userEvent.setup();
    const rec = recordRequests();
    await user.click(within(list).getByRole("button", { name: t.vocab.moveDown(names[0] ?? "") }));
    await waitFor(() =>
      expect(db.terms.refs.ordered().map((v) => v.name)).toEqual([
        names[1],
        names[0],
        ...names.slice(2),
      ]),
    );
    const order = rec.requests.find((r) => r.path === "/api/reference-vocabularies/order");
    expect((order?.body as { vocabulary_ids: string[] } | undefined)?.vocabulary_ids).toHaveLength(
      4,
    );
    await user.click(within(list).getByRole("switch", { name: `${t.vocab.enabled} my-tags` }));
    await waitFor(() =>
      expect(db.terms.refs.ordered().find((v) => v.name === "my-tags")?.enabled).toBe(true),
    );
    rec.stop();
  });
});

describe("词表 · 词条", () => {
  it("等价：添加（资源库或参考词条）与移出", async () => {
    const { db } = open("/vocab");
    const rain = db.terms.byNameRow("rain");
    act(() => {
      void db;
    });
    const user = userEvent.setup();
    const list = await screen.findByRole("list", { name: t.vocab.listLabel });
    // 用「包含」筛到 rain 后打开详情
    await user.type(screen.getByRole("textbox", { name: t.vocab.contains }), "rain");
    const row = await waitFor(() => {
      const b = within(list)
        .getAllByRole("button")
        .find((x) => x.querySelector("[class*=name]")?.textContent === "rain");
      expect(b).toBeDefined();
      return b as HTMLElement;
    });
    await user.click(row);
    const detail = await screen.findByRole("complementary", { name: "rain" });
    const rec = recordRequests();
    const picker = within(detail).getByRole("combobox", { name: t.vocab.addEquivalent });
    await user.type(picker, "night");
    const option = await within(detail).findByRole("option", { name: /^night\s*资源库/ });
    await user.click(option);
    await waitFor(() =>
      expect(
        rec.requests.find((r) => r.path === "/api/equivalences")?.body as EquivalenceCreate,
      ).toEqual({
        a: { kind: "library", term_id: rain?.id },
        b: { kind: "library", term_id: db.terms.byNameRow("night")?.id },
      }),
    );
    await within(detail).findByRole("button", { name: t.vocab.removeMember("night") });
    await user.click(within(detail).getByRole("button", { name: t.vocab.removeMember("night") }));
    await waitFor(() => expect(db.terms.groupIdOfTerm(rain?.id ?? 0)).toBeUndefined());
    rec.stop();
  });

  it("词条选择器：结果还是上一次查询的时不显示列表，Enter 不选择", async () => {
    open("/vocab");
    const user = userEvent.setup();
    const list = await screen.findByRole("list", { name: t.vocab.listLabel });
    await user.type(screen.getByRole("textbox", { name: t.vocab.contains }), "rain");
    const row = await waitFor(() => {
      const b = within(list)
        .getAllByRole("button")
        .find((x) => x.querySelector("[class*=name]")?.textContent === "rain");
      expect(b).toBeDefined();
      return b as HTMLElement;
    });
    await user.click(row);
    const detail = await screen.findByRole("complementary", { name: "rain" });
    const picker = within(detail).getByRole("combobox", { name: t.vocab.addEquivalent });
    await user.type(picker, "nig");
    await within(detail).findByRole("option", { name: /^night\s*资源库/ });
    // 下一次查询挂起：列表中仍是上一次的结果（placeholderData）
    let release = () => {};
    const gate = new Promise<void>((r) => {
      release = r;
    });
    let held = 0;
    server.use(
      http.get("*/api/terms", async ({ request }) => {
        if (new URL(request.url).searchParams.get("q") !== "nigx") return undefined;
        held += 1;
        await gate;
        return undefined;
      }),
    );
    const rec = recordRequests();
    await user.type(picker, "x");
    await waitFor(() => expect(held).toBe(1));
    expect(within(detail).queryByRole("listbox")).toBeNull();
    expect(picker).toHaveAttribute("aria-expanded", "false");
    await user.keyboard("{Enter}");
    release();
    await waitFor(() => expect(held).toBe(1));
    await act(() => new Promise((r) => setTimeout(r, 200)));
    expect(rec.requests.some((r) => r.path === "/api/equivalences")).toBe(false);
    rec.stop();
  });

  it("特征：上一次修改返回之前不能再改（按完整列表提交，不覆盖上一次的修改）", async () => {
    const { db } = open("/vocab");
    const user = userEvent.setup();
    const list = await screen.findByRole("list", { name: t.vocab.listLabel });
    await user.type(screen.getByRole("textbox", { name: t.vocab.contains }), "rain");
    const row = await waitFor(() => {
      const b = within(list)
        .getAllByRole("button")
        .find((x) => x.querySelector("[class*=name]")?.textContent === "rain");
      expect(b).toBeDefined();
      return b as HTMLElement;
    });
    await user.click(row);
    const detail = await screen.findByRole("complementary", { name: "rain" });
    let release = () => {};
    const gate = new Promise<void>((r) => {
      release = r;
    });
    let held = 0;
    server.use(
      http.patch("*/api/terms/:term_id", async () => {
        held += 1;
        if (held === 1) await gate;
        return undefined;
      }),
    );
    const framing = within(detail).getByRole("checkbox", { name: t.terms.trait.framing });
    const quality = within(detail).getByRole("checkbox", { name: t.terms.trait.quality });
    await user.click(framing);
    await waitFor(() => expect(held).toBe(1));
    // 第一次修改返回之前：特征不可改，也不会发出第二个请求
    expect(quality).toBeDisabled();
    await user.click(quality);
    expect(held).toBe(1);
    release();
    await waitFor(() => expect(quality).toBeEnabled());
    await user.click(quality);
    await waitFor(() =>
      expect(db.terms.byNameRow("rain")?.traits).toEqual(
        expect.arrayContaining(["framing", "quality"]),
      ),
    );
  });

  it("换一个词条时详情重新挂载：未提交的别名输入不带到另一个词条", async () => {
    open("/vocab");
    const user = userEvent.setup();
    const list = await screen.findByRole("list", { name: t.vocab.listLabel });
    await user.type(screen.getByRole("textbox", { name: t.vocab.contains }), "rain");
    const rowOf = (name: string) =>
      waitFor(() => {
        const b = within(list)
          .getAllByRole("button")
          .find((x) => x.querySelector("[class*=name]")?.textContent === name);
        expect(b).toBeDefined();
        return b as HTMLElement;
      });
    await user.click(await rowOf("rain"));
    const first = await screen.findByRole("complementary", { name: "rain" });
    await user.type(within(first).getByRole("textbox", { name: t.vocab.addAlias }), "drizzle");
    const other = (await within(list).findAllByRole("button")).find(
      (x) => (x.querySelector("[class*=name]")?.textContent ?? "rain") !== "rain",
    );
    if (!other) throw new Error("no other term");
    const otherName = other.querySelector("[class*=name]")?.textContent ?? "";
    await user.click(other);
    const second = await screen.findByRole("complementary", { name: otherName });
    expect(within(second).getByRole("textbox", { name: t.vocab.addAlias })).toHaveValue("");
  });

  it("弹窗中的词条选择器：Esc 先收起列表，再按 Esc 才关闭弹窗", async () => {
    open("/vocab");
    const user = userEvent.setup();
    const list = await screen.findByRole("list", { name: t.vocab.listLabel });
    await user.type(screen.getByRole("textbox", { name: t.vocab.contains }), "rain");
    const row = await waitFor(() => {
      const b = within(list)
        .getAllByRole("button")
        .find((x) => x.querySelector("[class*=name]")?.textContent === "rain");
      expect(b).toBeDefined();
      return b as HTMLElement;
    });
    await user.click(row);
    const detail = await screen.findByRole("complementary", { name: "rain" });
    await user.click(within(detail).getByRole("button", { name: t.vocab.deprecate }));
    const dialog = await screen.findByRole("dialog", { name: t.vocab.deprecate });
    const picker = within(dialog).getByRole("combobox");
    await user.type(picker, "nigh");
    await within(dialog).findByRole("option", { name: /^night/ });
    await user.keyboard("{Escape}");
    expect(within(dialog).queryByRole("listbox")).toBeNull();
    expect(screen.getByRole("dialog", { name: t.vocab.deprecate })).toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.vocab.deprecate })).toBeNull(),
    );
  });

  it("统一对话框：预览按审核状态的改写数，可选同时弃用其它成员", async () => {
    const { db } = open(`/vocab?term=0`);
    const a = db.terms.byNameRow("school_uniform");
    act(() => {
      void db;
    });
    const r = renderApp(`/vocab?term=${a?.id}`, BASE_OPTS);
    const detail = await screen.findByRole("complementary", { name: "school_uniform" });
    const user = userEvent.setup();
    await user.click(within(detail).getByRole("button", { name: t.vocab.unify }));
    const dialog = await screen.findByRole("dialog", { name: t.vocab.unifyTitle });
    const preview = r.db.unifyPreview(r.db.terms.groupIdOfTerm(a?.id ?? 0) ?? "", {
      representative: a?.id ?? 0,
      deprecate_others: false,
    });
    await within(dialog).findByText(new RegExp(t.vocab.rewriteTotal(preview.total)));
    await user.click(within(dialog).getByRole("checkbox", { name: t.vocab.deprecateOthers }));
    const rec = recordRequests();
    await user.click(within(dialog).getByRole("button", { name: t.vocab.startUnify }));
    await waitFor(() =>
      expect(rec.requests.find((x) => x.path.endsWith("/unify"))?.body as TermUnifyRequest).toEqual(
        { representative: a?.id, deprecate_others: true },
      ),
    );
    rec.stop();
  });

  it("列表中在等价组里的词条带等价标记", async () => {
    open("/vocab");
    const list = await screen.findByRole("list", { name: t.vocab.listLabel });
    await userEvent.setup().type(screen.getByRole("textbox", { name: t.vocab.contains }), "school");
    const row = (name: string) =>
      within(list)
        .getAllByRole("button")
        .find(
          (b) =>
            b.textContent?.startsWith(name) && b.textContent.includes(t.terms.category.general),
        );
    // school_uniform 与 school uniform 等价（fixture）；school_bag 不在等价组中
    await waitFor(() => expect(row("school_uniform")).toBeDefined());
    expect(
      within(row("school_uniform") as HTMLElement).getByLabelText(t.vocab.equivalence),
    ).toBeInTheDocument();
    const other = within(list)
      .getAllByRole("button")
      .find(
        (b) =>
          !b.textContent?.startsWith("school_uniform") &&
          !b.textContent?.startsWith("school uniform"),
      );
    if (other) expect(within(other).queryByLabelText(t.vocab.equivalence)).toBeNull();
  });

  it("统一：没有要改写的基准时勾选「同时弃用其它成员」仍可执行；预览失败时显示错误", async () => {
    const { db } = open("/vocab");
    const a = db.terms.create({
      name: "zz_unused_a",
      category: "general",
      allow_near_duplicate: true,
    });
    const b = db.terms.create({
      name: "zz_unused_b",
      category: "general",
      allow_near_duplicate: true,
    });
    act(() => {
      db.addEquivalence({
        a: { kind: "library", term_id: a.term_id },
        b: { kind: "library", term_id: b.term_id },
      });
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("checkbox", { name: t.vocab.showDeprecated }));
    const list = await screen.findByRole("list", { name: t.vocab.listLabel });
    await user.type(screen.getByRole("textbox", { name: t.vocab.contains }), "zz_unused");
    const row = await waitFor(() => {
      const el = within(list)
        .getAllByRole("button")
        .find((x) => x.querySelector("[class*=name]")?.textContent === "zz_unused_a");
      expect(el).toBeDefined();
      return el as HTMLElement;
    });
    await user.click(row);
    const detail = await screen.findByRole("complementary", { name: "zz_unused_a" });
    await user.click(within(detail).getByRole("button", { name: t.vocab.unify }));
    const dialog = await screen.findByRole("dialog", { name: t.vocab.unifyTitle });
    await within(dialog).findByText(t.vocab.rewriteTotal(0));
    const start = within(dialog).getByRole("button", { name: t.vocab.startUnify });
    expect(start).toBeDisabled();
    await user.click(within(dialog).getByRole("checkbox", { name: t.vocab.deprecateOthers }));
    expect(start).toBeEnabled();
    await user.click(start);
    await waitFor(() => expect(db.terms.byNameRow("zz_unused_b")?.deprecated).toBe(true));
    // 预览失败：显示错误，不能开始
    server.use(
      http.post("*/api/equivalences/:group_id/unify/preview", () =>
        HttpResponse.json({ error: { code: "invalid_request", message: "boom" } }, { status: 400 }),
      ),
    );
    await user.click(within(detail).getByRole("button", { name: t.vocab.unify }));
    const again = await screen.findByRole("dialog", { name: t.vocab.unifyTitle });
    expect(await within(again).findByRole("alert")).toBeInTheDocument();
    expect(within(again).getByRole("button", { name: t.vocab.startUnify })).toBeDisabled();
  });

  it("筛选输入的长度上限（契约：contains 200、实体 120）", async () => {
    open("/vocab");
    expect(await screen.findByRole("textbox", { name: t.vocab.contains })).toHaveAttribute(
      "maxLength",
      "200",
    );
  });

  it("名称原样显示，不受「下划线显示为空格」影响", async () => {
    setUnderscoreAsSpace(true);
    open("/vocab");
    const list = await screen.findByRole("list", { name: t.vocab.listLabel });
    await userEvent
      .setup()
      .type(screen.getByRole("textbox", { name: t.vocab.contains }), "long_hair");
    expect(await within(list).findByText("long_hair")).toBeInTheDocument();
    expect(within(list).queryByText("long hair")).toBeNull();
  });
});

describe("词表 · 实体", () => {
  it("身份词条的补全只列出对应分类的资源库词条；新建后出现在列表中", async () => {
    const { db } = open("/vocab?tab=entities");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.vocab.newEntity }));
    const editor = await screen.findByRole("complementary", { name: t.vocab.newEntity });
    await user.type(within(editor).getByRole("textbox", { name: t.vocab.entityName }), "Chara 12");
    const rec = recordRequests();
    await user.type(
      within(editor).getByRole("combobox", { name: t.vocab.identityTerms }),
      "chara_12",
    );
    await within(editor).findByRole("option", { name: /^chara_12_\(vale\)/ });
    const termQuery = rec.requests.filter((r) => r.path === "/api/terms").pop();
    expect(termQuery).toBeDefined();
    await user.keyboard("{Enter}");
    await user.click(within(editor).getByRole("button", { name: t.vocab.create }));
    await waitFor(() =>
      expect(
        rec.requests.find((r) => r.method === "POST" && r.path === "/api/entities")?.body,
      ).toEqual({
        kind: "character",
        name: "Chara 12",
        note: null,
        terms: [db.terms.byNameRow("chara_12_(vale)")?.id],
        intrinsics: [],
      }),
    );
    rec.stop();
  });

  it("编辑器有未保存的修改时，重新拉取不覆盖它；实体的名称输入长度上限 120", async () => {
    const { db } = open("/vocab?tab=entities");
    const user = userEvent.setup();
    expect(await screen.findByRole("textbox", { name: t.vocab.contains })).toHaveAttribute(
      "maxLength",
      "120",
    );
    const row = await screen.findByRole("button", { name: /^Chara 8/ });
    await user.click(row);
    const editor = await screen.findByRole("complementary", { name: "Chara 8" });
    const nameInput = within(editor).getByDisplayValue("Chara 8");
    await user.clear(nameInput);
    await user.type(nameInput, "Chara 8 edited");
    // 别处修改实体：entities.changed → 重新拉取
    const other = db.terms.listEntities(null, "Series", 10, null).items[0];
    act(() => {
      db.patchEntity(other?.entity_id ?? "", { note: "elsewhere" });
    });
    await act(() => new Promise((r) => setTimeout(r, 700)));
    expect(within(editor).getByDisplayValue("Chara 8 edited")).toBeInTheDocument();
  });

  it("已关联实体的词条改分类被拒绝：提示与实体不符，分类不变", async () => {
    const r = renderApp("/library", BASE_OPTS);
    const chara = r.db.terms.byNameRow("chara_8_(vale)");
    act(() => {
      void r.router.navigate(`/vocab?term=${chara?.id}`);
    });
    const detail = await screen.findByRole("complementary", { name: "chara_8_(vale)" });
    const select = within(detail).getByRole("combobox", { name: t.vocab.category });
    fireEvent.change(select, { target: { value: "general" } });
    expect(await screen.findByText(t.vocab.categoryEntityConflict("Chara 8"))).toBeInTheDocument();
    expect(select).toHaveValue("character");
  });

  it("身份词条的选择器按 kind 的分类筛选（物件为 general）", async () => {
    open("/vocab?tab=entities");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.vocab.newEntity }));
    const editor = await screen.findByRole("complementary", { name: t.vocab.newEntity });
    fireEvent.change(within(editor).getByRole("combobox", { name: t.vocab.entityKindLabel }), {
      target: { value: "object" },
    });
    // 不筛分类时 mira_(vale)（character）排在最前；按 general 筛选后只有 *_mirror
    await user.type(within(editor).getByRole("combobox", { name: t.vocab.identityTerms }), "mir");
    // 等当前输入的结果显示出来（有 general 的词条），再断言 character 的不在其中
    const options = await within(editor).findAllByRole("option", { name: /mirror/ });
    expect(options.length).toBeGreaterThan(0);
    expect(within(editor).queryByRole("option", { name: /^mira_/ })).toBeNull();
  });
});

describe("词表 · 可定位", () => {
  it("词条详情的三态：默认（按规则的值）、是、否；选回默认时恢复规则", async () => {
    const { db } = open("/vocab");
    const user = userEvent.setup();
    const list = await screen.findByRole("list", { name: t.vocab.listLabel });
    await user.type(screen.getByRole("textbox", { name: t.vocab.contains }), "rain");
    const row = await waitFor(() => {
      const b = within(list)
        .getAllByRole("button")
        .find((x) => x.querySelector("[class*=name]")?.textContent === "rain");
      expect(b).toBeDefined();
      return b as HTMLElement;
    });
    await user.click(row);
    const detail = await screen.findByRole("complementary", { name: "rain" });
    const select = within(detail).getByRole("combobox", { name: t.vocab.localizable });
    expect(select).toHaveValue("default");
    expect(within(select).getByRole("option", { name: t.vocab.localizableDefaultIs(false) }));
    const rec = recordRequests();
    await user.selectOptions(select, "true");
    await waitFor(() => expect(db.terms.byNameRow("rain")?.localizableManual).toBe(true));
    await waitFor(() => expect(select).toHaveValue("true"));
    expect(within(select).getByRole("option", { name: t.vocab.localizableDefault }));
    await user.selectOptions(select, "default");
    await waitFor(() => expect(db.terms.byNameRow("rain")?.localizableManual).toBeNull());
    await waitFor(() => expect(select).toHaveValue("default"));
    expect(within(select).getByRole("option", { name: t.vocab.localizableDefaultIs(false) }));
    rec.stop();
    expect(rec.requests.filter((r) => r.method === "PATCH").map((r) => r.body)).toEqual([
      { localizable: true },
      { localizable: null },
    ]);
  });

  it("列表按可定位筛选", async () => {
    const { db } = open("/vocab");
    const user = userEvent.setup();
    const list = await screen.findByRole("list", { name: t.vocab.listLabel });
    const rec = recordRequests();
    await user.selectOptions(screen.getByRole("combobox", { name: t.vocab.localizable }), "true");
    await waitFor(() =>
      expect(rec.requests.some((r) => r.search.includes("localizable=true"))).toBe(true),
    );
    rec.stop();
    await waitFor(() => {
      const names = within(list)
        .getAllByRole("button")
        .map((b) => b.querySelector("[class*=name]")?.textContent ?? "");
      expect(names.length).toBeGreaterThan(0);
      for (const n of names) {
        const row = db.terms.byNameRow(n);
        expect(row && db.terms.brief(row).localizable).toBe(true);
      }
    });
  });
});
