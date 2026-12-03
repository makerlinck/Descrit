// 标注模式的区域条目提议（虚线行与虚线框、score、OCR 原文、信号、逐条接受与拒绝、保存时过滤条目关联；
// 相关查询的合并：也匹配、重叠的警示标记、合并的框数与评估用的跨查询重叠对）
// 与 LLM 的分歧（remove 样式、理由作为第二行、没有置信度时不显示数值）。
import { QueryClientProvider } from "@tanstack/react-query";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { createQueryClient } from "../../App";
import type {
  BaselineItem,
  BaselineSaveDraft,
  ItemProposalEntry,
  ItemsSignals,
} from "../../api/types";
import { t } from "../../i18n/zh";
import type { MockDb } from "../../mocks/db";
import { installMockDb } from "../../mocks/node";
import { BASE_OPTS, openAnnotate, pickAsset } from "../../test/annotate";
import { recordRequests } from "../../test/renderApp";
import { type ItemEntry, ItemProposalCard } from "./annotate/ItemProposals";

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
          { kind: "term", text: "umbrella", status: "ok", boxes: 1, merged: 0 },
          { kind: "term", text: "hat", status: "empty", boxes: 0, merged: 0 },
          { kind: "custom", text: "lamp", status: "error", boxes: 0, merged: 0 },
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

describe("区域条目提议 · 相关查询的合并", () => {
  async function openMerged(signals: Partial<ItemsSignals> = {}) {
    const { asset } = picked();
    const id = asset.asset_id;
    const r = await openAnnotate(id, { seedRemote: true }, (db: MockDb) => {
      db.injectProposal(id, {
        kind: "items",
        provider: REGION,
        entries: [
          {
            item: item("it_propbluebow1", "object", {
              text: "blue bow",
              terms: ["blue_bow", "bow", "hair_ornament"],
            }),
            query: { kind: "term", text: "blue bow" },
            score: 0.82,
            also_matched: [
              { text: "bow", score: 0.64 },
              { text: "hair ornament", score: null },
            ],
            overlaps: ["red bow", "yellow bow"],
          },
          {
            item: item("it_propumbrel01", "object", { text: "umbrella" }),
            query: { kind: "term", text: "umbrella" },
            score: 0.5,
          },
        ],
        signals,
      });
    });
    const card = await screen.findByRole("region", { name: t.itemProposal.title });
    return { ...r, card };
  }

  it("行：也匹配的查询（有分数时带分数）与重叠的警示标记（说明也给读屏，接受与拒绝以它为描述）；接受与拒绝的名称不变；没有时不显示", async () => {
    const { card } = await openMerged();
    const [bow, umbrella] = within(card).getAllByRole("listitem") as [HTMLElement, HTMLElement];
    const also = bow.querySelector("[data-also-matched]");
    expect(also).toHaveTextContent(
      `${t.itemProposal.alsoMatched} bow ${t.itemProposal.score(0.64)} · hair ornament`,
    );
    const overlapText = t.itemProposal.overlapWith("red bow、yellow bow");
    expect(within(bow).getByText(overlapText)).toBeVisible();
    const marker = bow.querySelector("[data-overlaps]");
    expect(marker).toHaveAttribute("title", t.itemProposal.overlapHint);
    // 说明不只在 title 中：标记内有给读屏的文字，接受与拒绝以标记为描述
    expect(marker).toHaveTextContent(`${overlapText}。${t.itemProposal.overlapHint}`);
    // 第二行在查询文字与分数之后
    expect(bow.textContent).toMatch(/^object\s*blue bow\s*0\.82.*也匹配/);
    for (const action of [t.itemProposal.accept, t.itemProposal.reject]) {
      expect(
        within(bow).getByRole("button", { name: action(rowName("object", "blue bow")) }),
      ).toHaveAccessibleDescription(`${overlapText}。${t.itemProposal.overlapHint}`);
      expect(
        within(umbrella).getByRole("button", { name: action(rowName("object", "umbrella")) }),
      ).not.toHaveAttribute("aria-describedby");
    }
    expect(umbrella.querySelector("[data-also-matched]")).toBeNull();
    expect(umbrella.querySelector("[data-overlaps]")).toBeNull();
    // 没有合并与重叠对：底部不显示
    expect(card.querySelector('[data-signal="merged-boxes"]')).toBeNull();
    expect(card.querySelector('[data-signal="overlap-pairs"]')).toBeNull();
  });

  it("底部：合并的框数；跨查询重叠对默认收起，展开为表（关系、IoU、IoS、分数、结果），再按一次收起", async () => {
    const { card } = await openMerged({
      merged_boxes: 2,
      overlap_pairs: [
        {
          a: { text: "hair ornament", score: null },
          b: { text: "blue bow", score: 0.82 },
          relation: "generic",
          via: "implication",
          iou: 0.912,
          ios: 0.95,
          outcome: "merged",
        },
        {
          a: { text: "bow", score: 0.64 },
          b: { text: "blue bow", score: 0.82 },
          relation: "generic",
          via: "suffix",
          iou: 0.874,
          ios: 0.93,
          outcome: "merged",
        },
        {
          a: { text: "blue bow", score: 0.82 },
          b: { text: "red bow", score: 0.7 },
          relation: "sibling",
          via: null,
          iou: 0.85,
          ios: 0.9,
          outcome: "flagged",
        },
        {
          a: { text: "umbrella", score: 0.5 },
          b: { text: "neon sign", score: null },
          relation: "unrelated",
          via: null,
          iou: 0.31,
          ios: 0.6,
          outcome: "none",
        },
      ],
    });
    expect(card).toHaveTextContent(t.itemProposal.mergedBoxes(2));
    const toggle = within(card).getByRole("button", { name: t.itemProposal.overlapPairs(4) });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(within(card).queryByRole("table")).toBeNull();

    const user = userEvent.setup();
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    const table = within(card).getByRole("table", { name: t.itemProposal.overlapTable });
    const c = t.itemProposal.overlapColumns;
    expect(
      within(table)
        .getAllByRole("columnheader")
        .map((h) => h.textContent),
    ).toEqual([c.a, c.b, c.relation, c.iou, c.ios, c.score, c.outcome]);
    const rows = within(table)
      .getAllByRole("row")
      .slice(1)
      .map((r) =>
        within(r)
          .getAllByRole("cell")
          .map((x) => x.textContent),
      );
    expect(rows).toEqual([
      ["hair ornament", "blue bow", "A 泛于 B · 蕴含", "0.912", "0.950", "— / 0.82", "合并"],
      ["bow", "blue bow", "A 泛于 B · 后缀", "0.874", "0.930", "0.64 / 0.82", "合并"],
      ["blue bow", "red bow", "兄弟", "0.850", "0.900", "0.82 / 0.70", "标记"],
      ["umbrella", "neon sign", "无关", "0.310", "0.600", "0.50 / —", "—"],
    ]);
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(within(card).queryByRole("table")).toBeNull();
  });
});

