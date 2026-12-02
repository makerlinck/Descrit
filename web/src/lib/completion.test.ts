// 补全的合并与词条名的显示。
import { describe, expect, it } from "vitest";
import type { ReferenceTermMatch, TermMatch } from "../api/types";
import { mergeSuggestions } from "./completion";
import { displayName } from "./displayName";

function lib(id: number, name: string): TermMatch {
  return {
    term_id: id,
    name,
    category: "general",
    traits: [],
    deprecated: false,
    localizable: false,
    entity: null,
    usage: 3,
    matched_alias: null,
    matched_equivalent: null,
    equivalence_group_id: null,
  };
}

function ref(
  id: number,
  name: string,
  vocab: string,
  library: TermMatch | null = null,
): ReferenceTermMatch {
  return {
    reference_term_id: id,
    vocabulary_id: vocab,
    vocabulary_name: vocab,
    name,
    category: "general",
    count: 10,
    library_term: library
      ? {
          term_id: library.term_id,
          name: library.name,
          category: library.category,
          traits: library.traits,
          localizable: library.localizable,
          deprecated: false,
        }
      : null,
  };
}

describe("补全的合并", () => {
  it("资源库词条在前；已有对应资源库词条的参考建议不重复列出", () => {
    const a = lib(1, "long_hair");
    const out = mergeSuggestions(
      [a],
      [ref(10, "long_hair", "V1", a), ref(11, "long_hair_ornament", "V1")],
    );
    expect(out.map((o) => (o.kind === "term" ? `t:${o.term.name}` : `r:${o.ref.name}`))).toEqual([
      "t:long_hair",
      "r:long_hair_ornament",
    ]);
  });

  it("参考建议对应的资源库词条不在资源库结果中（例如使用次数为 0）：作为资源库词条列出", () => {
    const hidden = lib(2, "rare_term");
    const out = mergeSuggestions([], [ref(10, "rare", "V1", hidden)]);
    expect(out).toEqual([
      {
        kind: "term",
        term: expect.objectContaining({ name: "rare_term" }),
        via: expect.objectContaining({ reference_term_id: 10 }),
      },
    ]);
  });

  it("对应的资源库词条已弃用的参考建议不列出", () => {
    const old = lib(3, "old_name");
    const r = ref(12, "old_name", "V1", old);
    if (r.library_term) r.library_term.deprecated = true;
    expect(mergeSuggestions([], [r, ref(13, "old_named", "V1")])).toEqual([
      { kind: "reference", ref: expect.objectContaining({ reference_term_id: 13 }) },
    ]);
  });

  it("参考建议按参考词库分组", () => {
    const out = mergeSuggestions([], [ref(1, "a1", "V1"), ref(2, "b1", "V2"), ref(3, "a2", "V1")]);
    expect(out.map((o) => (o.kind === "reference" ? o.ref.name : ""))).toEqual(["a1", "a2", "b1"]);
  });
});

describe("displayName", () => {
  it("下划线显示为空格：开启时转换，verbatim 词条原样，关闭时原样", () => {
    expect(displayName({ name: "long_hair" }, { underscoreAsSpace: true })).toBe("long hair");
    expect(displayName({ name: "^_^", traits: ["verbatim"] }, { underscoreAsSpace: true })).toBe(
      "^_^",
    );
    expect(displayName({ name: "long_hair" }, { underscoreAsSpace: false })).toBe("long_hair");
  });
});
