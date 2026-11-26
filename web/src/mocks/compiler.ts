// mock 后端的编译器（M3，plan §3.4.4）：简化实现，够界面走通即可，不是语义的来源。
// 输入是基准内容与运行级上下文，输出是状态、文本与 CompileTrace（契约 schema）。
// 准入 → 删除集 → 结构删除 → 插入 → 渲染（改名、排序、字符转换、去重、连接）。
import type {
  BaselineContent,
  Bindings,
  CompileTrace,
  OutputWarning,
  ProfileConfig,
  ReviewState,
  SkipReason,
  TermCategory,
  TraceInsert,
  TraceItem,
  TraceRename,
  TraceTag,
} from "../api/types";
import { CATEGORY_RENDER_ORDER } from "../api/types";

/** 编译读到的词条事实（由 TermStore 提供） */
export interface CompileFacts {
  category(name: string): TermCategory;
  verbatim(name: string): boolean;
  /** 与之同一等价类的资源库词条名（含自身）；无法解析时为 null */
  classNames(name: string): ReadonlySet<string> | null;
  /** 等价类，加上（直接或间接）蕴含它的词条名；无法解析时为 null */
  impliedBy(name: string): ReadonlySet<string> | null;
  /** 弃用替代链的终点；没有替代时为 null */
  replacement(name: string): string | null;
  /** 命名基准：等价组中该参考词库的成员名；没有时为 null */
  vocabularyName(name: string, vocabularyId: string): string | null;
  /** 实体的身份词条与固有属性词条名；实体不存在时为 null */
  entity(id: string): { identity: readonly string[]; intrinsics: readonly string[] } | null;
  /** 全部实体（present 用） */
  entities(): readonly { id: string; identity: readonly string[] }[];
}

export interface CompileInput {
  content: BaselineContent;
  reviewState: ReviewState;
  revision: number;
  assetId: string;
  /** 已补全默认值的配置 */
  config: ProfileConfig;
  bindings: Bindings;
  facts: CompileFacts;
  /** 打乱顺序用的种子（预览为预览的 seed，构建为 resolved_seed） */
  seed: string | null;
}

export interface CompileOutput {
  status: "ok" | "skipped";
  skipReason: SkipReason | null;
  text: string | null;
  warnings: OutputWarning[];
  trace: CompileTrace;
}

const HEX = "0123456789abcdef";

/** 64 位十六进制的确定性哈希（形如 SHA-256；mock 用，不是真正的 SHA-256） */
export function hex64(s: string): string {
  let out = "";
  for (let k = 0; k < 8; k++) {
    let h = (0x811c9dc5 ^ Math.imul(k + 1, 0x9e3779b1)) >>> 0;
    for (let i = 0; i < s.length; i++) {
      h ^= s.charCodeAt(i);
      h = Math.imul(h, 0x01000193);
    }
    h ^= h >>> 15;
    h = Math.imul(h, 0x2c1b3c6d);
    h ^= h >>> 12;
    for (let j = 7; j >= 0; j--) out += HEX[(h >>> (j * 4)) & 15];
  }
  return out;
}

const PARAM_REF = /^\$\{([a-z][a-z0-9_]{0,31})\}$/;

export function paramRefName(v: string): string | null {
  return PARAM_REF.exec(v)?.[1] ?? null;
}

function skipped(input: CompileInput, reason: SkipReason): CompileOutput {
  return {
    status: "skipped",
    skipReason: reason,
    text: null,
    warnings: [],
    trace: {
      revision: input.revision,
      review_state: input.reviewState,
      skip_reason: reason,
      tags: [],
      items: [],
      inserted: [],
      text: null,
      warnings: [],
    },
  };
}

function addRule(map: Map<string, Set<number>>, key: string, rule: number) {
  let set = map.get(key);
  if (!set) {
    set = new Set();
    map.set(key, set);
  }
  set.add(rule);
}

