// mock 后端的 profile 配置校验与默认值补全（契约 ProfileConfig，descrit.profile.v1 的 M3 子集）。
// 不合法时 400 invalid_request，details.pointer 为指向出错字段的 JSON Pointer。
import type {
  ConstantInsertRule,
  DeleteRule,
  InsertRule,
  ItemLabel,
  ParamDecl,
  ProfileConfig,
  ProfilePreset,
  Rating,
  ReviewState,
  TermCategory,
} from "../api/types";
import { ITEM_LABELS, RATINGS, REVIEW_STATES, TERM_CATEGORIES } from "../api/types";
import { canonical } from "./annotation";
import { hex64, paramRefName } from "./compiler";
import { MockHttpError } from "./errors";

const PARAM_NAME = /^[a-z][a-z0-9_]{0,31}$/;
const ULID = /^[0-9A-HJKMNP-TV-Z]{26}$/;
// biome-ignore lint/suspicious/noControlCharactersInRegex: 契约 token 不允许控制字符
const CONTROL = /[\x00-\x1F\x7F]/;

function fail(pointer: string, message = `invalid ${pointer}`): never {
  throw new MockHttpError(400, "invalid_request", message, { pointer });
}

function esc(key: string): string {
  return key.replaceAll("~", "~0").replaceAll("/", "~1");
}

function obj(v: unknown, ptr: string): Record<string, unknown> {
  if (typeof v !== "object" || v === null || Array.isArray(v))
    fail(ptr || "/", "must be an object");
  return v as Record<string, unknown>;
}

function keys(o: Record<string, unknown>, allowed: readonly string[], ptr: string) {
  for (const k of Object.keys(o)) if (!allowed.includes(k)) fail(`${ptr}/${esc(k)}`, "unknown key");
}

function bool(v: unknown, ptr: string, fallback: boolean): boolean {
  if (v === undefined) return fallback;
  if (typeof v !== "boolean") fail(ptr);
  return v;
}

function label(v: unknown, ptr: string): string | null | undefined {
  if (v === undefined || v === null) return v as null | undefined;
  if (typeof v !== "string" || v.length > 120) fail(ptr);
  return v;
}

function enumList<T extends string>(
  v: unknown,
  allowed: readonly T[],
  ptr: string,
  opts: { min?: number; max?: number } = {},
): T[] {
  if (!Array.isArray(v)) fail(ptr, "must be an array");
  if (opts.min !== undefined && v.length < opts.min) fail(ptr, "too few items");
  if (opts.max !== undefined && v.length > opts.max) fail(ptr, "too many items");
  const seen = new Set<string>();
  v.forEach((x, i) => {
    if (typeof x !== "string" || !(allowed as readonly string[]).includes(x)) fail(`${ptr}/${i}`);
    if (seen.has(x)) fail(`${ptr}/${i}`, "duplicate");
    seen.add(x);
  });
  return v as T[];
}

/** 不在参数位置的 `${`：400 */
function noParamSyntax(v: string, ptr: string) {
  if (v.includes("${")) fail(ptr, "parameter reference not allowed here");
}

function checkParams(raw: unknown): Record<string, ParamDecl> {
  if (raw === undefined) return {};
  const o = obj(raw, "/params");
  const names = Object.keys(o);
  if (names.length > 32) fail("/params", "too many params");
  const out: Record<string, ParamDecl> = {};
  for (const name of names) {
    const ptr = `/params/${esc(name)}`;
    if (!PARAM_NAME.test(name)) fail(ptr, "invalid param name");
    const d = obj(o[name], ptr);
    keys(d, ["type", "required", "description"], ptr);
    if (d.type !== "string" && d.type !== "entity") fail(`${ptr}/type`);
    const decl: ParamDecl = { type: d.type, required: bool(d.required, `${ptr}/required`, false) };
    if (d.description !== undefined) {
      if (
        d.description !== null &&
        (typeof d.description !== "string" || d.description.length > 500)
      )
        fail(`${ptr}/description`);
      decl.description = d.description as string | null;
    }
    out[name] = decl;
  }
  return out;
}

