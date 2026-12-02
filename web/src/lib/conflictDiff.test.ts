// 按词的差异：保留、删除与加入拼回两段文字；公共的首尾不参与计算；过长时退化为整段替换。
import { describe, expect, it } from "vitest";
import { type WordDiffPart, wordDiff } from "./conflictDiff";

const join = (parts: WordDiffPart[], skip: WordDiffPart["op"]) =>
  parts
    .filter((p) => p.op !== skip)
    .map((p) => p.text)
    .join("");

describe("wordDiff", () => {
  it.each([
    ["相同", "a red hat", "a red hat", [{ op: "keep", text: "a red hat" }]],
    [
      "中间替换",
      "a red hat today",
      "a blue hat today",
      [
        { op: "keep", text: "a " },
        { op: "remove", text: "red " },
        { op: "add", text: "blue " },
        { op: "keep", text: "hat today" },
      ],
    ],
    [
      "插入与删除",
      "girl in rain",
      "a girl standing in rain",
      [
        { op: "add", text: "a " },
        { op: "keep", text: "girl " },
        { op: "add", text: "standing " },
        { op: "keep", text: "in rain" },
      ],
    ],
    ["从空到有", "", "new text", [{ op: "add", text: "new text" }]],
    ["从有到空", "old text", "", [{ op: "remove", text: "old text" }]],
  ] as const)("%s", (_, from, to, expected) => {
    const parts = wordDiff(from, to);
    expect(parts).toEqual(expected);
    expect(join(parts, "add")).toBe(from);
    expect(join(parts, "remove")).toBe(to);
  });

  it("长文本（10000 字）：中间不同的部分过长时整段替换，首尾的公共部分仍保留", () => {
    const words = (prefix: string, n: number) =>
      Array.from({ length: n }, (_, i) => `${prefix}${i}`).join(" ");
    const from = `Start here. ${words("a", 1600)} The end.`;
    const to = `Start here. ${words("b", 1600)} The end.`;
    expect(from.length).toBeGreaterThan(8000);
    const parts = wordDiff(from, to);
    expect(parts.map((p) => p.op)).toEqual(["keep", "remove", "add", "keep"]);
    expect(join(parts, "add")).toBe(from);
    expect(join(parts, "remove")).toBe(to);
  });
});
