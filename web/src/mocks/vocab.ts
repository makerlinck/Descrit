// mock 后端的词表：约 2 000 个词条的 fixture（含颜文字、近似重复对、别名与蕴含关系），
// 以及按契约实现的自动补全、解析、新建、修改与蕴含展开（plan §3.5.1）。
import type {
  Term,
  TermBrief,
  TermCategory,
  TermCreate,
  TermMatch,
  TermPage,
  TermPatch,
  TermResolutionItem,
  TermTrait,
} from "../api/types";
import { MockHttpError } from "./errors";

export interface TermRow {
  id: number;
  name: string;
  category: TermCategory;
  traits: TermTrait[];
  /** 按名称升序 */
  aliases: string[];
  /** 直接蕴含的词条 */
  implies: number[];
  usage: number;
}

/** 近似键：Unicode 小写，空格换成下划线（契约 TermName） */
export function nearKey(s: string): string {
  return s.toLowerCase().replaceAll(" ", "_");
}

// biome-ignore lint/suspicious/noControlCharactersInRegex: 契约 TermName 的 pattern
const BAD_CHARS = /[,\x00-\x1F\x7F]/;

/** 经接口传入的名称：去掉首尾空白后校验；不合法时 400 invalid_request（details.path） */
export function checkTermName(raw: unknown, path: string): string {
  if (typeof raw !== "string") throw new MockHttpError(400, "invalid_request", "name", { path });
  const name = raw.trim();
  if (name.length === 0 || name.length > 200 || BAD_CHARS.test(name)) {
    throw new MockHttpError(400, "invalid_request", `invalid term name: ${path}`, { path });
  }
  return name;
}

// ---------- fixture ----------

interface Seed {
  name: string;
  category: TermCategory;
  traits?: TermTrait[];
  aliases?: string[];
  implies?: string[];
}

