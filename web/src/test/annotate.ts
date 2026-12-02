// 标注模式的组件测试工具：在与 renderApp 相同参数的 MockDb 中挑选资源，并以标注模式打开单图视图。
import { act, screen, waitFor } from "@testing-library/react";
import { expect } from "vitest";
import type { AssetSummary, TagsProposal } from "../api/types";
import { t } from "../i18n/zh";
import { MockDb, type MockDbOptions } from "../mocks/db";
import { renderApp } from "./renderApp";

export const BASE_OPTS: Partial<MockDbOptions> = { seedJobs: false, seedCollections: false };

/** 资源库默认视图（未删除、导入时间倒序）的第一页中，满足条件的资源与它前后的资源 */
export function pickAsset(
  pred: (a: AssetSummary, db: MockDb, i: number) => boolean,
  opts: Partial<MockDbOptions> = {},
): { asset: AssetSummary; index: number; items: AssetSummary[] } {
  const db = new MockDb({ assetCount: 300, itemDelayMs: 0, seed: 7, ...BASE_OPTS, ...opts });
  try {
    const items = db.queryAssets({ filter: { status: "active" }, limit: 200 }).items;
    const index = items.findIndex((a, i) => i > 0 && i < items.length - 1 && pred(a, db, i));
    const asset = items[index];
    if (!asset) throw new Error("no matching asset");
    return { asset, index, items };
  } finally {
    db.dispose();
  }
}

/** 有 WD14 的待审 tags 提议（至少 n 条 add）的资源 */
export function withTagsProposal(n = 2) {
  return (a: AssetSummary, db: MockDb) =>
    a.pending_proposals > 0 &&
    db
      .listProposals(a.asset_id, null)
      .some((p) => p.kind === "tags" && p.provider === "builtin:wd14" && p.entries.length >= n);
}

export function tagsProposal(db: MockDb, assetId: string): TagsProposal {
  const p = db
    .listProposals(assetId, null)
    .find((x): x is TagsProposal => x.kind === "tags" && x.provider === "builtin:wd14");
  if (!p) throw new Error("no tags proposal");
  return p;
}

/** 以标注模式打开单图视图，等到面板出现；setup 在渲染之前修改 MockDb */
export async function openAnnotate(
  assetId: string,
  opts: Partial<MockDbOptions> = {},
  setup?: (db: MockDb) => void,
) {
  localStorage.setItem("descrit.viewerMode", "annotate");
  const r = renderApp(`/library?asset=${assetId}`, { ...BASE_OPTS, ...opts }, setup);
  await screen.findByRole("button", { name: new RegExp(`^${t.review.verify}`) });
  const viewer = await screen.findByRole("dialog", { name: r.db.getAsset(assetId).title });
  await waitFor(() => expect(viewer.contains(document.activeElement)).toBe(true));
  return { ...r, viewer, focusViewer: () => act(() => viewer.focus()) };
}
