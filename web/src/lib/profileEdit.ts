// profile 编辑器的本地状态是一份完整的配置（plan §4.4），保存时整体提交。这里是对这份配置的纯函数：
// 默认值补全与比较、规则的增删改与排序、开关、参数声明与引用、本地校验（与服务端的 400 details.pointer 同一套指针）。
import type {
  DeleteRule,
  InsertRule,
  ParamDecl,
  ProfileAdmission,
  ProfileConfig,
  ProfileRender,
} from "../api/types";

export type RuleSection = "delete" | "insert";
type Rule<S extends RuleSection> = S extends "delete" ? DeleteRule : InsertRule;

export const PARAM_NAME_RE = /^[a-z][a-z0-9_]{0,31}$/;
const PARAM_REF_RE = /^\$\{([a-z][a-z0-9_]{0,31})\}$/;
const ULID_RE = /^[0-9A-HJKMNP-TV-Z]{26}$/;
// biome-ignore lint/suspicious/noControlCharactersInRegex: 契约中 token 不允许控制字符
const CONTROL_RE = /[\x00-\x1F\x7F]/;
export const MAX_PARAMS = 32;
export const MAX_RULES = 100;

// ---------- 参数引用 ----------

export function paramRef(name: string): string {
  return `\${${name}}`;
}

/** `${name}` → name；不是一整个参数引用时为 null */
export function parseParamRef(s: string): string | null {
  return PARAM_REF_RE.exec(s)?.[1] ?? null;
}

export function paramsOfType(config: ProfileConfig, type: ParamDecl["type"]): string[] {
  return Object.keys(config.params)
    .filter((k) => config.params[k]?.type === type)
    .sort();
}

// ---------- 默认值与比较 ----------

/** 对联合类型逐个成员把 K 中的字段变为可选 */
type PartialKeys<T, K extends PropertyKey> = T extends unknown
  ? Omit<T, K & keyof T> & Partial<Pick<T, K & keyof T>>
  : never;

/** 可以缺少带默认值字段的配置（手写的配置、测试） */
export interface ConfigInput {
  schema?: "descrit.profile.v1";
  params?: Record<string, PartialKeys<ParamDecl, "required">>;
  admission: PartialKeys<ProfileAdmission, "ratings" | "require">;
  delete?: PartialKeys<
    DeleteRule,
    "enabled" | "include_identity" | "expand_implied" | "with_grounded_terms"
  >[];
  insert?: PartialKeys<InsertRule, "enabled">[];
  render?: Partial<ProfileRender>;
}

const RENDER_DEFAULTS: ProfileRender = {
  format: "tags",
  target_vocabulary: null,
  tag_order: "baseline",
  shuffle_seed: null,
  underscore: "keep",
  escape_parens: false,
  separator: ", ",
};

function completeDeleteRule(r: NonNullable<ConfigInput["delete"]>[number]): DeleteRule {
  const enabled = r.enabled ?? true;
  switch (r.type) {
    case "category":
      return { ...r, enabled };
    case "entity_intrinsics":
      return { ...r, include_identity: r.include_identity ?? false, enabled };
    case "terms":
      return { ...r, expand_implied: r.expand_implied ?? true, enabled };
    case "item_labels":
      return { ...r, with_grounded_terms: r.with_grounded_terms ?? false, enabled };
  }
}

function completeInsertRule(r: NonNullable<ConfigInput["insert"]>[number]): InsertRule {
  return { ...r, enabled: r.enabled ?? true } as InsertRule;
}

/**
 * 按契约 schema 的 default 补全（与服务端保存前的补全相同）；label 与 description 没有默认值，不补。
 * 输入可以缺少带默认值的字段（例如手写的配置）。
 */
export function completeConfig(raw: ConfigInput): ProfileConfig {
  const params: Record<string, ParamDecl> = {};
  for (const [name, decl] of Object.entries(raw.params ?? {})) {
    params[name] = { ...decl, required: decl.required ?? false };
  }
  const admission = raw.admission;
  return {
    schema: "descrit.profile.v1",
    params,
    admission: {
      review_states: admission.review_states,
      ratings: admission.ratings ?? null,
      require: admission.require ?? [],
    },
    delete: (raw.delete ?? []).map(completeDeleteRule),
    insert: (raw.insert ?? []).map(completeInsertRule),
    render: { ...RENDER_DEFAULTS, ...stripUndefined(raw.render ?? {}) },
  };
}

