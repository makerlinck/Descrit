// NL 提议卡片上生成时所用的提示词：「提示词：名称 vN」；预设被删除之后显示正文哈希的前 8 位；
// 旧的提议没有这个字段时不显示。卡片上的「调用记录」打开抽屉。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { t } from "../../i18n/zh";
import type { MockDb } from "../../mocks/db";
import { openAnnotate, pickAsset } from "../../test/annotate";

const picked = () =>
  pickAsset((a, db) => {
    const c = db.getBaseline(a.asset_id).content;
    return c.tags.length >= 1 && c.nl === null && a.pending_proposals === 0;
  });

function seededPreset(db: MockDb) {
  const p = db.prompts.list(null).find((x) => !x.builtin);
  if (!p) throw new Error("no seeded preset");
  return p;
}

async function openWith(prompt: boolean) {
  const { asset } = picked();
  const id = asset.asset_id;
  let presetId = "";
  const r = await openAnnotate(id, { seedRemote: true }, (db) => {
    presetId = seededPreset(db).preset_id;
    db.injectProposal(id, {
      kind: "nl",
      provider: "llm:vlm-local/vision-7b",
      nl: "A girl stands in the rain.",
      links: [],
      ...(prompt ? { prompt: { preset: presetId, version: 2 } } : {}),
    });
  });
  const card = await screen.findByRole("region", { name: t.nlProposal.title });
  return { ...r, card, presetId };
}

describe("NL 提议 · 提示词", () => {
  it("显示「提示词：名称 vN」；预设被删除之后改为正文哈希的前 8 位", async () => {
    const { card, db, presetId } = await openWith(true);
    const row = card.querySelector<HTMLElement>("[data-prompt]");
    expect(row).toHaveTextContent(
      `${t.nlProposal.prompt}${t.nlProposal.promptLabel("详细描述", 2)}`,
    );
    const sha = db.prompts.get(presetId).versions.find((v) => v.version === 2)?.sha256 ?? "";
    act(() => db.prompts.delete(presetId));
    await waitFor(() =>
      expect(card.querySelector("[data-prompt]")).toHaveTextContent(
        t.nlProposal.promptLabel(sha.slice(0, 8), 2),
      ),
    );
    expect(card).not.toHaveTextContent("详细描述");
  });

  it("没有 prompt 字段的提议不显示；「调用记录」打开抽屉（这个资源没有记录）", async () => {
    const { card } = await openWith(false);
    expect(card.querySelector("[data-prompt]")).toBeNull();
    await userEvent.setup().click(within(card).getByRole("button", { name: t.nlProposal.calls }));
    const drawer = await screen.findByRole("dialog", { name: t.calls.title });
    await within(drawer).findByText(t.calls.none);
  });
});
