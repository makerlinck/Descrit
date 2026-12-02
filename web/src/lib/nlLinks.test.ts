// 片段链接的纯函数：编辑时平移（含 emoji、代理对、输入法组合、粘贴、撤销）、保存时的有效链接、
// 人工添加（交叉与合并）、高亮的切分。区间按 UTF-16 码元计。
import { describe, expect, it } from "vitest";
import type { NlLink } from "../api/types";
import {
  addLink,
  changedRange,
  effectiveLinks,
  type LinkNode,
  linkTree,
  shiftLinks,
  spansCross,
  trimSpan,
} from "./nlLinks";

const L = (s: number, e: number, terms: string[] = ["x"], origin: NlLink["origin"] = "model") =>
  ({ span: [s, e], terms, item: null, origin }) as NlLink;
const spans = (links: readonly NlLink[]) => links.map((l) => l.span);
/** 链接覆盖的文字 */
const texts = (text: string, links: readonly NlLink[]) =>
  links.map((l) => text.slice(l.span[0], l.span[1]));

describe("shiftLinks", () => {
  // [说明, 旧文字, 新文字, 光标（新文字中改动的终点）, 旧链接区间, 期望的新链接文字, 期望丢弃数]
  const cases: [
    string,
    string,
    string,
    number | undefined,
    [number, number][],
    string[],
    number,
  ][] = [
    ["之前插入：平移", "red umbrella", "a red umbrella", 2, [[4, 12]], ["umbrella"], 0],
    ["之后插入：不变", "red umbrella", "red umbrella here", 17, [[0, 3]], ["red"], 0],
    ["正好在起点插入：平移", "umbrella", "red umbrella", 4, [[0, 8]], ["umbrella"], 0],
    ["正好在终点插入：不扩展", "red", "redness", 7, [[0, 3]], ["red"], 0],
    ["链接内部插入：丢弃", "umbrella", "umbXrella", 4, [[0, 8]], [], 1],
    ["删除跨过链接：丢弃", "a red umbrella", "a umbrella", 2, [[2, 5]], [], 1],
    ["删除紧贴在链接之前：平移", "a  red", "a red", 2, [[3, 6]], ["red"], 0],
    ["删除紧贴在链接之后：不变", "red  hat", "red hat", 4, [[0, 3]], ["red"], 0],
    [
      "替换中间一段：前后的链接各自处理",
      "red hat and blue coat",
      "red hat or blue coat",
      10,
      [
        [0, 7],
        [12, 21],
      ],
      ["red hat", "blue coat"],
      0,
    ],
    [
      "粘贴一大段：之后的链接平移",
      "girl. rain.",
      "girl. A long pasted sentence. rain.",
      30,
      [
        [0, 4],
        [6, 10],
      ],
      ["girl", "rain"],
      0,
    ],
    [
      "全部删除：全部丢弃",
      "red hat",
      "",
      0,
      [
        [0, 3],
        [4, 7],
      ],
      [],
      2,
    ],
    ["重复字符：按光标判断插在开头", "aa", "aaa", 1, [[0, 2]], ["aa"], 0],
    ["重复字符：没有光标时按公共前缀（插在末尾）", "aa", "aaa", undefined, [[0, 2]], ["aa"], 0],
    ["emoji 之后的链接按 UTF-16 平移", "😀 cat", "😀😀 cat", 4, [[3, 6]], ["cat"], 0],
    [
      "替换共用高位代理的 emoji：不切开代理对，链接在后面平移",
      "😀 cat",
      "😁 cat",
      2,
      [[3, 6]],
      ["cat"],
      0,
    ],
    ["链接本身是 emoji：前面插入时整体平移", "a 🐱 b", "a big 🐱 b", 6, [[2, 4]], ["🐱"], 0],
    [
      "替换链接中的 emoji（共用高位代理）：丢弃，不留下半个代理对",
      "a 😀 b",
      "a 😁 b",
      4,
      [[2, 4]],
      [],
      1,
    ],
    [
      "嵌套的链接：外层被改动时只丢弃相交的",
      "long silver hair",
      "long grey hair",
      9,
      [
        [0, 16],
        [5, 11],
        [12, 16],
      ],
      ["hair"],
      2,
    ],
  ];
  it.each(cases)("%s", (_, prev, next, caret, before, expected, dropped) => {
    const r = shiftLinks(
      prev,
      next,
      before.map(([s, e]) => L(s, e)),
      caret,
    );
    expect(texts(next, r.links)).toEqual(expected);
    expect(r.dropped).toBe(dropped);
    // 不会留下切开代理对的区间
    for (const l of r.links) {
      const [s, e] = l.span as [number, number];
      expect(next.charCodeAt(s) >= 0xdc00 && next.charCodeAt(s) <= 0xdfff).toBe(false);
      expect(next.charCodeAt(e - 1) >= 0xd800 && next.charCodeAt(e - 1) <= 0xdbff).toBe(false);
    }
  });

  it("重复的词：按光标判断改动的位置，链接留在原来的词上", () => {
    // 在 "red red" 的开头再输入 "red "：公共前缀会把改动推到末尾
    const links = [L(0, 3, ["red"]), L(4, 7, ["red"], "human")];
    expect(spans(shiftLinks("red red", "red red red", links, 4).links)).toEqual([
      [4, 7],
      [8, 11],
    ]);
    // 光标在末尾时是在末尾输入
    expect(spans(shiftLinks("red red", "red red red", links, 11).links)).toEqual([
      [0, 3],
      [4, 7],
    ]);
    // 删除开头的 "a"（光标在 0）：第二个 "a" 上的链接保留
    expect(spans(shiftLinks("aa b", "a b", [L(1, 2), L(3, 4)], 0).links)).toEqual([
      [0, 1],
      [2, 3],
    ]);
  });

  it("文字没有变化：链接原样返回", () => {
    const links = [L(0, 3)];
    const r = shiftLinks("abc", "abc", links);
    expect(r).toEqual({ links, dropped: 0 });
  });

  it("输入法组合：组合中的中间文字不计算，组合结束时按组合开始前的文字平移一次", () => {
    const before = "the cat";
    const links = [L(4, 7)];
    // 组合期间输入框依次为 "nthe cat"、"niothe cat"、"你the cat"（拼音逐字上屏前的中间状态）
    const steps = ["nthe cat", "niothe cat", "你the cat"];
    // 逐次计算会把中间状态当成改动；这里只用组合前后的两段文字
    const final = steps[steps.length - 1] as string;
    const r = shiftLinks(before, final, links, 1);
    expect(texts(final, r.links)).toEqual(["cat"]);
    expect(r.dropped).toBe(0);
    // 组合中预览（同样相对于组合开始前的文字）
    for (const mid of steps) {
      expect(texts(mid, shiftLinks(before, mid, links).links)).toEqual(["cat"]);
    }
  });

  it("撤销：改回原来的文字，没有丢弃的链接回到原位", () => {
    const prev = "a red umbrella in the rain";
    const links = [L(2, 14), L(22, 26)];
    const next = "a big red umbrella in the rain";
    const fwd = shiftLinks(prev, next, links, 6);
    const back = shiftLinks(next, prev, fwd.links, 2);
    expect(spans(back.links)).toEqual(spans(links));
    expect(back.dropped).toBe(0);
  });

  it("保持链接的其它字段", () => {
    const link: NlLink = { span: [4, 7], terms: ["cat"], item: "it_000000000001", origin: "human" };
    const r = shiftLinks("the cat", "see the cat", [link], 4);
    expect(r.links[0]).toEqual({ ...link, span: [8, 11] });
  });
});

