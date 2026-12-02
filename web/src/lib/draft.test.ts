// 本地草稿：接受、拒绝、全部接受 / 拒绝、已被满足的条目按基准显示、撤销、是否有修改、
// 提交请求体（含 reject）、与服务端同步（静默载入或冲突）。
import { describe, expect, it } from "vitest";
import type { Baseline, BaselineContent, Proposal } from "../api/types";
import {
  acceptAll,
  acceptEntry,
  addTags,
  commitBody,
  createDraft,
  diffSummary,
  edit,
  isDirty,
  rebase,
  redo,
  rejectAll,
  rejectEntry,
  removeTag,
  syncWithServer,
  toggleGrounding,
  UNDO_LIMIT,
  undo,
  visibleEntries,
} from "./draft";

const ID = "a".repeat(64);

function baseline(content: Partial<BaselineContent> = {}, revision = 3): Baseline {
  const c: BaselineContent = {
    tags: ["1girl", "rain"],
    nl: null,
    nl_links: [],
    rating: "general",
    items: [],
    ...content,
  };
  return {
    asset_id: ID,
    revision,
    review_state: "draft",
    protected: false,
    reference_size: { width: 100, height: 80 },
    content: c,
    terms: [],
    nl_language: null,
    updated_at: null,
    review_batch: null,
  };
}

const TAGS: Proposal = {
  proposal_id: "01HZX3N2Q8B7K5M4R6T9V0W1Y2",
  asset_id: ID,
  kind: "tags",
  provider: "builtin:wd14",
  provider_version: "m@123",
  status: "pending",
  base_revision: 3,
  created_at: "2026-11-25T00:00:00Z",
  entries: [
    {
      key: "add:umbrella",
      op: "add",
      tag: "umbrella",
      category: "general",
      in_library: true,
      confidence: 0.9,
      reason: null,
      resolution: "open",
    },
    {
      key: "add:night",
      op: "add",
      tag: "night",
      category: "general",
      in_library: true,
      confidence: 0.6,
      reason: null,
      resolution: "open",
    },
    {
      key: "add:old",
      op: "add",
      tag: "old",
      category: "general",
      in_library: true,
      confidence: 0.5,
      reason: null,
      resolution: "rejected",
    },
    {
      key: "remove:rain",
      op: "remove",
      tag: "rain",
      category: "general",
      in_library: true,
      confidence: 0.1,
      reason: null,
      resolution: "open",
    },
  ],
};

const RATING: Proposal = {
  proposal_id: "01HZX3N2Q8B7K5M4R6T9V0W1Y3",
  asset_id: ID,
  kind: "rating",
  provider: "builtin:wd14",
  provider_version: "m@123",
  status: "pending",
  base_revision: 3,
  created_at: "2026-11-25T00:00:00Z",
  entries: [{ key: "set", op: "set", rating: "sensitive", confidence: 0.7, resolution: "open" }],
  scores: { general: 0.2, sensitive: 0.7, questionable: 0.05, explicit: 0.05 },
};

const PROPOSALS = [TAGS, RATING];

function entry(key: string) {
  const e = visibleEntries(createDraft(baseline()), PROPOSALS).find((x) => x.entry.key === key);
  if (!e) throw new Error(key);
  return e;
}

