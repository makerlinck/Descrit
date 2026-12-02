// mock 后端的词表：约 2 000 个词条的 fixture（含颜文字、近似重复对、别名与蕴含关系），
// 以及按契约实现的自动补全与浏览、解析、新建、修改（弃用、镜像）、等价、实体与按等价类的蕴含展开。
// 参考词库见 reference.ts。
import type {
  Entity,
  EntityCreate,
  EntityKind,
  EntityPage,
  EntityPatch,
  EntityRef,
  EquivalenceGroup,
  EquivalenceMember,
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
import { isoSeconds, rng, ulid } from "./prng";
import { ReferenceStore, type RefTermRow } from "./reference";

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
  deprecated: boolean;
  replacedBy: number | null;
  mirrorOf: number | null;
  entityId: string | null;
  /** 人工设置的可定位；null 时取默认规则 */
  localizableManual: boolean | null;
}

/** 对象中心词（默认规则用）：服装、配饰、物品、动物、载具、食物、武器、家具、植物、建筑等 */
const OBJECT_NOUNS = new Set(
  [
    "umbrella uniform dress skirt shirt jacket coat hat cap hood glasses sunglasses scarf ",
    "gloves boots shoes socks thighhighs ribbon bow necktie bag backpack earrings necklace ",
    "bracelet ring choker flower flowers tree trees plant leaf leaves cat dog bird fish horse ",
    "car bicycle motorcycle train boat ship airplane food cake cup mug bottle book phone ",
    "cellphone sword gun weapon chair table bed desk sofa window door building house tower ",
    "bridge lamp lantern sign flag fan guitar piano microphone camera headphones mask helmet ",
    "armor kimono swimsuit bikini apron cape wings halo crown tiara doll toy ball box basket ",
    "clock moon sun cloud clouds star fence pillow blanket candle bench bus",
  ]
    .join("")
    .split(" "),
);

/** 去掉末尾的 `_(限定词)` */
function stripQualifier(name: string): string {
  return name.replace(/_\([^()]*\)$/, "");
}

