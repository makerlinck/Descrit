// 词条输入（F2）：自动补全的键盘操作、粘贴逗号分隔的名称整体解析、近似重复对话框的三条路径。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { http } from "msw";
import { describe, expect, it } from "vitest";
import type { TermCreate, TermPatch } from "../../api/types";
import { t } from "../../i18n/zh";
import { server } from "../../mocks/node";
import { openAnnotate, pickAsset } from "../../test/annotate";
import { recordRequests } from "../../test/renderApp";

/** 基准中的词条 chip（不含提议） */
function baseChip(name: string) {
  return screen.queryByRole("button", {
    name: new RegExp(`^${name.replace(/[()]/g, "\\$&")} · `),
  });
}

/** 建议列表，等到显示的是当前输入的建议（aria-busy 为 false） */
async function settledList() {
  const list = await screen.findByRole("listbox", { name: t.review.tagInput });
  await waitFor(() => expect(list).toHaveAttribute("aria-busy", "false"));
  return list;
}

/** 词条建议的请求停住，直到放行（一定在建议返回之前按键） */
function holdSuggestions() {
  let release = () => {};
  const gate = new Promise<void>((r) => {
    release = r;
  });
  server.use(
    http.get("*/api/terms", async () => {
      await gate;
    }),
  );
  return () => act(() => release());
}

async function setup() {
  const { asset } = pickAsset((a) => a.review_state === "draft" && a.pending_proposals === 0);
  const r = await openAnnotate(asset.asset_id);
  const user = userEvent.setup();
  const input = screen.getByRole("combobox", { name: t.review.tagInput });
  await user.click(input);
  return { ...r, user, input };
}

