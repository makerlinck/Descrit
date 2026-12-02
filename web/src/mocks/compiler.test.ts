// mock 编译器（简化实现）的单元测试：准入与警告、四种删除规则、插入与参数、渲染（改名、排序、字符转换、去重）。
import { describe, expect, it } from "vitest";
import type { BaselineContent, ProfileConfig, ReviewState, TermCategory } from "../api/types";
import { type CompileFacts, compile, hex64 } from "./compiler";
import { normalizeConfig, ref } from "./profileConfig";

const CATEGORY: Record<string, TermCategory> = {
  "1girl": "general",
  long_hair: "general",
  very_long_hair: "general",
  silver_hair: "general",
  red_eyes: "general",
  "chara_(x)": "character",
  artist_a: "artist",
  signature: "meta",
  ":3": "general",
  old_name: "general",
  new_name: "general",
};

const facts: CompileFacts = {
  category: (n) => CATEGORY[n] ?? "unknown",
  verbatim: (n) => n === ":3",
  classNames: (n) => (n in CATEGORY ? new Set([n]) : null),
  impliedBy: (n) =>
    n === "long_hair"
      ? new Set(["long_hair", "very_long_hair"])
      : n in CATEGORY
        ? new Set([n])
        : null,
  replacement: (n) => (n === "old_name" ? "new_name" : null),
  vocabularyName: (n, v) =>
    v === "01HZ00000000000000000000VB" && n === "new_name" ? "new-name" : null,
  entity: (id) =>
    id === "01JENTITY0000000000000000A"
      ? { identity: ["chara_(x)"], intrinsics: ["silver_hair", "red_eyes"] }
      : null,
  entities: () => [{ id: "01JENTITY0000000000000000A", identity: ["chara_(x)"] }],
};

function config(patch: Record<string, unknown> = {}): ProfileConfig {
  return normalizeConfig({
    schema: "descrit.profile.v1",
    admission: { review_states: ["verified"], require: ["tags"] },
    render: { format: "tags" },
    ...patch,
  });
}

function content(tags: string[], extra: Partial<BaselineContent> = {}): BaselineContent {
  return { tags, nl: null, nl_links: [], rating: "general", items: [], ...extra };
}

function run(
  c: BaselineContent,
  cfg: ProfileConfig,
  opts: { state?: ReviewState; bindings?: Record<string, string> } = {},
) {
  return compile({
    content: c,
    reviewState: opts.state ?? "verified",
    revision: 2,
    assetId: "a".repeat(64),
    config: cfg,
    bindings: opts.bindings ?? {},
    facts,
    seed: "s",
  });
}

