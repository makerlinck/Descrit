// 标注模式的区域条目提议（虚线行与虚线框、score、OCR 原文、信号、逐条接受与拒绝、保存时过滤条目关联）
// 与 LLM 的分歧（remove 样式、理由作为第二行、没有置信度时不显示数值）。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { BaselineItem, BaselineSaveDraft } from "../../api/types";
import { t } from "../../i18n/zh";
import type { MockDb } from "../../mocks/db";
import { openAnnotate, pickAsset } from "../../test/annotate";
import { recordRequests } from "../../test/renderApp";

const commits = (rec: ReturnType<typeof recordRequests>) =>
  rec.requests.filter((r) => r.method === "POST" && /\/baseline$/.test(r.path));

const picked = () =>
  pickAsset((a, db) => {
    const c = db.getBaseline(a.asset_id).content;
    return c.tags.length >= 2 && c.items.length === 0 && a.pending_proposals === 0;
  });

const REGION = "region:locate-local";

function item(id: string, label: BaselineItem["label"], extra: Partial<BaselineItem> = {}) {
  return {
    id,
    label,
    text: "",
    content: null,
    bbox: [-20, -20, 10, 10],
    terms: [],
    ...extra,
  } as BaselineItem;
}

async function openWithItems() {
  const { asset } = picked();
  const id = asset.asset_id;
  let tags: string[] = [];
  let pid = "";
  const r = await openAnnotate(id, { seedRemote: true }, (db: MockDb) => {
    tags = db.getBaseline(id).content.tags;
    pid = db.injectProposal(id, {
      kind: "items",
      provider: REGION,
      entries: [
        {
          item: item("it_propumbrel01", "object", {
            text: "umbrella",
            terms: [tags[0] as string, "not_in_tags"],
          }),
          query: { kind: "term", text: "umbrella" },
          score: 0.82,
        },
        {
          item: item("it_proptext0001", "text", { text: "shop sign", content: "営業中\nOPEN" }),
          query: { kind: "text", text: "text" },
          score: null,
        },
        {
          item: item("it_propwmark001", "watermark", { content: "@artist" }),
          query: { kind: "watermark", text: "watermark" },
          score: 0.5,
        },
      ],
      signals: {
        queries: [
          { kind: "term", text: "umbrella", status: "ok", boxes: 1 },
          { kind: "term", text: "hat", status: "empty", boxes: 0 },
          { kind: "custom", text: "lamp", status: "error", boxes: 0 },
        ],
        not_located: ["hat"],
        dropped_boxes: 2,
      },
    });
  });
  const card = await screen.findByRole("region", { name: t.itemProposal.title });
  return { ...r, id, pid, tags, card };
}

const rowName = (label: BaselineItem["label"], query: string) =>
  t.itemProposal.rowName(t.itemLabel[label], query);