describe("changedRange", () => {
  it.each([
    ["插入", "abc", "abXc", 3, { start: 2, oldEnd: 2, newEnd: 3 }],
    ["删除", "abXc", "abc", 2, { start: 2, oldEnd: 3, newEnd: 2 }],
    ["替换", "abc", "aXYc", 3, { start: 1, oldEnd: 2, newEnd: 3 }],
    ["代理对：前缀退回到代理对之前", "😀", "😁", 2, { start: 0, oldEnd: 2, newEnd: 2 }],
    ["代理对：后缀不从低位代理开始", "😀", "🈀", 2, { start: 0, oldEnd: 2, newEnd: 2 }],
  ] as const)("%s", (_, prev, next, caret, expected) => {
    expect(changedRange(prev, next, caret)).toEqual(expected);
  });

  it("相同的文字没有改动", () => {
    expect(changedRange("x", "x")).toBeNull();
  });
});

describe("effectiveLinks", () => {
  const items = ["it_000000000001", "it_000000000002"];
  // [说明, 链接, 草稿的 tags, 期望]
  const cases: [string, NlLink[], string[], NlLink[]][] = [
    [
      "词条都在 tags 中：原样",
      [L(0, 3, ["red", "hat"])],
      ["red", "hat"],
      [L(0, 3, ["red", "hat"])],
    ],
    ["去掉不在 tags 中的词条", [L(0, 3, ["red", "hat"])], ["hat"], [L(0, 3, ["hat"])]],
    ["词条都不在、没有条目：去掉整条", [L(0, 3, ["red"])], [], []],
    [
      "词条都不在、有条目：留下条目",
      [{ span: [0, 3], terms: ["red"], item: "it_000000000001", origin: "model" }],
      [],
      [{ span: [0, 3], terms: [], item: "it_000000000001", origin: "model" }],
    ],
    [
      "条目已不在 items 中：置为 null，词条还在时留下",
      [{ span: [0, 3], terms: ["red"], item: "it_00000000000x", origin: "surface" }],
      ["red"],
      [{ span: [0, 3], terms: ["red"], item: null, origin: "surface" }],
    ],
    [
      "条目不在、词条也不在：去掉",
      [{ span: [0, 3], terms: [], item: "it_00000000000x", origin: "human" }],
      ["red"],
      [],
    ],
  ];
  it.each(cases)("%s", (_, links, tags, expected) => {
    expect(effectiveLinks(links, tags, items)).toEqual(expected);
  });

  it("不修改输入：之后再接受词条，草稿中的链接仍完整", () => {
    const links = [L(0, 3, ["red", "hat"])];
    effectiveLinks(links, ["hat"], []);
    expect(links[0]?.terms).toEqual(["red", "hat"]);
    expect(effectiveLinks(links, ["red", "hat"], [])).toEqual(links);
  });
});