describe("mock 编译器", () => {
  it("准入：审核状态 → 分级 → 必需字段；警告", () => {
    expect(run(content(["1girl"]), config(), { state: "draft" }).skipReason).toBe("review_state");
    const rated = config({
      admission: { review_states: ["verified"], ratings: ["sensitive"], require: ["tags"] },
    });
    expect(run(content(["1girl"]), rated).skipReason).toBe("rating");
    expect(run(content([]), config()).skipReason).toBe("missing_tags");
    const any = config({ admission: { review_states: ["empty", "draft", "verified"] } });
    const empty = run(content([]), any, { state: "empty" });
    expect(empty.status).toBe("ok");
    expect(empty.warnings).toEqual(["unannotated", "empty_content"]);
    expect(empty.text).toBe("");
    expect(run(content(["1girl"]), any, { state: "draft" }).warnings).toEqual(["unreviewed"]);
  });

  it("删除规则：分类、实体固有属性（含 present 与身份词条）、词条（蕴含展开）、条目", () => {
    const c = content(
      ["chara_(x)", "silver_hair", "red_eyes", "long_hair", "very_long_hair", "artist_a"],
      {
        items: [
          {
            id: "it_1",
            label: "watermark",
            text: "",
            content: null,
            bbox: [0, 0, 1, 1],
            terms: ["artist_a"],
          },
        ],
      },
    );
    const cfg = config({
      params: { entity: { type: "entity", required: true } },
      delete: [
        { type: "category", categories: ["artist"] },
        { type: "entity_intrinsics", entities: [ref("entity")], include_identity: true },
        { type: "terms", terms: ["long_hair"] },
        { type: "item_labels", labels: ["watermark"], with_grounded_terms: true },
      ],
    });
    const out = run(c, cfg, { bindings: { entity: "01JENTITY0000000000000000A" } });
    const by = Object.fromEntries(out.trace.tags.map((t) => [t.name, t.deleted_by]));
    expect(by).toEqual({
      "chara_(x)": [1],
      silver_hair: [1],
      red_eyes: [1],
      long_hair: [2],
      very_long_hair: [2],
      artist_a: [0, 3],
    });
    expect(out.skipReason).toBe("empty_output");
    expect(out.trace.items[0]?.deleted_by).toEqual([3]);
    // with_grounded_terms 按全部 item_labels 规则删除的条目的并集判断
    const two = content(["1girl", "signature"], {
      items: [
        {
          id: "it_1",
          label: "watermark",
          text: "",
          content: null,
          bbox: [0, 0, 1, 1],
          terms: ["signature"],
        },
        {
          id: "it_2",
          label: "censor",
          text: "",
          content: null,
          bbox: [0, 0, 1, 1],
          terms: ["signature"],
        },
      ],
    });
    const union = config({
      delete: [
        { type: "item_labels", labels: ["watermark"], with_grounded_terms: true },
        { type: "item_labels", labels: ["censor"] },
      ],
    });
    expect(run(two, union).text).toBe("1girl");
    const only = config({
      delete: [{ type: "item_labels", labels: ["watermark"], with_grounded_terms: true }],
    });
    expect(run(two, only).text).toBe("1girl, signature");
    // present 只删出现的实体；enabled=false 不生效；不展开蕴含
    const present = config({
      delete: [
        { type: "entity_intrinsics", entities: "present" },
        { type: "terms", terms: ["long_hair"], expand_implied: false },
        { type: "category", categories: ["general"], enabled: false },
      ],
    });
    const p = run(content(["chara_(x)", "silver_hair", "long_hair", "very_long_hair"]), present);
    expect(p.text).toBe("chara_(x), very_long_hair");
  });

  it("插入：参数代入、可选参数为空时不输出、分级映射；渲染：改名、字符转换、去重", () => {
    const cfg = config({
      params: { trigger: { type: "string" } },
      insert: [
        { type: "constant", tokens: [ref("trigger"), "long hair"], position: "head" },
        { type: "map", field: "rating", map: { general: "safe" }, position: "tail" },
      ],
      render: {
        format: "tags",
        underscore: "space",
        escape_parens: true,
        target_vocabulary: "01HZ00000000000000000000VB",
      },
    });
    const c = content(["long_hair", "old_name", "chara_(x)", ":3"]);
    const out = run(c, cfg, { bindings: { trigger: "zz" } });
    expect(out.text).toBe("zz, long hair, new-name, chara \\(x\\), :3, safe");
    const tags = Object.fromEntries(out.trace.tags.map((t) => [t.name, t]));
    expect(tags.long_hair?.deduplicated).toBe(true);
    expect(tags.long_hair?.output_index).toBe(null);
    expect(tags.old_name?.renamed.map((r) => r.reason)).toEqual([
      "deprecated",
      "target_vocabulary",
    ]);
    expect(tags["chara_(x)"]?.transforms).toEqual(["underscore", "escape_parens"]);
    expect(tags[":3"]?.transforms).toEqual([]);
    // 配置了字符转换：verbatim 的词条记录 verbatim（8ceaadc）
    expect(tags[":3"]?.verbatim).toBe(true);
    expect(tags.long_hair?.verbatim).toBe(false);
    expect(out.trace.inserted.map((i) => i.token)).toEqual(["zz", "long hair", "safe"]);
    // 可选参数未绑定：token 不输出
    expect(run(c, cfg).trace.inserted.map((i) => i.token)).toEqual(["long hair", "safe"]);
  });

  it("没有字符转换时 TraceTag.verbatim 总是 false（8ceaadc），被删除的词条同样", () => {
    const keep = run(content([":3", "long_hair"]), config());
    expect(keep.trace.tags.map((t) => t.verbatim)).toEqual([false, false]);
    const deleted = run(
      content([":3", "long_hair"]),
      config({ delete: [{ type: "terms", terms: [":3"] }] }),
    );
    expect(deleted.trace.tags.find((t) => t.name === ":3")?.verbatim).toBe(false);
    const parens = run(
      content([":3"]),
      config({ render: { format: "tags", escape_parens: true } }),
    );
    expect(parens.trace.tags[0]?.verbatim).toBe(true);
  });

  it("排序：category 与 shuffle（确定）", () => {
    const c = content(["1girl", "artist_a", "chara_(x)"]);
    expect(run(c, config({ render: { format: "tags", tag_order: "category" } })).text).toBe(
      "chara_(x), artist_a, 1girl",
    );
    const sh = config({ render: { format: "tags", tag_order: "shuffle" } });
    expect(run(c, sh).text).toBe(run(c, sh).text);
    expect(hex64("x")).toMatch(/^[0-9a-f]{64}$/);
  });
});