export function compile(input: CompileInput): CompileOutput {
  const { content, config, bindings, facts } = input;
  const adm = config.admission;
  // TraceTag.verbatim 只在本次渲染配置了字符转换（underscore=space 或 escape_parens）时记录，否则总是 false（8ceaadc）
  const charTransform =
    (config.render.underscore ?? "keep") === "space" || config.render.escape_parens === true;
  const traceVerbatim = (v: boolean) => charTransform && v;
  // ① 准入：审核状态 → 分级 → 必需字段
  if (!adm.review_states.includes(input.reviewState)) return skipped(input, "review_state");
  const ratings = adm.ratings ?? null;
  if (ratings !== null && (content.rating === null || !ratings.includes(content.rating))) {
    return skipped(input, "rating");
  }
  const require = adm.require ?? [];
  if (require.includes("tags") && content.tags.length === 0) return skipped(input, "missing_tags");
  if (require.includes("nl") && content.nl === null) return skipped(input, "missing_nl");
  if (require.includes("items") && content.items.length === 0) {
    return skipped(input, "missing_items");
  }
  const warnings: OutputWarning[] = [];
  if (input.reviewState === "empty") warnings.push("unannotated");
  if (input.reviewState === "draft" || input.reviewState === "derived") warnings.push("unreviewed");

  // ② 删除集
  const tagRules = new Map<string, Set<number>>();
  const itemRules = new Map<string, Set<number>>();
  const tagSet = new Set(content.tags);
  // with_grounded_terms 按全部启用的 item_labels 规则删除的条目的并集判断（契约 ItemLabelsDeleteRule）
  const deletedItems = new Set<string>();
  for (const rule of config.delete ?? []) {
    if (rule.enabled === false || rule.type !== "item_labels") continue;
    for (const it of content.items) if (rule.labels.includes(it.label)) deletedItems.add(it.id);
  }
  const survivingGrounded = new Set<string>();
  for (const it of content.items) {
    if (!deletedItems.has(it.id)) for (const t of it.terms) survivingGrounded.add(t);
  }
  (config.delete ?? []).forEach((rule, idx) => {
    if (rule.enabled === false) return;
    switch (rule.type) {
      case "category": {
        for (const t of content.tags) {
          if (rule.categories.includes(facts.category(t))) addRule(tagRules, t, idx);
        }
        break;
      }
      case "entity_intrinsics": {
        const ids: string[] = [];
        if (rule.entities === "present") {
          for (const e of facts.entities()) {
            const hit = e.identity.some((n) => {
              const cls = facts.classNames(n) ?? new Set([n]);
              for (const c of cls) if (tagSet.has(c)) return true;
              return false;
            });
            if (hit) ids.push(e.id);
          }
        } else {
          for (const el of rule.entities) {
            const p = paramRefName(el);
            if (p === null) ids.push(el);
            else {
              const v = bindings[p];
              if (v) ids.push(v);
            }
          }
        }
        const names = new Set<string>();
        for (const id of ids) {
          const e = facts.entity(id);
          if (!e) continue;
          const list = rule.include_identity ? [...e.intrinsics, ...e.identity] : e.intrinsics;
          for (const n of list) for (const c of facts.classNames(n) ?? [n]) names.add(c);
        }
        for (const t of content.tags) if (names.has(t)) addRule(tagRules, t, idx);
        break;
      }
      case "terms": {
        const names = new Set<string>();
        for (const n of rule.terms) {
          const set = rule.expand_implied === false ? facts.classNames(n) : facts.impliedBy(n);
          for (const c of set ?? []) names.add(c);
        }
        for (const t of content.tags) if (names.has(t)) addRule(tagRules, t, idx);
        break;
      }
      case "item_labels": {
        const deleted = content.items.filter((it) => rule.labels.includes(it.label));
        for (const it of deleted) addRule(itemRules, it.id, idx);
        if (rule.with_grounded_terms) {
          for (const it of deleted) {
            for (const t of it.terms) {
              if (!survivingGrounded.has(t) && tagSet.has(t)) addRule(tagRules, t, idx);
            }
          }
        }
        break;
      }
    }
  });

  // ③ 结构删除
  const keptTags = content.tags.filter((t) => !tagRules.has(t));
  const items: TraceItem[] = content.items.map((it) => ({
    id: it.id,
    label: it.label,
    deleted_by: [...(itemRules.get(it.id) ?? [])].sort((a, b) => a - b),
  }));
  if (keptTags.length === 0) {
    if (require.includes("tags")) {
      const out = skipped(input, "empty_output");
      out.trace.tags = content.tags.map((name) => ({
        name,
        deleted_by: [...(tagRules.get(name) ?? [])].sort((a, b) => a - b),
        renamed: [],
        transforms: [],
        verbatim: traceVerbatim(facts.verbatim(name)),
        deduplicated: false,
        output: null,
        output_index: null,
      }));
      out.trace.items = items;
      return out;
    }
    warnings.push("empty_content");
  }

  // ⑦ 插入
  const inserts: { token: string; rule: number; position: "head" | "tail" }[] = [];
  (config.insert ?? []).forEach((rule, idx) => {
    if (rule.enabled === false) return;
    if (rule.type === "constant") {
      for (const tok of rule.tokens) {
        const p = paramRefName(tok);
        const value = p === null ? tok : (bindings[p] ?? "");
        if (value) inserts.push({ token: value, rule: idx, position: rule.position });
      }
    } else if (content.rating !== null) {
      const tok = rule.map[content.rating];
      if (tok) inserts.push({ token: tok, rule: idx, position: rule.position });
    }
  });

  // ⑧ 渲染：改名
  const render = config.render;
  const vocab = render.target_vocabulary ?? null;
  interface Kept {
    name: string;
    renamed: TraceRename[];
    final: string;
    verbatim: boolean;
  }
  const kept: Kept[] = keptTags.map((name) => {
    const renamed: TraceRename[] = [];
    let cur = name;
    const rep = facts.replacement(cur);
    if (rep && rep !== cur) {
      renamed.push({ reason: "deprecated", from: cur, to: rep });
      cur = rep;
    }
    if (vocab) {
      const v = facts.vocabularyName(cur, vocab);
      if (v && v !== cur) {
        renamed.push({ reason: "target_vocabulary", from: cur, to: v });
        cur = v;
      }
    }
    return { name, renamed, final: cur, verbatim: facts.verbatim(name) || facts.verbatim(cur) };
  });
  // 排序
  const order = render.tag_order ?? "baseline";
  let sorted = kept;
  if (order === "category") {
    const rank = (k: Kept) => CATEGORY_RENDER_ORDER.indexOf(facts.category(k.name));
    sorted = kept
      .map((k, i) => ({ k, i }))
      .sort((a, b) => rank(a.k) - rank(b.k) || a.i - b.i)
      .map((x) => x.k);
  } else if (order === "shuffle") {
    const seed = input.seed ?? "";
    const key = (k: Kept) => hex64(`${seed}\n${input.assetId}\n${k.final}`);
    sorted = kept
      .map((k) => ({ k, h: key(k) }))
      .sort((a, b) => (a.h < b.h ? -1 : a.h > b.h ? 1 : 0))
      .map((x) => x.k);
  }
  // 字符转换
  const transform = (k: Kept): { text: string; transforms: ("underscore" | "escape_parens")[] } => {
    if (k.verbatim) return { text: k.final, transforms: [] };
    let text = k.final;
    const transforms: ("underscore" | "escape_parens")[] = [];
    if ((render.underscore ?? "keep") === "space" && text.includes("_")) {
      text = text.replaceAll("_", " ");
      transforms.push("underscore");
    }
    if (render.escape_parens && /[()]/.test(text)) {
      text = text.replace(/[()]/g, (c) => `\\${c}`);
      transforms.push("escape_parens");
    }
    return { text, transforms };
  };
  // 去重：开头的插入 → 内容词条 → 结尾的插入
  const tokens: string[] = [];
  const seen = new Set<string>();
  const place = (text: string): number | null => {
    if (seen.has(text)) return null;
    seen.add(text);
    tokens.push(text);
    return tokens.length - 1;
  };
  const inserted: TraceInsert[] = [];
  const insertTrace = (pos: "head" | "tail") => {
    for (const ins of inserts) {
      if (ins.position !== pos) continue;
      const at = place(ins.token);
      inserted.push({
        token: ins.token,
        rule: ins.rule,
        position: pos,
        deduplicated: at === null,
        output_index: at,
      });
    }
  };
  insertTrace("head");
  const byName = new Map<string, TraceTag>();
  for (const k of sorted) {
    const { text, transforms } = transform(k);
    const at = place(text);
    byName.set(k.name, {
      name: k.name,
      deleted_by: [],
      renamed: k.renamed,
      transforms,
      verbatim: traceVerbatim(k.verbatim),
      deduplicated: at === null,
      output: text,
      output_index: at,
    });
  }
  insertTrace("tail");
  const tags: TraceTag[] = content.tags.map(
    (name) =>
      byName.get(name) ?? {
        name,
        deleted_by: [...(tagRules.get(name) ?? [])].sort((a, b) => a - b),
        renamed: [],
        transforms: [],
        verbatim: traceVerbatim(facts.verbatim(name)),
        deduplicated: false,
        output: null,
        output_index: null,
      },
  );
  const text = tokens.join(render.separator ?? ", ");
  return {
    status: "ok",
    skipReason: null,
    text,
    warnings,
    trace: {
      revision: input.revision,
      review_state: input.reviewState,
      skip_reason: null,
      tags,
      items,
      inserted,
      text,
      warnings,
    },
  };
}