function checkDelete(raw: unknown, params: Record<string, ParamDecl>): DeleteRule[] {
  if (raw === undefined) return [];
  if (!Array.isArray(raw)) fail("/delete", "must be an array");
  if (raw.length > 100) fail("/delete", "too many rules");
  return raw.map((r, i): DeleteRule => {
    const ptr = `/delete/${i}`;
    const o = obj(r, ptr);
    const common = {
      enabled: bool(o.enabled, `${ptr}/enabled`, true),
      ...(o.label !== undefined ? { label: label(o.label, `${ptr}/label`) } : {}),
    };
    switch (o.type) {
      case "category":
        keys(o, ["type", "categories", "enabled", "label"], ptr);
        return {
          type: "category",
          categories: enumList<TermCategory>(o.categories, TERM_CATEGORIES, `${ptr}/categories`, {
            min: 1,
          }),
          ...common,
        };
      case "entity_intrinsics": {
        keys(o, ["type", "entities", "include_identity", "enabled", "label"], ptr);
        let entities: "present" | string[];
        if (o.entities === "present") entities = "present";
        else {
          const ep = `${ptr}/entities`;
          if (!Array.isArray(o.entities)) fail(ep, 'must be an array or "present"');
          if (o.entities.length < 1 || o.entities.length > 50) fail(ep, "item count");
          const seen = new Set<string>();
          entities = o.entities.map((e, j) => {
            const p = `${ep}/${j}`;
            if (typeof e !== "string") fail(p);
            if (seen.has(e)) fail(p, "duplicate");
            seen.add(e);
            const ref = paramRefName(e);
            if (ref !== null) {
              const decl = params[ref];
              if (!decl) fail(p, `undeclared parameter ${ref}`);
              if (decl.type !== "entity") fail(p, `parameter ${ref} is not an entity parameter`);
              return e;
            }
            noParamSyntax(e, p);
            if (!ULID.test(e)) fail(p, "must be an entity_id or a parameter reference");
            return e;
          });
        }
        return {
          type: "entity_intrinsics",
          entities,
          include_identity: bool(o.include_identity, `${ptr}/include_identity`, false),
          ...common,
        };
      }
      case "terms": {
        keys(o, ["type", "terms", "expand_implied", "enabled", "label"], ptr);
        const tp = `${ptr}/terms`;
        if (!Array.isArray(o.terms)) fail(tp, "must be an array");
        if (o.terms.length < 1 || o.terms.length > 500) fail(tp, "item count");
        const seen = new Set<string>();
        const terms = o.terms.map((n, j) => {
          const p = `${tp}/${j}`;
          if (typeof n !== "string" || n.trim().length === 0 || n.length > 200 || CONTROL.test(n))
            fail(p);
          noParamSyntax(n, p);
          if (seen.has(n)) fail(p, "duplicate");
          seen.add(n);
          return n;
        });
        return {
          type: "terms",
          terms,
          expand_implied: bool(o.expand_implied, `${ptr}/expand_implied`, true),
          ...common,
        };
      }
      case "item_labels":
        keys(o, ["type", "labels", "with_grounded_terms", "enabled", "label"], ptr);
        return {
          type: "item_labels",
          labels: enumList<ItemLabel>(o.labels, ITEM_LABELS, `${ptr}/labels`, { min: 1 }),
          with_grounded_terms: bool(o.with_grounded_terms, `${ptr}/with_grounded_terms`, false),
          ...common,
        };
      default:
        return fail(`${ptr}/type`, "unsupported rule type");
    }
  });
}

function token(v: unknown, ptr: string): string {
  if (typeof v !== "string" || v.length < 1 || v.length > 200 || CONTROL.test(v)) fail(ptr);
  return v;
}

function checkInsert(raw: unknown, params: Record<string, ParamDecl>): InsertRule[] {
  if (raw === undefined) return [];
  if (!Array.isArray(raw)) fail("/insert", "must be an array");
  if (raw.length > 100) fail("/insert", "too many rules");
  return raw.map((r, i): InsertRule => {
    const ptr = `/insert/${i}`;
    const o = obj(r, ptr);
    const common = {
      enabled: bool(o.enabled, `${ptr}/enabled`, true),
      ...(o.label !== undefined ? { label: label(o.label, `${ptr}/label`) } : {}),
    };
    if (o.position !== "head" && o.position !== "tail") fail(`${ptr}/position`);
    const position = o.position;
    if (o.type === "constant") {
      keys(o, ["type", "tokens", "position", "enabled", "label"], ptr);
      const tp = `${ptr}/tokens`;
      if (!Array.isArray(o.tokens)) fail(tp, "must be an array");
      if (o.tokens.length < 1 || o.tokens.length > 50) fail(tp, "item count");
      const tokens = o.tokens.map((t, j) => {
        const p = `${tp}/${j}`;
        const v = token(t, p);
        const ref = paramRefName(v);
        if (ref !== null) {
          const decl = params[ref];
          if (!decl) fail(p, `undeclared parameter ${ref}`);
          if (decl.type !== "string") fail(p, `parameter ${ref} is not a string parameter`);
          return v;
        }
        noParamSyntax(v, p);
        return v;
      });
      return { type: "constant", tokens, position, ...common } satisfies ConstantInsertRule;
    }
    if (o.type === "map") {
      keys(o, ["type", "field", "map", "position", "enabled", "label"], ptr);
      if (o.field !== "rating") fail(`${ptr}/field`);
      const mp = `${ptr}/map`;
      const m = obj(o.map, mp);
      keys(m, RATINGS, mp);
      if (Object.keys(m).length < 1) fail(mp, "empty map");
      const map: Partial<Record<Rating, string>> = {};
      for (const k of RATINGS) {
        if (m[k] === undefined) continue;
        const v = token(m[k], `${mp}/${k}`);
        noParamSyntax(v, `${mp}/${k}`);
        map[k] = v;
      }
      return { type: "map", field: "rating", map, position, ...common };
    }
    return fail(`${ptr}/type`, "unsupported rule type");
  });
}