/** 常用词条（按大致的使用频率排列，资源的合成基准从前面多取） */
const CORE: Seed[] = [
  { name: "1girl", category: "general", aliases: ["1_girl"] },
  { name: "solo", category: "general" },
  { name: "long_hair", category: "general", aliases: ["long hair", "longhair"] },
  { name: "looking_at_viewer", category: "general" },
  { name: "smile", category: "general" },
  { name: "rain", category: "general" },
  { name: "night", category: "general" },
  { name: "outdoors", category: "general" },
  { name: "red_eyes", category: "general" },
  { name: "silver_hair", category: "general" },
  { name: "dress", category: "general" },
  { name: "red_dress", category: "general", implies: ["dress"] },
  { name: "city_street", category: "general", implies: ["street"] },
  { name: "street", category: "general" },
  { name: "umbrella", category: "general" },
  { name: "holding", category: "general" },
  {
    name: "holding_umbrella",
    category: "general",
    aliases: ["umbrella_holding"],
    implies: ["holding", "umbrella"],
  },
  { name: "bare_shoulders", category: "general" },
  { name: "standing", category: "general" },
  { name: "very_long_hair", category: "general", implies: ["long_hair"] },
  { name: "short_hair", category: "general" },
  { name: "black_hair", category: "general" },
  { name: "blonde_hair", category: "general" },
  { name: "white_hair", category: "general" },
  { name: "blue_eyes", category: "general" },
  { name: "open_mouth", category: "general" },
  { name: "jewelry", category: "general" },
  { name: "earrings", category: "general", implies: ["jewelry"] },
  { name: "neon_lights", category: "general" },
  { name: "reflection", category: "general" },
  { name: "puddle", category: "general" },
  { name: "cityscape", category: "general" },
  { name: "building", category: "general" },
  { name: "window", category: "general" },
  { name: "sky", category: "general" },
  { name: "cloud", category: "general" },
  { name: "tree", category: "general" },
  { name: "flower", category: "general" },
  { name: "hat", category: "general" },
  { name: "gloves", category: "general" },
  { name: "long_sleeves", category: "general" },
  { name: "sitting", category: "general" },
  { name: "indoors", category: "general" },
  { name: "lamp", category: "general" },
  { name: "wet", category: "general" },
  { name: "upper_body", category: "general", traits: ["framing"] },
  { name: "full_body", category: "general", traits: ["framing"] },
  { name: "cowboy_shot", category: "general", traits: ["framing"] },
  { name: "portrait", category: "general", traits: ["framing"] },
  { name: "close-up", category: "general", traits: ["framing"] },
  { name: "from_side", category: "general", traits: ["directional"] },
  { name: "from_behind", category: "general", traits: ["directional"] },
  { name: "looking_back", category: "general", traits: ["directional"] },
  { name: "facing_left", category: "general", traits: ["directional"] },
  { name: "jpeg_artifacts", category: "general", traits: ["quality"] },
  { name: "blurry", category: "general", traits: ["quality"] },
  { name: "chromatic_aberration", category: "general", traits: ["quality"] },
  // 近似重复对：只差空格 / 下划线、只差大小写
  { name: "school_uniform", category: "general" },
  { name: "school uniform", category: "general" },
  { name: "hair_ornament", category: "general" },
  { name: "Hair_Ornament", category: "general" },
  // 颜文字与 verbatim
  { name: "^_^", category: "general", traits: ["verbatim"] },
  { name: "@_@", category: "general", traits: ["verbatim"] },
  { name: ">_<", category: "general", traits: ["verbatim"] },
  { name: "o_o", category: "general", traits: ["verbatim"] },
  { name: "x_x", category: "general", traits: ["verbatim"] },
  { name: "=_=", category: "general", traits: ["verbatim"] },
  { name: "._.", category: "general", traits: ["verbatim"] },
  { name: "+_+", category: "general", traits: ["verbatim"] },
  { name: "0_0", category: "general", traits: ["verbatim"] },
  { name: "u_u", category: "general", traits: ["verbatim"] },
  { name: "@tag_a", category: "general", traits: ["verbatim"] },
  // 角色、作品、画师、元信息
  { name: "mira_(vale)", category: "character", aliases: ["mira"] },
  { name: "rena_(vale)", category: "character" },
  { name: "hatsune_miku", category: "character", aliases: ["miku"] },
  { name: "vale_story", category: "copyright" },
  { name: "vocaloid", category: "copyright" },
  { name: "artist_a17", category: "artist" },
  { name: "artist_kiri", category: "artist" },
  { name: "highres", category: "meta" },
  { name: "absurdres", category: "meta", implies: ["highres"] },
  { name: "signature", category: "meta" },
  { name: "watermark", category: "meta" },
  { name: "commentary_request", category: "meta" },
  { name: "lowres", category: "meta", traits: ["quality"] },
  // 自动来源给出的词表外标签
  { name: "rain_veil", category: "unknown" },
  { name: "lamp_halo", category: "unknown" },
];

const COLORS = [
  "red",
  "blue",
  "green",
  "black",
  "white",
  "pink",
  "purple",
  "yellow",
  "orange",
  "brown",
  "grey",
  "aqua",
  "gold",
  "beige",
];
const WEARABLES = [
  "shirt",
  "skirt",
  "bow",
  "ribbon",
  "boots",
  "jacket",
  "scarf",
  "necktie",
  "coat",
  "hoodie",
  "kimono",
  "sweater",
  "shorts",
  "pants",
  "socks",
  "thighhighs",
  "bikini",
  "cape",
  "belt",
  "bag",
  "nails",
  "background",
  "flower",
  "headwear",
  "hairband",
  "gemstone",
  "sleeves",
  "footwear",
  "neckerchief",
  "choker",
];
const ADJECTIVES = [
  "wet",
  "glowing",
  "dark",
  "bright",
  "broken",
  "old",
  "small",
  "large",
  "floating",
  "falling",
  "torn",
  "frozen",
  "burning",
  "shiny",
  "faded",
  "distant",
  "hidden",
  "twin",
  "striped",
  "checkered",
  "polka_dot",
  "lace",
  "metal",
  "wooden",
  "paper",
  "glass",
  "stone",
  "neon",
  "vintage",
  "futuristic",
];
const NOUNS = [
  "lantern",
  "bridge",
  "railing",
  "staircase",
  "window",
  "door",
  "fence",
  "bench",
  "sign",
  "poster",
  "bicycle",
  "car",
  "train",
  "boat",
  "tower",
  "wall",
  "roof",
  "alley",
  "crosswalk",
  "traffic_light",
  "streetlight",
  "vending_machine",
  "mirror",
  "book",
  "cup",
  "phone",
  "camera",
  "headphones",
  "sword",
  "staff",
  "feather",
  "leaf",
  "petals",
  "snowflake",
  "bubble",
  "ribbon",
  "mask",
  "crown",
  "necklace",
  "bracelet",
  "ring",
  "key",
  "clock",
  "chair",
  "table",
  "bed",
  "pillow",
  "curtain",
  "plant",
  "cat",
];

