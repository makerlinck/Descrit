// M2b 的标注模式（F2）：补全范围（默认只请求 in_use=true；放宽后合并参考建议、资源库在前）、
// 下划线显示为空格、已弃用词条的「弃」小标与替换、in_library=false 的提议 chip 带「新」小标。
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { t } from "../../i18n/zh";
import { draftStore } from "../../lib/draft";
import { setCompletionScope, setUnderscoreAsSpace } from "../../lib/reviewPrefs";
import { openAnnotate, pickAsset } from "../../test/annotate";
import { recordRequests } from "../../test/renderApp";

async function typeInTagInput(text: string) {
  const user = userEvent.setup();
  const input = screen.getByRole("combobox", { name: t.review.tagInput });
  await user.click(input);
  await user.keyboard(text);
  return user;
}

describe("补全范围", () => {
  it("默认只列出资源库中使用的词条：只请求 GET /api/terms?q=&in_use=true", async () => {
    const { asset } = pickAsset((a) => a.review_state === "draft");
    await openAnnotate(asset.asset_id);
    const rec = recordRequests();
    await typeInTagInput("holding_");
    const list = await screen.findByRole("listbox", { name: t.review.tagInput });
    await waitFor(() => expect(list).toHaveAttribute("aria-busy", "false"));
    rec.stop();
    const terms = rec.requests.filter((r) => r.path === "/api/terms");
    expect(terms.length).toBeGreaterThan(0);
    expect(rec.requests.some((r) => r.path === "/api/reference-terms")).toBe(false);
  });

  it("同时包含已启用的参考词库：参考建议列在资源库词条之后并标出来源；选中后按新建流程新建", async () => {
    setCompletionScope("references");
    const { asset } = pickAsset((a) => a.review_state === "draft");
    const { db } = await openAnnotate(asset.asset_id);
    const rec = recordRequests();
    await typeInTagInput("holding_");
    const list = await screen.findByRole("listbox", { name: t.review.tagInput });
    await waitFor(() => expect(list).toHaveAttribute("aria-busy", "false"));
    expect(rec.requests.some((r) => r.path === "/api/reference-terms")).toBe(true);
    const options = within(list)
      .getAllByRole("option")
      .filter((o) => o.id);
    const texts = options.map((o) => o.textContent ?? "");
    // 资源库词条（holding_umbrella）在前，参考建议（来自 danbooru-2024，不在资源库中）在后
    const firstRef = texts.findIndex((x) => x.includes("danbooru-2024"));
    expect(firstRef).toBeGreaterThan(0);
    expect(texts.slice(0, firstRef).every((x) => !x.includes("danbooru-2024"))).toBe(true);
    // 选中一个参考建议：新建资源库词条（分类取参考词条映射后的分类）并加入
    const pick = options[firstRef] as HTMLElement;
    const name = (pick.textContent ?? "").replace("danbooru-2024", "");
    await userEvent.setup().click(pick);
    await waitFor(() => expect(db.terms.byNameRow(name)).toBeDefined());
    expect(db.terms.byNameRow(name)?.category).toBe("general");
    await waitFor(() => expect(draftStore.get(asset.asset_id)?.content.tags).toContain(name));
    rec.stop();
  });
});

describe("新词条分类的预览（有效分类，契约 63e3fe3）", () => {
  it("priority 在前的参考词库映射为 unknown、在后的为 general：建议显示 general，选中后按 general 新建", async () => {
    setCompletionScope("references");
    const { asset } = pickAsset((a) => a.review_state === "draft");
    const { db } = await openAnnotate(asset.asset_id);
    const enc = (s: string) => new TextEncoder().encode(s);
    // 先导入的排在前面：pu 把它映射为 unknown（来源分类 7），pg 映射为 general
    db.importReferenceVocabulary(enc("zz_eff_name,7,5\n"), "pu.csv", {
      name: "pu",
      format: "csv",
      enabled: true,
    });
    db.importReferenceVocabulary(enc("zz_eff_name,0,1\n"), "pg.csv", {
      name: "pg",
      format: "csv",
      enabled: true,
    });
    await typeInTagInput("zz_eff");
    const list = await screen.findByRole("listbox", { name: t.review.tagInput });
    await waitFor(() => expect(list).toHaveAttribute("aria-busy", "false"));
    const option = within(list)
      .getAllByRole("option")
      .find((o) => o.textContent?.startsWith("zz_eff_name"));
    if (!option) throw new Error("no reference option");
    expect(option.querySelector("[data-category]")).toHaveAttribute("data-category", "general");
    await userEvent.setup().click(option);
    await waitFor(() => expect(db.terms.byNameRow("zz_eff_name")?.category).toBe("general"));
  });
});

describe("词条名的显示与弃用", () => {
  it("下划线显示为空格：chip 显示为空格，存储与提交原样", async () => {
    setUnderscoreAsSpace(true);
    const { asset } = pickAsset((a, db) =>
      db.getBaseline(a.asset_id).content.tags.includes("long_hair"),
    );
    await openAnnotate(asset.asset_id);
    expect(await screen.findByText("long hair")).toBeInTheDocument();
    expect(draftStore.get(asset.asset_id)?.content.tags).toContain("long_hair");
  });

  it("已弃用的词条带「弃」小标；菜单中「替换为」保持原位置，是一次本地修改", async () => {
    const { asset } = pickAsset((a, db) => {
      const tags = db.getBaseline(a.asset_id).content.tags;
      return tags.includes("smile") && !tags.includes("hair_ornament");
    });
    const { db } = await openAnnotate(asset.asset_id);
    // smile 弃用、替代为 hair_ornament（经接口修改，事件让基准重新读取）
    const smile = db.terms.byNameRow("smile");
    const target = db.terms.byNameRow("hair_ornament");
    db.patchTerm(smile?.id ?? 0, { deprecated: true, replaced_by: target?.id ?? 0 });
    const chip = await screen.findByRole("button", { name: /^smile · / });
    await waitFor(() => expect(chip).toHaveTextContent(t.vocab.deprecatedBadge));
    const user = userEvent.setup();
    chip.focus();
    await user.keyboard("{ContextMenu}");
    const replace = await screen.findByRole("button", {
      name: t.review.replaceWith("hair_ornament"),
    });
    const before = db.getBaseline(asset.asset_id).content.tags;
    const at = before.indexOf("smile");
    await user.click(replace);
    const after = draftStore.get(asset.asset_id)?.content.tags ?? [];
    expect(after).not.toContain("smile");
    expect(after[at]).toBe("hair_ornament");
    // 只是本地修改
    expect(db.getBaseline(asset.asset_id).content.tags).toEqual(before);
  });

  it("还不在资源库中的提议词条（in_library=false）带「新」小标", async () => {
    const { asset } = pickAsset((a, db) =>
      db
        .listProposals(a.asset_id, ["pending"])
        .some(
          (p) =>
            p.kind === "tags" && p.entries.some((e) => e.resolution === "open" && !e.in_library),
        ),
    );
    const { db } = await openAnnotate(asset.asset_id);
    const entry = db
      .listProposals(asset.asset_id, ["pending"])
      .flatMap((p) => (p.kind === "tags" ? p.entries : []))
      .find((e) => e.resolution === "open" && !e.in_library);
    const chip = await screen.findByRole("button", {
      name: t.review.chipAddLabel(entry?.tag ?? "", t.terms.category[entry?.category ?? "unknown"]),
    });
    expect(chip).toHaveTextContent(t.review.newBadge);
  });
});