describe("addLink", () => {
  const base = [L(0, 4, ["a"]), L(10, 20, ["b"]), L(12, 15, ["c"])];
  it.each([
    [
      "不相交：加入并按区间排序",
      [5, 8],
      "ok",
      [
        [0, 4],
        [5, 8],
        [10, 20],
        [12, 15],
      ],
    ],
    [
      "嵌套在已有链接内：允许",
      [16, 19],
      "ok",
      [
        [0, 4],
        [10, 20],
        [12, 15],
        [16, 19],
      ],
    ],
    [
      "包含已有链接：允许",
      [0, 9],
      "ok",
      [
        [0, 9],
        [0, 4],
        [10, 20],
        [12, 15],
      ],
    ],
    ["部分交叉：拒绝", [3, 6], "crossing", null],
    ["与嵌套的链接交叉：拒绝", [14, 18], "crossing", null],
  ] as const)("%s", (_, span, outcome, expected) => {
    const r = addLink(base, [span[0], span[1]], ["n"], null);
    if (outcome === "ok") {
      expect(r.ok).toBe(true);
      if (r.ok) {
        expect(spans(r.links)).toEqual(expected);
        expect(r.links.find((l) => l.span[0] === span[0] && l.span[1] === span[1])?.origin).toBe(
          "human",
        );
      }
    } else {
      expect(r).toEqual({ ok: false, reason: outcome });
    }
  });

  it("区间与已有的相同：合并到那一条（词条取并集，origin 改为 human）", () => {
    const r = addLink(base, [0, 4], ["a", "z"], "it_000000000001");
    expect(r.ok && r.links).toEqual([
      { span: [0, 4], terms: ["a", "z"], item: "it_000000000001", origin: "human" },
      base[1],
      base[2],
    ]);
  });

  it("没有词条也没有条目：拒绝", () => {
    expect(addLink(base, [5, 8], [], null)).toEqual({ ok: false, reason: "empty" });
  });

  it("spansCross 只认部分交叉", () => {
    expect(spansCross([0, 5], [3, 8])).toBe(true);
    expect(spansCross([3, 8], [0, 5])).toBe(true);
    expect(spansCross([0, 5], [5, 8])).toBe(false);
    expect(spansCross([0, 8], [2, 5])).toBe(false);
    expect(spansCross([0, 5], [0, 5])).toBe(false);
  });
});

describe("trimSpan", () => {
  it.each([
    ["去掉两端空白", "  red hat  ", 0, 11, [2, 9]],
    ["反向选择", "red hat", 7, 4, [4, 7]],
    ["只有空白", "a   b", 1, 4, null],
    ["空选区", "abc", 1, 1, null],
  ] as const)("%s", (_, text, s, e, expected) => {
    expect(trimSpan(text, s, e)).toEqual(expected);
  });
});

describe("linkTree", () => {
  const flat = (nodes: readonly LinkNode[]): string =>
    nodes
      .map((n) => (n.kind === "text" ? n.text : `[${n.link.origin[0]}:${flat(n.children)}]`))
      .join("");
  it.each([
    ["没有链接", "a red hat", [], "a red hat"],
    ["并列", "a red hat", [L(2, 5), L(6, 9, ["x"], "surface")], "a [m:red] [s:hat]"],
    [
      "嵌套（外层在前）",
      "long silver hair",
      [L(5, 11, ["x"], "human"), L(0, 16)],
      "[m:long [h:silver] hair]",
    ],
    ["起点相同的嵌套", "red hat", [L(0, 3, ["x"], "surface"), L(0, 7)], "[m:[s:red] hat]"],
    ["交叉的后一条不画", "abcdef", [L(0, 4), L(2, 6, ["x"], "human")], "[m:abcd]ef"],
    ["超出文字的不画", "abc", [L(1, 9)], "abc"],
  ] as const)("%s", (_, text, links, expected) => {
    expect(flat(linkTree(text, links))).toBe(expected);
  });

  it("文字完整保留（10000 字、200 条链接）", () => {
    const word = "word ";
    const text = word.repeat(2000);
    const links = Array.from({ length: 200 }, (_, i) => L(i * 50, i * 50 + 4));
    const nodes = linkTree(text, links);
    const all = (ns: readonly LinkNode[]): string =>
      ns.map((n) => (n.kind === "text" ? n.text : all(n.children))).join("");
    expect(all(nodes)).toBe(text);
    expect(nodes.filter((n) => n.kind === "link")).toHaveLength(200);
  });
});