describe("本地草稿", () => {
  it("显示的条目：open、未被满足、未被拒绝；diff 摘要", () => {
    const d = createDraft(baseline());
    const keys = visibleEntries(d, PROPOSALS).map((e) => e.entry.key);
    expect(keys).toEqual(["add:umbrella", "add:night", "remove:rain", "set"]);
    expect(diffSummary(visibleEntries(d, PROPOSALS))).toEqual({ add: 2, remove: 1 });
    expect(isDirty(d)).toBe(false);
  });

  it("接受：add 追加到末尾、remove 从 tags 与条目关联中移除、set 设置分级；接受后按基准显示", () => {
    const item = {
      id: "it_1",
      label: "object" as const,
      text: "",
      content: null,
      bbox: [0, 0, 1, 1],
      terms: ["rain"],
    };
    let d = createDraft(baseline({ items: [item] }));
    d = acceptEntry(d, entry("add:umbrella"));
    expect(d.content.tags).toEqual(["1girl", "rain", "umbrella"]);
    d = acceptEntry(d, entry("remove:rain"));
    expect(d.content.tags).toEqual(["1girl", "umbrella"]);
    expect(d.content.items[0]?.terms).toEqual([]);
    d = acceptEntry(d, entry("set"));
    expect(d.content.rating).toBe("sensitive");
    expect(visibleEntries(d, PROPOSALS).map((e) => e.entry.key)).toEqual(["add:night"]);
    expect(isDirty(d)).toBe(true);
  });

  it("用户自己加上同一个词条：条目视为已满足，不再显示为提议", () => {
    const d = edit(createDraft(baseline()), { content: addTags(baseline().content, [" night "]) });
    expect(visibleEntries(d, PROPOSALS).map((e) => e.entry.key)).not.toContain("add:night");
  });

  it("拒绝：记入 rejects，chip 隐藏；有拒绝即为有修改", () => {
    let d = createDraft(baseline());
    d = rejectEntry(d, entry("add:night"));
    expect(d.rejects.get(TAGS.proposal_id)).toEqual(new Set(["add:night"]));
    expect(visibleEntries(d, PROPOSALS).map((e) => e.entry.key)).not.toContain("add:night");
    expect(isDirty(d)).toBe(true);
    expect(d.content).toBe(d.base);
  });

  it("全部接受（加入按置信度降序追加）与全部拒绝都是一步撤销", () => {
    const all = acceptAll(createDraft(baseline()), PROPOSALS);
    expect(all.content.tags).toEqual(["1girl", "umbrella", "night"]);
    expect(all.content.rating).toBe("sensitive");
    expect(all.undo).toHaveLength(1);
    expect(visibleEntries(all, PROPOSALS)).toHaveLength(0);
    const none = rejectAll(createDraft(baseline()), PROPOSALS);
    expect(none.rejects.get(TAGS.proposal_id)).toEqual(
      new Set(["add:umbrella", "add:night", "remove:rain"]),
    );
    expect(none.rejects.get(RATING.proposal_id)).toEqual(new Set(["set"]));
    expect(none.undo).toHaveLength(1);
  });

  it("撤销与重做；连续的同类修改合并；最多 100 步", () => {
    let d = createDraft(baseline());
    d = edit(d, { content: { ...d.content, nl: "a" } }, "nl");
    d = edit(d, { content: { ...d.content, nl: "ab" } }, "nl");
    expect(d.undo).toHaveLength(1);
    d = acceptEntry(d, entry("add:umbrella"));
    d = undo(d);
    expect(d.content.tags).toEqual(["1girl", "rain"]);
    expect(d.content.nl).toBe("ab");
    d = redo(d);
    expect(d.content.tags).toContain("umbrella");
    d = undo(undo(d));
    expect(d.content.nl).toBeNull();
    expect(isDirty(d)).toBe(false);
    for (let i = 0; i < UNDO_LIMIT + 20; i++)
      d = edit(d, { content: addTags(d.content, [`t${i}`]) });
    expect(d.undo).toHaveLength(UNDO_LIMIT);
  });

  it("提交请求体：完整 content 与 reject；已被本地内容满足的拒绝不发送；nl 去掉首尾空白", () => {
    let d = createDraft(baseline());
    d = rejectEntry(d, entry("add:night"));
    d = rejectEntry(d, entry("add:umbrella"));
    // 拒绝之后用户又自己加上了 umbrella：按接受处理
    d = edit(d, { content: { ...addTags(d.content, ["umbrella"]), nl: "  A girl.  " } });
    const body = commitBody(d, "verify", PROPOSALS);
    expect(body).toEqual({
      action: "verify",
      expected_revision: 3,
      content: {
        tags: ["1girl", "rain", "umbrella"],
        nl: "A girl.",
        nl_links: [],
        rating: "general",
        items: [],
      },
      reject: [{ proposal_id: TAGS.proposal_id, keys: ["add:night"] }],
    });
    expect(commitBody(createDraft(baseline()), "save_draft", PROPOSALS)).not.toHaveProperty(
      "reject",
    );
    expect(commitBody(d, "save_draft", PROPOSALS, 7).expected_revision).toBe(7);
  });

  it("服务端有更新的修订：没有修改时静默载入，有修改时标记冲突；基于最新继续", () => {
    const clean = createDraft(baseline());
    const newer = baseline({ tags: ["1girl"] }, 4);
    expect(syncWithServer(clean, newer)).toMatchObject({ baseRevision: 4, content: newer.content });
    const dirty = edit(clean, { content: removeTag(clean.content, "rain") });
    const marked = syncWithServer(dirty, newer);
    expect(marked.conflict).toEqual({ serverRevision: 4, action: null });
    expect(marked.content).toBe(dirty.content);
    expect(syncWithServer(dirty, baseline({}, 3))).toBe(dirty);
    const rebased = rebase(marked, newer);
    expect(rebased).toMatchObject({ baseRevision: 4, conflict: null, content: dirty.content });
  });

  it("Grounding：切换条目与词条的关联（词条必须在基准中）", () => {
    const item = {
      id: "it_1",
      label: "object" as const,
      text: "",
      content: null,
      bbox: [0, 0, 1, 1],
      terms: [],
    };
    let c: BaselineContent = { ...baseline().content, items: [item] };
    c = toggleGrounding(c, "it_1", "rain");
    expect(c.items[0]?.terms).toEqual(["rain"]);
    expect(toggleGrounding(c, "it_1", "nope")).toBe(c);
    expect(toggleGrounding(c, "it_1", "rain").items[0]?.terms).toEqual([]);
  });
});
