// 冲突横幅显示差异（M2a 遗留）：差异计算是纯函数；横幅列出词条增减、分级变化、NL 是否不同、条目数量。
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import type { BaselineContent } from "../../api/types";
import { t } from "../../i18n/zh";
import { conflictDiff } from "../../lib/conflictDiff";
import { setUnderscoreAsSpace } from "../../lib/reviewPrefs";
import { openAnnotate, pickAsset, tagsProposal, withTagsProposal } from "../../test/annotate";

const base: BaselineContent = {
  tags: ["rain", "night"],
  nl: "A street.",
  nl_links: [],
  rating: "general",
  items: [
    {
      id: "it_1",
      label: "object",
      text: "lamp",
      content: null,
      bbox: [0.1, 0.1, 0.2, 0.2],
      terms: [],
    },
    {
      id: "it_2",
      label: "object",
      text: "car",
      content: null,
      bbox: [0.3, 0.3, 0.2, 0.2],
      terms: [],
    },
  ],
};

describe("冲突差异（纯函数）", () => {
  it("词条增减、分级、NL 与条目的增 / 删 / 改", () => {
    const server: BaselineContent = {
      ...base,
      tags: ["rain", "umbrella"],
      rating: "sensitive",
      items: [
        { ...(base.items[0] as BaselineContent["items"][number]), text: "lamp post" },
        {
          id: "it_3",
          label: "object",
          text: "dog",
          content: null,
          bbox: [0.5, 0.5, 0.1, 0.1],
          terms: [],
        },
      ],
    };
    expect(conflictDiff(server, base)).toEqual({
      serverOnly: ["umbrella"],
      localOnly: ["night"],
      rating: { server: "sensitive", local: "general" },
      nl: null,
      items: { serverOnly: 1, localOnly: 1, changed: 1 },
      same: false,
    });
  });

  it("按规范化规则比较：首尾空白、空 NL 与 bbox 两位小数不算差异", () => {
    const local: BaselineContent = {
      ...base,
      nl: " A street. ",
      items: base.items.map((it) => ({ ...it, bbox: it.bbox.map((v) => v + 0.001) })),
    };
    expect(conflictDiff(base, local).same).toBe(true);
    expect(conflictDiff({ ...base, nl: null }, { ...base, nl: "  " }).nl).toBeNull();
  });
});

describe("冲突横幅", () => {
  it("列出服务端最新基准与本地草稿的词条差异", async () => {
    const { asset } = pickAsset(withTagsProposal(1));
    const { db } = await openAnnotate(asset.asset_id);
    const a = tagsProposal(db, asset.asset_id).entries[0];
    if (!a) throw new Error("entry");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `${t.review.accept} ${a.tag}` }));
    const server = db.getBaseline(asset.asset_id);
    db.commitBaseline(asset.asset_id, {
      action: "save_draft",
      expected_revision: server.revision,
      content: { ...server.content, tags: [...server.content.tags, "from_other_tab"] },
    });
    const banner = await screen.findByRole("alert");
    await waitFor(() => expect(within(banner).getByText("+ from_other_tab")).toBeInTheDocument());
    expect(within(banner).getByText(`− ${a.tag}`)).toBeInTheDocument();
  });

  it("下划线显示为空格时：普通词条按空格显示，verbatim 词条原样", async () => {
    setUnderscoreAsSpace(true);
    const { asset } = pickAsset(withTagsProposal(1));
    const { db } = await openAnnotate(asset.asset_id);
    const a = tagsProposal(db, asset.asset_id).entries[0];
    if (!a) throw new Error("entry");
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: `${t.review.accept} ${a.tag}` }));
    const server = db.getBaseline(asset.asset_id);
    db.commitBaseline(asset.asset_id, {
      action: "save_draft",
      expected_revision: server.revision,
      content: { ...server.content, tags: [...server.content.tags, "^_^", "from_other_tab"] },
    });
    const banner = await screen.findByRole("alert");
    await waitFor(() => expect(within(banner).getByText("+ from other tab")).toBeInTheDocument());
    expect(within(banner).getByText("+ ^_^")).toBeInTheDocument();
  });
});