function stripUndefined<T extends object>(o: T): Partial<T> {
  const out: Partial<T> = {};
  for (const [k, v] of Object.entries(o))
    if (v !== undefined) (out as Record<string, unknown>)[k] = v;
  return out;
}

function canonical(v: unknown): string {
  if (Array.isArray(v)) return `[${v.map(canonical).join(",")}]`;
  if (v && typeof v === "object") {
    const entries = Object.entries(v as Record<string, unknown>)
      .filter(([, x]) => x !== undefined)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    return `{${entries.map(([k, x]) => `${JSON.stringify(k)}:${canonical(x)}`).join(",")}}`;
  }
  return JSON.stringify(v);
}

/** 补全后的规范 JSON：两份配置的比较键（与服务端判断「配置相同」一致：键序无关） */
export function configKey(config: ProfileConfig | ConfigInput): string {
  return canonical(completeConfig(config));
}

export function sameConfig(
  a: ProfileConfig | ConfigInput,
  b: ProfileConfig | ConfigInput,
): boolean {
  return configKey(a) === configKey(b);
}

/** 空白 profile：准入 sampled / verified、必需 tags，没有规则，渲染取默认值 */
export function blankConfig(): ProfileConfig {
  return completeConfig({
    admission: { review_states: ["sampled", "verified"], ratings: null, require: ["tags"] },
  });
}

// ---------- 规则 ----------

export function newDeleteRule(type: DeleteRule["type"]): DeleteRule {
  switch (type) {
    case "category":
      return { type, categories: ["artist"], enabled: true };
    case "entity_intrinsics":
      return { type, entities: "present", include_identity: false, enabled: true };
    case "terms":
      return { type, terms: [], expand_implied: true, enabled: true };
    case "item_labels":
      return { type, labels: ["watermark"], with_grounded_terms: false, enabled: true };
  }
}

export function newInsertRule(type: InsertRule["type"], config?: ProfileConfig): InsertRule {
  if (type === "map") return { type, field: "rating", map: {}, position: "tail", enabled: true };
  // 有 string 参数时预先填入第一个（例如触发词），否则为空
  const first = config ? paramsOfType(config, "string")[0] : undefined;
  return {
    type,
    tokens: first ? [paramRef(first)] : [],
    position: "head",
    enabled: true,
  };
}

function rules<S extends RuleSection>(config: ProfileConfig, section: S): Rule<S>[] {
  return config[section] as Rule<S>[];
}

function withRules<S extends RuleSection>(
  config: ProfileConfig,
  section: S,
  list: Rule<S>[],
): ProfileConfig {
  return { ...config, [section]: list };
}

export function addRule<S extends RuleSection>(
  config: ProfileConfig,
  section: S,
  rule: Rule<S>,
): ProfileConfig {
  const list = rules(config, section);
  if (list.length >= MAX_RULES) return config;
  return withRules(config, section, [...list, rule]);
}

export function updateRule<S extends RuleSection>(
  config: ProfileConfig,
  section: S,
  index: number,
  rule: Rule<S>,
): ProfileConfig {
  const list = rules(config, section);
  if (index < 0 || index >= list.length) return config;
  return withRules(
    config,
    section,
    list.map((r, i) => (i === index ? rule : r)),
  );
}

export function removeRule(
  config: ProfileConfig,
  section: RuleSection,
  index: number,
): ProfileConfig {
  const list = rules(config, section);
  if (index < 0 || index >= list.length) return config;
  return withRules(
    config,
    section,
    list.filter((_r, i) => i !== index),
  );
}

/** 把第 from 条移到第 to 的位置（拖动或上下按钮）；越界时不变 */
export function moveRule(
  config: ProfileConfig,
  section: RuleSection,
  from: number,
  to: number,
): ProfileConfig {
  const list = [...rules(config, section)];
  if (from < 0 || from >= list.length || to < 0 || to >= list.length || from === to) return config;
  const [item] = list.splice(from, 1);
  if (item === undefined) return config;
  list.splice(to, 0, item);
  return withRules(config, section, list);
}

export function toggleRule(
  config: ProfileConfig,
  section: RuleSection,
  index: number,
): ProfileConfig {
  const r = rules(config, section)[index];
  if (!r) return config;
  return updateRule(config, section, index, { ...r, enabled: !(r.enabled ?? true) });
}