function buildSeeds(): Seed[] {
  const out: Seed[] = [...CORE];
  const taken = new Set(out.map((s) => s.name));
  const push = (s: Seed) => {
    if (taken.has(s.name)) return;
    taken.add(s.name);
    out.push(s);
  };
  for (const c of COLORS)
    for (const w of WEARABLES) push({ name: `${c}_${w}`, category: "general" });
  for (const a of ADJECTIVES)
    for (const n of NOUNS) push({ name: `${a}_${n}`, category: "general" });
  for (let i = 0; i < 40; i++) push({ name: `chara_${i}_(vale)`, category: "character" });
  for (let i = 0; i < 20; i++) push({ name: `series_${i}`, category: "copyright" });
  for (let i = 0; i < 30; i++) push({ name: `artist_${i}`, category: "artist" });
  return out;
}

export const VOCAB_SEEDS: readonly Seed[] = buildSeeds();

// ---------- 词表 ----------

export class TermStore {
  private rows = new Map<number, TermRow>();
  private byName = new Map<string, number>();
  private byAlias = new Map<string, number>();
  /** 近似键 → 词条（名称或别名的近似键） */
  private byNear = new Map<string, Set<number>>();
  private nextId = 1;
  /** 蕴含关系的反向闭包缓存（筛选展开用） */
  private impliedByCache: Map<number, Set<number>> | null = null;
  /** 修改计数：自动补全等缓存按它失效 */
  version = 0;

  constructor(seeds: readonly Seed[] = VOCAB_SEEDS) {
    for (const s of seeds) {
      this.insert(s.name, s.category, s.traits ?? [], s.aliases ?? []);
    }
    for (const s of seeds) {
      if (!s.implies) continue;
      const row = this.byNameRow(s.name);
      if (!row) continue;
      row.implies = s.implies.map((n) => this.byName.get(n)).filter((x): x is number => !!x);
    }
  }

  get size(): number {
    return this.rows.size;
  }

  all(): IterableIterator<TermRow> {
    return this.rows.values();
  }

  get(id: number): TermRow | undefined {
    return this.rows.get(id);
  }

  byNameRow(name: string): TermRow | undefined {
    const id = this.byName.get(name);
    return id === undefined ? undefined : this.rows.get(id);
  }

  /** 名称或别名原样解析为词条 */
  resolveRow(name: string): TermRow | undefined {
    const id = this.byName.get(name) ?? this.byAlias.get(name);
    return id === undefined ? undefined : this.rows.get(id);
  }

  private indexNear(key: string, id: number) {
    let set = this.byNear.get(key);
    if (!set) {
      set = new Set();
      this.byNear.set(key, set);
    }
    set.add(id);
  }

  private unindexNear(key: string, id: number, row: TermRow) {
    const set = this.byNear.get(key);
    if (!set) return;
    // 名称或其它别名仍有同一近似键时保留
    if (nearKey(row.name) === key || row.aliases.some((a) => nearKey(a) === key)) return;
    set.delete(id);
  }

  private insert(
    name: string,
    category: TermCategory,
    traits: TermTrait[],
    aliases: string[],
  ): TermRow {
    const id = this.nextId++;
    const row: TermRow = {
      id,
      name,
      category,
      traits: [...new Set(traits)],
      aliases: [...aliases].sort(),
      implies: [],
      usage: 0,
    };
    this.rows.set(id, row);
    this.byName.set(name, id);
    this.indexNear(nearKey(name), id);
    for (const a of aliases) {
      this.byAlias.set(a, id);
      this.indexNear(nearKey(a), id);
    }
    this.version += 1;
    return row;
  }

