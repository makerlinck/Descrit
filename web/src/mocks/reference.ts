// 参考词库（M2b，plan §3.4.4）：模型标签表登记的与用户导入的参考词库。
// 参考词条在所属参考词库中按名称稳定（reference_term_id 全局唯一），来源分类原样保存，读取时按映射得到分类。
import type {
  ReferenceCategory,
  ReferenceTermRef,
  ReferenceVocabulary,
  ReferenceVocabularyImport,
  ReferenceVocabularyPatch,
  TermCategory,
} from "../api/types";
import { MockHttpError } from "./errors";
import { isoSeconds } from "./prng";

/** booru 分类预设（契约 importReferenceVocabulary） */
export const BOORU_PRESET: Readonly<Record<string, ReferenceCategory>> = {
  "0": "general",
  "1": "artist",
  "3": "copyright",
  "4": "character",
  "5": "meta",
  "9": "exclude",
};

const REFERENCE_CATEGORIES: readonly ReferenceCategory[] = [
  "general",
  "character",
  "copyright",
  "artist",
  "meta",
  "unknown",
  "exclude",
];

export const MAX_IMPORT_NAMES = 500_000;

function near(s: string): string {
  return s.toLowerCase().replaceAll(" ", "_");
}

/** 提供方与参考词库的标签清理（契约 TermName）：删除逗号，控制字符视为空白，合并空白，去掉首尾空白 */
export function cleanTag(raw: string): string {
  return (
    raw
      .replaceAll(",", "")
      // biome-ignore lint/suspicious/noControlCharactersInRegex: 控制字符视为空白
      .replace(/[\u0000-\u001f\u007f]/g, " ")
      .replace(/\s+/g, " ")
      .trim()
  );
}

export interface RefTermRow {
  id: number;
  vocabId: string;
  name: string;
  near: string;
  /** 来源分类（原样的文本，没有时为空串） */
  source: string;
  count: number | null;
}

export interface VocabRow {
  id: string;
  name: string;
  origin: ReferenceVocabulary["origin"];
  enabled: boolean;
  priority: number;
  map: Map<string, ReferenceCategory>;
  note: string | null;
  createdAt: number;
  updatedAt: number;
  /** 按名称升序 */
  terms: RefTermRow[];
  byName: Map<string, RefTermRow>;
  /** 按近似键升序的索引（前缀匹配用二分查找） */
  byNear: RefTermRow[];
  /** 按 count 降序、名称升序（短查询的包含匹配只在 count 最高的一部分中查找） */
  byCount: RefTermRow[];
  sourceCounts: Map<string, number>;
  /** 从它新建资源库词条时带 verbatim 特征的名称（模型的颜文字名单） */
  verbatim: Set<string>;
}

export interface RefEntry {
  name: string;
  source: string;
  count: number | null;
}

/** 参考词条的使用次数上限（契约：i64::MAX） */
const MAX_COUNT = 9223372036854775807n;

/** 使用次数是否为 0 到 i64::MAX 之间的整数（CSV 的单元格或 JSON 的数值） */
function validCount(v: unknown): boolean {
  if (typeof v === "number") return Number.isInteger(v) && v >= 0 && BigInt(v) <= MAX_COUNT;
  if (typeof v === "string") return /^\d+$/.test(v) && BigInt(v) <= MAX_COUNT;
  return false;
}

