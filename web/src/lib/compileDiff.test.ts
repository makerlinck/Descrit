// CompileTrace → diff 片段（F2「diff 片段（每种去向）」）。
import { describe, expect, it } from "vitest";
import type { CompileTrace, TraceTag } from "../api/types";
import { itemSegments, outputTokens, segmentCounts, traceSegments } from "./compileDiff";

function tag(name: string, extra: Partial<TraceTag> = {}): TraceTag {
  return {
    name,
    deleted_by: [],
    renamed: [],
    transforms: [],
    verbatim: false,
    deduplicated: false,
    output: name,
    output_index: null,
    ...extra,
  };
}

function trace(extra: Partial<CompileTrace>): CompileTrace {
  return {
    revision: 3,
    review_state: "verified",
    skip_reason: null,
    tags: [],
    items: [],
    inserted: [],
    text: "",
    warnings: [],
    ...extra,
  };
}

// 基准：long_hair、artist_x（被规则 0 与 2 删除）、old_name（弃用 → new name）、smile (x)（括号转义）、
// a b（与前面的 a_b 转换后相同被去重）、a_b、V_tag（verbatim，不转换）；插入：开头 trig、结尾 rating_safe
const sample = trace({
  tags: [
    tag("long_hair", { output: "long hair", transforms: ["underscore"], output_index: 1 }),
    tag("artist_x", { deleted_by: [2, 0], output: null }),
    tag("old_name", {
      renamed: [{ reason: "deprecated", from: "old_name", to: "new_name" }],
      transforms: ["underscore"],
      output: "new name",
      output_index: 2,
    }),
    tag("smile (x)", { transforms: ["escape_parens"], output: "smile \\(x\\)", output_index: 3 }),
    tag("a_b", { transforms: ["underscore"], output: "a b", output_index: 4 }),
    tag("a b", { deduplicated: true, output: null }),
    tag("V_tag", { verbatim: true, output: "V_tag", output_index: 5 }),
    tag("rain", { output: "rain", output_index: 6 }),
  ],
  inserted: [
    { token: "rating_safe", rule: 1, position: "tail", deduplicated: false, output_index: 7 },
    { token: "trig", rule: 0, position: "head", deduplicated: false, output_index: 0 },
  ],
  text: "trig, long hair, new name, smile \\(x\\), a b, V_tag, rain, rating_safe",
});

describe("traceSegments", () => {
  it("开头的插入、基准顺序的 tags、结尾的插入；每种去向", () => {
    const segs = traceSegments(sample);
    expect(segs.map((s) => [s.kind, s.source])).toEqual([
      ["insert", "trig"],
      ["transform", "long_hair"],
      ["delete", "artist_x"],
      ["rename", "old_name"],
      ["transform", "smile (x)"],
      ["transform", "a_b"],
      ["dedupe", "a b"],
      ["keep", "V_tag"],
      ["keep", "rain"],
      ["insert", "rating_safe"],
    ]);
    const del = segs.find((s) => s.kind === "delete");
    expect(del?.rules).toEqual([0, 2]);
    expect(del?.output).toBeNull();
    expect(del?.outputIndex).toBeNull();
    const ren = segs.find((s) => s.kind === "rename");
    expect(ren?.output).toBe("new name");
    expect(ren?.renames).toEqual([{ reason: "deprecated", from: "old_name", to: "new_name" }]);
    expect(ren?.transforms).toEqual(["underscore"]);
    expect(segs.find((s) => s.source === "V_tag")?.verbatim).toBe(true);
    const ins = segs[0];
    expect(ins?.inserted).toBe(true);
    expect(ins?.rules).toEqual([0]);
    expect(ins?.position).toBe("head");
    expect(segmentCounts(segs)).toEqual({
      keep: 2,
      delete: 1,
      insert: 2,
      rename: 1,
      transform: 3,
      dedupe: 1,
    });
  });

  it("命名基准的改名与弃用替代依次记录", () => {
    const segs = traceSegments(
      trace({
        tags: [
          tag("silver hair", {
            renamed: [
              { reason: "deprecated", from: "silver hair", to: "grey_hair" },
              { reason: "target_vocabulary", from: "grey_hair", to: "gray_hair" },
            ],
            output: "gray_hair",
            output_index: 0,
          }),
        ],
        text: "gray_hair",
      }),
    );
    expect(segs[0]?.kind).toBe("rename");
    expect(segs[0]?.renames.map((r) => r.reason)).toEqual(["deprecated", "target_vocabulary"]);
  });

  it("被去重的插入（结尾的插入与内容词条相同）为 dedupe 且仍标为插入；同一位置按最终位置排列", () => {
    const segs = traceSegments(
      trace({
        tags: [tag("solo", { output_index: 2 })],
        inserted: [
          { token: "solo", rule: 2, position: "tail", deduplicated: true, output_index: null },
          { token: "b", rule: 1, position: "head", deduplicated: false, output_index: 1 },
          { token: "a", rule: 0, position: "head", deduplicated: false, output_index: 0 },
        ],
        text: "a, b, solo",
      }),
    );
    expect(segs.map((s) => [s.kind, s.source, s.inserted])).toEqual([
      ["insert", "a", true],
      ["insert", "b", true],
      ["keep", "solo", false],
      ["dedupe", "solo", true],
    ]);
  });

  it("跳过的资源没有片段", () => {
    expect(
      traceSegments(trace({ skip_reason: "review_state", text: null, tags: [], inserted: [] })),
    ).toEqual([]);
  });
});

describe("outputTokens", () => {
  it("按最终位置排列，推出分隔符；插入与被转换的词分别标出", () => {
    const out = outputTokens(sample);
    expect(out?.separator).toBe(", ");
    expect(out?.tokens.map((x) => x.text)).toEqual([
      "trig",
      "long hair",
      "new name",
      "smile \\(x\\)",
      "a b",
      "V_tag",
      "rain",
      "rating_safe",
    ]);
    expect(out?.tokens[0]?.inserted).toBe(true);
    expect(out?.tokens[1]?.changed).toBe(true);
    expect(out?.tokens[6]?.changed).toBe(false);
  });

  it("其它分隔符；一个 token；空产物", () => {
    expect(
      outputTokens(
        trace({
          tags: [tag("a", { output_index: 0 }), tag("b", { output_index: 1 })],
          text: "a | b",
        }),
      )?.separator,
    ).toBe(" | ");
    expect(
      outputTokens(trace({ tags: [tag("a", { output_index: 0 })], text: "a" }))?.tokens,
    ).toHaveLength(1);
    expect(outputTokens(trace({ text: "" }))).toEqual({ tokens: [], separator: "" });
  });

  it("text 与 token 对不上、位置有空缺、跳过时为 null", () => {
    expect(outputTokens(trace({ tags: [tag("a", { output_index: 0 })], text: "b" }))).toBeNull();
    expect(outputTokens(trace({ tags: [tag("a", { output_index: 1 })], text: "a" }))).toBeNull();
    expect(outputTokens(trace({ skip_reason: "rating", text: null }))).toBeNull();
  });
});

describe("itemSegments", () => {
  it("删除的条目带规则下标（升序）", () => {
    expect(
      itemSegments(
        trace({
          items: [
            { id: "it_1", label: "watermark", deleted_by: [3, 1] },
            { id: "it_2", label: "object", deleted_by: [] },
          ],
        }),
      ),
    ).toEqual([
      { id: "it_1", label: "watermark", deleted: true, rules: [1, 3] },
      { id: "it_2", label: "object", deleted: false, rules: [] },
    ]);
  });
});