  /** 提交时词表外的名称自动建为 unknown（不做近似重复检查） */
  ensureUnknown(name: string): { row: TermRow; created: boolean } {
    const hit = this.resolveRow(name);
    if (hit) return { row: hit, created: false };
    return { row: this.insert(name, "unknown", [], []), created: true };
  }

  /** 自动导入模型标签表：新建，或把同名的 unknown 改为标签表的分类；返回新建与改了分类的数量 */
  importTable(entries: readonly { name: string; category: TermCategory; verbatim: boolean }[]) {
    let count = 0;
    for (const e of entries) {
      const existing = this.byNameRow(e.name);
      if (existing) {
        if (existing.category === "unknown" && e.category !== "unknown") {
          existing.category = e.category;
          count += 1;
          this.version += 1;
        }
        continue;
      }
      if (this.byAlias.has(e.name)) continue;
      this.insert(e.name, e.category, e.verbatim ? ["verbatim"] : [], []);
      count += 1;
    }
    return count;
  }

  brief(row: TermRow): TermBrief {
    return { term_id: row.id, name: row.name, category: row.category, traits: [...row.traits] };
  }

  term(row: TermRow): Term {
    return {
      ...this.brief(row),
      aliases: [...row.aliases],
      implies: row.implies
        .map((id) => this.rows.get(id))
        .filter((r): r is TermRow => !!r)
        .map((r) => this.brief(r)),
      usage: row.usage,
    };
  }

  /** 名称的当前分类；不在词表中为 unknown（提议条目读取时用） */
  categoryOf(name: string): TermCategory {
    return this.resolveRow(name)?.category ?? "unknown";
  }

  // ---------- 接口 ----------

  list(q: string | null, categories: TermCategory[] | null, limit: number, cursor: string | null) {
    const catOk = (r: TermRow) => !categories || categories.includes(r.category);
    if (q !== null) {
      if (limit > 50) throw new MockHttpError(400, "invalid_request", "limit > 50 with q");
      const key = nearKey(q.trim());
      const prefix: { row: TermRow; alias: string | null }[] = [];
      const contains: { row: TermRow; alias: string | null }[] = [];
      for (const row of this.rows.values()) {
        if (!catOk(row)) continue;
        const nk = nearKey(row.name);
        if (nk.startsWith(key)) {
          prefix.push({ row, alias: null });
          continue;
        }
        const aliasPrefix = row.aliases.find((a) => nearKey(a).startsWith(key));
        if (aliasPrefix !== undefined) {
          prefix.push({ row, alias: aliasPrefix });
          continue;
        }
        if (nk.includes(key)) {
          contains.push({ row, alias: null });
          continue;
        }
        const aliasContains = row.aliases.find((a) => nearKey(a).includes(key));
        if (aliasContains !== undefined) contains.push({ row, alias: aliasContains });
      }
      const order = (a: { row: TermRow }, b: { row: TermRow }) =>
        b.row.usage - a.row.usage || cmp(a.row.name, b.row.name);
      prefix.sort(order);
      contains.sort(order);
      const items: TermMatch[] = [...prefix, ...contains].slice(0, limit).map(({ row, alias }) => ({
        ...this.brief(row),
        usage: row.usage,
        matched_alias: alias,
      }));
      return { items, next_cursor: null } satisfies TermPage;
    }
    const after = cursor ? decodeCursor(cursor) : null;
    if (cursor && after === null) throw new MockHttpError(400, "invalid_request", "cursor");
    const sorted = [...this.rows.values()].filter(catOk).sort((a, b) => cmp(a.name, b.name));
    const start = after === null ? 0 : sorted.findIndex((r) => cmp(r.name, after) > 0);
    const slice = start < 0 ? [] : sorted.slice(start, start + limit);
    const last = slice[slice.length - 1];
    const more = start >= 0 && start + limit < sorted.length;
    return {
      items: slice.map((row) => ({ ...this.brief(row), usage: row.usage, matched_alias: null })),
      next_cursor: more && last ? encodeCursor(last.name) : null,
    } satisfies TermPage;
  }

