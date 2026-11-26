// 参数绑定表单（plan §4.4「绑定表单由参数声明生成」）：声明 + 现有绑定 → 字段与缺失项。
// 规则与契约 ParamDecl / TargetProblem 一致：
// - 必填参数必须绑定，string 参数不能为空串（缺失为 missing_param）；
// - 可选参数可以不绑定；string 参数为空串与未绑定相同（引用它的 token 不输出）；
// - entity 参数的值为 entity_id（ULID）；不是 ULID 时不合法（提交时 400）。
import type { Bindings, ParamDecl } from "../api/types";

const ULID_RE = /^[0-9A-HJKMNP-TV-Z]{26}$/;
export const BINDING_MAX_LENGTH = 200;

export interface BindingField {
  name: string;
  type: ParamDecl["type"];
  required: boolean;
  description: string | null;
  /** 当前值；未绑定为空串 */
  value: string;
  /** 必填但没有值 */
  missing: boolean;
  /** entity 参数的值不是 ULID，或文本超过上限 */
  invalid: boolean;
}

export interface BindingForm {
  /** 按参数名排列 */
  fields: BindingField[];
  /** 缺少的必填参数（与目标的 missing_param 问题一致） */
  missing: string[];
  /** 值不合法的参数 */
  invalid: string[];
  /** 绑定了、但当前版本没有声明的参数（提交时去掉） */
  undeclared: string[];
}

export function bindingForm(
  params: Readonly<Record<string, ParamDecl>>,
  bindings: Readonly<Bindings>,
): BindingForm {
  const names = Object.keys(params).sort();
  const fields: BindingField[] = names.map((name) => {
    const decl = params[name] as ParamDecl;
    const value = bindings[name] ?? "";
    const required = decl.required ?? false;
    const invalid =
      value.length > BINDING_MAX_LENGTH ||
      (decl.type === "entity" && value !== "" && !ULID_RE.test(value));
    return {
      name,
      type: decl.type,
      required,
      description: decl.description ?? null,
      value,
      missing: required && value === "",
      invalid,
    };
  });
  return {
    fields,
    missing: fields.filter((f) => f.missing).map((f) => f.name),
    invalid: fields.filter((f) => f.invalid).map((f) => f.name),
    undeclared: Object.keys(bindings)
      .filter((k) => !Object.hasOwn(params, k))
      .sort(),
  };
}

/** 一个字段的新值 */
export function setBinding(bindings: Readonly<Bindings>, name: string, value: string): Bindings {
  const out: Bindings = { ...bindings };
  if (value === "") delete out[name];
  else out[name] = value;
  return out;
}

/**
 * 提交的绑定：只含已声明、有值的参数（空串与未绑定相同，不提交）。
 * 未声明的参数去掉（契约：绑定未声明的参数 400）。
 */
export function cleanBindings(
  params: Readonly<Record<string, ParamDecl>>,
  bindings: Readonly<Bindings>,
): Bindings {
  const out: Bindings = {};
  for (const name of Object.keys(params).sort()) {
    const v = bindings[name];
    if (v !== undefined && v !== "") out[name] = v;
  }
  return out;
}