/** 校验并补全默认值；返回的配置总是补全后的形式（契约 ProfileConfig） */
export function normalizeConfig(raw: unknown): ProfileConfig {
  const o = obj(raw, "");
  keys(o, ["schema", "params", "admission", "delete", "insert", "render"], "");
  if (o.schema !== "descrit.profile.v1") fail("/schema");
  const params = checkParams(o.params);
  if (o.admission === undefined) fail("/admission", "required");
  const a = obj(o.admission, "/admission");
  keys(a, ["review_states", "ratings", "require"], "/admission");
  const review_states = enumList<ReviewState>(
    a.review_states,
    REVIEW_STATES,
    "/admission/review_states",
    { min: 1 },
  );
  const ratings =
    a.ratings === undefined || a.ratings === null
      ? null
      : enumList<Rating>(a.ratings, RATINGS, "/admission/ratings", { min: 1 });
  const require =
    a.require === undefined
      ? []
      : enumList<"tags" | "nl" | "items">(a.require, ["tags", "nl", "items"], "/admission/require");
  const del = checkDelete(o.delete, params);
  const ins = checkInsert(o.insert, params);
  if (o.render === undefined) fail("/render", "required");
  const r = obj(o.render, "/render");
  keys(
    r,
    [
      "format",
      "target_vocabulary",
      "tag_order",
      "shuffle_seed",
      "underscore",
      "escape_parens",
      "separator",
    ],
    "/render",
  );
  if (r.format !== "tags") fail("/render/format", "unsupported format");
  const tv = r.target_vocabulary ?? null;
  if (tv !== null && (typeof tv !== "string" || !ULID.test(tv))) fail("/render/target_vocabulary");
  const tagOrder = r.tag_order ?? "baseline";
  if (tagOrder !== "baseline" && tagOrder !== "category" && tagOrder !== "shuffle")
    fail("/render/tag_order");
  const seed = r.shuffle_seed ?? null;
  if (seed !== null && (typeof seed !== "string" || seed.length > 64)) fail("/render/shuffle_seed");
  const underscore = r.underscore ?? "keep";
  if (underscore !== "keep" && underscore !== "space") fail("/render/underscore");
  const separator = r.separator ?? ", ";
  if (typeof separator !== "string" || separator.length < 1 || separator.length > 16)
    fail("/render/separator");
  return {
    schema: "descrit.profile.v1",
    params,
    admission: { review_states, ratings, require },
    delete: del,
    insert: ins,
    render: {
      format: "tags",
      target_vocabulary: tv as string | null,
      tag_order: tagOrder,
      shuffle_seed: seed as string | null,
      underscore,
      escape_parens: bool(r.escape_parens, "/render/escape_parens", false),
      separator,
    },
  };
}

export function configHash(config: ProfileConfig): string {
  return hex64(canonical(config));
}

/** 参数引用 `${name}` */
export function ref(name: string): string {
  return ["$", "{", name, "}"].join("");
}

/** 内置预设（plan §3.4.2） */
export function presets(): ProfilePreset[] {
  const admission = { review_states: ["sampled", "verified"], ratings: null, require: ["tags"] };
  const render = {
    format: "tags",
    target_vocabulary: null,
    tag_order: "baseline",
    shuffle_seed: null,
    underscore: "space",
    escape_parens: false,
    separator: ", ",
  };
  return [
    {
      preset_id: "booru_tags",
      name: "booru tags · 通用",
      config: normalizeConfig({ schema: "descrit.profile.v1", admission, render }),
    },
    {
      preset_id: "character_lora",
      name: "角色 LoRA · booru",
      config: normalizeConfig({
        schema: "descrit.profile.v1",
        params: {
          trigger: { type: "string", required: false },
          entity: { type: "entity", required: true },
        },
        admission,
        delete: [{ type: "entity_intrinsics", entities: [ref("entity")], include_identity: true }],
        insert: [{ type: "constant", tokens: [ref("trigger")], position: "head" }],
        render,
      }),
    },
  ];
}