function cmp(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

function byCountDesc(a: RefTermRow, b: RefTermRow): number {
  return (b.count ?? 0) - (a.count ?? 0) || cmp(a.name, b.name);
}

/** 不足这么多个字符的查询，包含匹配只在 count 最高的 SHORT_CONTAINS_POOL 个参考词条中查找（前缀匹配不受此限） */
export const SHORT_CONTAINS_CHARS = 3;
export const SHORT_CONTAINS_POOL = 5000;

export class ReferenceStore {
  readonly vocabs = new Map<string, VocabRow>();
  readonly refs = new Map<number, RefTermRow>();
  private nextRefId = 1;
  version = 0;

  /** 新建参考词库（排在最后）；名称已有时按名称更新词条（模型标签表变化，ID 对仍存在的名称不变） */
  add(spec: {
    id: string;
    name: string;
    origin: ReferenceVocabulary["origin"];
    enabled?: boolean;
    preset: "booru" | "none";
    entries: readonly RefEntry[];
    verbatim?: Iterable<string>;
    note?: string | null;
    at: number;
  }): VocabRow {
    const row: VocabRow = {
      id: spec.id,
      name: spec.name,
      origin: spec.origin,
      enabled: spec.enabled ?? true,
      priority: this.vocabs.size,
      map: new Map(),
      note: spec.note ?? null,
      createdAt: spec.at,
      updatedAt: spec.at,
      terms: [],
      byName: new Map(),
      byNear: [],
      byCount: [],
      sourceCounts: new Map(),
      verbatim: new Set(spec.verbatim ?? []),
    };
    this.fill(row, spec.entries);
    for (const source of row.sourceCounts.keys()) {
      row.map.set(
        source,
        spec.preset === "booru" ? (BOORU_PRESET[source] ?? "unknown") : "unknown",
      );
    }
    this.vocabs.set(row.id, row);
    this.version += 1;
    return row;
  }

  private fill(row: VocabRow, entries: readonly RefEntry[]) {
    for (const e of entries) {
      const name = cleanTag(e.name);
      if (!name || row.byName.has(name)) continue;
      const ref: RefTermRow = {
        id: this.nextRefId++,
        vocabId: row.id,
        name,
        near: near(name),
        source: e.source,
        count: e.count,
      };
      row.byName.set(name, ref);
      this.refs.set(ref.id, ref);
      row.sourceCounts.set(e.source, (row.sourceCounts.get(e.source) ?? 0) + 1);
    }
    row.terms = [...row.byName.values()].sort((a, b) => cmp(a.name, b.name));
    row.byNear = [...row.terms].sort((a, b) => cmp(a.near, b.near) || cmp(a.name, b.name));
    row.byCount = [...row.terms].sort(byCountDesc);
  }

  ordered(): VocabRow[] {
    return [...this.vocabs.values()].sort((a, b) => a.priority - b.priority);
  }

  enabled(): VocabRow[] {
    return this.ordered().filter((v) => v.enabled);
  }

  vocab(id: string): VocabRow {
    const v = this.vocabs.get(id);
    if (!v) throw new MockHttpError(404, "not_found", "reference vocabulary not found");
    return v;
  }

  /** 参考词条映射后的分类 */
  category(ref: RefTermRow): ReferenceCategory {
    return this.vocabs.get(ref.vocabId)?.map.get(ref.source) ?? "unknown";
  }

  /** 映射后的分类在 TermCategory 中（exclude 按 unknown 返回给只接受 TermCategory 的字段） */
  termCategory(ref: RefTermRow): TermCategory {
    const c = this.category(ref);
    return c === "exclude" ? "unknown" : c;
  }

  ref(ref: RefTermRow): ReferenceTermRef {
    return {
      reference_term_id: ref.id,
      vocabulary_id: ref.vocabId,
      vocabulary_name: this.vocabs.get(ref.vocabId)?.name ?? "",
      name: ref.name,
      category: this.category(ref),
    };
  }

  vocabulary(v: VocabRow): ReferenceVocabulary {
    return {
      vocabulary_id: v.id,
      name: v.name,
      origin: { ...v.origin },
      enabled: v.enabled,
      priority: v.priority,
      term_count: v.terms.length,
      source_categories: [...v.sourceCounts.entries()]
        .sort((a, b) => b[1] - a[1] || cmp(a[0], b[0]))
        .map(([value, count]) => ({ value, count, maps_to: v.map.get(value) ?? "unknown" })),
      note: v.note,
      created_at: isoSeconds(v.createdAt),
      updated_at: isoSeconds(v.updatedAt),
    };
  }

  /** 已启用参考词库中同名（原样）的参考词条，按 priority；映射为 exclude 的不算 */
  sameName(name: string, vocabIds?: readonly string[]): RefTermRow[] {
    const out: RefTermRow[] = [];
    const list = vocabIds ? this.ordered().filter((v) => vocabIds.includes(v.id)) : this.enabled();
    for (const v of list) {
      const r = v.byName.get(name);
      if (r && this.category(r) !== "exclude") out.push(r);
    }
    return out;
  }

  // ---------- 接口 ----------

  patch(id: string, body: ReferenceVocabularyPatch, at: number): VocabRow {
    const v = this.vocab(id);
    if (!body || typeof body !== "object" || Object.keys(body).length === 0) {
      throw new MockHttpError(400, "invalid_request", "empty");
    }
    if (body.name !== undefined) {
      const name = typeof body.name === "string" ? body.name.trim() : "";
      if (!name || name.length > 120) throw new MockHttpError(400, "invalid_request", "name");
      for (const other of this.vocabs.values()) {
        if (other.id !== id && other.name === name) {
          throw new MockHttpError(409, "conflict", "name exists");
        }
      }
      v.name = name;
    }
    if (body.enabled !== undefined) {
      if (typeof body.enabled !== "boolean")
        throw new MockHttpError(400, "invalid_request", "enabled");
      v.enabled = body.enabled;
    }
    if (body.category_map !== undefined) {
      const map = body.category_map;
      if (!map || typeof map !== "object") throw new MockHttpError(400, "invalid_request", "map");
      for (const value of Object.values(map)) {
        if (!(REFERENCE_CATEGORIES as readonly string[]).includes(value as string)) {
          throw new MockHttpError(400, "invalid_request", "category_map");
        }
      }
      v.map = new Map();
      for (const source of v.sourceCounts.keys()) v.map.set(source, map[source] ?? "unknown");
    }
    if (body.note !== undefined) {
      if (body.note !== null && (typeof body.note !== "string" || body.note.length > 2000)) {
        throw new MockHttpError(400, "invalid_request", "note");
      }
      v.note = body.note;
    }
    v.updatedAt = at;
    this.version += 1;
    return v;
  }

  order(ids: unknown): void {
    if (!Array.isArray(ids)) throw new MockHttpError(400, "invalid_request", "vocabulary_ids");
    const set = new Set(ids);
    if (set.size !== ids.length || ids.length !== this.vocabs.size) {
      throw new MockHttpError(400, "invalid_request", "vocabulary_ids");
    }
    for (const id of ids) {
      if (typeof id !== "string" || !this.vocabs.has(id)) {
        throw new MockHttpError(400, "invalid_request", "vocabulary_ids");
      }
    }
    ids.forEach((id, i) => {
      const v = this.vocabs.get(id as string);
      if (v) v.priority = i;
    });
    this.version += 1;
  }

  /** 删除；返回被删掉的参考词条 ID（等价成员随之移除） */
  remove(id: string): number[] {
    const v = this.vocab(id);
    if (v.origin.kind === "model") throw new MockHttpError(409, "conflict", "model vocabulary");
    this.vocabs.delete(id);
    const removed = v.terms.map((r) => r.id);
    for (const r of v.terms) this.refs.delete(r.id);
    this.ordered().forEach((o, i) => {
      o.priority = i;
    });
    this.version += 1;
    return removed;
  }

  /** 解析导入文件（契约 ReferenceVocabularyImport）；无法解析时 400（details.line） */
  parse(text: string, options: ReferenceVocabularyImport): RefEntry[] {
    const out: RefEntry[] = [];
    const lines = text.replace(/^﻿/, "").split(/\r?\n/);
    if (options.format === "lines") {
      for (const line of lines) if (line.trim()) out.push({ name: line, source: "", count: null });
    } else if (options.format === "json") {
      let data: unknown;
      try {
        data = JSON.parse(text);
      } catch {
        throw new MockHttpError(400, "invalid_request", "json", { line: 1 });
      }
      if (!Array.isArray(data))
        throw new MockHttpError(400, "invalid_request", "json", { line: 1 });
      for (const item of data) {
        if (
          !item ||
          typeof item !== "object" ||
          typeof (item as { name?: unknown }).name !== "string"
        ) {
          throw new MockHttpError(400, "invalid_request", "json item", { line: 1 });
        }
        const o = item as { name: string; category?: unknown; count?: unknown };
        if (o.count !== undefined && o.count !== null && !validCount(o.count)) {
          throw new MockHttpError(400, "invalid_request", "count", {
            line: data.indexOf(item) + 1,
          });
        }
        out.push({
          name: o.name,
          source: o.category === undefined || o.category === null ? "" : String(o.category).trim(),
          count: typeof o.count === "number" ? o.count : null,
        });
      }
    } else {
      const csv: Partial<NonNullable<ReferenceVocabularyImport["csv"]>> = options.csv ?? {};
      const nameCol = csv.name_column ?? 0;
      const catCol = csv.category_column === undefined ? 1 : csv.category_column;
      const countCol = csv.count_column === undefined ? 2 : csv.count_column;
      lines.forEach((line, i) => {
        if (i === 0 && csv.has_header) return;
        if (!line.trim()) return;
        const cells = splitCsv(line);
        if (cells === null) throw new MockHttpError(400, "invalid_request", "csv", { line: i + 1 });
        const name = cells[nameCol];
        if (name === undefined) {
          throw new MockHttpError(400, "invalid_request", "csv", { line: i + 1 });
        }
        const count = countCol === null ? undefined : cells[countCol];
        // 使用次数：0 到 i64::MAX 之间的整数，否则 400（details.line）；空的单元格为没有次数
        if (count !== undefined && count.trim() !== "" && !validCount(count.trim())) {
          throw new MockHttpError(400, "invalid_request", "count", { line: i + 1 });
        }
        out.push({
          name,
          source: catCol === null ? "" : (cells[catCol] ?? "").trim(),
          count: count !== undefined && /^\d+$/.test(count.trim()) ? Number(count.trim()) : null,
        });
      });
    }
    if (out.length > MAX_IMPORT_NAMES) throw new MockHttpError(400, "invalid_request", "too many");
    return out;
  }

  /**
   * 补全建议：前缀先于包含，组内 count 降序、名称升序；exclude 不返回。
   * 同名只返回一条：先排除 exclude，再按 priority 取最前的那条，最后按这条的分类（有效分类）应用 category 筛选；
   * 按它的 count 排序。
   * 不足 3 个字符的包含匹配只在所查参考词库中 count 最高的 5 000 个参考词条中查找。
   */
  suggest(
    q: string,
    vocabIds: readonly string[] | null,
    categories: readonly TermCategory[] | null,
    limit: number,
  ): RefTermRow[] {
    // q 中的控制字符按空格处理（19ec86a）
    const key = near(q.replace(/\p{Cc}/gu, " ").trim());
    const vocabs = vocabIds
      ? this.ordered().filter((v) => vocabIds.includes(v.id))
      : this.enabled();
    const ok = (r: RefTermRow) => this.category(r) !== "exclude";
    // 分类筛选按去重后胜出那条的分类
    const inCategory = (r: RefTermRow) => {
      const c = this.category(r);
      return !categories || (c !== "exclude" && categories.includes(c));
    };
    // 同名只留一条（有效分类，63e3fe3）：priority 最前、分类不是 unknown 的那条；都是 unknown 时取 priority 最前的。
    // 按 priority 依次处理：名称还没有、或已有的那条是 unknown 而这条不是时替换
    const prefix = new Map<string, RefTermRow>();
    const contains = new Map<string, RefTermRow>();
    const keep = (map: Map<string, RefTermRow>, r: RefTermRow) => {
      const cur = map.get(r.name);
      if (!cur || (this.category(cur) === "unknown" && this.category(r) !== "unknown")) {
        map.set(r.name, r);
      }
    };
    const isContains = (r: RefTermRow) => !r.near.startsWith(key) && r.near.includes(key);
    const short = [...key].length < SHORT_CONTAINS_CHARS;
    for (const v of vocabs) {
      // 前缀：在按近似键排序的索引上二分
      let lo = 0;
      let hi = v.byNear.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if ((v.byNear[mid]?.near ?? "") < key) lo = mid + 1;
        else hi = mid;
      }
      for (let i = lo; i < v.byNear.length; i++) {
        const r = v.byNear[i];
        if (!r?.near.startsWith(key)) break;
        if (ok(r)) keep(prefix, r);
      }
      if (!short) {
        for (const r of v.terms) {
          if (isContains(r) && ok(r)) keep(contains, r);
        }
      }
    }
    if (short) {
      // 范围只决定哪些名称参与包含匹配：所查参考词库合计 count 最高的 5 000 个参考词条的名称；
      // 每个名称取哪一条仍按完整的规则（有效分类），不限于范围内的那条
      const names = new Set(
        vocabs
          .flatMap((v) => v.byCount.slice(0, SHORT_CONTAINS_POOL))
          .sort(byCountDesc)
          .slice(0, SHORT_CONTAINS_POOL)
          .filter(isContains)
          .map((r) => r.name),
      );
      for (const name of names) {
        for (const v of vocabs) {
          const r = v.byName.get(name);
          if (r && ok(r)) keep(contains, r);
        }
      }
    }
    return [
      ...[...prefix.values()].filter(inCategory).sort(byCountDesc),
      ...[...contains.values()].filter(inCategory).sort(byCountDesc),
    ].slice(0, limit);
  }

  /** 浏览一个参考词库：按名称升序，游标为上一页最后一个名称 */
  browse(
    vocabId: string,
    categories: readonly TermCategory[] | null,
    limit: number,
    cursor: string | null,
  ): { rows: RefTermRow[]; next: string | null } {
    const v = this.vocab(vocabId);
    let after: string | null = null;
    if (cursor !== null) {
      try {
        after = decodeURIComponent(atob(cursor));
      } catch {
        throw new MockHttpError(400, "invalid_request", "cursor");
      }
    }
    let lo = 0;
    if (after !== null) {
      let hi = v.terms.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (cmp(v.terms[mid]?.name ?? "", after) <= 0) lo = mid + 1;
        else hi = mid;
      }
    }
    const rows: RefTermRow[] = [];
    let i = lo;
    for (; i < v.terms.length && rows.length < limit; i++) {
      const r = v.terms[i];
      if (!r) continue;
      // 映射为 exclude 的不返回
      const c = this.category(r);
      if (c === "exclude" || (categories && !categories.includes(c))) continue;
      rows.push(r);
    }
    const last = rows[rows.length - 1];
    const more = i < v.terms.length;
    return { rows, next: more && last ? btoa(encodeURIComponent(last.name)) : null };
  }
}

/** 一行 CSV：逗号分隔，双引号包围的单元格中 "" 表示引号；引号不配对时为 null */
export function splitCsv(line: string): string[] | null {
  const cells: string[] = [];
  let cur = "";
  let quoted = false;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (quoted) {
      if (ch === '"') {
        if (line[i + 1] === '"') {
          cur += '"';
          i += 1;
        } else quoted = false;
      } else cur += ch;
    } else if (ch === '"' && cur === "") quoted = true;
    else if (ch === ",") {
      cells.push(cur);
      cur = "";
    } else cur += ch;
  }
  if (quoted) return null;
  cells.push(cur);
  return cells;
}