// ---------- 参数声明 ----------

/** 新参数：名称不合法、已存在或数量已满时不变 */
export function addParam(config: ProfileConfig, name: string, decl: ParamDecl): ProfileConfig {
  if (!PARAM_NAME_RE.test(name) || Object.hasOwn(config.params, name)) return config;
  if (Object.keys(config.params).length >= MAX_PARAMS) return config;
  return { ...config, params: { ...config.params, [name]: decl } };
}

export function updateParam(config: ProfileConfig, name: string, decl: ParamDecl): ProfileConfig {
  if (!Object.hasOwn(config.params, name)) return config;
  return { ...config, params: { ...config.params, [name]: decl } };
}

/** 规则中引用 from 的元素换成 to（to 为 null 时去掉这些元素） */
function mapRefs(config: ProfileConfig, from: string, to: string | null): ProfileConfig {
  const ref = paramRef(from);
  const swap = (list: readonly string[]) =>
    to === null ? list.filter((x) => x !== ref) : list.map((x) => (x === ref ? paramRef(to) : x));
  return {
    ...config,
    delete: config.delete.map((r) =>
      r.type === "entity_intrinsics" && Array.isArray(r.entities)
        ? { ...r, entities: swap(r.entities) }
        : r,
    ),
    insert: config.insert.map((r) =>
      r.type === "constant" ? { ...r, tokens: swap(r.tokens) } : r,
    ),
  };
}

/** 改名：声明与规则中的引用一起改；新名称不合法或已存在时不变 */
export function renameParam(config: ProfileConfig, from: string, to: string): ProfileConfig {
  if (from === to) return config;
  if (!Object.hasOwn(config.params, from)) return config;
  if (!PARAM_NAME_RE.test(to) || Object.hasOwn(config.params, to)) return config;
  const params: Record<string, ParamDecl> = {};
  for (const [k, v] of Object.entries(config.params)) params[k === from ? to : k] = v;
  return mapRefs({ ...config, params }, from, to);
}

/** 删除声明，并去掉规则中对它的引用（列表因此为空时由校验标出） */
export function removeParam(config: ProfileConfig, name: string): ProfileConfig {
  if (!Object.hasOwn(config.params, name)) return config;
  const { [name]: _removed, ...params } = config.params;
  return mapRefs({ ...config, params }, name, null);
}

/** 规则中引用这个参数的位置（JSON Pointer） */
export function paramUsages(config: ProfileConfig, name: string): string[] {
  const ref = paramRef(name);
  const out: string[] = [];
  config.delete.forEach((r, i) => {
    if (r.type === "entity_intrinsics" && Array.isArray(r.entities)) {
      r.entities.forEach((e, j) => {
        if (e === ref) out.push(`/delete/${i}/entities/${j}`);
      });
    }
  });
  config.insert.forEach((r, i) => {
    if (r.type === "constant") {
      r.tokens.forEach((tok, j) => {
        if (tok === ref) out.push(`/insert/${i}/tokens/${j}`);
      });
    }
  });
  return out;
}

/** 规则中直接写出的实体 ID（显示名称用） */
export function literalEntityIds(config: ProfileConfig): string[] {
  const out = new Set<string>();
  for (const r of config.delete) {
    if (r.type === "entity_intrinsics" && Array.isArray(r.entities)) {
      for (const e of r.entities) if (ULID_RE.test(e)) out.add(e);
    }
  }
  return [...out];
}

// ---------- 本地校验 ----------

export type ConfigProblemKind =
  | "empty"
  | "invalid_name"
  | "undeclared_param"
  | "param_type"
  | "param_position"
  | "too_long"
  | "invalid_text";

export interface ConfigProblem {
  /** JSON Pointer，与服务端 400 的 details.pointer 同一形式 */
  pointer: string;
  kind: ConfigProblemKind;
}

function tokenProblem(tok: string, max: number): ConfigProblemKind | null {
  if (tok.length === 0) return "empty";
  if (tok.length > max) return "too_long";
  if (CONTROL_RE.test(tok)) return "invalid_text";
  return null;
}

/**
 * 保存之前的本地检查（与服务端规则一致的部分）：必填的列表为空、参数名、参数引用的声明与类型、
 * `${` 出现在整个元素之外、长度与控制字符。服务端仍会校验，以它的结果为准。
 */