describe("区域条目提议 · 较早的服务端", () => {
  it("条目没有 also_matched 与 overlaps 时照常显示（按空读取）", async () => {
    installMockDb({ ...BASE_OPTS, seedRemote: true });
    // 直接构造条目（不经过 mock 的提议）：模拟较早的服务端缺少这两个字段的响应
    const entry = {
      key: "add:it_propold00001",
      op: "add",
      item: item("it_propold00001", "object", { text: "umbrella" }),
      query: { kind: "term", text: "umbrella" },
      score: 0.7,
      resolution: "open",
    } as unknown as ItemProposalEntry;
    const e: ItemEntry = { proposalId: "p1", kind: "items", provider: REGION, entry };
    render(
      <QueryClientProvider client={createQueryClient()}>
        <ItemProposalCard
          provider={REGION}
          proposal={null}
          entries={[e]}
          terms={new Map()}
          highlightId={null}
          onAccept={() => {}}
          onReject={() => {}}
          onHighlight={() => {}}
        />
      </QueryClientProvider>,
    );
    const card = await screen.findByRole("region", { name: t.itemProposal.title });
    const row = within(card).getByRole("listitem");
    expect(row).toHaveTextContent("umbrella");
    expect(row.querySelector("[data-also-matched]")).toBeNull();
    expect(row.querySelector("[data-overlaps]")).toBeNull();
    expect(
      within(row).getByRole("button", {
        name: t.itemProposal.accept(rowName("object", "umbrella")),
      }),
    ).not.toHaveAttribute("aria-describedby");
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
