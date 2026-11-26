// mock 后端的 M3：profile 与版本、数据集与成员、目标与漏斗、预览、构建（冻结快照）与编译运行、产物与输出缓存、
// 对比、修补与 patch_stale、导出记录与 zip（plan §3.4，契约 0.3.0-dev）。
// 资源、词表、问题与任务队列由 MockDb 通过 DatasetHost 提供；这里只管 M3 自己的数据与规则。
import type {
  ApiEvent,
  AssetMime,
  AssetStatus,
  BaselineContent,
  Bindings,
  Build,
  BuildCreate,
  BuildPage,
  BuildPatch,
  CompareSummary,
  CompileResult,
  CompileRun,
  CompileRunCreate,
  CompileRunStatus,
  CompileTrace,
  CountResult,
  Dataset,
  DatasetCreate,
  DatasetFunnel,
  DatasetListItem,
  DatasetPage,
  DatasetPatch,
  DatasetPreview,
  DatasetPreviewRequest,
  DatasetStatus,
  ExportCreate,
  ExportPage,
  ExportRecord,
  ExportResult,
  ExportRoots,
  ExportSpec,
  ExportStatus,
  Issue,
  Job,
  JobStatus,
  MemberChange,
  MemberChangeKind,
  MemberChangePage,
  OutputChange,
  OutputChangeKind,
  OutputChangePage,
  OutputDetail,
  OutputPage,
  OutputStatus,
  OutputSummary,
  OutputWarning,
  ParamDecl,
  Patch,
  PatchPage,
  PatchState,
  Profile,
  ProfileConfig,
  ProfileCreate,
  ProfileList,
  ProfilePatch,
  ProfilePresetList,
  ProfileVersion,
  ProfileVersionCreate,
  ProfileVersionPage,
  ReviewState,
  RunStats,
  Selection,
  SkipCounts,
  SkipReason,
  Target,
  TargetCreate,
  TargetPatch,
  TargetProblem,
  WarningCounts,
} from "../api/types";
import { canonical } from "./annotation";
import { type CompileFacts, compile, hex64, paramRefName } from "./compiler";
import { MockHttpError } from "./errors";
import type { IssueStore } from "./issues";
import { isoSeconds } from "./prng";
import { configHash, normalizeConfig, presets } from "./profileConfig";
import type { TermStore } from "./vocab";
import { buildZip, PLACEHOLDER_PNG, type ZipEntry } from "./zip";

export const MOCK_COMPILER_VERSION = "mock-1";
const ULID = /^[0-9A-HJKMNP-TV-Z]{26}$/;
const PARAM_NAME = /^[a-z][a-z0-9_]{0,31}$/;
const MAX_MEMBERS = 200_000;
const MAX_PATCH_BYTES = 65_536;

/** 资源在 MockDb 中的当前状态（M3 读到的部分） */
export interface HostAsset {
  id: string;
  title: string;
  mime: AssetMime;
  status: AssetStatus;
  revision: number;
  state: ReviewState;
  content: BaselineContent;
  contentKey: string;
}

export interface DatasetHost {
  readonly mode: "server" | "desktop";
  readonly terms: TermStore;
  readonly issues: IssueStore;
  now(): number;
  newUlid(time?: number): string;
  emit(e: ApiEvent): void;
  /** 问题有变化（下一次 flushIssues 推送 issues.changed） */
  markIssues(): void;
  flushIssues(): void;
  asset(id: string): HostAsset | null;
  /** Selection 展开：filter 形式默认 status=active；ids 形式不论状态，忽略不存在的 */
  expand(sel: Selection): HostAsset[];
  /** 新建并排队一个任务（每个资源一项） */
  createJob(
    kind: "compile" | "export",
    subject: string,
    items: readonly { label: string; assetId: string }[],
    ref: string,
  ): Job;
  job(id: string): Job | null;
}

interface VersionRow {
  version: number;
  config: ProfileConfig;
  hash: string;
  createdAt: number;
}

interface ProfileRow {
  id: string;
  name: string;
  versions: VersionRow[];
  createdAt: number;
  updatedAt: number;
}

interface DatasetRow {
  id: string;
  name: string;
  description: string | null;
  status: DatasetStatus;
  members: Set<string>;
  nextSeq: number;
  createdAt: number;
  updatedAt: number;
}

interface TargetRow {
  id: string;
  datasetId: string;
  name: string;
  profileId: string;
  profileVersion: number | null;
  bindings: Bindings;
  export: ExportSpec;
  createdAt: number;
  updatedAt: number;
}

interface Entry {
  assetId: string;
  revision: number;
  content: BaselineContent;
  contentKey: string;
  state: ReviewState;
  title: string;
  mime: AssetMime;
  purged: boolean;
}

interface BuildRow {
  id: string;
  datasetId: string;
  seq: number;
  label: string | null;
  note: string | null;
  entries: Entry[];
  byAsset: Map<string, Entry>;
  runIds: string[];
  createdAt: number;
}

interface OutputRow {
  fingerprint: string;
  status: OutputStatus;
  skipReason: SkipReason | null;
  text: string | null;
  compiledText: string | null;
  patch: PatchState;
  warnings: OutputWarning[];
  cacheHit: boolean;
  trace: CompileTrace;
}

interface RunRow {
  id: string;
  buildId: string;
  targetId: string;
  targetName: string;
  profileId: string;
  profileVersion: number;
  config: ProfileConfig;
  configHash: string;
  bindings: Bindings;
  resolvedSeed: string | null;
  force: boolean;
  status: CompileRunStatus;
  jobId: string | null;
  stats: RunStats;
  outputs: Map<string, OutputRow>;
  createdAt: number;
  finishedAt: number | null;
}

interface CacheRow {
  status: "ok" | "skipped";
  skipReason: SkipReason | null;
  text: string | null;
  warnings: OutputWarning[];
  trace: CompileTrace;
}

interface PatchRow {
  targetId: string;
  assetId: string;
  text: string;
  note: string | null;
  base: string;
  runId: string | null;
  /** 基线运行所属构建的 seq：只有所属构建 seq 不小于它的运行应用这个修补（0e865cf） */
  baseSeq: number;
  updatedAt: number;
}

interface ExportRow {
  id: string;
  datasetId: string;
  targetId: string;
  buildId: string;
  runId: string;
  spec: ExportSpec;
  path: string;
  status: ExportStatus;
  jobId: string | null;
  exported: Set<string>;
  skipped: Set<string>;
  createdAt: number;
  finishedAt: number | null;
}

interface StaleInfo {
  dataset: { dataset_id: string; name: string };
  target: { target_id: string; name: string };
  assetId: string;
  run: { run_id: string; build_id: string; build_seq: number };
}

function bad(message: string, details?: Record<string, unknown>): MockHttpError {
  return new MockHttpError(400, "invalid_request", message, details);
}

function notFound(what: string): MockHttpError {
  return new MockHttpError(404, "not_found", `${what} not found`);
}

function conflict(message: string, details?: Record<string, unknown>): MockHttpError {
  return new MockHttpError(409, "conflict", message, details);
}

function ptrBad(pointer: string, message = `invalid ${pointer}`): MockHttpError {
  return bad(message, { pointer });
}

function cleanName(raw: unknown, what = "name"): string {
  if (typeof raw !== "string") throw bad(`${what} required`);
  const v = raw.trim();
  if (v.length < 1 || v.length > 120) throw bad(`invalid ${what}`);
  return v;
}

function optText(raw: unknown, max: number, what: string): string | null {
  if (raw === undefined || raw === null) return null;
  if (typeof raw !== "string" || raw.length > max) throw bad(`invalid ${what}`);
  return raw;
}

function checkLimit(limit: number, max: number) {
  if (!Number.isInteger(limit) || limit < 1 || limit > max) throw bad("limit out of range");
}

function encodeCursor(key: string): string {
  return btoa(encodeURIComponent(key));
}

function decodeCursor(cursor: string): string {
  try {
    return decodeURIComponent(atob(cursor));
  } catch {
    throw bad("invalid cursor");
  }
}

/** 按 key 有序（asc 或 desc）的列表分页；游标为上一页最后一项的 key */
function pageBy<T>(
  sorted: readonly T[],
  key: (t: T) => string,
  limit: number,
  cursor: string | null,
  desc = false,
): { items: T[]; next: string | null } {
  let start = 0;
  if (cursor !== null) {
    const after = decodeCursor(cursor);
    start = sorted.findIndex((t) => (desc ? key(t) < after : key(t) > after));
    if (start < 0) start = sorted.length;
  }
  const items = sorted.slice(start, start + limit);
  const last = items[items.length - 1];
  const next = start + limit < sorted.length && last !== undefined ? encodeCursor(key(last)) : null;
  return { items, next };
}

const pad = (n: number) => String(n).padStart(16, "0");

