// 参数声明 + 绑定 → 表单字段与缺失项（F2「绑定表单（缺参数、实体参数）」）。
import { describe, expect, it } from "vitest";
import type { ParamDecl } from "../api/types";
import { bindingForm, cleanBindings, setBinding } from "./bindings";

const ENTITY = "01JD0000000000000000000000";
const params: Record<string, ParamDecl> = {
  trigger: { type: "string", required: false },
  entity: { type: "entity", required: true, description: "角色" },
  style: { type: "string", required: true },
};

describe("bindingForm", () => {
  it("按参数名排列；缺少的必填参数（string 空串也算）；可选参数可以不绑定", () => {
    const form = bindingForm(params, { style: "" });
    expect(form.fields.map((f) => f.name)).toEqual(["entity", "style", "trigger"]);
    expect(form.missing).toEqual(["entity", "style"]);
    expect(form.fields.find((f) => f.name === "trigger")?.missing).toBe(false);
    expect(form.fields.find((f) => f.name === "entity")?.description).toBe("角色");
  });

  it("entity 参数的值必须是 ULID", () => {
    expect(bindingForm(params, { entity: ENTITY, style: "x" })).toMatchObject({
      missing: [],
      invalid: [],
    });
    expect(bindingForm(params, { entity: "alice", style: "x" }).invalid).toEqual(["entity"]);
  });

  it("绑定了、但这个版本没有声明的参数单独列出", () => {
    expect(bindingForm(params, { old: "1", style: "x" }).undeclared).toEqual(["old"]);
  });

  it("没有参数时没有字段", () => {
    expect(bindingForm({}, {})).toEqual({ fields: [], missing: [], invalid: [], undeclared: [] });
  });

  it("与目标的 missing_param 问题一致：问题中的参数就是表单的缺失项", () => {
    const problems = [
      { kind: "missing_param", param: "entity" },
      { kind: "missing_param", param: "style" },
    ];
    const form = bindingForm(params, {});
    expect(form.missing).toEqual(
      problems.filter((p) => p.kind === "missing_param").map((p) => p.param),
    );
  });
});

describe("setBinding / cleanBindings", () => {
  it("空串等于未绑定；提交时只含已声明、有值的参数", () => {
    let b = setBinding({}, "trigger", "alice_v1");
    b = setBinding(b, "entity", ENTITY);
    b = setBinding(b, "trigger", "");
    expect(b).toEqual({ entity: ENTITY });
    expect(cleanBindings(params, { ...b, old: "x", style: "s" })).toEqual({
      entity: ENTITY,
      style: "s",
    });
  });
});
