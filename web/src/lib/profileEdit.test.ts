// biome-ignore-all lint/suspicious/noTemplateCurlyInString: 参数引用 ${name} 是配置中的字面量
// profile 编辑器的规则操作（F2「profile 编辑器的规则增删改、排序、开关与参数位置」）。
import { describe, expect, it } from "vitest";
import type { ProfileConfig } from "../api/types";
import {
  addParam,
  addRule,
  blankConfig,
  completeConfig,
  configKey,
  configProblems,
  literalEntityIds,
  moveRule,
  newDeleteRule,
  newInsertRule,
  paramRef,
  paramUsages,
  parseParamRef,
  pointerSection,
  pointerWithin,
  removeParam,
  removeRule,
  renameParam,
  sameConfig,
  toggleRule,
  updateRule,
} from "./profileEdit";

const ENTITY = "01JD0000000000000000000000";

function lora(): ProfileConfig {
  return completeConfig({
    params: {
      trigger: { type: "string", required: false },
      entity: { type: "entity", required: true },
    },
    admission: { review_states: ["sampled", "verified"], require: ["tags"] },
    delete: [{ type: "entity_intrinsics", entities: ["${entity}"], include_identity: true }],
    insert: [{ type: "constant", tokens: ["${trigger}"], position: "head" }],
    render: { format: "tags", underscore: "space" },
  });
}

describe("默认值与比较", () => {
  it("按契约的 default 补全；label 与 description 不补", () => {
    const c = lora();
    expect(c.params.trigger).toEqual({ type: "string", required: false });
    expect(c.admission.ratings).toBeNull();
    expect(c.delete[0]).toMatchObject({ enabled: true, include_identity: true });
    expect(c.delete[0]).not.toHaveProperty("label");
    expect(c.render).toEqual({
      format: "tags",
      target_vocabulary: null,
      tag_order: "baseline",
      shuffle_seed: null,
      underscore: "space",
      escape_parens: false,
      separator: ", ",
    });
  });

  it("键序不同、缺省值写出与否都视为同一份配置；改动后不同", () => {
    const a = lora();
    const b = {
      ...a,
      render: { separator: ", ", format: "tags" as const, underscore: "space" as const },
    };
    expect(sameConfig(a, b)).toBe(true);
    expect(configKey(a)).toBe(configKey(completeConfig(b)));
    expect(sameConfig(a, toggleRule(a, "delete", 0))).toBe(false);
  });

  it("空白配置：sampled / verified、必需 tags、没有规则", () => {
    const c = blankConfig();
    expect(c.admission).toEqual({
      review_states: ["sampled", "verified"],
      ratings: null,
      require: ["tags"],
    });
    expect(c.delete).toEqual([]);
    expect(configProblems(c)).toEqual([]);
  });
});

describe("规则", () => {
  it("增、改、删、开关", () => {
    let c = blankConfig();
    c = addRule(c, "delete", newDeleteRule("category"));
    c = addRule(c, "delete", newDeleteRule("terms"));
    expect(c.delete.map((r) => r.type)).toEqual(["category", "terms"]);
    c = updateRule(c, "delete", 1, {
      type: "terms",
      terms: ["signature"],
      expand_implied: false,
      enabled: true,
    });
    expect(c.delete[1]).toEqual({
      type: "terms",
      terms: ["signature"],
      expand_implied: false,
      enabled: true,
    });
    c = toggleRule(c, "delete", 0);
    expect(c.delete[0]?.enabled).toBe(false);
    c = toggleRule(c, "delete", 0);
    expect(c.delete[0]?.enabled).toBe(true);
    c = removeRule(c, "delete", 0);
    expect(c.delete.map((r) => r.type)).toEqual(["terms"]);
    // 越界不变
    expect(updateRule(c, "delete", 5, newDeleteRule("category"))).toBe(c);
    expect(removeRule(c, "delete", -1)).toBe(c);
  });

  it("排序：移到目标位置，其余顺序不变；越界或原地不变", () => {
    let c = blankConfig();
    for (const type of ["category", "entity_intrinsics", "terms", "item_labels"] as const) {
      c = addRule(c, "delete", newDeleteRule(type));
    }
    const moved = moveRule(c, "delete", 3, 0);
    expect(moved.delete.map((r) => r.type)).toEqual([
      "item_labels",
      "category",
      "entity_intrinsics",
      "terms",
    ]);
    expect(moveRule(moved, "delete", 0, 3).delete.map((r) => r.type)).toEqual(
      c.delete.map((r) => r.type),
    );
    expect(moveRule(c, "delete", 1, 1)).toBe(c);
    expect(moveRule(c, "delete", 0, 4)).toBe(c);
  });

  it("新规则的初始内容：常量插入预先填入第一个 string 参数", () => {
    expect(newInsertRule("constant", lora())).toMatchObject({ tokens: [paramRef("trigger")] });
    expect(newInsertRule("constant", blankConfig())).toMatchObject({ tokens: [] });
    expect(newInsertRule("map")).toMatchObject({ field: "rating", map: {}, position: "tail" });
    expect(newDeleteRule("entity_intrinsics")).toMatchObject({ entities: "present" });
  });
});