  /** 近似重复：名称或别名与之近似键相同、原文不同的其它词条 */
  private nearOf(name: string, exclude: Set<number>): TermRow[] {
    const ids = this.byNear.get(nearKey(name));
    if (!ids) return [];
    const out: TermRow[] = [];
    for (const id of ids) {
      if (exclude.has(id)) continue;
      const row = this.rows.get(id);
      if (!row) continue;
      const key = nearKey(name);
      const differs = [row.name, ...row.aliases].some((s) => nearKey(s) === key && s !== name);
      if (differs) out.push(row);
    }
    return out.sort((a, b) => cmp(a.name, b.name));
  }

  resolve(names: unknown): TermResolutionItem[] {
    if (!Array.isArray(names) || names.length === 0 || names.length > 200) {
      throw new MockHttpError(400, "invalid_request", "names");
    }
    return names.map((raw, i) => {
      const name = checkTermName(raw, `names[${i}]`);
      const exactId = this.byName.get(name);
      const aliasId = this.byAlias.get(name);
      const exclude = new Set<number>();
      if (exactId !== undefined) exclude.add(exactId);
      if (aliasId !== undefined) exclude.add(aliasId);
      const exact = exactId !== undefined ? this.rows.get(exactId) : undefined;
      const aliasOf = aliasId !== undefined ? this.rows.get(aliasId) : undefined;
      return {
        name,
        exact: exact ? this.brief(exact) : null,
        alias_of: aliasOf ? this.brief(aliasOf) : null,
        near: this.nearOf(name, exclude).map((r) => this.brief(r)),
      };
    });
  }

  private taken(name: string): number | undefined {
    return this.byName.get(name) ?? this.byAlias.get(name);
  }

  create(body: TermCreate): Term {
    const name = checkTermName(body.name, "name");
    if (!isCategory(body.category)) throw new MockHttpError(400, "invalid_request", "category");
    const traits = body.traits ?? [];
    if (!Array.isArray(traits) || traits.some((t) => !isTrait(t))) {
      throw new MockHttpError(400, "invalid_request", "traits");
    }
    const aliases = (body.aliases ?? []).map((a, i) => checkTermName(a, `aliases[${i}]`));
    const existing = this.taken(name);
    if (existing !== undefined) {
      throw new MockHttpError(409, "term_exists", "term exists", { term_id: existing });
    }
    for (const a of aliases) {
      const id = this.taken(a);
      if (id !== undefined || a === name) {
        throw new MockHttpError(409, "term_exists", "alias exists", { term_id: id ?? null });
      }
    }
    if (!body.allow_near_duplicate) {
      const near = this.nearOf(name, new Set());
      if (near.length > 0) {
        throw new MockHttpError(409, "near_duplicate", "near duplicate", {
          term_ids: near.map((r) => r.id),
        });
      }
    }
    const row = this.insert(name, body.category, traits, aliases);
    this.impliedByCache = null;
    return this.term(row);
  }

