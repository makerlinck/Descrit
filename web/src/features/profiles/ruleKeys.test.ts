import { describe, expect, it } from "vitest";
import { nextRuleKeys } from "./sections";

const start = (rules: object[]) => nextRuleKeys({ rules: [], keys: [], counter: 0 }, rules);

describe("nextRuleKeys", () => {
  it("规则移动时 key 跟着走；修改（新对象）继承原位置的 key；新增给新 key；不重复", () => {
    const a = { n: "a" };
    const b = { n: "b" };
    const c = { n: "c" };
    const s0 = start([a, b, c]);
    expect(s0.keys).toEqual(["rule-1", "rule-2", "rule-3"]);
    // 排序
    const s1 = nextRuleKeys(s0, [c, a, b]);
    expect(s1.keys).toEqual(["rule-3", "rule-1", "rule-2"]);
    // 修改 a（新对象，在原位置）
    const a2 = { n: "a2" };
    const s2 = nextRuleKeys(s1, [c, a2, b]);
    expect(s2.keys).toEqual(["rule-3", "rule-1", "rule-2"]);
    // 删除 c，新增 d
    const d = { n: "d" };
    const s3 = nextRuleKeys(s2, [a2, b, d]);
    expect(s3.keys).toEqual(["rule-1", "rule-2", "rule-4"]);
    // 同一个对象出现两次也不给重复的 key
    const s4 = nextRuleKeys(s3, [a2, a2]);
    expect(new Set(s4.keys).size).toBe(2);
  });
});