describe("词条输入", () => {
  it("自动补全：↓ 移动、Enter 加入选中的词条，显示分类与 usage", async () => {
    const { user } = await setup();
    await user.keyboard("very_lo");
    const list = await settledList();
    const first = (await within(list).findAllByRole("option"))[0] as HTMLElement;
    expect(first).toHaveAttribute("aria-selected", "true");
    expect(first).toHaveTextContent("very_long_hair");
    await user.keyboard("{Enter}");
    await waitFor(() => expect(baseChip("very_long_hair")).not.toBeNull());

    await user.keyboard("long");
    // 去抖结束、建议返回之后（之前显示的是上一次的建议）
    const list2 = await settledList();
    expect(within(list2).getAllByRole("option")[0]).toHaveTextContent(/^long_hair/);
    const options = within(list2).getAllByRole("option");
    expect(options.length).toBeGreaterThan(2);
    await user.keyboard("{ArrowDown}");
    const second = options[1] as HTMLElement;
    await waitFor(() => expect(second).toHaveAttribute("aria-selected", "true"));
    const name =
      (second.textContent ?? "")
        .replace(/[\d,]+$/, "")
        .split(" → ")
        .pop() ?? "";
    await user.keyboard("{Enter}");
    await waitFor(() => expect(baseChip(name.trim())).not.toBeNull());
  });

  it("粘贴逗号分隔的多个名称：整体解析，已有的直接加入，词表外且没有近似重复的新建", async () => {
    const { user, db } = await setup();
    const rec = recordRequests();
    await user.paste("rain,  night , brand_new_x");
    await waitFor(() => expect(baseChip("brand_new_x")).not.toBeNull());
    expect(baseChip("rain")).not.toBeNull();
    expect(baseChip("night")).not.toBeNull();
    rec.stop();
    const resolve = rec.requests.filter((r) => r.path === "/api/terms/resolve");
    expect(resolve).toHaveLength(1);
    expect(resolve[0]?.body).toEqual({ names: ["rain", "night", "brand_new_x"] });
    const created = rec.requests.filter((r) => r.method === "POST" && r.path === "/api/terms");
    expect(created.map((r) => (r.body as TermCreate).name)).toEqual(["brand_new_x"]);
    expect(db.terms.byNameRow("brand_new_x")?.category).toBe("general");
  });

  it("近似重复：作为已有词条的别名（PATCH add_aliases），加入该词条", async () => {
    const { user, db } = await setup();
    const rec = recordRequests();
    await user.keyboard("Long Hair");
    await settledList();
    // 最后一项是「新建」
    await user.keyboard("{ArrowUp}{Enter}");
    const dialog = await screen.findByRole("dialog", { name: t.review.nearTitle });
    await user.click(within(dialog).getByRole("button", { name: t.review.asAliasOf("long_hair") }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.review.nearTitle })).toBeNull(),
    );
    await waitFor(() => expect(baseChip("long_hair")).not.toBeNull());
    rec.stop();
    const patch = rec.requests.find((r) => r.method === "PATCH");
    expect(patch?.body as TermPatch).toEqual({ add_aliases: ["Long Hair"] });
    expect(db.terms.byNameRow("long_hair")?.aliases).toContain("Long Hair");
  });

  it("近似重复：确实新建（allow_near_duplicate），用下拉中选择的分类", async () => {
    const { user, db } = await setup();
    const rec = recordRequests();
    await user.keyboard("School Uniform");
    const list = await screen.findByRole("listbox", { name: t.review.tagInput });
    const create = await within(list).findByText(t.review.createTerm("School Uniform"));
    await user.selectOptions(
      within(list).getByRole("combobox", { name: t.review.category }),
      "meta",
    );
    await user.click(create);
    const dialog = await screen.findByRole("dialog", { name: t.review.nearTitle });
    expect(within(dialog).getAllByRole("button", { name: /作为/ }).length).toBe(2);
    await user.click(within(dialog).getByRole("button", { name: t.review.createNew }));
    await waitFor(() => expect(baseChip("School Uniform")).not.toBeNull());
    rec.stop();
    const created = rec.requests.find((r) => r.method === "POST" && r.path === "/api/terms");
    expect(created?.body).toEqual({
      name: "School Uniform",
      category: "meta",
      allow_near_duplicate: true,
    });
    expect(db.terms.byNameRow("School Uniform")?.category).toBe("meta");
  });

  it("近似重复：取消时不加入、不新建", async () => {
    const { user } = await setup();
    const rec = recordRequests();
    await user.keyboard("Hair Ornament");
    await settledList();
    await user.keyboard("{ArrowUp}{Enter}");
    const dialog = await screen.findByRole("dialog", { name: t.review.nearTitle });
    await user.click(within(dialog).getByRole("button", { name: t.common.cancel }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.review.nearTitle })).toBeNull(),
    );
    rec.stop();
    expect(rec.requests.some((r) => r.path === "/api/terms" && r.method === "POST")).toBe(false);
    expect(rec.requests.some((r) => r.method === "PATCH")).toBe(false);
    expect(baseChip("Hair Ornament")).toBeNull();
  });

  it("建议返回之前按 Enter：输入不是已有词条或别名时不新建、不加入第一条建议，只打开建议列表", async () => {
    const { user, db } = await setup();
    const release = holdSuggestions();
    const rec = recordRequests();
    await user.keyboard("very_long{Enter}");
    // 按名称解析过（不是已有词条），没有新建
    await waitFor(() =>
      expect(rec.requests.find((r) => r.path === "/api/terms/resolve")?.body).toEqual({
        names: ["very_long"],
      }),
    );
    release();
    const list = await settledList();
    expect(within(list).getAllByRole("option")[0]).toHaveTextContent(/^very_long_hair/);
    expect(within(list).getByText(t.review.createTerm("very_long"))).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: t.review.tagInput })).toHaveValue("very_long");
    expect(baseChip("very_long")).toBeNull();
    expect(baseChip("very_long_hair")).toBeNull();
    expect(rec.requests.some((r) => r.method === "POST" && r.path === "/api/terms")).toBe(false);
    // 建议出现之后选中「新建」再按 Enter 才新建
    await user.keyboard("{ArrowUp}{Enter}");
    await waitFor(() => expect(baseChip("very_long")).not.toBeNull());
    rec.stop();
    expect(baseChip("very_long_hair")).toBeNull();
    expect(db.terms.byNameRow("very_long")?.category).toBe("general");
  });

  it("没有建议的新名称：第一次 Enter 只打开列表（只有「新建」），第二次 Enter 新建", async () => {
    const { user, db } = await setup();
    const release = holdSuggestions();
    const rec = recordRequests();
    await user.keyboard("xqzvw{Enter}");
    await waitFor(() =>
      expect(rec.requests.some((r) => r.path === "/api/terms/resolve")).toBe(true),
    );
    release();
    const list = await settledList();
    // 列表项（不含「新建」中分类选择的 option）
    const options = [...list.querySelectorAll(":scope > [role=option]")];
    expect(options).toHaveLength(1);
    expect(options[0]).toHaveTextContent(t.review.createTerm("xqzvw"));
    expect(rec.requests.some((r) => r.method === "POST" && r.path === "/api/terms")).toBe(false);
    await user.keyboard("{Enter}");
    await waitFor(() => expect(baseChip("xqzvw")).not.toBeNull());
    rec.stop();
    expect(db.terms.byNameRow("xqzvw")?.category).toBe("general");
  });

  it("建议返回之前按 Enter：输入的是已有词条的别名时直接加入该词条", async () => {
    const { user } = await setup();
    holdSuggestions();
    await user.keyboard("longhair{Enter}");
    await waitFor(() => expect(baseChip("long_hair")).not.toBeNull());
    expect(screen.getByRole("combobox", { name: t.review.tagInput })).toHaveValue("");
  });

  it("在下拉中选择分类后输入逗号：逗号前的新名称按所选分类新建", async () => {
    const { user, db } = await setup();
    const rec = recordRequests();
    await user.keyboard("brand_cat_a");
    const list = await screen.findByRole("listbox", { name: t.review.tagInput });
    await within(list).findByText(t.review.createTerm("brand_cat_a"));
    await user.selectOptions(
      within(list).getByRole("combobox", { name: t.review.category }),
      "meta",
    );
    await user.click(screen.getByRole("combobox", { name: t.review.tagInput }));
    await user.keyboard(",");
    await waitFor(() => expect(baseChip("brand_cat_a")).not.toBeNull());
    rec.stop();
    const created = rec.requests.find((r) => r.method === "POST" && r.path === "/api/terms");
    expect(created?.body).toMatchObject({ name: "brand_cat_a", category: "meta" });
    expect(db.terms.byNameRow("brand_cat_a")?.category).toBe("meta");
  });

  it("批量输入中有多个近似重复：取消只跳过当前名称，接着询问下一个", async () => {
    const { user } = await setup();
    const rec = recordRequests();
    await user.paste("Long Hair, School Uniform");
    let dialog = await screen.findByRole("dialog", { name: t.review.nearTitle });
    expect(within(dialog).getByText("Long Hair")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: t.common.cancel }));
    dialog = await screen.findByRole("dialog", { name: t.review.nearTitle });
    await waitFor(() => expect(within(dialog).getByText("School Uniform")).toBeInTheDocument());
    await user.click(within(dialog).getByRole("button", { name: t.review.createNew }));
    await waitFor(() => expect(baseChip("School Uniform")).not.toBeNull());
    expect(screen.queryByRole("dialog", { name: t.review.nearTitle })).toBeNull();
    rec.stop();
    const created = rec.requests.filter((r) => r.method === "POST" && r.path === "/api/terms");
    expect(created.map((r) => (r.body as TermCreate).name)).toEqual(["School Uniform"]);
    expect(baseChip("Long Hair")).toBeNull();
  });
});