/** 子目录名与下载文件名的清理（下载文件名规则的第 1–3、5 步的简化） */
export function sanitizeName(raw: string): string {
  return (
    raw
      // biome-ignore lint/suspicious/noControlCharactersInRegex: 控制字符换成 _
      .replace(/[\x00-\x1f\x7f/\\:*?"<>|]/g, "_")
      .trim()
      .replace(/[.\s]+$/, "")
  );
}

const EXT: Record<AssetMime, string> = {
  "image/jpeg": ".jpg",
  "image/png": ".png",
  "image/webp": ".webp",
};

function emptySkips(): SkipCounts {
  return {
    review_state: 0,
    rating: 0,
    missing_tags: 0,
    missing_nl: 0,
    missing_items: 0,
    empty_output: 0,
  };
}

function emptyWarnings(): WarningCounts {
  return { unannotated: 0, unreviewed: 0, empty_content: 0 };
}

function emptyStats(members: number): RunStats {
  return {
    members,
    processed: 0,
    ok: 0,
    patched: 0,
    skipped: emptySkips(),
    failed: 0,
    cache_hits: 0,
    patch_stale: 0,
    warnings: emptyWarnings(),
    patch_rate: null,
  };
}

function chunks<T>(list: readonly T[], size = 100): T[][] {
  const out: T[][] = [];
  for (let i = 0; i < list.length; i += size) out.push(list.slice(i, i + size));
  return out;
}

export class DatasetStore {
  private profiles = new Map<string, ProfileRow>();
  private datasets = new Map<string, DatasetRow>();
  private targets = new Map<string, TargetRow>();
  private builds = new Map<string, BuildRow>();
  private runs = new Map<string, RunRow>();
  /** 每个目标的运行（创建顺序） */
  private runsByTarget = new Map<string, string[]>();
  private cache = new Map<string, CacheRow>();
  private patches = new Map<string, PatchRow>();
  private exports = new Map<string, ExportRow>();
  private usedPaths = new Set<string>();
  private staleInfo = new Map<string, StaleInfo>();
  private jobRefs = new Map<string, { kind: "compile" | "export"; ref: string }>();
  private pendingBuilds = new Set<string>();
  private pendingDatasets = new Set<string>();
  readonly facts: CompileFacts;
  /** 成员的修改计数（资源查询按 dataset_id 筛选时的缓存键） */
  version = 0;
  readonly roots: ExportRoots["roots"] = [
    { path: "/srv/descrit/data/exports", label: "exports" },
    { path: "/mnt/nas/datasets", label: "NAS" },
  ];

  constructor(private readonly host: DatasetHost) {
    const terms = host.terms;
    this.facts = {
      category: (n) => terms.categoryOf(n),
      verbatim: (n) => terms.isVerbatim(n),
      classNames: (n) => terms.classNames(n),
      impliedBy: (n) => terms.expand(n),
      replacement: (n) => terms.replacementOf(n),
      vocabularyName: (n, v) => terms.vocabularyName(n, v),
      entity: (id) => terms.entityFacts(id),
      entities: () => terms.entityIdentities(),
    };
  }

  // ---------- 事件 ----------

  /** 超过 100 个数据集时发送空数组，表示整体刷新（9bb203d，与 assets.changed 相同） */
  private emitDatasets(ids: Iterable<string>) {
    const all = [...new Set(ids)];
    if (all.length === 0) return;
    this.host.emit({ type: "datasets.changed", dataset_ids: all.length > 100 ? [] : all });
  }

  private emitBuilds(datasetId: string, buildIds: Iterable<string>) {
    for (const part of chunks([...new Set(buildIds)])) {
      if (part.length > 0) {
        this.host.emit({ type: "builds.changed", dataset_id: datasetId, build_ids: part });
      }
    }
  }

  /** 目标新建、删除或改为其它 profile：涉及的 profile 的被引用数变化（764ac14），只推送 profiles.changed */
  private emitTargetProfiles(ids: Iterable<string>) {
    const all = [...new Set(ids)];
    if (all.length > 0) this.host.emit({ type: "profiles.changed", profile_ids: all });
  }

  private emitProfiles(ids: readonly string[]) {
    this.host.emit({ type: "profiles.changed", profile_ids: [...ids] });
    const ds = new Set<string>();
    for (const t of this.targets.values()) if (ids.includes(t.profileId)) ds.add(t.datasetId);
    if (ds.size > 0) this.emitDatasets(ds);
  }

  /** 编译与导出任务中积累的变化（至多每秒一次，由 MockDb 的任务循环调用） */
  flush() {
    const byDataset = new Map<string, string[]>();
    for (const id of this.pendingBuilds) {
      const b = this.builds.get(id);
      if (!b) continue;
      const arr = byDataset.get(b.datasetId) ?? [];
      arr.push(id);
      byDataset.set(b.datasetId, arr);
    }
    this.pendingBuilds.clear();
    for (const [ds, ids] of byDataset) this.emitBuilds(ds, ids);
    if (this.pendingDatasets.size > 0) {
      this.emitDatasets(this.pendingDatasets);
      this.pendingDatasets.clear();
    }
    this.host.flushIssues();
  }

  // ---------- profile ----------

  private requireProfile(id: string): ProfileRow {
    const p = this.profiles.get(id);
    if (!p) throw notFound("profile");
    return p;
  }

  private current(p: ProfileRow): VersionRow {
    return p.versions[p.versions.length - 1] as VersionRow;
  }

  private targetCount(profileId: string): number {
    let n = 0;
    for (const t of this.targets.values()) if (t.profileId === profileId) n += 1;
    return n;
  }

  private profileView(p: ProfileRow): Profile {
    const v = this.current(p);
    return {
      profile_id: p.id,
      name: p.name,
      current_version: v.version,
      config: structuredClone(v.config),
      config_hash: v.hash,
      target_count: this.targetCount(p.id),
      created_at: isoSeconds(p.createdAt),
      updated_at: isoSeconds(p.updatedAt),
    };
  }

  private uniqueProfileName(name: string, except?: string) {
    for (const p of this.profiles.values()) {
      if (p.name === name && p.id !== except) throw conflict("profile name exists");
    }
  }

  listProfiles(): ProfileList {
    const items = [...this.profiles.values()]
      .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
      .map((p) => {
        const v = this.current(p);
        return {
          profile_id: p.id,
          name: p.name,
          current_version: v.version,
          params: structuredClone(v.config.params ?? {}),
          target_count: this.targetCount(p.id),
          created_at: isoSeconds(p.createdAt),
          updated_at: isoSeconds(p.updatedAt),
        };
      });
    return { items };
  }

  profilePresets(): ProfilePresetList {
    return { items: presets() };
  }

  createProfile(body: ProfileCreate): Profile {
    const name = cleanName(body?.name);
    const config = normalizeConfig(body?.config);
    this.uniqueProfileName(name);
    const now = this.host.now();
    const p: ProfileRow = {
      id: this.host.newUlid(now),
      name,
      versions: [{ version: 1, config, hash: configHash(config), createdAt: now }],
      createdAt: now,
      updatedAt: now,
    };
    this.profiles.set(p.id, p);
    this.emitProfiles([p.id]);
    return this.profileView(p);
  }

  getProfile(id: string): Profile {
    return this.profileView(this.requireProfile(id));
  }

  patchProfile(id: string, body: ProfilePatch): Profile {
    const p = this.requireProfile(id);
    if (!body || typeof body !== "object") throw bad("invalid body");
    const name = cleanName(body.name);
    this.uniqueProfileName(name, id);
    if (name !== p.name) {
      p.name = name;
      p.updatedAt = this.host.now();
      this.emitProfiles([id]);
    }
    return this.profileView(p);
  }

  deleteProfile(id: string) {
    this.requireProfile(id);
    for (const t of this.targets.values()) {
      if (t.profileId === id) throw conflict("profile referenced by a target", { target_id: t.id });
    }
    for (const r of this.runs.values()) {
      if (r.profileId === id) throw conflict("profile referenced by a run", { run_id: r.id });
    }
    this.profiles.delete(id);
    this.emitProfiles([id]);
  }

  listProfileVersions(id: string, limit: number, cursor: string | null): ProfileVersionPage {
    const p = this.requireProfile(id);
    checkLimit(limit, 500);
    const sorted = [...p.versions].reverse();
    const page = pageBy(sorted, (v) => pad(v.version), limit, cursor, true);
    return {
      items: page.items.map((v) => ({
        version: v.version,
        config_hash: v.hash,
        created_at: isoSeconds(v.createdAt),
      })),
      next_cursor: page.next,
    };
  }

  saveProfileVersion(
    id: string,
    body: ProfileVersionCreate,
  ): { profile: Profile; created: boolean } {
    const p = this.requireProfile(id);
    if (!body || typeof body !== "object") throw bad("invalid body");
    const expected = body.expected_version;
    if (!Number.isInteger(expected) || expected < 1) throw bad("invalid expected_version");
    // 先校验（400），再比较 expected_version（409，0e865cf）
    const config = normalizeConfig(body.config);
    const cur = this.current(p);
    if (expected !== cur.version) {
      throw new MockHttpError(409, "revision_conflict", "profile version changed", {
        current_revision: cur.version,
      });
    }
    const hash = configHash(config);
    if (hash === cur.hash) return { profile: this.profileView(p), created: false };
    const now = this.host.now();
    p.versions.push({ version: cur.version + 1, config, hash, createdAt: now });
    p.updatedAt = now;
    this.emitProfiles([id]);
    return { profile: this.profileView(p), created: true };
  }

  getProfileVersion(id: string, version: number): ProfileVersion {
    const p = this.requireProfile(id);
    const v = p.versions[version - 1];
    if (!v) throw notFound("version");
    return {
      profile_id: p.id,
      version: v.version,
      config: structuredClone(v.config),
      config_hash: v.hash,
      created_at: isoSeconds(v.createdAt),
    };
  }

  // ---------- 数据集 ----------

  private requireDataset(id: string): DatasetRow {
    const d = this.datasets.get(id);
    if (!d) throw notFound("dataset");
    return d;
  }

  /** 成员（AssetFilter.dataset_id）；数据集不存在时为 null */
  membersOf(id: string): ReadonlySet<string> | null {
    return this.datasets.get(id)?.members ?? null;
  }

  private memberCounts(d: DatasetRow): { active: number; trashed: number } {
    let active = 0;
    let trashed = 0;
    for (const id of d.members) {
      const a = this.host.asset(id);
      if (!a) continue;
      if (a.status === "active") active += 1;
      else trashed += 1;
    }
    return { active, trashed };
  }

  private activeMembers(d: DatasetRow): HostAsset[] {
    const out: HostAsset[] = [];
    for (const id of d.members) {
      const a = this.host.asset(id);
      if (a && a.status === "active") out.push(a);
    }
    return out;
  }

  private targetsOf(datasetId: string): TargetRow[] {
    return [...this.targets.values()]
      .filter((t) => t.datasetId === datasetId)
      .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  }

  private latestBuild(datasetId: string): BuildRow | null {
    let best: BuildRow | null = null;
    for (const b of this.builds.values()) {
      if (b.datasetId === datasetId && (!best || b.seq > best.seq)) best = b;
    }
    return best;
  }

  private openStale(datasetId: string): number {
    let n = 0;
    for (const p of this.patches.values()) {
      const t = this.targets.get(p.targetId);
      if (t?.datasetId !== datasetId) continue;
      if (this.host.issues.isOpen("patch_stale", `${p.targetId}/${p.assetId}`)) n += 1;
    }
    return n;
  }

  private datasetView(d: DatasetRow): Dataset {
    const c = this.memberCounts(d);
    const latest = this.latestBuild(d.id);
    return {
      dataset_id: d.id,
      name: d.name,
      description: d.description,
      status: d.status,
      member_count: c.active,
      trashed_member_count: c.trashed,
      targets: this.targetsOf(d.id).map((t) => this.targetView(t)),
      latest_build: latest ? this.buildView(latest) : null,
      open_patch_stale: this.openStale(d.id),
      created_at: isoSeconds(d.createdAt),
      updated_at: isoSeconds(d.updatedAt),
    };
  }

  private listItem(d: DatasetRow): DatasetListItem {
    const latest = this.latestBuild(d.id);
    return {
      dataset_id: d.id,
      name: d.name,
      description: d.description,
      status: d.status,
      member_count: this.memberCounts(d).active,
      target_count: this.targetsOf(d.id).length,
      latest_build: latest ? this.buildView(latest) : null,
      open_patch_stale: this.openStale(d.id),
      created_at: isoSeconds(d.createdAt),
      updated_at: isoSeconds(d.updatedAt),
    };
  }

  private uniqueDatasetName(name: string, except?: string) {
    for (const d of this.datasets.values()) {
      if (d.name === name && d.id !== except) throw conflict("dataset name exists");
    }
  }

  private touch(d: DatasetRow) {
    d.updatedAt = this.host.now();
  }

  listDatasets(
    statuses: DatasetStatus[] | null,
    limit: number,
    cursor: string | null,
  ): DatasetPage {
    checkLimit(limit, 200);
    const want = statuses && statuses.length > 0 ? statuses : ["active"];
    const key = (d: DatasetRow) => `${d.name}\u0000${d.id}`;
    const sorted = [...this.datasets.values()]
      .filter((d) => want.includes(d.status))
      .sort((a, b) => (key(a) < key(b) ? -1 : 1));
    const page = pageBy(sorted, key, limit, cursor);
    return { items: page.items.map((d) => this.listItem(d)), next_cursor: page.next };
  }

  private activeOf(sel: Selection): HostAsset[] {
    return this.host.expand(sel).filter((a) => a.status === "active");
  }

  createDataset(body: DatasetCreate): Dataset {
    if (!body || typeof body !== "object") throw bad("invalid body");
    const name = cleanName(body.name);
    const description = optText(body.description, 2000, "description");
    const members = body.selection ? this.activeOf(body.selection).map((a) => a.id) : [];
    if (members.length > MAX_MEMBERS) throw bad("too many members");
    this.uniqueDatasetName(name);
    const now = this.host.now();
    const d: DatasetRow = {
      id: this.host.newUlid(now),
      name,
      description,
      status: "active",
      members: new Set(members),
      nextSeq: 1,
      createdAt: now,
      updatedAt: now,
    };
    this.datasets.set(d.id, d);
    this.version += 1;
    this.emitDatasets([d.id]);
    return this.datasetView(d);
  }

  getDataset(id: string): Dataset {
    return this.datasetView(this.requireDataset(id));
  }

  patchDataset(id: string, body: DatasetPatch): Dataset {
    const d = this.requireDataset(id);
    if (!body || typeof body !== "object" || Object.keys(body).length === 0) {
      throw bad("empty patch");
    }
    for (const k of Object.keys(body)) {
      if (!["name", "description", "status"].includes(k)) throw bad(`unknown key ${k}`);
    }
    const name = body.name !== undefined ? cleanName(body.name) : d.name;
    if (body.status !== undefined && body.status !== "active" && body.status !== "archived") {
      throw bad("invalid status");
    }
    const description =
      body.description !== undefined
        ? optText(body.description, 2000, "description")
        : d.description;
    this.uniqueDatasetName(name, id);
    d.name = name;
    d.description = description;
    if (body.status) d.status = body.status;
    this.touch(d);
    this.emitDatasets([id]);
    return this.datasetView(d);
  }

  private jobActive(jobId: string | null): boolean {
    if (!jobId) return false;
    const j = this.host.job(jobId);
    return !!j && (j.status === "queued" || j.status === "running");
  }

  private assertIdle(runIds: Iterable<string>, exportIds: Iterable<string>) {
    for (const id of runIds) {
      if (this.jobActive(this.runs.get(id)?.jobId ?? null)) throw conflict("compile job active");
    }
    for (const id of exportIds) {
      if (this.jobActive(this.exports.get(id)?.jobId ?? null)) throw conflict("export job active");
    }
  }

  private removeRun(id: string) {
    const r = this.runs.get(id);
    if (!r) return;
    this.runs.delete(id);
    const list = this.runsByTarget.get(r.targetId);
    if (list) {
      const i = list.indexOf(id);
      if (i >= 0) list.splice(i, 1);
    }
    if (r.jobId) this.jobRefs.delete(r.jobId);
    for (const p of this.patches.values()) if (p.runId === id) p.runId = null;
    for (const [eid, e] of this.exports) if (e.runId === id) this.exports.delete(eid);
  }

  /** 资源 × 目标的 patch_stale 条件重新判断（删除之后） */
  private resyncTargets(targetIds: Iterable<string>) {
    const set = new Set(targetIds);
    for (const p of this.patches.values())
      if (set.has(p.targetId)) this.syncStale(p.targetId, p.assetId);
  }

  private dropTargetIssues(targetId: string) {
    const now = this.host.now();
    for (const [key, p] of this.patches) {
      if (p.targetId !== targetId) continue;
      this.patches.delete(key);
      if (this.host.issues.sync("patch_stale", key, false, now)) this.host.markIssues();
    }
  }

  deleteDataset(id: string) {
    const d = this.requireDataset(id);
    const targets = this.targetsOf(id);
    const builds = [...this.builds.values()].filter((b) => b.datasetId === id);
    const runIds = builds.flatMap((b) => b.runIds);
    const exportIds = [...this.exports.values()].filter((e) => e.datasetId === id).map((e) => e.id);
    this.assertIdle(runIds, exportIds);
    for (const rid of runIds) this.removeRun(rid);
    for (const b of builds) this.builds.delete(b.id);
    for (const t of targets) {
      this.dropTargetIssues(t.id);
      this.targets.delete(t.id);
      this.runsByTarget.delete(t.id);
    }
    for (const eid of exportIds) this.exports.delete(eid);
    this.datasets.delete(d.id);
    this.version += 1;
    this.emitDatasets([id]);
    this.host.flushIssues();
  }

  datasetMembers(id: string, sel: Selection, op: "add" | "remove"): CountResult {
    const d = this.requireDataset(id);
    let count = 0;
    if (op === "add") {
      const add = this.activeOf(sel).filter((a) => !d.members.has(a.id));
      if (d.members.size + add.length > MAX_MEMBERS) throw bad("too many members");
      for (const a of add) d.members.add(a.id);
      count = add.length;
    } else {
      for (const a of this.host.expand(sel)) {
        if (d.members.delete(a.id)) count += 1;
      }
    }
    if (count > 0) {
      this.version += 1;
      this.touch(d);
      this.emitDatasets([id]);
    }
    return { count };
  }

  // ---------- 目标 ----------

  private requireTarget(id: string): TargetRow {
    const t = this.targets.get(id);
    if (!t) throw notFound("target");
    return t;
  }

  private resolvedVersion(t: TargetRow): VersionRow {
    const p = this.requireProfile(t.profileId);
    if (t.profileVersion === null) return this.current(p);
    return p.versions[t.profileVersion - 1] ?? this.current(p);
  }

  private checkBindings(raw: unknown, params: Record<string, ParamDecl>, base: string): Bindings {
    if (raw === undefined) return {};
    if (typeof raw !== "object" || raw === null || Array.isArray(raw)) throw ptrBad(base);
    const out: Bindings = {};
    const entries = Object.entries(raw as Record<string, unknown>);
    if (entries.length > 32) throw ptrBad(base, "too many bindings");
    for (const [k, v] of entries) {
      const ptr = `${base}/${k}`;
      if (!PARAM_NAME.test(k)) throw ptrBad(ptr, "invalid param name");
      if (typeof v !== "string" || v.length > 200) throw ptrBad(ptr);
      const decl = params[k];
      if (!decl) throw ptrBad(ptr, `undeclared parameter ${k}`);
      if (decl.type === "entity" && !ULID.test(v)) throw ptrBad(ptr, "entity_id expected");
      out[k] = v;
    }
    return out;
  }

  private normalizeExport(raw: unknown, base: string): ExportSpec {
    if (raw === undefined) {
      return {
        exporter: "builtin:folder",
        subdir: null,
        caption_extension: ".txt",
        include_images: true,
      };
    }
    if (typeof raw !== "object" || raw === null || Array.isArray(raw)) throw ptrBad(base);
    const o = raw as Record<string, unknown>;
    const include = o.include_images ?? true;
    if (typeof include !== "boolean") throw ptrBad(`${base}/include_images`);
    if (o.exporter === "builtin:jsonl") {
      for (const k of Object.keys(o)) {
        if (!["exporter", "include_images"].includes(k))
          throw ptrBad(`${base}/${k}`, "unknown key");
      }
      return { exporter: "builtin:jsonl", include_images: include };
    }
    if (o.exporter !== "builtin:folder") throw ptrBad(`${base}/exporter`);
    for (const k of Object.keys(o)) {
      if (!["exporter", "subdir", "caption_extension", "include_images"].includes(k)) {
        throw ptrBad(`${base}/${k}`, "unknown key");
      }
    }
    let subdir: string | null = null;
    if (o.subdir !== undefined && o.subdir !== null) {
      if (typeof o.subdir !== "string" || o.subdir.length < 1 || o.subdir.length > 100) {
        throw ptrBad(`${base}/subdir`);
      }
      subdir = sanitizeName(o.subdir);
      if (!subdir || subdir === "." || subdir === "..")
        throw ptrBad(`${base}/subdir`, "empty subdir");
    }
    const ext = o.caption_extension ?? ".txt";
    if (ext !== ".txt" && ext !== ".caption") throw ptrBad(`${base}/caption_extension`);
    return { exporter: "builtin:folder", subdir, caption_extension: ext, include_images: include };
  }

  private problems(t: TargetRow): TargetProblem[] {
    const out: TargetProblem[] = [];
    const config = this.resolvedVersion(t).config;
    const params = config.params ?? {};
    const terms = this.host.terms;
    for (const [name, decl] of Object.entries(params)) {
      const v = t.bindings[name];
      if (v === undefined || (decl.type === "string" && v === "")) {
        if (decl.required) {
          out.push({ kind: "missing_param", param: name, entity_id: null, vocabulary_id: null });
        }
        continue;
      }
      if (decl.type === "entity") {
        if (!ULID.test(v)) {
          out.push({ kind: "invalid_binding", param: name, entity_id: null, vocabulary_id: null });
        } else if (!terms.hasEntity(v)) {
          out.push({ kind: "entity_not_found", param: name, entity_id: v, vocabulary_id: null });
        }
      }
    }
    for (const rule of config.delete ?? []) {
      if (rule.type !== "entity_intrinsics" || rule.entities === "present") continue;
      for (const e of rule.entities) {
        if (paramRefName(e) === null && !terms.hasEntity(e)) {
          out.push({ kind: "entity_not_found", param: null, entity_id: e, vocabulary_id: null });
        }
      }
    }
    const tv = config.render.target_vocabulary ?? null;
    if (tv !== null && !terms.hasVocabulary(tv)) {
      out.push({ kind: "vocabulary_not_found", param: null, entity_id: null, vocabulary_id: tv });
    }
    return out;
  }

  private targetView(t: TargetRow): Target {
    const p = this.requireProfile(t.profileId);
    return {
      target_id: t.id,
      dataset_id: t.datasetId,
      name: t.name,
      profile: { profile_id: p.id, name: p.name, current_version: this.current(p).version },
      profile_version: t.profileVersion,
      resolved_version: this.resolvedVersion(t).version,
      bindings: { ...t.bindings },
      export: structuredClone(t.export),
      problems: this.problems(t),
      created_at: isoSeconds(t.createdAt),
      updated_at: isoSeconds(t.updatedAt),
    };
  }

  private versionFor(profileId: string, version: unknown): { p: ProfileRow; v: VersionRow } {
    const p = this.requireProfile(profileId);
    if (version === undefined || version === null) return { p, v: this.current(p) };
    if (!Number.isInteger(version) || (version as number) < 1) throw bad("invalid profile_version");
    const v = p.versions[(version as number) - 1];
    if (!v) throw notFound("profile version");
    return { p, v };
  }

  private uniqueTargetName(datasetId: string, name: string, except?: string) {
    for (const t of this.targets.values()) {
      if (t.datasetId === datasetId && t.name === name && t.id !== except) {
        throw conflict("target name exists");
      }
    }
  }

  createTarget(datasetId: string, body: TargetCreate): Target {
    const d = this.requireDataset(datasetId);
    if (!body || typeof body !== "object") throw bad("invalid body");
    const name = cleanName(body.name);
    if (typeof body.profile_id !== "string" || !ULID.test(body.profile_id)) {
      throw bad("invalid profile_id");
    }
    const { v } = this.versionFor(body.profile_id, body.profile_version);
    const bindings = this.checkBindings(body.bindings, v.config.params ?? {}, "/bindings");
    const exp = this.normalizeExport(body.export, "/export");
    this.uniqueTargetName(d.id, name);
    const now = this.host.now();
    const t: TargetRow = {
      id: this.host.newUlid(now),
      datasetId: d.id,
      name,
      profileId: body.profile_id,
      profileVersion: body.profile_version ?? null,
      bindings,
      export: exp,
      createdAt: now,
      updatedAt: now,
    };
    this.targets.set(t.id, t);
    this.touch(d);
    this.emitDatasets([d.id]);
    this.emitTargetProfiles([t.profileId]);
    return this.targetView(t);
  }

  patchTarget(id: string, body: TargetPatch): Target {
    const t = this.requireTarget(id);
    if (!body || typeof body !== "object" || Object.keys(body).length === 0) {
      throw bad("empty patch");
    }
    for (const k of Object.keys(body)) {
      if (!["name", "profile_id", "profile_version", "bindings", "export"].includes(k)) {
        throw bad(`unknown key ${k}`);
      }
    }
    const name = body.name !== undefined ? cleanName(body.name) : t.name;
    const profileId = body.profile_id ?? t.profileId;
    if (typeof profileId !== "string" || !ULID.test(profileId)) throw bad("invalid profile_id");
    const version =
      body.profile_version !== undefined
        ? body.profile_version
        : body.profile_id !== undefined && body.profile_id !== t.profileId
          ? null
          : t.profileVersion;
    const { v } = this.versionFor(profileId, version);
    const bindings =
      body.bindings !== undefined
        ? this.checkBindings(body.bindings, v.config.params ?? {}, "/bindings")
        : t.bindings;
    const exp = body.export !== undefined ? this.normalizeExport(body.export, "/export") : t.export;
    this.uniqueTargetName(t.datasetId, name, id);
    const previousProfile = t.profileId;
    t.name = name;
    t.profileId = profileId;
    t.profileVersion = version ?? null;
    t.bindings = bindings;
    t.export = exp;
    t.updatedAt = this.host.now();
    this.emitDatasets([t.datasetId]);
    if (previousProfile !== profileId) this.emitTargetProfiles([previousProfile, profileId]);
    return this.targetView(t);
  }

  deleteTarget(id: string) {
    const t = this.requireTarget(id);
    const runIds = this.runsByTarget.get(id) ?? [];
    const exportIds = [...this.exports.values()].filter((e) => e.targetId === id).map((e) => e.id);
    this.assertIdle(runIds, exportIds);
    const touched = new Set<string>();
    for (const rid of [...runIds]) {
      const r = this.runs.get(rid);
      if (r) {
        const b = this.builds.get(r.buildId);
        if (b) {
          b.runIds = b.runIds.filter((x) => x !== rid);
          touched.add(b.id);
        }
      }
      this.removeRun(rid);
    }
    for (const eid of exportIds) this.exports.delete(eid);
    this.dropTargetIssues(id);
    this.targets.delete(id);
    this.runsByTarget.delete(id);
    this.emitDatasets([t.datasetId]);
    this.emitTargetProfiles([t.profileId]);
    if (touched.size > 0) this.emitBuilds(t.datasetId, touched);
    this.host.flushIssues();
  }

  // ---------- 漏斗与预览 ----------

  datasetFunnel(id: string): DatasetFunnel {
    const d = this.requireDataset(id);
    const members = this.activeMembers(d);
    return {
      members: members.length,
      targets: this.targetsOf(id).map((t) => {
        const v = this.resolvedVersion(t);
        const adm = v.config.admission;
        let state = 0;
        let rating = 0;
        let admitted = 0;
        let unannotated = 0;
        let unreviewed = 0;
        const require = adm.require ?? [];
        for (const a of members) {
          if (!adm.review_states.includes(a.state)) continue;
          state += 1;
          const ratings = adm.ratings ?? null;
          if (
            ratings !== null &&
            (a.content.rating === null || !ratings.includes(a.content.rating))
          )
            continue;
          rating += 1;
          if (require.includes("tags") && a.content.tags.length === 0) continue;
          if (require.includes("nl") && a.content.nl === null) continue;
          if (require.includes("items") && a.content.items.length === 0) continue;
          admitted += 1;
          if (a.state === "empty") unannotated += 1;
          if (a.state === "draft" || a.state === "derived") unreviewed += 1;
        }
        return {
          target_id: t.id,
          profile_version: v.version,
          state_ok: state,
          rating_ok: rating,
          admitted,
          unannotated,
          unreviewed,
        };
      }),
    };
  }

  private fingerprint(
    hash: string,
    bindings: Bindings,
    contentKey: string,
    trace: CompileTrace,
    seed: string | null,
  ): string {
    return hex64(
      canonical({
        compiler: MOCK_COMPILER_VERSION,
        profile: hash,
        bindings,
        content: contentKey,
        facts: trace,
        seed,
      }),
    );
  }

  previewDataset(datasetId: string, body: DatasetPreviewRequest): DatasetPreview {
    const d = this.requireDataset(datasetId);
    if (!body || typeof body !== "object") throw bad("invalid body");
    const hasTarget = body.target_id !== undefined;
    const hasProfile = body.profile !== undefined;
    if (hasTarget === hasProfile) throw bad("exactly one of target_id and profile");
    const size = body.sample_size ?? 50;
    if (!Number.isInteger(size) || size < 1 || size > 200) throw bad("invalid sample_size");
    const seed = body.seed ?? d.id;
    if (typeof seed !== "string" || seed.length < 1 || seed.length > 64) throw bad("invalid seed");
    let config: ProfileConfig;
    let hash: string;
    let bindings: Bindings;
    let version: number | null = null;
    if (hasTarget) {
      const t = this.requireTarget(body.target_id as string);
      if (t.datasetId !== d.id) throw bad("target belongs to another dataset");
      const problems = this.problems(t);
      if (problems.length > 0) throw conflict("target has problems", { problems });
      const v = this.resolvedVersion(t);
      config = v.config;
      hash = v.hash;
      bindings = t.bindings;
      version = v.version;
    } else {
      const prof = body.profile as { config: unknown; bindings?: unknown };
      if (!prof || typeof prof !== "object") throw ptrBad("/profile");
      // details.pointer 相对于 ProfileConfig；绑定为 /bindings/<param>（契约 3ba7598）
      config = normalizeConfig(prof.config);
      hash = configHash(config);
      bindings = this.checkBindings(prof.bindings, config.params ?? {}, "/bindings");
      const probe: TargetRow = {
        id: "",
        datasetId: d.id,
        name: "",
        profileId: "",
        profileVersion: null,
        bindings,
        export: {
          exporter: "builtin:folder",
          subdir: null,
          caption_extension: ".txt",
          include_images: true,
        },
        createdAt: 0,
        updatedAt: 0,
      };
      const problems = this.problemsFor(probe, config);
      if (problems.length > 0) throw conflict("bindings have problems", { problems });
    }
    let candidates = this.activeMembers(d);
    if (body.asset_ids !== undefined) {
      if (
        !Array.isArray(body.asset_ids) ||
        body.asset_ids.length < 1 ||
        body.asset_ids.length > 200
      )
        throw bad("invalid asset_ids");
      const set = new Set(body.asset_ids);
      candidates = candidates.filter((a) => set.has(a.id));
    }
    const sample = candidates
      .map((a) => ({ a, h: hex64(`${seed}${a.id}`) }))
      .sort((x, y) => (x.h < y.h ? -1 : x.h > y.h ? 1 : 0))
      .slice(0, size)
      .map((x) => x.a);
    const skipped = emptySkips();
    const warnings = emptyWarnings();
    const shuffleSeed = config.render.shuffle_seed ?? seed;
    const samples = sample.map((a) => {
      const res = compile({
        content: a.content,
        reviewState: a.state,
        revision: a.revision,
        assetId: a.id,
        config,
        bindings,
        facts: this.facts,
        seed: shuffleSeed,
      });
      const fp = this.fingerprint(hash, bindings, a.contentKey, res.trace, shuffleSeed);
      if (!this.cache.has(fp)) {
        this.cache.set(fp, {
          status: res.status,
          skipReason: res.skipReason,
          text: res.text,
          warnings: res.warnings,
          trace: res.trace,
        });
      }
      if (res.skipReason) skipped[res.skipReason] += 1;
      for (const w of res.warnings) warnings[w] += 1;
      return { asset_id: a.id, title: a.title, trace: structuredClone(res.trace) };
    });
    return {
      seed,
      sample_size: size,
      candidates: candidates.length,
      profile_version: version,
      samples,
      skipped,
      warnings,
    };
  }

  /** 按给定配置检查目标的绑定（预览的 profile 形式） */
  private problemsFor(t: TargetRow, config: ProfileConfig): TargetProblem[] {
    const tmpId = `__probe_${Math.random()}`;
    const p: ProfileRow = {
      id: tmpId,
      name: "",
      versions: [{ version: 1, config, hash: "", createdAt: 0 }],
      createdAt: 0,
      updatedAt: 0,
    };
    this.profiles.set(tmpId, p);
    try {
      return this.problems({ ...t, profileId: tmpId, profileVersion: null });
    } finally {
      this.profiles.delete(tmpId);
    }
  }

  // ---------- 构建与运行 ----------

  private requireBuild(id: string): BuildRow {
    const b = this.builds.get(id);
    if (!b) throw notFound("build");
    return b;
  }

  private requireRun(id: string): RunRow {
    const r = this.runs.get(id);
    if (!r) throw notFound("run");
    return r;
  }

  private runStatus(r: RunRow): CompileRunStatus {
    const j = r.jobId ? this.host.job(r.jobId) : null;
    return j ? j.status : r.status;
  }

  private runView(r: RunRow): CompileRun {
    const t = this.targets.get(r.targetId);
    const j = r.jobId ? this.host.job(r.jobId) : null;
    return {
      run_id: r.id,
      build_id: r.buildId,
      target_id: r.targetId,
      target_name: t?.name ?? r.targetName,
      profile_id: r.profileId,
      profile_version: r.profileVersion,
      bindings: { ...r.bindings },
      compiler_version: MOCK_COMPILER_VERSION,
      resolved_seed: r.resolvedSeed,
      force: r.force,
      status: this.runStatus(r),
      job_id: j ? r.jobId : null,
      stats: structuredClone(r.stats),
      created_at: isoSeconds(r.createdAt),
      finished_at: r.finishedAt === null ? null : isoSeconds(r.finishedAt),
    };
  }

  private buildView(b: BuildRow): Build {
    const runs = b.runIds
      .map((id) => this.runs.get(id))
      .filter((r): r is RunRow => !!r)
      .map((r) => this.runView(r))
      .sort((x, y) => (x.target_name < y.target_name ? -1 : x.target_name > y.target_name ? 1 : 0));
    return {
      build_id: b.id,
      dataset_id: b.datasetId,
      seq: b.seq,
      label: b.label,
      note: b.note,
      member_count: b.entries.length,
      purged_count: b.entries.filter((e) => e.purged).length,
      runs,
      created_at: isoSeconds(b.createdAt),
    };
  }

  listBuilds(datasetId: string, limit: number, cursor: string | null): BuildPage {
    this.requireDataset(datasetId);
    checkLimit(limit, 200);
    const sorted = [...this.builds.values()]
      .filter((b) => b.datasetId === datasetId)
      .sort((a, b) => b.seq - a.seq);
    const page = pageBy(sorted, (b) => pad(b.seq), limit, cursor, true);
    return { items: page.items.map((b) => this.buildView(b)), next_cursor: page.next };
  }

  private createRun(b: BuildRow, t: TargetRow, force: boolean, sync: boolean): RunRow {
    const d = this.requireDataset(b.datasetId);
    const v = this.resolvedVersion(t);
    const now = this.host.now();
    const shuffle = (v.config.render.tag_order ?? "baseline") === "shuffle";
    const r: RunRow = {
      id: this.host.newUlid(now),
      buildId: b.id,
      targetId: t.id,
      targetName: t.name,
      profileId: t.profileId,
      profileVersion: v.version,
      config: v.config,
      configHash: v.hash,
      bindings: { ...t.bindings },
      // shuffle_seed 为 null 时取 target_id（同一目标各次构建相同，0e865cf）
      resolvedSeed: shuffle ? (v.config.render.shuffle_seed ?? t.id) : null,
      force,
      status: "queued",
      jobId: null,
      stats: emptyStats(b.entries.length),
      outputs: new Map(),
      createdAt: now,
      finishedAt: null,
    };
    this.runs.set(r.id, r);
    b.runIds.push(r.id);
    const list = this.runsByTarget.get(t.id) ?? [];
    list.push(r.id);
    this.runsByTarget.set(t.id, list);
    if (sync) {
      for (const e of b.entries) this.compileEntry(r, e);
      r.status = "done";
      r.finishedAt = now;
    } else {
      const job = this.host.createJob(
        "compile",
        `${d.name} · ${t.name}`,
        b.entries.map((e) => ({ label: e.title, assetId: e.assetId })),
        r.id,
      );
      r.jobId = job.job_id;
      this.jobRefs.set(job.job_id, { kind: "compile", ref: r.id });
    }
    return r;
  }

  createBuild(datasetId: string, body: BuildCreate, sync = false): Build {
    const d = this.requireDataset(datasetId);
    if (!body || typeof body !== "object") throw bad("invalid body");
    const label = optText(body.label, 120, "label");
    const note = optText(body.note, 2000, "note");
    if (body.force !== undefined && typeof body.force !== "boolean") throw bad("invalid force");
    let targets: TargetRow[];
    if (body.target_ids !== undefined) {
      if (!Array.isArray(body.target_ids) || body.target_ids.length < 1) {
        throw bad("invalid target_ids");
      }
      if (new Set(body.target_ids).size !== body.target_ids.length)
        throw bad("duplicate target_ids");
      targets = body.target_ids.map((id) => {
        const t = this.targets.get(id);
        if (!t || t.datasetId !== d.id) throw bad("target not in dataset");
        return t;
      });
    } else {
      targets = this.targetsOf(d.id);
    }
    if (d.status === "archived") throw conflict("dataset archived");
    if (targets.length === 0) throw conflict("no targets");
    for (const t of targets) {
      const problems = this.problems(t);
      if (problems.length > 0) throw conflict("target has problems", { target_id: t.id, problems });
    }
    const members = this.activeMembers(d).sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
    if (members.length === 0) throw conflict("no active members");
    const now = this.host.now();
    const entries: Entry[] = members.map((a) => ({
      assetId: a.id,
      revision: a.revision,
      content: structuredClone(a.content),
      contentKey: a.contentKey,
      state: a.state,
      title: a.title,
      mime: a.mime,
      purged: false,
    }));
    const b: BuildRow = {
      id: this.host.newUlid(now),
      datasetId: d.id,
      seq: d.nextSeq,
      label,
      note,
      entries,
      byAsset: new Map(entries.map((e) => [e.assetId, e])),
      runIds: [],
      createdAt: now,
    };
    d.nextSeq += 1;
    this.builds.set(b.id, b);
    for (const t of targets) this.createRun(b, t, body.force ?? false, sync);
    this.touch(d);
    this.emitDatasets([d.id]);
    if (sync) this.host.flushIssues();
    return this.buildView(b);
  }

  getBuild(id: string): Build {
    return this.buildView(this.requireBuild(id));
  }

  patchBuild(id: string, body: BuildPatch): Build {
    const b = this.requireBuild(id);
    if (!body || typeof body !== "object" || Object.keys(body).length === 0) {
      throw bad("empty patch");
    }
    for (const k of Object.keys(body)) {
      if (k !== "label" && k !== "note") throw bad(`unknown key ${k}`);
    }
    if (body.label !== undefined) b.label = optText(body.label, 120, "label");
    if (body.note !== undefined) b.note = optText(body.note, 2000, "note");
    this.emitDatasets([b.datasetId]);
    return this.buildView(b);
  }

  deleteBuild(id: string) {
    const b = this.requireBuild(id);
    const exportIds = [...this.exports.values()].filter((e) => e.buildId === id).map((e) => e.id);
    this.assertIdle(b.runIds, exportIds);
    const targets = new Set<string>();
    for (const rid of b.runIds) {
      const r = this.runs.get(rid);
      if (r) targets.add(r.targetId);
      this.removeRun(rid);
    }
    for (const eid of exportIds) this.exports.delete(eid);
    this.builds.delete(id);
    this.resyncTargets(targets);
    this.emitDatasets([b.datasetId]);
    this.host.flushIssues();
  }

  createCompileRun(buildId: string, body: CompileRunCreate): CompileRun {
    const b = this.requireBuild(buildId);
    if (!body || typeof body !== "object") throw bad("invalid body");
    if (typeof body.target_id !== "string" || !ULID.test(body.target_id)) {
      throw bad("invalid target_id");
    }
    if (body.force !== undefined && typeof body.force !== "boolean") throw bad("invalid force");
    const t = this.requireTarget(body.target_id);
    if (t.datasetId !== b.datasetId) throw bad("target not in the build's dataset");
    const d = this.requireDataset(b.datasetId);
    for (const rid of b.runIds) {
      if (this.runs.get(rid)?.targetId === t.id) throw conflict("run exists for this target");
    }
    const problems = this.problems(t);
    if (problems.length > 0) throw conflict("target has problems", { problems });
    if (d.status === "archived") throw conflict("dataset archived");
    const r = this.createRun(b, t, body.force ?? false, false);
    this.emitBuilds(b.datasetId, [b.id]);
    this.emitDatasets([b.datasetId]);
    return this.runView(r);
  }

  // ---------- 编译的每一项 ----------

  private contribute(stats: RunStats, o: OutputRow, sign: 1 | -1) {
    stats.processed += sign;
    if (o.cacheHit) stats.cache_hits += sign;
    if (o.status === "skipped") {
      if (o.skipReason) stats.skipped[o.skipReason] += sign;
    } else {
      if (o.status === "ok") stats.ok += sign;
      else stats.patched += sign;
      for (const w of o.warnings) stats.warnings[w] += sign;
    }
    if (o.patch === "stale") stats.patch_stale += sign;
    const denom = stats.ok + stats.patched;
    stats.patch_rate = denom > 0 ? stats.patched / denom : null;
  }

  private setOutput(r: RunRow, assetId: string, o: OutputRow) {
    const old = r.outputs.get(assetId);
    if (old) this.contribute(r.stats, old, -1);
    r.outputs.set(assetId, o);
    this.contribute(r.stats, o, 1);
  }

  private compileEntry(r: RunRow, e: Entry) {
    const res = compile({
      content: e.content,
      reviewState: e.state,
      revision: e.revision,
      assetId: e.assetId,
      config: r.config,
      bindings: r.bindings,
      facts: this.facts,
      seed: r.resolvedSeed,
    });
    const fp = this.fingerprint(r.configHash, r.bindings, e.contentKey, res.trace, r.resolvedSeed);
    const cached = this.cache.get(fp);
    const hit = !r.force && cached !== undefined;
    const use: CacheRow =
      hit && cached
        ? cached
        : {
            status: res.status,
            skipReason: res.skipReason,
            text: res.text,
            warnings: res.warnings,
            trace: res.trace,
          };
    if (!hit) this.cache.set(fp, use);
    const out: OutputRow = {
      fingerprint: fp,
      status: use.status,
      skipReason: use.skipReason,
      text: use.text,
      compiledText: use.text,
      patch: "none",
      warnings: [...use.warnings],
      cacheHit: hit,
      trace: use.trace,
    };
    const patch = this.patches.get(`${r.targetId}/${e.assetId}`);
    // 更早的构建的运行（包括之后才补编译或重试的）不应用修补（0e865cf）
    if (patch && use.status === "ok" && this.buildSeqOf(r) >= patch.baseSeq) {
      if (patch.base === fp) {
        out.status = "patched";
        out.text = patch.text;
        out.patch = "applied";
      } else {
        out.patch = "stale";
      }
    }
    this.setOutput(r, e.assetId, out);
    this.syncStale(r.targetId, e.assetId);
  }

  /** 编译任务的一项（由 MockDb 的任务循环调用）；返回该项的状态 */
  processItem(job: Job, assetId: string): "done" | "skipped" {
    const ref = this.jobRefs.get(job.job_id);
    if (!ref) return "skipped";
    if (ref.kind === "compile") {
      const r = this.runs.get(ref.ref);
      const b = r ? this.builds.get(r.buildId) : undefined;
      const e = b?.byAsset.get(assetId);
      if (!r || !b || !e) return "skipped";
      if (r.status === "queued") {
        r.status = "running";
        this.emitBuilds(b.datasetId, [b.id]);
      }
      this.compileEntry(r, e);
      this.pendingBuilds.add(b.id);
      return "done";
    }
    const ex = this.exports.get(ref.ref);
    const b = ex ? this.builds.get(ex.buildId) : undefined;
    const e = b?.byAsset.get(assetId);
    if (!ex || !e) return "skipped";
    // 导出记录只在状态改变时推送 datasets.changed；进度只经任务事件（764ac14）
    if (ex.status === "queued") {
      ex.status = "running";
      this.pendingDatasets.add(ex.datasetId);
    }
    if (e.purged) {
      ex.skipped.add(assetId);
      return "skipped";
    }
    ex.exported.add(assetId);
    return "done";
  }

  /** 任务结束（完成、失败或取消）；返回任务结果 */
  finishJob(job: Job, status: JobStatus): CompileResult | ExportResult | null {
    const ref = this.jobRefs.get(job.job_id);
    if (!ref) return null;
    const now = this.host.now();
    if (ref.kind === "compile") {
      const r = this.runs.get(ref.ref);
      if (!r) return null;
      r.status = status;
      r.finishedAt = now;
      const b = this.builds.get(r.buildId);
      if (b) this.pendingBuilds.add(b.id);
      if (b) this.pendingDatasets.add(b.datasetId);
      this.flush();
      const s = r.stats;
      const skipped = Object.values(s.skipped).reduce((n, x) => n + x, 0);
      return {
        kind: "compile",
        ok: s.ok,
        patched: s.patched,
        skipped,
        cache_hits: s.cache_hits,
        patch_stale: s.patch_stale,
        failed: s.failed,
      };
    }
    const ex = this.exports.get(ref.ref);
    if (!ex) return null;
    ex.status = status;
    ex.finishedAt = now;
    this.pendingDatasets.add(ex.datasetId);
    this.flush();
    return { kind: "export", exported: ex.exported.size, skipped: ex.skipped.size, failed: 0 };
  }

  /** 被取消的任务重试：运行或导出记录回到 queued */
  requeued(job: Job) {
    const ref = this.jobRefs.get(job.job_id);
    if (!ref) return;
    if (ref.kind === "compile") {
      const r = this.runs.get(ref.ref);
      if (r) {
        r.status = "queued";
        r.finishedAt = null;
        const b = this.builds.get(r.buildId);
        if (b) this.emitBuilds(b.datasetId, [b.id]);
      }
    } else {
      const ex = this.exports.get(ref.ref);
      if (ex) {
        ex.status = "queued";
        ex.finishedAt = null;
        this.emitDatasets([ex.datasetId]);
      }
    }
  }

  isDatasetJob(jobId: string): boolean {
    return this.jobRefs.has(jobId);
  }

  /** compile / export 任务的运行或导出记录是否还在（已删除时重试为 409，0e865cf） */
  jobSubjectExists(jobId: string): boolean {
    const ref = this.jobRefs.get(jobId);
    if (!ref) return false;
    return ref.kind === "compile" ? this.runs.has(ref.ref) : this.exports.has(ref.ref);
  }

  // ---------- 产物 ----------

  private assetTitle(e: Entry): string {
    if (e.purged) return "";
    return this.host.asset(e.assetId)?.title ?? e.title;
  }

  private summaryOf(e: Entry, o: OutputRow): OutputSummary {
    return {
      asset_id: e.assetId,
      title: this.assetTitle(e),
      purged: e.purged,
      status: o.status,
      skip_reason: o.skipReason,
      text: o.text,
      patch: o.patch,
      warnings: [...o.warnings],
    };
  }

  listOutputs(
    runId: string,
    statuses: OutputStatus[] | null,
    patches: PatchState[] | null,
    limit: number,
    cursor: string | null,
  ): OutputPage {
    const r = this.requireRun(runId);
    checkLimit(limit, 500);
    const b = this.requireBuild(r.buildId);
    const rows: { e: Entry; o: OutputRow }[] = [];
    for (const e of b.entries) {
      const o = r.outputs.get(e.assetId);
      if (!o) continue;
      if (statuses && statuses.length > 0 && !statuses.includes(o.status)) continue;
      if (patches && patches.length > 0 && !patches.includes(o.patch)) continue;
      rows.push({ e, o });
    }
    const page = pageBy(rows, (x) => x.e.assetId, limit, cursor);
    return {
      items: page.items.map((x) => this.summaryOf(x.e, x.o)),
      next_cursor: page.next,
      total: rows.length,
    };
  }

  getOutput(runId: string, assetId: string): OutputDetail {
    const r = this.requireRun(runId);
    const b = this.requireBuild(r.buildId);
    const e = b.byAsset.get(assetId);
    const o = r.outputs.get(assetId);
    if (!e || !o) throw notFound("output");
    const patch = this.patches.get(`${r.targetId}/${assetId}`);
    // 该目标对该资源最近一次的运行（1d90d29，定义同 409 的 details.run_id）
    const latest = this.latestOutput(r.targetId, assetId);
    const latestBuild = latest ? this.builds.get(latest.run.buildId) : undefined;
    return {
      ...this.summaryOf(e, o),
      compiled_text: o.compiledText,
      input_fingerprint: o.fingerprint,
      cache_hit: o.cacheHit,
      trace: structuredClone(o.trace),
      patch_record: patch ? this.patchView(patch) : null,
      latest_run:
        latest && latestBuild
          ? { run_id: latest.run.id, build_id: latestBuild.id, build_seq: latestBuild.seq }
          : null,
    };
  }

  // ---------- 对比 ----------

  private against(b: BuildRow, against: string | null): BuildRow {
    if (against !== null) {
      if (!ULID.test(against)) throw bad("invalid against");
      const a = this.builds.get(against);
      if (!a) throw notFound("build");
      if (a.datasetId !== b.datasetId || a.id === b.id) throw bad("invalid against");
      return a;
    }
    let best: BuildRow | null = null;
    for (const x of this.builds.values()) {
      if (x.datasetId === b.datasetId && x.seq < b.seq && (!best || x.seq > best.seq)) best = x;
    }
    if (!best) throw conflict("no earlier build");
    return best;
  }

  private memberChanges(b: BuildRow, a: BuildRow): MemberChange[] {
    const ids = [...new Set([...b.byAsset.keys(), ...a.byAsset.keys()])].sort();
    const out: MemberChange[] = [];
    for (const id of ids) {
      const x = b.byAsset.get(id);
      const y = a.byAsset.get(id);
      const change: MemberChangeKind | null =
        x && !y
          ? "added"
          : !x && y
            ? "removed"
            : x && y && x.revision !== y.revision
              ? "revised"
              : null;
      if (!change) continue;
      const e = (x ?? y) as Entry;
      out.push({
        asset_id: id,
        title: this.assetTitle(e),
        purged: e.purged,
        change,
        revision: x ? x.revision : null,
        against_revision: y ? y.revision : null,
      });
    }
    return out;
  }

  private outputChangeList(r: RunRow, a: RunRow): { changes: OutputChange[]; unchanged: number } {
    const rb = this.requireBuild(r.buildId);
    const ab = this.requireBuild(a.buildId);
    const ids = [...new Set([...rb.byAsset.keys(), ...ab.byAsset.keys()])].sort();
    const changes: OutputChange[] = [];
    let unchanged = 0;
    for (const id of ids) {
      const x = r.outputs.get(id)?.text ?? null;
      const y = a.outputs.get(id)?.text ?? null;
      const change: OutputChangeKind | null =
        x !== null && y === null
          ? "added"
          : x === null && y !== null
            ? "removed"
            : x !== null && y !== null && x !== y
              ? "changed"
              : null;
      if (!change) {
        // 两边都有文本且相同才算未变化；两边都没有文本（不在快照中或都被跳过）的不计入（9bb203d）
        if (x !== null && y !== null) unchanged += 1;
        continue;
      }
      const e = (rb.byAsset.get(id) ?? ab.byAsset.get(id)) as Entry;
      changes.push({
        asset_id: id,
        title: this.assetTitle(e),
        purged: e.purged,
        change,
        text: x,
        against_text: y,
      });
    }
    return { changes, unchanged };
  }

  compareBuilds(buildId: string, against: string | null): CompareSummary {
    const b = this.requireBuild(buildId);
    const a = this.against(b, against);
    const changes = this.memberChanges(b, a);
    const count = (k: MemberChangeKind) => changes.filter((c) => c.change === k).length;
    let both = 0;
    for (const id of b.byAsset.keys()) if (a.byAsset.has(id)) both += 1;
    const targets = b.runIds
      .map((id) => this.runs.get(id))
      .filter((r): r is RunRow => !!r)
      .flatMap((r) => {
        const other = a.runIds
          .map((id) => this.runs.get(id))
          .find((x) => x !== undefined && x.targetId === r.targetId);
        if (!other) return [];
        const list = this.outputChangeList(r, other);
        const n = (k: OutputChangeKind) => list.changes.filter((c) => c.change === k).length;
        let stale = 0;
        for (const o of r.outputs.values()) if (o.patch === "stale") stale += 1;
        return [
          {
            target_id: r.targetId,
            target_name: this.targets.get(r.targetId)?.name ?? r.targetName,
            run_id: r.id,
            against_run_id: other.id,
            added: n("added"),
            removed: n("removed"),
            changed: n("changed"),
            unchanged: list.unchanged,
            patch_stale: stale,
          },
        ];
      })
      .sort((x, y) => (x.target_name < y.target_name ? -1 : x.target_name > y.target_name ? 1 : 0));
    return {
      build_id: b.id,
      against: { build_id: a.id, seq: a.seq, label: a.label },
      members: {
        added: count("added"),
        removed: count("removed"),
        revised: count("revised"),
        unchanged: both - count("revised"),
      },
      targets,
    };
  }

  buildMemberChanges(
    buildId: string,
    against: string | null,
    kinds: MemberChangeKind[] | null,
    limit: number,
    cursor: string | null,
  ): MemberChangePage {
    const b = this.requireBuild(buildId);
    checkLimit(limit, 500);
    const a = this.against(b, against);
    const rows = this.memberChanges(b, a).filter(
      (c) => !kinds || kinds.length === 0 || kinds.includes(c.change),
    );
    const page = pageBy(rows, (c) => c.asset_id, limit, cursor);
    return { items: page.items, next_cursor: page.next };
  }

  outputChanges(
    runId: string,
    against: string,
    kinds: OutputChangeKind[] | null,
    limit: number,
    cursor: string | null,
  ): OutputChangePage {
    const r = this.requireRun(runId);
    checkLimit(limit, 500);
    if (!ULID.test(against)) throw bad("invalid against");
    const a = this.runs.get(against);
    if (!a) throw notFound("run");
    if (a.targetId !== r.targetId || a.id === r.id)
      throw bad("against must be another run of the same target");
    const rows = this.outputChangeList(r, a).changes.filter(
      (c) => !kinds || kinds.length === 0 || kinds.includes(c.change),
    );
    const page = pageBy(rows, (c) => c.asset_id, limit, cursor);
    return { items: page.items, next_cursor: page.next };
  }

  // ---------- 修补 ----------

  /**
   * 该目标对该资源最近一次的运行（PatchStaleIssue.run，0e865cf）：按构建顺序，所属构建 seq 最大、产生了非 skipped 产物的运行
   * （每个构建中一个目标至多一次运行；补编译到较早构建上的运行不会成为最近一次，无论它何时创建）
   */
  private latestOutput(targetId: string, assetId: string): { run: RunRow; out: OutputRow } | null {
    let best: { run: RunRow; out: OutputRow; seq: number } | null = null;
    for (const rid of this.runsByTarget.get(targetId) ?? []) {
      const r = this.runs.get(rid);
      const out = r?.outputs.get(assetId);
      const b = r ? this.builds.get(r.buildId) : undefined;
      if (!r || !out || !b || out.status === "skipped") continue;
      if (!best || b.seq > best.seq) best = { run: r, out, seq: b.seq };
    }
    return best ? { run: best.run, out: best.out } : null;
  }

  private buildSeqOf(r: RunRow): number {
    return this.builds.get(r.buildId)?.seq ?? 0;
  }

  /**
   * Patch.stale（8ceaadc）：最近一次的运行中输入指纹不等于 base_fingerprint；或者最近一次的运行所属构建早于基线构建
   * （基线构建已被删除，修补不会再应用到任何现有的运行）
   */
  private isStale(p: PatchRow): boolean {
    const latest = this.latestOutput(p.targetId, p.assetId);
    if (!latest) return false;
    return latest.out.fingerprint !== p.base || this.buildSeqOf(latest.run) < p.baseSeq;
  }

  private syncStale(targetId: string, assetId: string) {
    const key = `${targetId}/${assetId}`;
    const p = this.patches.get(key);
    const cond = !!p && this.isStale(p);
    if (cond) {
      const t = this.targets.get(targetId);
      const d = t ? this.datasets.get(t.datasetId) : undefined;
      const latest = this.latestOutput(targetId, assetId);
      const b = latest ? this.builds.get(latest.run.buildId) : undefined;
      if (t && d && latest && b) {
        this.staleInfo.set(key, {
          dataset: { dataset_id: d.id, name: d.name },
          target: { target_id: t.id, name: t.name },
          assetId,
          run: { run_id: latest.run.id, build_id: b.id, build_seq: b.seq },
        });
      }
    }
    if (this.host.issues.sync("patch_stale", key, cond, this.host.now())) this.host.markIssues();
  }

  /** patch_stale 问题的视图（MockDb.issueView） */
  staleIssue(
    common: Omit<
      Extract<Issue, { kind: "patch_stale" }>,
      "kind" | "dataset" | "target" | "asset" | "run"
    >,
    subject: string,
  ): Issue | null {
    const info = this.staleInfo.get(subject);
    if (!info) return null;
    const a = this.host.asset(info.assetId);
    return {
      ...common,
      kind: "patch_stale",
      dataset: {
        ...info.dataset,
        name: this.datasets.get(info.dataset.dataset_id)?.name ?? info.dataset.name,
      },
      target: {
        ...info.target,
        name: this.targets.get(info.target.target_id)?.name ?? info.target.name,
      },
      asset: { asset_id: info.assetId, title: a ? a.title : "", purged: !a },
      run: { ...info.run },
    };
  }

  private patchView(p: PatchRow): Patch {
    const a = this.host.asset(p.assetId);
    return {
      target_id: p.targetId,
      asset_id: p.assetId,
      title: a ? a.title : "",
      purged: !a,
      text: p.text,
      note: p.note,
      base_fingerprint: p.base,
      run_id: p.runId !== null && this.runs.has(p.runId) ? p.runId : null,
      stale: this.isStale(p),
      updated_at: isoSeconds(p.updatedAt),
    };
  }

  listPatches(
    targetId: string,
    stale: boolean | null,
    limit: number,
    cursor: string | null,
  ): PatchPage {
    this.requireTarget(targetId);
    checkLimit(limit, 500);
    const rows = [...this.patches.values()]
      .filter((p) => p.targetId === targetId)
      .filter((p) => stale === null || this.isStale(p) === stale)
      .sort((a, b) => (a.assetId < b.assetId ? -1 : 1));
    const page = pageBy(rows, (p) => p.assetId, limit, cursor);
    return { items: page.items.map((p) => this.patchView(p)), next_cursor: page.next };
  }

  /** 修补所基于的产物：运行属于该目标（否则 400）、有该资源的产物（否则 404）、不是 skipped（否则 409） */
  private patchBase(t: TargetRow, runId: unknown, assetId: string): { r: RunRow; o: OutputRow } {
    if (typeof runId !== "string" || !ULID.test(runId)) throw bad("invalid run_id");
    const r = this.runs.get(runId);
    if (!r || r.targetId !== t.id) throw bad("run does not belong to the target");
    const o = r.outputs.get(assetId);
    if (!o) throw notFound("output");
    if (o.status === "skipped") throw conflict("output skipped");
    // 只能基于最近一次的运行（5b6bcc6）：较早的构建只读
    const latest = this.latestOutput(t.id, assetId);
    if (latest && latest.run.id !== r.id) {
      throw conflict("not the latest run", { run_id: latest.run.id });
    }
    return { r, o };
  }

  private afterPatch(t: TargetRow, r: RunRow, assetId: string) {
    this.syncStale(t.id, assetId);
    const b = this.builds.get(r.buildId);
    if (b) this.emitBuilds(b.datasetId, [b.id]);
    this.emitDatasets([t.datasetId]);
    this.host.flushIssues();
  }

  putPatch(
    targetId: string,
    assetId: string,
    body: { run_id: string; text: string; note?: string | null },
  ): Patch {
    const t = this.requireTarget(targetId);
    if (!body || typeof body !== "object") throw bad("invalid body");
    if (typeof body.text !== "string") throw bad("invalid text");
    if (new TextEncoder().encode(body.text).length > MAX_PATCH_BYTES) throw bad("text too long");
    const note = optText(body.note, 2000, "note");
    const { r, o } = this.patchBase(t, body.run_id, assetId);
    const key = `${targetId}/${assetId}`;
    const p: PatchRow = {
      targetId,
      assetId,
      text: body.text,
      note,
      base: o.fingerprint,
      runId: r.id,
      baseSeq: this.buildSeqOf(r),
      updatedAt: this.host.now(),
    };
    this.patches.set(key, p);
    this.setOutput(r, assetId, { ...o, status: "patched", text: p.text, patch: "applied" });
    this.afterPatch(t, r, assetId);
    return this.patchView(p);
  }

  deletePatch(targetId: string, assetId: string) {
    const t = this.requireTarget(targetId);
    const key = `${targetId}/${assetId}`;
    if (!this.patches.has(key)) throw notFound("patch");
    // 最近一次的运行中产物回到编译结果（ok、none，0e865cf）；其它运行中已经应用了它的产物不变（历史，仍为 patched / applied）；
    // 修补在其中过期的产物改为 none（5b6bcc6）
    const latestBefore = this.latestOutput(targetId, assetId);
    this.patches.delete(key);
    for (const rid of this.runsByTarget.get(targetId) ?? []) {
      const r = this.runs.get(rid);
      const o = r?.outputs.get(assetId);
      if (!r || !o) continue;
      if (latestBefore && r.id === latestBefore.run.id && o.status === "patched") {
        this.setOutput(r, assetId, { ...o, status: "ok", text: o.compiledText, patch: "none" });
      } else if (o.patch === "stale") {
        this.setOutput(r, assetId, { ...o, patch: "none" });
      }
    }
    this.syncStale(targetId, assetId);
    this.emitDatasets([t.datasetId]);
    const latest = this.latestOutput(targetId, assetId);
    const b = latest ? this.builds.get(latest.run.buildId) : undefined;
    if (b) this.emitBuilds(b.datasetId, [b.id]);
    this.host.flushIssues();
  }

  rebasePatch(targetId: string, assetId: string, body: { run_id: string }): Patch {
    const t = this.requireTarget(targetId);
    const key = `${targetId}/${assetId}`;
    const p = this.patches.get(key);
    if (!p) throw notFound("patch");
    if (!body || typeof body !== "object") throw bad("invalid body");
    const { r, o } = this.patchBase(t, body.run_id, assetId);
    p.base = o.fingerprint;
    p.runId = r.id;
    p.baseSeq = this.buildSeqOf(r);
    p.updatedAt = this.host.now();
    this.setOutput(r, assetId, { ...o, status: "patched", text: p.text, patch: "applied" });
    this.afterPatch(t, r, assetId);
    return this.patchView(p);
  }

  // ---------- 导出 ----------

  exportRoots(): ExportRoots {
    return { roots: this.roots.map((r) => ({ ...r })) };
  }

  private exportView(e: ExportRow): ExportRecord {
    const d = this.datasets.get(e.datasetId);
    const t = this.targets.get(e.targetId);
    const b = this.builds.get(e.buildId);
    const j = e.jobId ? this.host.job(e.jobId) : null;
    return {
      export_id: e.id,
      dataset: { dataset_id: e.datasetId, name: d?.name ?? "" },
      target: { target_id: e.targetId, name: t?.name ?? "" },
      build: { build_id: e.buildId, seq: b?.seq ?? 1, label: b?.label ?? null },
      run_id: e.runId,
      export: structuredClone(e.spec),
      path: e.path,
      status: j ? j.status : e.status,
      job_id: j ? e.jobId : null,
      exported: e.exported.size,
      skipped: e.skipped.size,
      created_at: isoSeconds(e.createdAt),
      finished_at: e.finishedAt === null ? null : isoSeconds(e.finishedAt),
    };
  }

  private pathAllowed(path: string): boolean {
    if (this.host.mode === "desktop") return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path);
    const norm = path.replace(/\/+$/, "");
    if (norm.split("/").includes("..")) return false;
    return this.roots.some((r) => norm === r.path || norm.startsWith(`${r.path}/`));
  }

  createExport(runId: string, body: ExportCreate): ExportRecord {
    const r = this.requireRun(runId);
    if (!body || typeof body !== "object") throw bad("invalid body");
    if (typeof body.path !== "string" || body.path.length < 1 || body.path.length > 4096) {
      throw bad("invalid path");
    }
    const t = this.requireTarget(r.targetId);
    const spec =
      body.export !== undefined ? this.normalizeExport(body.export, "/export") : t.export;
    if (!this.pathAllowed(body.path)) {
      throw new MockHttpError(403, "path_not_allowed", "path outside export roots");
    }
    const norm = body.path.replace(/[\\/]+$/, "");
    // 与 queued / running 的导出路径相同、是它的上级或下级目录：409 details.export_id（0e865cf）；先于「不是空目录」判断，给出冲突的导出
    for (const x of this.exports.values()) {
      if (x.status !== "queued" && x.status !== "running") continue;
      if (x.path === norm || x.path.startsWith(`${norm}/`) || norm.startsWith(`${x.path}/`)) {
        throw conflict("export in progress for this path", { export_id: x.id });
      }
    }
    // 已经导出过的目录（或其上级，例如有过导出的根目录）不是空目录；根目录本身为空时可以直接导出（3ba7598）
    if ([...this.usedPaths].some((u) => u === norm || u.startsWith(`${norm}/`))) {
      throw conflict("directory exists and is not empty");
    }
    if (this.runStatus(r) !== "done") throw conflict("run not done");
    const b = this.requireBuild(r.buildId);
    const now = this.host.now();
    const e: ExportRow = {
      id: this.host.newUlid(now),
      datasetId: b.datasetId,
      targetId: t.id,
      buildId: b.id,
      runId: r.id,
      spec,
      path: norm,
      status: "queued",
      jobId: null,
      exported: new Set(),
      skipped: new Set(),
      createdAt: now,
      finishedAt: null,
    };
    this.exports.set(e.id, e);
    this.usedPaths.add(norm);
    const d = this.requireDataset(b.datasetId);
    const items = b.entries
      .filter((x) => {
        const o = r.outputs.get(x.assetId);
        return o && (o.status === "ok" || o.status === "patched");
      })
      .map((x) => ({ label: this.assetTitle(x) || x.assetId, assetId: x.assetId }));
    const job = this.host.createJob("export", `${d.name} · ${t.name}`, items, e.id);
    e.jobId = job.job_id;
    this.jobRefs.set(job.job_id, { kind: "export", ref: e.id });
    this.emitDatasets([b.datasetId]);
    return this.exportView(e);
  }

  listExports(datasetId: string | null, limit: number, cursor: string | null): ExportPage {
    checkLimit(limit, 200);
    const key = (e: ExportRow) => `${pad(e.createdAt)}${e.id}`;
    const rows = [...this.exports.values()]
      .filter((e) => datasetId === null || e.datasetId === datasetId)
      .sort((a, b) => (key(a) < key(b) ? 1 : -1));
    const page = pageBy(rows, key, limit, cursor, true);
    return { items: page.items.map((e) => this.exportView(e)), next_cursor: page.next };
  }

  getExport(id: string): ExportRecord {
    const e = this.exports.get(id);
    if (!e) throw notFound("export");
    return this.exportView(e);
  }

  /** export.zip 的内容与文件名（同目录导出的布局，跳过已清除的资源） */
  exportZip(
    runId: string,
    q: { exporter?: string; subdir?: string; caption_extension?: string; include_images?: string },
  ): { bytes: Uint8Array; filename: string } {
    const r = this.requireRun(runId);
    const t = this.requireTarget(r.targetId);
    if (
      q.exporter !== undefined &&
      q.exporter !== "builtin:folder" &&
      q.exporter !== "builtin:jsonl"
    ) {
      throw bad("invalid exporter");
    }
    if (
      q.include_images !== undefined &&
      q.include_images !== "true" &&
      q.include_images !== "false"
    ) {
      throw bad("invalid include_images");
    }
    // 不带任何导出参数时取目标上的设置；带 exporter 时全部由查询参数给出，未给出的取默认值；
    // 只给其它参数而不给 exporter：400（5b6bcc6）
    const others =
      q.subdir !== undefined || q.caption_extension !== undefined || q.include_images !== undefined;
    if (q.exporter === undefined && others) throw bad("export params without exporter");
    const exporter = q.exporter ?? t.export.exporter;
    const base: Record<string, unknown> = q.exporter === undefined ? { ...t.export } : { exporter };
    if (q.subdir !== undefined) base.subdir = q.subdir;
    if (q.caption_extension !== undefined) base.caption_extension = q.caption_extension;
    if (q.include_images !== undefined) base.include_images = q.include_images === "true";
    if (exporter === "builtin:jsonl") {
      delete base.subdir;
      delete base.caption_extension;
    }
    const spec = this.normalizeExport(base, "/export");
    if (this.runStatus(r) !== "done") throw conflict("run not done");
    const b = this.requireBuild(r.buildId);
    const d = this.requireDataset(b.datasetId);
    const enc = new TextEncoder();
    const files: ZipEntry[] = [];
    const lines: string[] = [];
    const dir = spec.exporter === "builtin:folder" && spec.subdir ? `${spec.subdir}/` : "";
    for (const e of b.entries) {
      const o = r.outputs.get(e.assetId);
      if (!o || (o.status !== "ok" && o.status !== "patched") || e.purged) continue;
      const image = `${e.assetId}${EXT[e.mime]}`;
      if (spec.include_images !== false)
        files.push({ name: `${dir}${image}`, data: PLACEHOLDER_PNG });
      if (spec.exporter === "builtin:folder") {
        files.push({
          name: `${dir}${e.assetId}${spec.caption_extension ?? ".txt"}`,
          data: enc.encode(o.text ?? ""),
        });
      } else {
        lines.push(JSON.stringify({ file_name: image, text: o.text ?? "" }));
      }
    }
    if (spec.exporter === "builtin:jsonl") {
      files.push({ name: "metadata.jsonl", data: enc.encode(lines.map((l) => `${l}\n`).join("")) });
    }
    const filename = `${sanitizeName(`${d.name} #${b.seq} ${t.name}`) || "export"}.zip`;
    return { bytes: buildZip(files), filename };
  }

  // ---------- 资源状态的变化（MockDb 调用） ----------

  /** 移入或移出回收站：成员数变化的数据集 */
  onStatusChanged(ids: readonly string[]) {
    const set = new Set(ids);
    const ds: string[] = [];
    for (const d of this.datasets.values()) {
      for (const id of set) {
        if (d.members.has(id)) {
          ds.push(d.id);
          break;
        }
      }
    }
    if (ds.length > 0) this.emitDatasets(ds);
  }

  /** 资源被清除：从成员中移除，快照条目标为已清除 */
  onPurged(id: string) {
    // 该资源的修补记录删除，patch_stale 问题解决；产物中已应用的修补文本保留（0e865cf）
    const now = this.host.now();
    for (const [key, p] of this.patches) {
      if (p.assetId !== id) continue;
      this.patches.delete(key);
      if (this.host.issues.sync("patch_stale", key, false, now)) this.host.markIssues();
      const t = this.targets.get(p.targetId);
      if (t) this.pendingDatasets.add(t.datasetId);
    }
    for (const d of this.datasets.values()) {
      if (d.members.delete(id)) {
        this.pendingDatasets.add(d.id);
        this.version += 1;
      }
    }
    for (const b of this.builds.values()) {
      const e = b.byAsset.get(id);
      if (e && !e.purged) {
        e.purged = true;
        e.title = "";
        this.pendingBuilds.add(b.id);
        this.pendingDatasets.add(b.datasetId);
      }
    }
  }

  // ---------- 预置数据（dev-seed --datasets 的简化） ----------

  seed(opts: {
    verifiedIds: readonly string[];
    loraIds: readonly string[];
    entityId: string | null;
  }) {
    const [booru, lora] = presets();
    if (!booru || !lora) return;
    const p1 = this.createProfile({ name: booru.name, config: booru.config });
    const p2 = this.createProfile({ name: lora.name, config: lora.config });
    if (opts.verifiedIds.length > 0) {
      const d1 = this.createDataset({
        name: "雨夜街景",
        description: null,
        selection: { kind: "ids", ids: [...opts.verifiedIds] },
      });
      this.createTarget(d1.dataset_id, { name: "booru", profile_id: p1.profile_id });
      const build = this.createBuild(d1.dataset_id, { label: "初版", force: false }, true);
      // 一个已应用的修补（修补编辑器的演示）
      const run = build.runs[0];
      const r = run ? this.runs.get(run.run_id) : undefined;
      if (r) {
        const first = [...r.outputs.entries()].find(([, o]) => o.status === "ok");
        if (first) {
          const [assetId, o] = first;
          this.putPatch(r.targetId, assetId, {
            run_id: r.id,
            text: `${o.text ?? ""}, night_rain`,
            note: null,
          });
        }
      }
    }
    if (opts.loraIds.length > 0) {
      const d2 = this.createDataset({
        name: "Chara 8 · LoRA",
        description: null,
        selection: { kind: "ids", ids: [...opts.loraIds] },
      });
      this.createTarget(d2.dataset_id, {
        name: "角色 LoRA",
        profile_id: p2.profile_id,
        bindings: opts.entityId ? { entity: opts.entityId } : {},
      });
    }
  }
}