export function configProblems(config: ProfileConfig): ConfigProblem[] {
  const out: ConfigProblem[] = [];
  const add = (pointer: string, kind: ConfigProblemKind) => out.push({ pointer, kind });
  for (const [name, decl] of Object.entries(config.params)) {
    if (!PARAM_NAME_RE.test(name)) add(`/params/${name}`, "invalid_name");
    if ((decl.description?.length ?? 0) > 500) add(`/params/${name}/description`, "too_long");
  }
  if (config.admission.review_states.length === 0) add("/admission/review_states", "empty");
  if (config.admission.ratings !== null && config.admission.ratings.length === 0) {
    add("/admission/ratings", "empty");
  }
  const checkRef = (raw: string, pointer: string, want: ParamDecl["type"]) => {
    const name = parseParamRef(raw);
    if (name === null) {
      if (raw.includes("${")) add(pointer, "param_position");
      return false;
    }
    const decl = config.params[name];
    if (!decl) add(pointer, "undeclared_param");
    else if (decl.type !== want) add(pointer, "param_type");
    return true;
  };
  config.delete.forEach((r, i) => {
    const base = `/delete/${i}`;
    if ((r.label?.length ?? 0) > 120) add(`${base}/label`, "too_long");
    switch (r.type) {
      case "category":
        if (r.categories.length === 0) add(`${base}/categories`, "empty");
        break;
      case "entity_intrinsics":
        if (Array.isArray(r.entities)) {
          if (r.entities.length === 0) add(`${base}/entities`, "empty");
          r.entities.forEach((e, j) => {
            const p = `${base}/entities/${j}`;
            if (!checkRef(e, p, "entity") && !ULID_RE.test(e)) add(p, "invalid_text");
          });
        }
        break;
      case "terms":
        if (r.terms.length === 0) add(`${base}/terms`, "empty");
        r.terms.forEach((name, j) => {
          const p = `${base}/terms/${j}`;
          if (name.includes("${")) add(p, "param_position");
          else {
            const k = tokenProblem(name.trim(), 200);
            if (k) add(p, k);
          }
        });
        break;
      case "item_labels":
        if (r.labels.length === 0) add(`${base}/labels`, "empty");
        break;
    }
  });
  config.insert.forEach((r, i) => {
    const base = `/insert/${i}`;
    if ((r.label?.length ?? 0) > 120) add(`${base}/label`, "too_long");
    if (r.type === "constant") {
      if (r.tokens.length === 0) add(`${base}/tokens`, "empty");
      r.tokens.forEach((tok, j) => {
        const p = `${base}/tokens/${j}`;
        if (checkRef(tok, p, "string")) return;
        const k = tokenProblem(tok, 200);
        if (k) add(p, k);
      });
    } else {
      const entries = Object.entries(r.map);
      if (entries.length === 0) add(`${base}/map`, "empty");
      for (const [rating, tok] of entries) {
        const p = `${base}/map/${rating}`;
        if (typeof tok !== "string") continue;
        if (tok.includes("${")) add(p, "param_position");
        else {
          const k = tokenProblem(tok, 200);
          if (k) add(p, k);
        }
      }
    }
  });
  // `${` 的检查范围是进入编译的字符串（3ba7598）：也包括分隔符与 shuffle 种子；label 与 description 不检查
  const sep = config.render.separator ?? ", ";
  if (sep.length === 0) add("/render/separator", "empty");
  else if (sep.length > 16) add("/render/separator", "too_long");
  else if (sep.includes("${")) add("/render/separator", "param_position");
  const seed = config.render.shuffle_seed ?? "";
  if (seed.length > 64) add("/render/shuffle_seed", "too_long");
  else if (seed.includes("${")) add("/render/shuffle_seed", "param_position");
  return out;
}

/** 指针是否落在某个前缀之内（例如字段 /delete/2 包含 /delete/2/entities/0） */
export function pointerWithin(pointer: string, prefix: string): boolean {
  return pointer === prefix || pointer.startsWith(`${prefix}/`);
}

export type EditorSection = "params" | "admission" | "delete" | "insert" | "render";

/** 指针所在的编辑器分区；不认识时为 null */
export function pointerSection(pointer: string): EditorSection | null {
  const head = pointer.split("/")[1];
  switch (head) {
    case "params":
    case "admission":
    case "delete":
    case "insert":
    case "render":
      return head;
    default:
      return null;
  }
}