describe("参数", () => {
  it("引用的写法", () => {
    expect(paramRef("trigger")).toBe("${trigger}");
    expect(parseParamRef("${trigger}")).toBe("trigger");
    expect(parseParamRef("x ${trigger}")).toBeNull();
    expect(parseParamRef("${Trigger}")).toBeNull();
  });

  it("新增：名称不合法或已存在时不变", () => {
    const c = blankConfig();
    expect(addParam(c, "style", { type: "string", required: false }).params).toHaveProperty(
      "style",
    );
    expect(addParam(c, "Style", { type: "string", required: false })).toBe(c);
    const d = addParam(c, "style", { type: "string", required: false });
    expect(addParam(d, "style", { type: "entity", required: true })).toBe(d);
  });

  it("改名同时改规则中的引用；删除时去掉引用", () => {
    const c = lora();
    const renamed = renameParam(c, "entity", "chara");
    expect(Object.keys(renamed.params).sort()).toEqual(["chara", "trigger"]);
    expect(renamed.delete[0]).toMatchObject({ entities: ["${chara}"] });
    expect(paramUsages(renamed, "chara")).toEqual(["/delete/0/entities/0"]);
    expect(renameParam(c, "entity", "trigger")).toBe(c);
    const removed = removeParam(c, "trigger");
    expect(removed.params).not.toHaveProperty("trigger");
    expect(removed.insert[0]).toMatchObject({ tokens: [] });
    // 列表因此为空：校验标出
    expect(configProblems(removed)).toContainEqual({ pointer: "/insert/0/tokens", kind: "empty" });
  });

  it("参数位置：未声明、类型与位置不符、`${` 出现在元素之外", () => {
    let c = lora();
    c = updateRule(c, "insert", 0, {
      type: "constant",
      tokens: ["${entity}", "${nope}", "a ${trigger}", "ok"],
      position: "head",
      enabled: true,
    });
    c = addRule(c, "delete", {
      type: "terms",
      terms: ["${trigger}"],
      expand_implied: true,
      enabled: true,
    });
    c = addRule(c, "delete", {
      type: "entity_intrinsics",
      entities: ["${trigger}", ENTITY, "alice"],
      include_identity: false,
      enabled: true,
    });
    expect(configProblems(c)).toEqual([
      { pointer: "/delete/1/terms/0", kind: "param_position" },
      { pointer: "/delete/2/entities/0", kind: "param_type" },
      { pointer: "/delete/2/entities/2", kind: "invalid_text" },
      { pointer: "/insert/0/tokens/0", kind: "param_type" },
      { pointer: "/insert/0/tokens/1", kind: "undeclared_param" },
      { pointer: "/insert/0/tokens/2", kind: "param_position" },
    ]);
    expect(literalEntityIds(c)).toEqual([ENTITY]);
  });

  it("空列表、空的分级映射与分隔符", () => {
    let c = blankConfig();
    c = { ...c, admission: { ...c.admission, review_states: [] } };
    c = addRule(c, "delete", { type: "category", categories: [], enabled: true });
    c = addRule(c, "insert", newInsertRule("map"));
    c = { ...c, render: { ...c.render, separator: "" } };
    expect(configProblems(c)).toEqual([
      { pointer: "/admission/review_states", kind: "empty" },
      { pointer: "/delete/0/categories", kind: "empty" },
      { pointer: "/insert/0/map", kind: "empty" },
      { pointer: "/render/separator", kind: "empty" },
    ]);
  });

  it("`${` 的检查范围是进入编译的字符串：分隔符与种子要查，规则名与参数说明不查（3ba7598）", () => {
    let c = lora();
    c = { ...c, render: { ...c.render, separator: " ${x} ", shuffle_seed: "${seed}" } };
    const first = c.delete[0];
    if (first) c = updateRule(c, "delete", 0, { ...first, label: "删 ${entity}" });
    c = {
      ...c,
      params: { ...c.params, trigger: { type: "string", required: false, description: "${a}" } },
    };
    expect(configProblems(c)).toEqual([
      { pointer: "/render/separator", kind: "param_position" },
      { pointer: "/render/shuffle_seed", kind: "param_position" },
    ]);
  });
});

describe("指针", () => {
  it("所在分区与包含关系", () => {
    expect(pointerSection("/delete/2/entities/0")).toBe("delete");
    expect(pointerSection("/render/separator")).toBe("render");
    expect(pointerSection("/schema")).toBeNull();
    expect(pointerWithin("/delete/2/entities/0", "/delete/2")).toBe(true);
    expect(pointerWithin("/delete/20", "/delete/2")).toBe(false);
  });
});