/** 可定位的默认规则 */
export function defaultLocalizable(row: Pick<TermRow, "name" | "category" | "traits">): boolean {
  if (row.category === "character") return true;
  if (row.category !== "general") return false;
  if (row.traits.some((t) => t === "framing" || t === "directional" || t === "quality")) {
    return false;
  }
  const words = stripQualifier(row.name).toLowerCase().split(/[_ ]+/);
  return OBJECT_NOUNS.has(words[words.length - 1] ?? "");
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

/**
 * 参考词库 fixture 的合成名称（图站标签的写法：小写、下划线）：先用不在资源库 fixture 中的组合，
 * 不够时加编号。确定性，同一 n 得到同一组名称
 */
export function syntheticReferenceNames(n: number, taken: ReadonlySet<string>): string[] {
  const out: string[] = [];
  const push = (name: string) => {
    if (out.length < n && !taken.has(name)) out.push(name);
  };
  for (const noun of NOUNS) {
    push(`holding_${noun}`);
    push(`${noun}_on_head`);
    push(`no_${noun}`);
    push(`multiple_${noun}s`);
  }
  for (const c of COLORS) for (const w of WEARABLES) push(`${c}_${w}`);
  for (const a of ADJECTIVES) for (const noun of NOUNS) push(`${a}_${noun}`);
  for (let k = 2; out.length < n; k++) {
    for (const a of ADJECTIVES) {
      for (const noun of NOUNS) {
        push(`${a}_${noun}_${k}`);
        if (out.length >= n) return out;
      }
    }
  }
  return out;
}

// ---------- 词表 ----------

type MemberRef = { kind: "library"; termId: number } | { kind: "reference"; refId: number };

interface GroupRow {
  id: string;
  members: MemberRef[];
}

interface EntityRow {
  id: string;
  kind: EntityKind;
  name: string;
  note: string | null;
  terms: number[];
  intrinsics: number[];
  createdAt: number;
  updatedAt: number;
}

/** 实体 kind 对应的身份词条分类 */
export const ENTITY_TERM_CATEGORY: Readonly<Record<EntityKind, TermCategory>> = {
  character: "character",
  copyright: "copyright",
  artist: "artist",
  object: "general",
};

const ENTITY_KINDS: readonly EntityKind[] = ["character", "copyright", "artist", "object"];

export interface TermListParams {
  q: string | null;
  inUse: boolean;
  contains: string | null;
  sort: "name" | "usage";
  includeDeprecated: boolean;
  categories: TermCategory[] | null;
  localizable?: boolean | null;
  limit: number;
  cursor: string | null;
}

export class TermStore {
  private rows = new Map<number, TermRow>();
  private byName = new Map<string, number>();
  private byAlias = new Map<string, number>();
  /** 近似键 → 词条（名称或别名的近似键） */
  private byNear = new Map<string, Set<number>>();
  private nextId = 1;
  /** 按等价类的蕴含展开缓存：词条 → 命中它的全部资源库词条 */
  private expandCache: Map<number, Set<number>> | null = null;
  /** 使用次数的变化（不经过 touch）；与 version 一起决定浏览列表的缓存是否有效 */
  private usageVersion = 0;
  /** 浏览：最近一次的筛选与排序结果（翻页时只做二分查找；mock 在页面主线程，免得每页都排序全部词条） */
  private browseCache: { key: string; rows: TermRow[] } | null = null;
  private groups = new Map<string, GroupRow>();
  private groupOfTerm = new Map<number, string>();
  private groupOfRef = new Map<number, string>();
  private entities = new Map<string, EntityRow>();
  private random = rng(0x7e57);
  /** 修改计数：自动补全等缓存按它失效 */
  version = 0;
  /** 参考词库 */
  readonly refs = new ReferenceStore();
  /** 实体的 asset_count：含任一身份词条的 active 资源数（由 MockDb 提供） */
  countAssets: (names: readonly string[]) => number = () => 0;
  /** 合成数据的「现在」 */
  now: () => number = () => Date.now();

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

  private ulid(): string {
    return ulid(this.now(), this.random);
  }

  private touch() {
    this.version += 1;
    this.expandCache = null;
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
      deprecated: false,
      replacedBy: null,
      mirrorOf: null,
      entityId: null,
      localizableManual: null,
    };
    this.rows.set(id, row);
    this.byName.set(name, id);
    this.indexNear(nearKey(name), id);
    for (const a of aliases) {
      this.byAlias.set(a, id);
      this.indexNear(nearKey(a), id);
    }
    this.touch();
    return row;
  }

  // ---------- 名称解析与新词条 ----------

  /** 已启用参考词库（或指定的参考词库）中同名、且与资源库词条等价的参考词条 → 该资源库词条 */
  equivalentOf(name: string, vocabIds?: readonly string[]): TermRow | undefined {
    for (const ref of this.refs.sameName(name, vocabIds)) {
      const lib = this.libraryMemberOfRef(ref.id);
      if (lib) return lib;
    }
    return undefined;
  }

  /** 参考词条所在组对应的资源库词条（代表词条，见 representative） */
  private libraryMemberOfRef(refId: number): TermRow | undefined {
    const g = this.groupOfRef.get(refId);
    if (!g) return undefined;
    return this.representative(g);
  }

  /**
   * 组对应的资源库词条（e69439d）：未弃用的成员中名称最小的；全部弃用时取名称最小的。
   * 用于 TermResolution.equivalent_of、ReferenceTermMatch.library_term 与名称解析
   */
  private representative(groupId: string): TermRow | undefined {
    const members = this.libraryMembers(groupId);
    return members.find((r) => !r.deprecated) ?? members[0];
  }

  private libraryMembers(groupId: string): TermRow[] {
    const g = this.groups.get(groupId);
    if (!g) return [];
    return g.members
      .flatMap((m) => (m.kind === "library" ? [this.rows.get(m.termId)] : []))
      .filter((r): r is TermRow => !!r)
      .sort((a, b) => cmp(a.name, b.name));
  }

  /**
   * 人工提交中的名称：词条名、别名、已启用参考词库中等价的参考词条；仍未解析时新建，
   * 分类先看 preferVocabIds（本次接受的提议条目所属提供方的参考词库），再看已启用的参考词库（按顺序），都没有时为 unknown
   */
  ensureForCommit(
    name: string,
    preferVocabIds: readonly string[] = [],
  ): { row: TermRow; created: boolean } {
    const hit = this.resolveRow(name) ?? this.equivalentOf(name);
    if (hit) return { row: hit, created: false };
    // 有效分类（63e3fe3，contracts/README）：先看提供方的参考词库，再看已启用的参考词库（按 priority），
    // 取第一个既不是 exclude 也不是 unknown 的分类，没有时为 unknown；sameName 已去掉 exclude
    const refs = [...this.refs.sameName(name, preferVocabIds), ...this.refs.sameName(name)];
    const ref = refs.find((r) => this.refs.category(r) !== "unknown");
    const vocab = ref ? this.refs.vocabs.get(ref.vocabId) : undefined;
    const traits: TermTrait[] = vocab?.verbatim.has(name) ? ["verbatim"] : [];
    return {
      row: this.insert(name, ref ? this.refs.termCategory(ref) : "unknown", traits, []),
      created: true,
    };
  }

  /** 兼容：未解析的名称新建（等同人工提交的规则） */
  ensureUnknown(name: string): { row: TermRow; created: boolean } {
    return this.ensureForCommit(name);
  }

  /**
   * 提供方输出的名称：词条名、别名、该模型参考词库中与资源库词条等价的参考词条；
   * 解析结果已弃用且有替代时换成替代。未解析时返回 null（只有自动填充才新建，见 createForProvider）
   */
  resolveForProvider(name: string, vocabId: string | null): TermRow | null {
    let row = this.resolveRow(name) ?? (vocabId ? this.equivalentOf(name, [vocabId]) : undefined);
    if (!row) return null;
    if (row.deprecated && row.replacedBy !== null) row = this.rows.get(row.replacedBy) ?? row;
    return row;
  }

  /** 自动填充新建的词条：分类取该模型参考词库中的分类，带颜文字名单的 verbatim；不在其中为 unknown */
  createForProvider(name: string, vocabId: string | null): TermRow {
    const v = vocabId ? this.refs.vocabs.get(vocabId) : undefined;
    const ref = v?.byName.get(name);
    const category = ref ? this.refs.termCategory(ref) : "unknown";
    return this.insert(name, category, v?.verbatim.has(name) ? ["verbatim"] : [], []);
  }

  /** 提议条目读取时的分类：资源库词条的分类，否则提供方参考词库中的分类，都没有时为 unknown */
  proposalCategory(name: string, vocabId: string | null): TermCategory {
    const row = this.resolveRow(name);
    if (row) return row.category;
    const ref = vocabId ? this.refs.vocabs.get(vocabId)?.byName.get(name) : undefined;
    return ref ? this.refs.termCategory(ref) : "unknown";
  }

  /** 名称的当前分类；不在词表中为 unknown */
  categoryOf(name: string): TermCategory {
    return this.resolveRow(name)?.category ?? "unknown";
  }

  /**
   * 参考词库导入、启用、排序、改映射、模型登记之后：分类为 unknown 的资源库词条在已启用的参考词库中
   * （按顺序）找到同名、映射为具体分类的词条时改为该分类。返回改了分类的词条
   */
  completeUnknown(): TermRow[] {
    const changed: TermRow[] = [];
    for (const row of this.rows.values()) {
      if (row.category !== "unknown") continue;
      const ref = this.refs.sameName(row.name).find((r) => this.refs.category(r) !== "unknown");
      if (!ref) continue;
      row.category = this.refs.termCategory(ref);
      changed.push(row);
    }
    if (changed.length > 0) this.touch();
    return changed;
  }

  // ---------- 形状 ----------

  brief(row: TermRow): TermBrief {
    return {
      term_id: row.id,
      name: row.name,
      category: row.category,
      traits: [...row.traits],
      deprecated: row.deprecated,
      localizable: row.localizableManual ?? defaultLocalizable(row),
    };
  }

  private briefOf(id: number | null): TermBrief | null {
    const r = id === null ? undefined : this.rows.get(id);
    return r ? this.brief(r) : null;
  }

  private entityRef(id: string | null): EntityRef | null {
    const e = id === null ? undefined : this.entities.get(id);
    return e ? { entity_id: e.id, kind: e.kind, name: e.name } : null;
  }

  term(row: TermRow): Term {
    const g = this.groupOfTerm.get(row.id);
    return {
      ...this.brief(row),
      aliases: [...row.aliases],
      replaced_by: this.briefOf(row.replacedBy),
      implies: row.implies
        .map((id) => this.rows.get(id))
        .filter((r): r is TermRow => !!r)
        .map((r) => this.brief(r)),
      implied_by: [...this.rows.values()]
        .filter((r) => r.implies.includes(row.id))
        .sort((a, b) => cmp(a.name, b.name))
        .map((r) => this.brief(r)),
      mirror_of: this.briefOf(row.mirrorOf),
      entity: this.entityRef(row.entityId),
      equivalence: g ? this.groupView(g) : null,
      usage: row.usage,
      localizable_manual: row.localizableManual !== null,
    };
  }

  private match(row: TermRow, alias: string | null, equivalent: string | null): TermMatch {
    return {
      ...this.brief(row),
      entity: this.entityRef(row.entityId),
      usage: row.usage,
      matched_alias: alias,
      matched_equivalent: equivalent,
      equivalence_group_id: this.groupOfTerm.get(row.id) ?? null,
    };
  }

  /** 词条所在组中参考成员的名称（补全时同样匹配） */
  private equivalentNames(row: TermRow): string[] {
    const g = this.groupOfTerm.get(row.id);
    if (!g) return [];
    const out: string[] = [];
    for (const m of this.groups.get(g)?.members ?? []) {
      if (m.kind !== "reference") continue;
      const ref = this.refs.refs.get(m.refId);
      // 只看已启用参考词库中、未映射为 exclude 的参考词条（e69439d）
      if (
        ref &&
        this.refs.vocabs.get(ref.vocabId)?.enabled &&
        this.refs.category(ref) !== "exclude"
      ) {
        out.push(ref.name);
      }
    }
    return out;
  }

  // ---------- 接口：列表、解析、新建、修改 ----------

  list(p: TermListParams): TermPage {
    if (p.q !== null && p.contains !== null) {
      throw new MockHttpError(400, "invalid_request", "q with contains");
    }
    const loc = p.localizable ?? null;
    const ok = (r: TermRow) =>
      (!p.categories || p.categories.includes(r.category)) &&
      (loc === null || (r.localizableManual ?? defaultLocalizable(r)) === loc) &&
      (!p.inUse || r.usage > 0) &&
      (p.includeDeprecated || !r.deprecated);
    if (p.q !== null) {
      if (p.limit > 50) throw new MockHttpError(400, "invalid_request", "limit > 50 with q");
      const key = nearKey(p.q.trim());
      type Hit = { row: TermRow; alias: string | null; eq: string | null };
      const prefix: Hit[] = [];
      const contains: Hit[] = [];
      for (const row of this.rows.values()) {
        if (!ok(row)) continue;
        const nk = nearKey(row.name);
        const eqs = this.equivalentNames(row);
        if (nk.startsWith(key)) {
          prefix.push({ row, alias: null, eq: null });
          continue;
        }
        const aliasPrefix = row.aliases.find((a) => nearKey(a).startsWith(key));
        if (aliasPrefix !== undefined) {
          prefix.push({ row, alias: aliasPrefix, eq: null });
          continue;
        }
        const eqPrefix = eqs.find((e) => nearKey(e).startsWith(key));
        if (eqPrefix !== undefined) {
          prefix.push({ row, alias: null, eq: eqPrefix });
          continue;
        }
        if (nk.includes(key)) {
          contains.push({ row, alias: null, eq: null });
          continue;
        }
        const aliasContains = row.aliases.find((a) => nearKey(a).includes(key));
        if (aliasContains !== undefined) {
          contains.push({ row, alias: aliasContains, eq: null });
          continue;
        }
        const eqContains = eqs.find((e) => nearKey(e).includes(key));
        if (eqContains !== undefined) contains.push({ row, alias: null, eq: eqContains });
      }
      const order = (a: Hit, b: Hit) => b.row.usage - a.row.usage || cmp(a.row.name, b.row.name);
      prefix.sort(order);
      contains.sort(order);
      return {
        items: [...prefix, ...contains]
          .slice(0, p.limit)
          .map(({ row, alias, eq }) => this.match(row, alias, eq)),
        next_cursor: null,
      };
    }
    // 浏览：按 sort 排序，游标编码排序键与 term_id
    const containsKey = p.contains === null ? null : nearKey(p.contains.trim());
    const byUsage = p.sort === "usage";
    const order = (a: TermRow, b: TermRow) =>
      (byUsage ? b.usage - a.usage : 0) || cmp(a.name, b.name) || a.id - b.id;
    const cacheKey = JSON.stringify([
      this.version,
      this.usageVersion,
      p.categories,
      p.inUse,
      p.includeDeprecated,
      p.localizable ?? null,
      containsKey,
      p.sort,
    ]);
    let rows = this.browseCache?.key === cacheKey ? this.browseCache.rows : null;
    if (!rows) {
      rows = [...this.rows.values()].filter(
        (r) =>
          ok(r) &&
          (containsKey === null ||
            nearKey(r.name).includes(containsKey) ||
            r.aliases.some((a) => nearKey(a).includes(containsKey))),
      );
      rows.sort(order);
      this.browseCache = { key: cacheKey, rows };
    }
    let start = 0;
    if (p.cursor !== null) {
      const after = decodeTermCursor(p.cursor);
      // 游标与 sort 不一致时 400（e69439d）
      if (!after || after.sort !== p.sort) {
        throw new MockHttpError(400, "invalid_request", "cursor");
      }
      const pivot = { usage: after.usage, name: after.name, id: after.id } as TermRow;
      // 第一个排在游标之后的
      let lo = 0;
      let hi = rows.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        const r = rows[mid];
        if (r && order(r, pivot) <= 0) lo = mid + 1;
        else hi = mid;
      }
      start = lo;
    }
    const slice = rows.slice(start, start + p.limit);
    const last = slice[slice.length - 1];
    const more = start + p.limit < rows.length;
    return {
      items: slice.map((row) => this.match(row, null, null)),
      next_cursor: more && last ? encodeTermCursor(last, p.sort) : null,
    };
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
      const eq = this.equivalentOf(name);
      return {
        name,
        exact: exact ? this.brief(exact) : null,
        alias_of: aliasOf ? this.brief(aliasOf) : null,
        equivalent_of: eq ? this.brief(eq) : null,
        references: this.refs.sameName(name).map((r) => this.refs.ref(r)),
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
    return this.term(row);
  }

  /** 测量用的合成词条：名称已知合法且不重复，不经过校验与 Term 视图（Term 视图要扫描全部词条求 implied_by） */
  seed(name: string, category: TermCategory): void {
    if (this.taken(name) === undefined) this.insert(name, category, [], []);
  }

  patch(id: number, body: TermPatch): Term {
    const row = this.rows.get(id);
    if (!row) throw new MockHttpError(404, "not_found", "term not found");
    if (!body || typeof body !== "object" || Object.keys(body).length === 0) {
      throw new MockHttpError(400, "invalid_request", "empty");
    }
    if (body.category !== undefined && !isCategory(body.category)) {
      throw new MockHttpError(400, "invalid_request", "category");
    }
    if (body.traits?.some((t) => !isTrait(t))) {
      throw new MockHttpError(400, "invalid_request", "traits");
    }
    if (
      body.localizable !== undefined &&
      body.localizable !== null &&
      typeof body.localizable !== "boolean"
    ) {
      throw new MockHttpError(400, "invalid_request", "localizable");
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
      if (this.classCycle(new Map([[id, implies]]), null)) {
        throw new MockHttpError(409, "conflict", "implication cycle");
      }
    }
    // 分类与已关联实体的 kind 不再对应
    if (body.category !== undefined && row.entityId !== null) {
      const e = this.entities.get(row.entityId);
      if (e && ENTITY_TERM_CATEGORY[e.kind] !== body.category) {
        throw new MockHttpError(409, "conflict", "entity kind", { entity_id: e.id });
      }
    }
    // 弃用与替代（按修改后的 deprecated 判断 replaced_by）
    const deprecated = body.deprecated ?? row.deprecated;
    if (deprecated && !row.deprecated) {
      const users = [...this.rows.values()].filter((r) => r.replacedBy === id).map((r) => r.id);
      if (users.length > 0) {
        throw new MockHttpError(409, "conflict", "term is another term's replaced_by", {
          term_ids: users,
        });
      }
    }
    let replacedBy = row.replacedBy;
    if (body.deprecated === false) replacedBy = null;
    if (body.replaced_by !== undefined) {
      if (body.replaced_by !== null) {
        const target = this.rows.get(body.replaced_by);
        if (!deprecated || !target || target.id === id || target.deprecated) {
          throw new MockHttpError(400, "invalid_request", "replaced_by", { path: "replaced_by" });
        }
      }
      if (deprecated) replacedBy = body.replaced_by;
    }
    // 镜像：对称维护
    let mirrorTarget: TermRow | null | undefined;
    if (body.mirror_of !== undefined) {
      if (body.mirror_of === null) mirrorTarget = null;
      else {
        const target = this.rows.get(body.mirror_of);
        if (!target || target.id === id) {
          throw new MockHttpError(400, "invalid_request", "mirror_of", { path: "mirror_of" });
        }
        const taken =
          (row.mirrorOf !== null && row.mirrorOf !== target.id) ||
          (target.mirrorOf !== null && target.mirrorOf !== id);
        const g = this.groupOfTerm.get(id);
        if (taken || (g !== undefined && this.groupOfTerm.get(target.id) === g)) {
          throw new MockHttpError(409, "conflict", "mirror");
        }
        mirrorTarget = target;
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
    if (implies !== undefined) row.implies = implies;
    if (body.localizable !== undefined) row.localizableManual = body.localizable;
    row.deprecated = deprecated;
    row.replacedBy = deprecated ? replacedBy : null;
    if (mirrorTarget !== undefined) {
      const old = row.mirrorOf === null ? undefined : this.rows.get(row.mirrorOf);
      if (old) old.mirrorOf = null;
      row.mirrorOf = mirrorTarget ? mirrorTarget.id : null;
      if (mirrorTarget) mirrorTarget.mirrorOf = id;
    }
    this.touch();
    return this.term(row);
  }

  // ---------- 等价 ----------

  private refKey(m: MemberRef): string {
    return m.kind === "library" ? `t${m.termId}` : `r${m.refId}`;
  }

  private parseMember(raw: unknown): MemberRef {
    const m = raw as { kind?: unknown; term_id?: unknown; reference_term_id?: unknown } | null;
    if (m?.kind === "library" && Number.isInteger(m.term_id)) {
      if (!this.rows.has(m.term_id as number)) throw new MockHttpError(404, "not_found", "term");
      return { kind: "library", termId: m.term_id as number };
    }
    if (m?.kind === "reference" && Number.isInteger(m.reference_term_id)) {
      if (!this.refs.refs.has(m.reference_term_id as number)) {
        throw new MockHttpError(404, "not_found", "reference term");
      }
      return { kind: "reference", refId: m.reference_term_id as number };
    }
    throw new MockHttpError(400, "invalid_request", "member");
  }

  private groupOf(m: MemberRef): string | undefined {
    return m.kind === "library" ? this.groupOfTerm.get(m.termId) : this.groupOfRef.get(m.refId);
  }

  groupView(id: string): EquivalenceGroup {
    const g = this.groups.get(id);
    if (!g) throw new MockHttpError(404, "not_found", "group");
    const lib: EquivalenceMember[] = this.libraryMembers(id).map((r) => ({
      kind: "library",
      term: this.brief(r),
      usage: r.usage,
    }));
    const refs = g.members
      .flatMap((m) => (m.kind === "reference" ? [this.refs.refs.get(m.refId)] : []))
      .filter((r): r is RefTermRow => !!r)
      .sort(
        (a, b) =>
          (this.refs.vocabs.get(a.vocabId)?.priority ?? 0) -
          (this.refs.vocabs.get(b.vocabId)?.priority ?? 0),
      )
      .map((r) => ({ kind: "reference" as const, reference_term: this.refs.ref(r) }));
    return { group_id: g.id, members: [...lib, ...refs] };
  }

  /** 词条所在的等价类（组 ID，或不在组中时为自身） */
  private classOf(termId: number, groupOfTerm = this.groupOfTerm): string {
    return groupOfTerm.get(termId) ?? `t${termId}`;
  }

  /** 按等价类的蕴含是否成环；overrides 为替换后的直接蕴含，groupOfTerm 为合并后的分组 */
  private classCycle(
    overrides: Map<number, number[]>,
    groupOfTerm: Map<number, string> | null,
  ): boolean {
    const g = groupOfTerm ?? this.groupOfTerm;
    const edges = new Map<string, Set<string>>();
    for (const r of this.rows.values()) {
      const from = this.classOf(r.id, g);
      for (const t of overrides.get(r.id) ?? r.implies) {
        const to = this.classOf(t, g);
        if (from === to) return true;
        let set = edges.get(from);
        if (!set) {
          set = new Set();
          edges.set(from, set);
        }
        set.add(to);
      }
    }
    const state = new Map<string, 1 | 2>();
    const visit = (n: string): boolean => {
      const s = state.get(n);
      if (s === 1) return true;
      if (s === 2) return false;
      state.set(n, 1);
      for (const m of edges.get(n) ?? []) if (visit(m)) return true;
      state.set(n, 2);
      return false;
    };
    for (const n of edges.keys()) if (visit(n)) return true;
    return false;
  }

  addEquivalence(rawA: unknown, rawB: unknown): EquivalenceGroup {
    const a = this.parseMember(rawA);
    const b = this.parseMember(rawB);
    if (this.refKey(a) === this.refKey(b)) throw new MockHttpError(400, "invalid_request", "same");
    const ga = this.groupOf(a);
    const gb = this.groupOf(b);
    if (ga !== undefined && ga === gb) return this.groupView(ga);
    const members: MemberRef[] = [
      ...(ga ? (this.groups.get(ga)?.members ?? []) : [a]),
      ...(gb ? (this.groups.get(gb)?.members ?? []) : [b]),
    ];
    // 每个参考词库至多一个成员
    const vocabSeen = new Set<string>();
    for (const m of members) {
      if (m.kind !== "reference") continue;
      const v = this.refs.refs.get(m.refId)?.vocabId ?? "";
      if (vocabSeen.has(v)) {
        throw new MockHttpError(409, "conflict", "one member per vocabulary", {
          reference_vocabulary_id: v,
        });
      }
      vocabSeen.add(v);
    }
    const libIds = members.flatMap((m) => (m.kind === "library" ? [m.termId] : []));
    const entityIds = new Set(
      libIds.map((id) => this.rows.get(id)?.entityId).filter((x): x is string => !!x),
    );
    if (entityIds.size > 1) {
      // details.entity_id 为 a 一侧之外的那个实体（7a00ee5）
      throw new MockHttpError(409, "conflict", "entities", { entity_id: [...entityIds][1] });
    }
    for (const id of libIds) {
      const mirror = this.rows.get(id)?.mirrorOf;
      if (mirror !== null && mirror !== undefined && libIds.includes(mirror)) {
        throw new MockHttpError(409, "conflict", "mirror");
      }
    }
    const id = ga ?? gb ?? this.ulid();
    const merged = new Map(this.groupOfTerm);
    for (const t of libIds) merged.set(t, id);
    if (this.classCycle(new Map(), merged)) {
      throw new MockHttpError(409, "conflict", "implication cycle");
    }
    if (ga && gb) this.groups.delete(gb);
    this.groups.set(id, { id, members });
    for (const m of members) {
      if (m.kind === "library") this.groupOfTerm.set(m.termId, id);
      else this.groupOfRef.set(m.refId, id);
    }
    this.touch();
    return this.groupView(id);
  }

  removeEquivalence(raw: unknown): EquivalenceGroup | null {
    const m = this.parseMember(raw);
    const gid = this.groupOf(m);
    if (!gid) throw new MockHttpError(409, "conflict", "not in a group");
    this.dropMember(gid, m);
    this.touch();
    return this.groups.has(gid) ? this.groupView(gid) : null;
  }

  private dropMember(gid: string, m: MemberRef) {
    const g = this.groups.get(gid);
    if (!g) return;
    g.members = g.members.filter((x) => this.refKey(x) !== this.refKey(m));
    if (m.kind === "library") this.groupOfTerm.delete(m.termId);
    else this.groupOfRef.delete(m.refId);
    if (g.members.length < 2) {
      for (const x of g.members) {
        if (x.kind === "library") this.groupOfTerm.delete(x.termId);
        else this.groupOfRef.delete(x.refId);
      }
      this.groups.delete(gid);
    }
  }

  /** 参考词条被删除（参考词库删除）时移出等价组 */
  dropReferences(refIds: readonly number[]) {
    for (const id of refIds) {
      const g = this.groupOfRef.get(id);
      if (g) this.dropMember(g, { kind: "reference", refId: id });
    }
    this.touch();
  }

  groupIdOfTerm(termId: number): string | undefined {
    return this.groupOfTerm.get(termId);
  }

  /** 组中的资源库成员（统一用） */
  groupLibraryTerms(groupId: string): TermRow[] {
    if (!this.groups.has(groupId)) throw new MockHttpError(404, "not_found", "group");
    return this.libraryMembers(groupId);
  }

  /** 参考词条的 library_term：同名、以它为别名、或与它等价的资源库词条 */
  libraryTermForRef(ref: RefTermRow): TermBrief | null {
    const row = this.resolveRow(ref.name) ?? this.libraryMemberOfRef(ref.id);
    return row ? this.brief(row) : null;
  }

  /** 建立 fixture 用的等价（不做约束检查） */
  seedEquivalence(members: MemberRef[]) {
    const id = this.ulid();
    this.groups.set(id, { id, members });
    for (const m of members) {
      if (m.kind === "library") this.groupOfTerm.set(m.termId, id);
      else this.groupOfRef.set(m.refId, id);
    }
    this.touch();
  }

  // ---------- 筛选展开 ----------

  /**
   * 筛选的展开（契约 AssetFilter.tags_include）：名称（词条名或别名）解析为词条 T，返回 T 所在等价类的资源库词条，
   * 以及按等价类的蕴含关系（直接或间接）蕴含该类的全部资源库词条的名称；无法解析时为 null
   */
  expand(name: string): Set<string> | null {
    const row = this.resolveRow(name.trim());
    if (!row) return null;
    if (!this.expandCache) this.expandCache = new Map();
    let ids = this.expandCache.get(row.id);
    if (!ids) {
      // 类级的反向蕴含图
      const classMembers = new Map<string, number[]>();
      for (const r of this.rows.values()) {
        const c = this.classOf(r.id);
        const arr = classMembers.get(c) ?? [];
        arr.push(r.id);
        classMembers.set(c, arr);
      }
      const rev = new Map<string, Set<string>>();
      for (const r of this.rows.values()) {
        for (const t of r.implies) {
          const to = this.classOf(t);
          const set = rev.get(to) ?? new Set<string>();
          set.add(this.classOf(r.id));
          rev.set(to, set);
        }
      }
      const start = this.classOf(row.id);
      const seen = new Set<string>([start]);
      const stack = [start];
      while (stack.length > 0) {
        const cur = stack.pop() as string;
        for (const x of rev.get(cur) ?? []) {
          if (!seen.has(x)) {
            seen.add(x);
            stack.push(x);
          }
        }
      }
      ids = new Set<number>();
      for (const c of seen) for (const id of classMembers.get(c) ?? []) ids.add(id);
      this.expandCache.set(row.id, ids);
    }
    const names = new Set<string>();
    for (const id of ids) {
      const r = this.rows.get(id);
      if (r) names.add(r.name);
    }
    return names;
  }

  // ---------- 编译读到的词条事实（M3，mock 编译器用） ----------

  isVerbatim(name: string): boolean {
    return this.resolveRow(name)?.traits.includes("verbatim") ?? false;
  }

  /** 与名称同一等价类的资源库词条名（含自身）；无法解析时为 null */
  classNames(name: string): Set<string> | null {
    const row = this.resolveRow(name.trim());
    if (!row) return null;
    const g = this.groupOfTerm.get(row.id);
    if (!g) return new Set([row.name]);
    return new Set(this.libraryMembers(g).map((r) => r.name));
  }

  /** 弃用替代链的终点（遇到环时停在环前）；没有替代时为 null */
  replacementOf(name: string): string | null {
    let row = this.resolveRow(name);
    if (!row) return null;
    const seen = new Set<number>([row.id]);
    let last: TermRow | null = null;
    while (row.deprecated && row.replacedBy !== null) {
      const next = this.rows.get(row.replacedBy);
      if (!next || seen.has(next.id)) break;
      seen.add(next.id);
      last = next;
      row = next;
    }
    return last ? last.name : null;
  }

  /** 命名基准：词条所在等价组中该参考词库的成员名 */
  vocabularyName(name: string, vocabularyId: string): string | null {
    const row = this.resolveRow(name);
    if (!row) return null;
    const g = this.groupOfTerm.get(row.id);
    const group = g ? this.groups.get(g) : undefined;
    for (const m of group?.members ?? []) {
      if (m.kind !== "reference") continue;
      const ref = this.refs.refs.get(m.refId);
      if (ref && ref.vocabId === vocabularyId) return ref.name;
    }
    return null;
  }

  hasVocabulary(id: string): boolean {
    return this.refs.vocabs.has(id);
  }

  hasEntity(id: string): boolean {
    return this.entities.has(id);
  }

  /** 实体的身份词条与固有属性词条名 */
  entityFacts(id: string): { identity: string[]; intrinsics: string[] } | null {
    const e = this.entities.get(id);
    if (!e) return null;
    const names = (ids: number[]) =>
      ids.map((i) => this.rows.get(i)?.name).filter((x): x is string => !!x);
    return { identity: names(e.terms), intrinsics: names(e.intrinsics) };
  }

  entityIdentities(): { id: string; identity: string[] }[] {
    return [...this.entities.values()].map((e) => ({
      id: e.id,
      identity: this.entityNames(e),
    }));
  }

  /** 实体的 ID（按名称查找；seed 用） */
  entityIdByName(name: string): string | null {
    for (const e of this.entities.values()) if (e.name === name) return e.id;
    return null;
  }

  // ---------- 实体 ----------

  private entityRow(id: string): EntityRow {
    const e = this.entities.get(id);
    if (!e) throw new MockHttpError(404, "not_found", "entity");
    return e;
  }

  /** 身份词条，按名称升序（7a00ee5） */
  private entityTerms(e: EntityRow): TermBrief[] {
    return e.terms
      .map((id) => this.briefOf(id))
      .filter((x): x is TermBrief => !!x)
      .sort((a, b) => cmp(a.name, b.name));
  }

  private entityNames(e: EntityRow): string[] {
    return e.terms.map((id) => this.rows.get(id)?.name).filter((x): x is string => !!x);
  }

  entity(e: EntityRow): Entity {
    return {
      entity_id: e.id,
      kind: e.kind,
      name: e.name,
      note: e.note,
      terms: this.entityTerms(e),
      intrinsics: e.intrinsics
        .map((id) => this.rows.get(id))
        .filter((r): r is TermRow => !!r)
        .sort((a, b) => cmp(a.name, b.name))
        .map((r) => this.brief(r)),
      asset_count: this.countAssets(this.entityNames(e)),
      created_at: isoSeconds(e.createdAt),
      updated_at: isoSeconds(e.updatedAt),
    };
  }

  getEntity(id: string): Entity {
    return this.entity(this.entityRow(id));
  }

  listEntities(
    kinds: EntityKind[] | null,
    contains: string | null,
    limit: number,
    cursor: string | null,
  ): EntityPage {
    const key = contains?.toLowerCase() ?? null;
    const rows = [...this.entities.values()]
      .filter(
        (e) => (!kinds || kinds.includes(e.kind)) && (!key || e.name.toLowerCase().includes(key)),
      )
      .sort((a, b) => cmp(a.name, b.name) || cmp(a.id, b.id));
    let start = 0;
    if (cursor !== null) {
      let after: { name: string; id: string };
      try {
        after = JSON.parse(decodeURIComponent(atob(cursor)));
      } catch {
        throw new MockHttpError(400, "invalid_request", "cursor");
      }
      start = rows.findIndex(
        (e) => cmp(e.name, after.name) > 0 || (e.name === after.name && cmp(e.id, after.id) > 0),
      );
      if (start < 0) start = rows.length;
    }
    const slice = rows.slice(start, start + limit);
    const last = slice[slice.length - 1];
    return {
      items: slice.map((e) => ({
        entity_id: e.id,
        kind: e.kind,
        name: e.name,
        terms: this.entityTerms(e),
        intrinsic_count: e.intrinsics.length,
        asset_count: this.countAssets(this.entityNames(e)),
      })),
      next_cursor:
        start + limit < rows.length && last
          ? btoa(encodeURIComponent(JSON.stringify({ name: last.name, id: last.id })))
          : null,
    };
  }

  /** 身份词条与固有属性的校验（创建与修改共用） */
  private checkEntityTerms(
    kind: EntityKind,
    self: string | null,
    terms: unknown,
    intrinsics: unknown,
  ): { terms?: number[]; intrinsics?: number[] } {
    const out: { terms?: number[]; intrinsics?: number[] } = {};
    const ids = (v: unknown, path: string, max: number): number[] => {
      if (!Array.isArray(v) || v.length > max || new Set(v).size !== v.length) {
        throw new MockHttpError(400, "invalid_request", path, { path });
      }
      for (const id of v) {
        if (!Number.isInteger(id) || !this.rows.has(id)) {
          throw new MockHttpError(400, "invalid_request", path, { path });
        }
      }
      return v as number[];
    };
    if (terms !== undefined) {
      out.terms = ids(terms, "terms", 20);
      for (const id of out.terms) {
        const r = this.rows.get(id) as TermRow;
        if (r.category !== ENTITY_TERM_CATEGORY[kind]) {
          throw new MockHttpError(400, "invalid_request", "terms category", { path: "terms" });
        }
        if (r.entityId !== null && r.entityId !== self) {
          throw new MockHttpError(409, "conflict", "term linked", { entity_id: r.entityId });
        }
        // 同一等价组中的资源库词条不能关联到不同实体
        const g = this.groupOfTerm.get(id);
        if (g) {
          for (const other of this.libraryMembers(g)) {
            if (other.entityId !== null && other.entityId !== self) {
              throw new MockHttpError(409, "conflict", "equivalent linked", {
                entity_id: other.entityId,
              });
            }
          }
        }
      }
    }
    if (intrinsics !== undefined) out.intrinsics = ids(intrinsics, "intrinsics", 500);
    return out;
  }

  createEntity(body: EntityCreate): Entity {
    if (!body || !(ENTITY_KINDS as readonly unknown[]).includes(body.kind)) {
      throw new MockHttpError(400, "invalid_request", "kind");
    }
    const name = typeof body.name === "string" ? body.name.trim() : "";
    if (!name || name.length > 120) throw new MockHttpError(400, "invalid_request", "name");
    if (
      body.note !== undefined &&
      body.note !== null &&
      (typeof body.note !== "string" || body.note.length > 2000)
    ) {
      throw new MockHttpError(400, "invalid_request", "note");
    }
    for (const e of this.entities.values()) {
      if (e.kind === body.kind && e.name === name) throw new MockHttpError(409, "conflict", "name");
    }
    const checked = this.checkEntityTerms(body.kind, null, body.terms ?? [], body.intrinsics ?? []);
    const terms = checked.terms ?? [];
    const intrinsics = checked.intrinsics ?? [];
    if (intrinsics.some((id) => terms.includes(id))) {
      throw new MockHttpError(400, "invalid_request", "intrinsics", { path: "intrinsics" });
    }
    const at = this.now();
    const e: EntityRow = {
      id: this.ulid(),
      kind: body.kind,
      name,
      note: body.note ?? null,
      terms,
      intrinsics,
      createdAt: at,
      updatedAt: at,
    };
    this.entities.set(e.id, e);
    for (const id of terms) {
      const r = this.rows.get(id);
      if (r) r.entityId = e.id;
    }
    this.touch();
    return this.entity(e);
  }

  patchEntity(id: string, body: EntityPatch): Entity {
    const e = this.entityRow(id);
    if (!body || typeof body !== "object" || Object.keys(body).length === 0) {
      throw new MockHttpError(400, "invalid_request", "empty");
    }
    if ("kind" in body) throw new MockHttpError(400, "invalid_request", "kind");
    let name = e.name;
    if (body.name !== undefined) {
      name = typeof body.name === "string" ? body.name.trim() : "";
      if (!name || name.length > 120) throw new MockHttpError(400, "invalid_request", "name");
      for (const o of this.entities.values()) {
        if (o.id !== id && o.kind === e.kind && o.name === name) {
          throw new MockHttpError(409, "conflict", "name");
        }
      }
    }
    if (
      body.note !== undefined &&
      body.note !== null &&
      (typeof body.note !== "string" || body.note.length > 2000)
    ) {
      throw new MockHttpError(400, "invalid_request", "note");
    }
    const checked = this.checkEntityTerms(e.kind, id, body.terms, body.intrinsics);
    const terms = checked.terms ?? e.terms;
    const intrinsics = checked.intrinsics ?? e.intrinsics;
    if (intrinsics.some((t) => terms.includes(t))) {
      throw new MockHttpError(400, "invalid_request", "intrinsics", { path: "intrinsics" });
    }
    for (const t of e.terms) {
      const r = this.rows.get(t);
      if (r && r.entityId === id) r.entityId = null;
    }
    e.name = name;
    if (body.note !== undefined) e.note = body.note;
    e.terms = terms;
    e.intrinsics = intrinsics;
    e.updatedAt = this.now();
    for (const t of terms) {
      const r = this.rows.get(t);
      if (r) r.entityId = id;
    }
    this.touch();
    return this.entity(e);
  }

  deleteEntity(id: string) {
    const e = this.entityRow(id);
    for (const t of e.terms) {
      const r = this.rows.get(t);
      if (r && r.entityId === id) r.entityId = null;
    }
    this.entities.delete(id);
    this.touch();
  }

  // ---------- usage ----------

  /** 基准内容变化时维护 usage（含回收站中的资源） */
  adjustUsage(before: readonly string[], after: readonly string[]) {
    const a = new Set(before);
    const b = new Set(after);
    for (const n of a) if (!b.has(n)) this.bump(n, -1);
    for (const n of b) if (!a.has(n)) this.bump(n, 1);
  }

  bump(name: string, delta: number) {
    const row = this.byNameRow(name);
    if (row) {
      row.usage = Math.max(0, row.usage + delta);
      this.usageVersion += 1;
    }
  }
}

/** 浏览的游标：排序方式与排序键（usage、name、term_id） */
function encodeTermCursor(r: TermRow, sort: "name" | "usage"): string {
  return btoa(encodeURIComponent(JSON.stringify([sort, r.usage, r.name, r.id])));
}

function decodeTermCursor(
  c: string,
): { sort: string; usage: number; name: string; id: number } | null {
  try {
    const v = JSON.parse(decodeURIComponent(atob(c)));
    if (!Array.isArray(v) || typeof v[0] !== "string" || typeof v[2] !== "string") return null;
    return { sort: v[0], usage: Number(v[1]), name: v[2], id: Number(v[3]) };
  } catch {
    return null;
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