describe("区域条目提议", () => {
  it("虚线行：标签、查询、score（为 null 时不显示）、原文原样；画布上为虚线框，聚焦一行时加粗；信号", async () => {
    const { card, viewer } = await openWithItems();
    expect(card).toHaveTextContent("locate-local");
    const rows = within(card).getAllByRole("listitem");
    expect(rows).toHaveLength(3);
    const [umbrella, text, mark] = rows as [HTMLElement, HTMLElement, HTMLElement];
    expect(umbrella).toHaveTextContent("object");
    expect(umbrella).toHaveTextContent("umbrella");
    expect(umbrella).toHaveTextContent("0.82");
    expect(text.textContent).not.toMatch(/\d\.\d\d/);
    // OCR 原文原样（含换行），读屏先读「原文」
    expect(text.textContent).toContain(`${t.itemProposal.content}：営業中\nOPEN`);
    expect(mark).toHaveTextContent("@artist");
    expect(mark).toHaveTextContent("0.50");

    const boxes = viewer.querySelectorAll("[data-proposed]");
    expect([...boxes].map((b) => b.getAttribute("data-proposed"))).toEqual([
      "it_propumbrel01",
      "it_proptext0001",
      "it_propwmark001",
    ]);
    const accept = within(umbrella).getByRole("button", {
      name: t.itemProposal.accept(rowName("object", "umbrella")),
    });
    expect(viewer.querySelector("[data-dim]")).toBeNull();
    act(() => accept.focus());
    expect(viewer.querySelector('[data-proposed="it_propumbrel01"]')).toHaveAttribute(
      "data-highlighted",
      "true",
    );
    // 框外的画面暗化（挖空的位置见 BboxDim.test.tsx）
    expect(viewer.querySelector("[data-dim]")).toHaveAttribute("data-dim", "it_propumbrel01");
    act(() => accept.blur());
    expect(viewer.querySelector('[data-proposed="it_propumbrel01"]')).not.toHaveAttribute(
      "data-highlighted",
    );
    expect(viewer.querySelector("[data-dim]")).toBeNull();

    expect(card).toHaveTextContent(t.itemProposal.notLocated("hat"));
    expect(card).toHaveTextContent(t.itemProposal.droppedBoxes(2));
    expect(card).toHaveTextContent(t.itemProposal.erroredQueries(1));
  });

  it("逐条接受与拒绝：接受的进入条目列表与画布；保存时条目关联只留 tags 中的词条，拒绝随 reject 发送", async () => {
    const { card, viewer, pid, tags } = await openWithItems();
    const user = userEvent.setup();
    await user.click(
      within(card).getByRole("button", {
        name: t.itemProposal.accept(rowName("object", "umbrella")),
      }),
    );
    await user.click(
      within(card).getByRole("button", {
        name: t.itemProposal.reject(rowName("watermark", "watermark")),
      }),
    );
    expect(within(card).getAllByRole("listitem")).toHaveLength(1);
    const list = screen.getByRole("list", { name: t.review.itemList });
    expect(list.querySelector('[data-item="it_propumbrel01"]')).not.toBeNull();
    expect(viewer.querySelector('g[data-item="it_propumbrel01"]')).not.toBeNull();
    expect(viewer.querySelector('[data-proposed="it_propumbrel01"]')).toBeNull();
    expect(viewer.querySelector('[data-proposed="it_propwmark001"]')).toBeNull();

    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: new RegExp(`^${t.review.saveDraft}`) }));
    await waitFor(() => expect(commits(rec)).toHaveLength(1));
    rec.stop();
    const body = commits(rec)[0]?.body as BaselineSaveDraft;
    expect(body.content.items).toEqual([
      item("it_propumbrel01", "object", { text: "umbrella", terms: [tags[0] as string] }),
    ]);
    expect(body.reject).toEqual([{ proposal_id: pid, keys: ["add:it_propwmark001"] }]);
    expect(body).not.toHaveProperty("accept");
    // 保存之后剩下的一条仍待审
    await waitFor(() =>
      expect(
        within(screen.getByRole("region", { name: t.itemProposal.title })).getAllByRole("listitem"),
      ).toHaveLength(1),
    );
  });
});

describe("LLM 的分歧", () => {
  it("按 remove 样式显示，理由作为第二行（也是 chip 的描述），没有置信度时不显示数值；接受后移除词条", async () => {
    const { asset } = picked();
    const id = asset.asset_id;
    let tag = "";
    const reason = "The scene is indoors; no rain is visible.";
    const { db } = await openAnnotate(id, { seedRemote: true }, (db: MockDb) => {
      tag = db.getBaseline(id).content.tags[1] as string;
      db.injectProposal(id, {
        kind: "tags",
        provider: "llm:vlm-local/vision-7b",
        removes: [{ tag, reason }],
      });
    });
    const chip = await screen.findByRole("button", { description: reason });
    expect(chip.getAttribute("aria-label")).toMatch(new RegExp(`^− ${tag} · `));
    const box = chip.closest("[data-chip]") as HTMLElement;
    expect(box.textContent).not.toMatch(/\d\.\d\d/);
    expect(screen.getByText(reason)).toBeVisible();
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: `${t.review.accept} ${tag}` }));
    expect(screen.queryByText(reason)).toBeNull();
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: new RegExp(`^${t.review.saveDraft}`) }));
    await waitFor(() => expect(commits(rec)).toHaveLength(1));
    rec.stop();
    const body = commits(rec)[0]?.body as BaselineSaveDraft | undefined;
    expect(body?.content.tags).not.toContain(tag);
    await waitFor(() => expect(db.getBaseline(id).content.tags).not.toContain(tag));
  });
});