  patch(id: number, body: TermPatch): Term {
    const row = this.rows.get(id);
    if (!row) throw new MockHttpError(404, "not_found", "term not found");
    if (Object.keys(body).length === 0) throw new MockHttpError(400, "invalid_request", "empty");
    if (body.category !== undefined && !isCategory(body.category)) {
      throw new MockHttpError(400, "invalid_request", "category");
    }
    if (body.traits?.some((t) => !isTrait(t))) {
      throw new MockHttpError(400, "invalid_request", "traits");
    }
    const add = (body.add_aliases ?? []).map((a, i) => checkTermName(a, `add_aliases[${i}]`));
    for (const a of add) {
      const owner = this.taken(a);
      if (owner !== undefined && !(owner === id && row.aliases.includes(a))) {
        throw new MockHttpError(409, "term_exists", "alias exists", { term_id: owner });
      }
    }
    let implies: number[] | undefined;
    if (body.implies !== undefined) {
      implies = [...new Set(body.implies)];
      for (const t of implies) {
        if (t === id || !this.rows.has(t)) {
          throw new MockHttpError(400, "invalid_request", "implies", { path: "implies" });
        }
      }
      // 成环：新的直接蕴含中任一词条（间接）蕴含本词条
      const reaches = (from: number, target: number, seen: Set<number>): boolean => {
        if (from === target) return true;
        if (seen.has(from)) return false;
        seen.add(from);
        return (this.rows.get(from)?.implies ?? []).some((n) => reaches(n, target, seen));
      };
      if (implies.some((t) => reaches(t, id, new Set()))) {
        throw new MockHttpError(409, "conflict", "implication cycle");
      }
    }
    if (body.category !== undefined) row.category = body.category;
    if (body.traits !== undefined) row.traits = [...new Set(body.traits)];
    for (const a of body.remove_aliases ?? []) {
      if (!row.aliases.includes(a)) continue;
      row.aliases = row.aliases.filter((x) => x !== a);
      this.byAlias.delete(a);
      this.unindexNear(nearKey(a), id, row);
    }
    for (const a of add) {
      if (row.aliases.includes(a)) continue;
      row.aliases = [...row.aliases, a].sort();
      this.byAlias.set(a, id);
      this.indexNear(nearKey(a), id);
    }
    if (implies !== undefined) {
      row.implies = implies;
      this.impliedByCache = null;
    }
    this.version += 1;
    return this.term(row);
  }

  /**
   * 筛选的蕴含展开：名称（词条名或别名）解析为词条 T，返回 {T} ∪ {X | X 直接或间接蕴含 T} 的名称；
   * 无法解析时为 null
   */
  expand(name: string): Set<string> | null {
    const row = this.resolveRow(name.trim());
    if (!row) return null;
    if (!this.impliedByCache) {
      const rev = new Map<number, number[]>();
      for (const r of this.rows.values()) {
        for (const t of r.implies) {
          const arr = rev.get(t) ?? [];
          arr.push(r.id);
          rev.set(t, arr);
        }
      }
      const cache = new Map<number, Set<number>>();
      const closure = (id: number): Set<number> => {
        const hit = cache.get(id);
        if (hit) return hit;
        const out = new Set<number>([id]);
        const stack = [id];
        while (stack.length > 0) {
          const cur = stack.pop() as number;
          for (const x of rev.get(cur) ?? []) {
            if (!out.has(x)) {
              out.add(x);
              stack.push(x);
            }
          }
        }
        cache.set(id, out);
        return out;
      };
      this.impliedByCache = new Map();
      for (const r of this.rows.values()) this.impliedByCache.set(r.id, closure(r.id));
    }
    const ids = this.impliedByCache.get(row.id) ?? new Set([row.id]);
    const names = new Set<string>();
    for (const id of ids) {
      const r = this.rows.get(id);
      if (r) names.add(r.name);
    }
    return names;
  }

  /** 基准内容变化时维护 usage（含回收站中的资源） */
  adjustUsage(before: readonly string[], after: readonly string[]) {
    const a = new Set(before);
    const b = new Set(after);
    for (const n of a) if (!b.has(n)) this.bump(n, -1);
    for (const n of b) if (!a.has(n)) this.bump(n, 1);
  }

  bump(name: string, delta: number) {
    const row = this.byNameRow(name);
    if (row) row.usage = Math.max(0, row.usage + delta);
  }
}

function cmp(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

const CATEGORIES: readonly TermCategory[] = [
  "general",
  "character",
  "copyright",
  "artist",
  "meta",
  "unknown",
];
const TRAITS: readonly TermTrait[] = ["framing", "directional", "quality", "verbatim"];

function isCategory(v: unknown): v is TermCategory {
  return typeof v === "string" && (CATEGORIES as readonly string[]).includes(v);
}

function isTrait(v: unknown): v is TermTrait {
  return typeof v === "string" && (TRAITS as readonly string[]).includes(v);
}

function encodeCursor(name: string): string {
  return btoa(encodeURIComponent(name));
}

function decodeCursor(cursor: string): string | null {
  try {
    return decodeURIComponent(atob(cursor));
  } catch {
    return null;
  }
}
