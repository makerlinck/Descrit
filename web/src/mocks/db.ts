// mock 后端的内存数据库。行为按契约与 plan §3.4 实现：游标分页、Selection 展开、集合、回收站、
// 上传会话与导入任务（逐项处理、去重、来源合并）、清空回收站任务，以及实时事件。
// 所有对外返回的结构都用契约生成的类型标注。
import type {
  ApiEvent,
  AssetDetail,
  AssetFilter,
  AssetMime,
  AssetOrigin,
  AssetPage,
  AssetQuery,
  AssetSort,
  AssetStatus,
  AssetSummary,
  Collection,
  CollectionCreate,
  CollectionPatch,
  CollectionRef,
  ErrorCode,
  ImportRoot,
  Job,
  JobError,
  JobItem,
  JobItemPage,
  JobItemStatus,
  JobKind,
  JobPage,
  JobStatus,
  LibraryStats,
  Meta,
  PathImportRequest,
  Selection,
  Source,
  UploadSession,
} from "../api/types";
import { sniffImage } from "./images";
import { fakeSha256, hash32, isoSeconds, rng, sha256Hex, ulid } from "./prng";

export class MockHttpError extends Error {
  constructor(
    readonly status: number,
    readonly code: ErrorCode,
    message: string,
  ) {
    super(message);
  }
}

export interface MockDbOptions {
  assetCount: number;
  seed?: number;
  /** 合成数据的「现在」 */
  now?: number;
  trashedCount?: number;
  mode?: Meta["mode"];
  authenticated?: boolean;
  token?: string;
  maxUploadBatchBytes?: number;
  maxSelectionIds?: number;
  /** 每个任务项的模拟处理时间 */
  itemDelayMs?: number;
  /** 启动时放一个正在运行的导入任务，便于演示任务队列 */
  seedRunningJob?: boolean;
  /** 是否预置历史任务与集合 */
  seedJobs?: boolean;
  seedCollections?: boolean;
}

interface AssetRow {
  id: string;
  title: string;
  mime: AssetMime;
  width: number;
  height: number;
  byteSize: number;
  importedAt: number;
  status: AssetStatus;
  trashedAt: number | null;
  origin: AssetOrigin;
  sources: Source[];
  /** 小写的标题与来源文件名，用于 text 筛选 */
  search: string;
  /** 合成画面的种子 */
  seed: number;
  blob: Blob | null;
  deleted: boolean;
}

interface CollectionRow {
  collection_id: string;
  name: string;
  kind: Collection["kind"];
  parent_id: string | null;
  filter: AssetFilter | null;
  created_at: string;
  members: Set<string>;
}

type WorkItem =
  | { kind: "upload"; key: string; file: File }
  | {
      kind: "path";
      key: string;
      label: string;
      /** 合成文件：unsupported 表示不是图片，duplicateOf 表示内容与已有资源相同 */
      unsupported: boolean;
      duplicateOf: string | null;
      seed: number;
      path: string;
    }
  | { kind: "purge"; key: string; assetId: string };

interface JobRow {
  job: Job;
  items: JobItem[];
  work: Map<string, WorkItem>;
  collectionId: string | null;
  /** 用于计算预计剩余时间 */
  runStartedAt: number | null;
  handledAtRunStart: number;
  lastEmit: number;
  cancelRequested: boolean;
  /** 整体失败（例如路径不可读）时的错误 */
  failWith: JobError | null;
  /** 新增资源数（ImportResult.added） */
  added: number;
}

interface UploadSessionRow {
  sessionId: string;
  jobId: string;
  collectionId: string | null;
  files: File[];
  finished: boolean;
  lastActivity: number;
}

const PREFIXES = [
  "rain",
  "street",
  "neon",
  "portrait",
  "sketch",
  "forest",
  "city",
  "night",
  "studio",
  "harbor",
  "snow",
  "desert",
  "market",
  "train",
  "garden",
  "rooftop",
];
const FOLDERS = ["rain_city", "portraits", "sketchbook", "travel", "studio", "archive"];
const MIMES: AssetMime[] = ["image/png", "image/jpeg", "image/jpeg", "image/webp"];
const EXT: Record<AssetMime, string> = {
  "image/jpeg": "jpg",
  "image/png": "png",
  "image/webp": "webp",
};
const SIZES: [number, number][] = [
  [1024, 1536],
  [1536, 1024],
  [1024, 1024],
  [2048, 2048],
  [832, 1216],
  [1216, 832],
  [3000, 2000],
  [2000, 3000],
  [768, 1344],
  [4096, 2304],
  [640, 480],
];

const SORT_DEFAULT: AssetSort = "imported_desc";
/** 像素数上限：超过时导入项失败，错误码 media_too_large（契约「媒体过大」） */
const MAX_PIXELS = 268_402_689;

function cmpStr(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

export class MockDb {
  readonly meta: Meta;
  readonly roots: ImportRoot[];
  authenticated: boolean;
  readonly token: string;
  readonly itemDelayMs: number;

  private rows: AssetRow[] = [];
  private byId = new Map<string, AssetRow>();
  private collections = new Map<string, CollectionRow>();
  private jobs = new Map<string, JobRow>();
  private sessions = new Map<string, UploadSessionRow>();
  private version = 0;
  private queryCache = new Map<string, { version: number; rows: AssetRow[] }>();
  private statsCache: { version: number; stats: LibraryStats } | null = null;
  private countCache = new Map<string, { version: number; count: number }>();
  private listeners = new Set<(e: ApiEvent) => void>();
  private random: () => number;
  private runnerActive = false;
  private disposed = false;
  private timers = new Set<ReturnType<typeof setTimeout>>();

  constructor(opts: MockDbOptions) {
    const seed = opts.seed ?? 20261125;
    this.random = rng(seed);
    this.authenticated = opts.authenticated ?? true;
    this.token = opts.token ?? "mock-token";
    this.itemDelayMs = opts.itemDelayMs ?? 30;
    this.meta = {
      version: __APP_VERSION__,
      mode: opts.mode ?? "server",
      library_path: "/srv/descrit/library",
      limits: {
        max_upload_batch_bytes: opts.maxUploadBatchBytes ?? 256 * 1024 * 1024,
        max_selection_ids: opts.maxSelectionIds ?? 10000,
      },
    };
    this.roots =
      this.meta.mode === "server"
        ? [
            { path: "/srv/descrit/import", label: "import" },
            { path: "/mnt/nas/pictures", label: "NAS" },
          ]
        : [];
    const now = opts.now ?? Date.now();
    this.generateAssets(opts.assetCount, opts.trashedCount ?? Math.min(58, opts.assetCount), now);
    if (opts.seedCollections ?? true) this.seedCollections(now);
    if (opts.seedJobs ?? true) this.seedJobs(now);
    if (opts.seedRunningJob) this.seedRunningJob();
  }

  dispose() {
    this.disposed = true;
    for (const t of this.timers) clearTimeout(t);
    this.timers.clear();
    this.listeners.clear();
  }

  // ---------- 事件 ----------

  subscribe(listener: (e: ApiEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  private emit(e: ApiEvent) {
    for (const l of this.listeners) l(e);
  }

  private changed(assetIds: string[] | null) {
    this.version += 1;
    this.emit({
      type: "assets.changed",
      asset_ids: assetIds && assetIds.length <= 1000 ? assetIds : [],
    });
    this.emit({ type: "library.changed" });
  }

  // ---------- 合成数据 ----------

  private newUlid(time = Date.now()): string {
    return ulid(time, this.random);
  }

  private makeRow(i: number, now: number, total: number): AssetRow {
    const r = rng(i * 7919 + 17);
    const prefix = PREFIXES[Math.floor(r() * PREFIXES.length)] ?? "img";
    const num = String(Math.floor(r() * 10000)).padStart(4, "0");
    const title = `${prefix}_${num}`;
    const mime = MIMES[Math.floor(r() * MIMES.length)] ?? "image/png";
    const [w, h] = SIZES[Math.floor(r() * SIZES.length)] ?? [1024, 1024];
    const pixels = w * h;
    const bpp = mime === "image/png" ? 1.6 : mime === "image/webp" ? 0.35 : 0.5;
    const byteSize = Math.max(1, Math.round(pixels * bpp * (0.6 + r() * 0.8)));
    // 越新的资源 i 越小；覆盖过去一年
    const span = 365 * 24 * 3600 * 1000;
    const importedAt = Math.floor(now - (i / Math.max(1, total)) * span - r() * 3600 * 1000);
    const folder = FOLDERS[Math.floor(r() * FOLDERS.length)] ?? "import";
    const id = fakeSha256(i + 1);
    const originalName = `${folder}/${title}.${EXT[mime]}`;
    const source: Source = {
      source_id: ulid(importedAt, r),
      importer: r() < 0.7 ? "builtin:upload" : "builtin:local",
      original_name: originalName,
      original_path: null,
      site: null,
      url: null,
      author: null,
      fetched_at: isoSeconds(importedAt),
    };
    if (source.importer === "builtin:local") {
      source.original_path = `/srv/descrit/import/${originalName}`;
    }
    return {
      id,
      title,
      mime,
      width: w,
      height: h,
      byteSize,
      importedAt,
      status: "active",
      trashedAt: null,
      origin: "imported",
      sources: [source],
      search: `${title} ${originalName}`.toLowerCase(),
      seed: hash32(id),
      blob: null,
      deleted: false,
    };
  }

  private generateAssets(count: number, trashed: number, now: number) {
    const rows = new Array<AssetRow>(count);
    for (let i = 0; i < count; i++) {
      const row = this.makeRow(i, now, count);
      rows[i] = row;
      this.byId.set(row.id, row);
    }
    this.rows = rows;
    // 回收站：均匀地挑选一些资源
    const step = trashed > 0 ? Math.max(1, Math.floor(count / trashed)) : 0;
    for (let k = 0; k < trashed && step > 0; k++) {
      const row = rows[(k * step + 3) % count];
      if (!row) continue;
      row.status = "trashed";
      row.trashedAt = now - k * 3600 * 1000;
    }
  }

  private addCollection(
    name: string,
    kind: Collection["kind"],
    parent: string | null,
    filter: AssetFilter | null,
    pick: ((i: number) => boolean) | null,
    createdAt: number,
  ): string {
    const id = this.newUlid(createdAt);
    const members = new Set<string>();
    if (pick) {
      this.rows.forEach((row, i) => {
        if (pick(i)) members.add(row.id);
      });
    }
    this.collections.set(id, {
      collection_id: id,
      name,
      kind,
      parent_id: parent,
      filter,
      created_at: isoSeconds(createdAt),
      members,
    });
    return id;
  }

  private seedCollections(now: number) {
    const day = 24 * 3600 * 1000;
    const train = this.addCollection(
      "训练集 v2",
      "manual",
      null,
      null,
      (i) => i % 4 === 0,
      now - 90 * day,
    );
    this.addCollection("雨夜街景", "manual", train, null, (i) => i % 40 === 0, now - 80 * day);
    this.addCollection("角色 · mira", "manual", train, null, (i) => i % 150 === 4, now - 70 * day);
    this.addCollection("头像裁剪", "manual", train, null, (i) => i % 100 === 8, now - 60 * day);
    const style = this.addCollection(
      "风格参考",
      "manual",
      null,
      null,
      (i) => i % 300 === 11,
      now - 50 * day,
    );
    this.addCollection("水彩", "manual", style, null, (i) => i % 900 === 11, now - 40 * day);
    this.addCollection("待清洗", "manual", null, null, (i) => i % 500 === 13, now - 30 * day);
    this.addCollection("PNG 原图", "smart", null, { mime: ["image/png"] }, null, now - 20 * day);
    this.addCollection("宽幅 ≥ 2048", "smart", null, { min_width: 2048 }, null, now - 10 * day);
    this.addCollection(
      "近 30 天导入",
      "smart",
      null,
      { imported_after: isoSeconds(now - 30 * day) },
      null,
      now - 5 * day,
    );
  }

  private baseJob(kind: JobKind, subject: string | null, created: number): Job {
    return {
      job_id: this.newUlid(created),
      kind,
      subject,
      status: "queued",
      resource_class: "cpu",
      progress: { done: 0, failed: 0, skipped: 0, total: null },
      queue_position: null,
      eta_seconds: null,
      error: null,
      first_item_error: null,
      result: null,
      created_at: isoSeconds(created),
      started_at: null,
      finished_at: null,
      retryable: false,
    };
  }

  private seedJobs(now: number) {
    const min = 60 * 1000;
    const existing = this.rows.slice(0, 400);
    // 1. 完成的本地导入
    {
      const created = now - 130 * min;
      const job = this.baseJob("import", "/srv/descrit/import/rain_city", created);
      const items: JobItem[] = existing.slice(0, 312).map((row, i) => ({
        item_key: String(i),
        label: row.sources[0]?.original_name ?? row.title,
        status: "done",
        error: null,
        asset_id: row.id,
      }));
      Object.assign(job, {
        status: "done",
        progress: { done: 312, failed: 0, skipped: 0, total: 312 },
        result: { kind: "import", added: 300, duplicates: 12, failed: 0 },
        started_at: isoSeconds(created + 1000),
        finished_at: isoSeconds(created + 2 * min),
      } satisfies Partial<Job>);
      this.putJob(job, items);
    }
    // 2. 部分失败的导入
    {
      const created = now - 70 * min;
      const job = this.baseJob("import", "/mnt/nas/pictures/scans", created);
      // 失败项两类：不支持的格式（不可重试），以及读取出错（可重试，重试后成功）
      const items: JobItem[] = [];
      const readError = new Set<string>();
      for (let i = 0; i < 120; i++) {
        const unsupported = i % 17 === 5;
        const unreadable = i % 29 === 11;
        const row = existing[100 + i];
        const n2 = String(i).padStart(2, "0");
        const n4 = String(i).padStart(4, "0");
        const label = unsupported ? `scans/notes_${n2}.txt` : `scans/IMG_${n4}.jpg`;
        if (unreadable) readError.add(String(i));
        items.push({
          item_key: String(i),
          label,
          status: unsupported || unreadable ? "failed" : "done",
          error: unsupported
            ? { code: "unsupported_media", message: `unsupported file type: ${label}` }
            : unreadable
              ? { code: "internal", message: `read error: ${label}` }
              : null,
          asset_id: unsupported || unreadable ? null : (row?.id ?? null),
        });
      }
      const failedCount = items.filter((x) => x.status === "failed").length;
      const work: WorkItem[] = items
        .filter((x) => x.status === "failed")
        .map((x) => ({
          kind: "path",
          key: x.item_key,
          label: x.label,
          unsupported: !readError.has(x.item_key),
          duplicateOf: null,
          seed: Number(x.item_key) * 7919,
          path: `/mnt/nas/pictures/${x.label}`,
        }));
      Object.assign(job, {
        status: "done",
        resource_class: "net",
        progress: { done: 120 - failedCount, failed: failedCount, skipped: 0, total: 120 },
        first_item_error: items.find((x) => x.status === "failed")?.error ?? null,
        result: { kind: "import", added: 120 - failedCount, duplicates: 0, failed: failedCount },
        started_at: isoSeconds(created + 1000),
        finished_at: isoSeconds(created + 4 * min),
      } satisfies Partial<Job>);
      this.putJob(job, items, work).added = 120 - failedCount;
    }
    // 3. 整体失败（路径不可读）
    {
      const created = now - 200 * min;
      const job = this.baseJob("import", "/srv/descrit/import/missing", created);
      Object.assign(job, {
        status: "failed",
        progress: { done: 0, failed: 0, skipped: 0, total: null },
        error: { code: "not_found", message: "path is not readable: /srv/descrit/import/missing" },
        started_at: isoSeconds(created + 1000),
        finished_at: isoSeconds(created + 2000),
      } satisfies Partial<Job>);
      this.putJob(job, []);
    }
    // 4. 超过 24 小时的已处理任务（浮层不显示，任务中心显示）
    {
      const created = now - 30 * 60 * min;
      const job = this.baseJob("trash_purge", null, created);
      Object.assign(job, {
        status: "done",
        progress: { done: 24, failed: 0, skipped: 0, total: 24 },
        result: { kind: "trash_purge", purged: 24 },
        started_at: isoSeconds(created + 1000),
        finished_at: isoSeconds(created + 5000),
      } satisfies Partial<Job>);
      this.putJob(job, []);
    }
  }

  private seedRunningJob() {
    const job = this.createPathJob(["/srv/descrit/import/rain_city/2026-11"], true, null, 400);
    void job;
  }

  private putJob(
    job: Job,
    items: JobItem[],
    work: WorkItem[] = [],
    collectionId: string | null = null,
  ): JobRow {
    const row: JobRow = {
      job,
      items,
      work: new Map(work.map((w) => [w.key, w])),
      collectionId,
      runStartedAt: null,
      handledAtRunStart: 0,
      lastEmit: 0,
      cancelRequested: false,
      failWith: null,
      added: 0,
    };
    this.jobs.set(job.job_id, row);
    return row;
  }

  // ---------- 系统 ----------

  createSession(token: string): boolean {
    if (token !== this.token) return false;
    this.authenticated = true;
    return true;
  }

  deleteSession() {
    this.authenticated = false;
  }

  // ---------- 查询 ----------

  private summary(row: AssetRow): AssetSummary {
    return {
      asset_id: row.id,
      kind: "image",
      mime: row.mime,
      width: row.width,
      height: row.height,
      byte_size: row.byteSize,
      title: row.title,
      origin: row.origin,
      status: row.status,
      imported_at: isoSeconds(row.importedAt),
      trashed_at: row.trashedAt === null ? null : isoSeconds(row.trashedAt),
      review_state: "empty",
      revision: 0,
      issue_count: 0,
    };
  }

  private collectionRefs(id: string): CollectionRef[] {
    const out: CollectionRef[] = [];
    for (const c of this.collections.values()) {
      if (c.kind === "manual" && c.members.has(id))
        out.push({ collection_id: c.collection_id, name: c.name });
    }
    return out;
  }

  getAsset(id: string): AssetDetail {
    const row = this.byId.get(id);
    if (!row || row.deleted) throw new MockHttpError(404, "not_found", "asset not found");
    return { ...this.summary(row), sources: row.sources, collections: this.collectionRefs(id) };
  }

  patchAsset(id: string, title: string): AssetDetail {
    const row = this.byId.get(id);
    if (!row || row.deleted) throw new MockHttpError(404, "not_found", "asset not found");
    if (title.length < 1 || title.length > 200)
      throw new MockHttpError(400, "invalid_request", "title length");
    row.title = title;
    row.search = `${title} ${row.sources.map((s) => s.original_name).join(" ")}`.toLowerCase();
    this.version += 1;
    this.emit({ type: "assets.changed", asset_ids: [id] });
    return this.getAsset(id);
  }

  private predicate(
    filter: AssetFilter,
    defaultStatus: AssetStatus | null,
    visiting: Set<string>,
  ): (row: AssetRow) => boolean {
    const status = filter.status ?? defaultStatus;
    const checks: ((row: AssetRow) => boolean)[] = [(row) => !row.deleted];
    if (status) checks.push((row) => row.status === status);
    if (filter.collection_id !== undefined) {
      const c = this.collections.get(filter.collection_id);
      if (!c) return () => false;
      if (c.kind === "manual") {
        checks.push((row) => c.members.has(row.id));
      } else {
        if (visiting.has(c.collection_id) || !c.filter) return () => false;
        const next = new Set(visiting);
        next.add(c.collection_id);
        const inner = this.predicate(c.filter, null, next);
        checks.push(inner);
      }
    }
    if (filter.text) {
      const text = filter.text.toLowerCase();
      checks.push((row) => row.search.includes(text));
    }
    if (filter.origin) {
      const origin = filter.origin;
      checks.push((row) => row.origin === origin);
    }
    if (filter.mime && filter.mime.length > 0) {
      const set = new Set(filter.mime);
      checks.push((row) => set.has(row.mime));
    }
    if (filter.review_states && filter.review_states.length > 0) {
      // M1 所有资源都是 empty
      const ok = filter.review_states.includes("empty");
      checks.push(() => ok);
    }
    if (filter.imported_after) {
      const t = Date.parse(filter.imported_after);
      checks.push((row) => row.importedAt >= t);
    }
    if (filter.imported_before) {
      const t = Date.parse(filter.imported_before);
      checks.push((row) => row.importedAt < t);
    }
    if (filter.min_width) {
      const w = filter.min_width;
      checks.push((row) => row.width >= w);
    }
    if (filter.min_height) {
      const h = filter.min_height;
      checks.push((row) => row.height >= h);
    }
    return (row) => {
      for (const c of checks) if (!c(row)) return false;
      return true;
    };
  }

  private comparator(sort: AssetSort): (a: AssetRow, b: AssetRow) => number {
    const tie = (a: AssetRow, b: AssetRow) => cmpStr(a.id, b.id);
    switch (sort) {
      case "imported_desc":
        return (a, b) => b.importedAt - a.importedAt || tie(a, b);
      case "imported_asc":
        return (a, b) => a.importedAt - b.importedAt || tie(a, b);
      case "title_asc":
        return (a, b) => cmpStr(a.title, b.title) || tie(a, b);
      case "title_desc":
        return (a, b) => cmpStr(b.title, a.title) || tie(a, b);
      case "size_desc":
        return (a, b) => b.byteSize - a.byteSize || tie(a, b);
      case "size_asc":
        return (a, b) => a.byteSize - b.byteSize || tie(a, b);
      case "pixels_desc":
        return (a, b) => b.width * b.height - a.width * a.height || tie(a, b);
      case "pixels_asc":
        return (a, b) => a.width * a.height - b.width * b.height || tie(a, b);
    }
  }

  private matching(filter: AssetFilter, sort: AssetSort): AssetRow[] {
    const key = JSON.stringify([filter, sort]);
    const cached = this.queryCache.get(key);
    if (cached && cached.version === this.version) return cached.rows;
    const pred = this.predicate(filter, "active", new Set());
    const rows = this.rows.filter(pred).sort(this.comparator(sort));
    if (this.queryCache.size > 32) this.queryCache.clear();
    this.queryCache.set(key, { version: this.version, rows });
    return rows;
  }

  queryAssets(q: AssetQuery): AssetPage {
    const limit = q.limit ?? 200;
    if (!Number.isInteger(limit) || limit < 1 || limit > 500) {
      throw new MockHttpError(400, "invalid_request", "limit out of range");
    }
    if (q.filter.text !== undefined && q.filter.text.length > 200) {
      throw new MockHttpError(400, "invalid_request", "text too long");
    }
    const sort = q.sort ?? SORT_DEFAULT;
    const rows = this.matching(q.filter, sort);
    const cmp = this.comparator(sort);
    // 键集游标（与后端一致）：记录上一页最后一项的排序键与 ID，下一页从它之后开始。
    // 列表在两次请求之间变化时，已发出的游标仍然有效，不会重复或跳过。
    let offset = 0;
    if (q.cursor) {
      const after = decodeAssetCursor(q.cursor);
      if (!after) throw new MockHttpError(400, "invalid_request", "invalid cursor");
      if (after.sort !== sort)
        throw new MockHttpError(400, "invalid_request", "cursor does not match sort");
      let lo = 0;
      let hi = rows.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (cmp(rows[mid] as AssetRow, after.row as AssetRow) <= 0) lo = mid + 1;
        else hi = mid;
      }
      offset = lo;
    }
    const slice = rows.slice(offset, offset + limit);
    const last = slice[slice.length - 1];
    const next = offset + limit < rows.length && last ? encodeAssetCursor(sort, last) : null;
    return { items: slice.map((r) => this.summary(r)), next_cursor: next, total: rows.length };
  }

  stats(): LibraryStats {
    if (this.statsCache && this.statsCache.version === this.version) return this.statsCache.stats;
    let active = 0;
    let trashed = 0;
    for (const r of this.rows) {
      if (r.deleted) continue;
      if (r.status === "active") active += 1;
      else trashed += 1;
    }
    const stats: LibraryStats = {
      active,
      trashed,
      by_review_state: { empty: active, draft: 0, derived: 0, sampled: 0, verified: 0 },
      with_issues: 0,
      with_pending_proposals: 0,
    };
    this.statsCache = { version: this.version, stats };
    return stats;
  }

  // ---------- 选择与回收站 ----------

  private expand(selection: Selection): AssetRow[] {
    if (selection.kind === "ids") {
      if (selection.ids.length === 0) throw new MockHttpError(400, "invalid_request", "empty ids");
      if (selection.ids.length > this.meta.limits.max_selection_ids) {
        throw new MockHttpError(400, "invalid_request", "too many ids");
      }
      const out: AssetRow[] = [];
      for (const id of new Set(selection.ids)) {
        const row = this.byId.get(id);
        if (row && !row.deleted) out.push(row);
      }
      return out;
    }
    const except = new Set(selection.except ?? []);
    return this.matching(selection.filter, SORT_DEFAULT).filter((r) => !except.has(r.id));
  }

  trash(selection: Selection): number {
    const now = Date.now();
    const changed: string[] = [];
    for (const row of this.expand(selection)) {
      if (row.status !== "active") continue;
      row.status = "trashed";
      row.trashedAt = now;
      changed.push(row.id);
    }
    if (changed.length > 0) {
      this.changed(changed);
      this.emit({ type: "collections.changed" });
    }
    return changed.length;
  }

  restore(selection: Selection): number {
    const changed: string[] = [];
    for (const row of this.expand(selection)) {
      if (row.status !== "trashed") continue;
      row.status = "active";
      row.trashedAt = null;
      changed.push(row.id);
    }
    if (changed.length > 0) {
      this.changed(changed);
      this.emit({ type: "collections.changed" });
    }
    return changed.length;
  }

  // ---------- 集合 ----------

  private toCollection(c: CollectionRow): Collection {
    return {
      collection_id: c.collection_id,
      name: c.name,
      kind: c.kind,
      parent_id: c.parent_id,
      filter: c.filter,
      asset_count: this.collectionCount(c),
      created_at: c.created_at,
    };
  }

  private collectionCount(c: CollectionRow): number {
    const cached = this.countCache.get(c.collection_id);
    if (cached && cached.version === this.version) return cached.count;
    let count = 0;
    if (c.kind === "manual") {
      for (const id of c.members) {
        const row = this.byId.get(id);
        if (row && !row.deleted && row.status === "active") count += 1;
      }
    } else {
      count = this.matching(
        { collection_id: c.collection_id, status: "active" },
        SORT_DEFAULT,
      ).length;
    }
    this.countCache.set(c.collection_id, { version: this.version, count });
    return count;
  }

  listCollections(): Collection[] {
    return [...this.collections.values()].map((c) => this.toCollection(c));
  }

  private requireCollection(id: string): CollectionRow {
    const c = this.collections.get(id);
    if (!c) throw new MockHttpError(404, "not_found", "collection not found");
    return c;
  }

  private validateName(name: unknown) {
    if (typeof name !== "string" || name.length < 1 || name.length > 120) {
      throw new MockHttpError(400, "invalid_request", "invalid name");
    }
  }

  createCollection(body: CollectionCreate): Collection {
    this.validateName(body.name);
    if (body.kind === "smart" && !body.filter)
      throw new MockHttpError(400, "invalid_request", "smart needs filter");
    if (body.kind === "manual" && body.filter)
      throw new MockHttpError(400, "invalid_request", "manual has no filter");
    if (body.parent_id) this.requireCollection(body.parent_id);
    const id = this.newUlid();
    const row: CollectionRow = {
      collection_id: id,
      name: body.name,
      kind: body.kind,
      parent_id: body.parent_id ?? null,
      filter: body.kind === "smart" ? (body.filter ?? null) : null,
      created_at: isoSeconds(Date.now()),
      members: new Set(),
    };
    this.collections.set(id, row);
    this.version += 1;
    this.emit({ type: "collections.changed" });
    return this.toCollection(row);
  }

  private isDescendant(candidate: string, ancestor: string): boolean {
    let cur: string | null = candidate;
    const seen = new Set<string>();
    while (cur) {
      if (cur === ancestor) return true;
      if (seen.has(cur)) return false;
      seen.add(cur);
      cur = this.collections.get(cur)?.parent_id ?? null;
    }
    return false;
  }

  patchCollection(id: string, patch: CollectionPatch): Collection {
    const c = this.requireCollection(id);
    if (Object.keys(patch).length === 0)
      throw new MockHttpError(400, "invalid_request", "empty patch");
    if (patch.name !== undefined) this.validateName(patch.name);
    if (patch.filter !== undefined && c.kind === "manual") {
      throw new MockHttpError(400, "invalid_request", "manual collection has no filter");
    }
    if (patch.parent_id !== undefined && patch.parent_id !== null) {
      this.requireCollection(patch.parent_id);
      if (this.isDescendant(patch.parent_id, id)) {
        throw new MockHttpError(409, "conflict", "cannot move a collection under itself");
      }
    }
    if (patch.name !== undefined) c.name = patch.name;
    if (patch.parent_id !== undefined) c.parent_id = patch.parent_id;
    if (patch.filter !== undefined) c.filter = patch.filter;
    this.version += 1;
    this.emit({ type: "collections.changed" });
    return this.toCollection(c);
  }

  deleteCollection(id: string) {
    this.requireCollection(id);
    const remove = (cid: string) => {
      for (const child of [...this.collections.values()]) {
        if (child.parent_id === cid) remove(child.collection_id);
      }
      this.collections.delete(cid);
    };
    remove(id);
    this.version += 1;
    this.emit({ type: "collections.changed" });
  }

  members(id: string, selection: Selection, op: "add" | "remove"): number {
    const c = this.requireCollection(id);
    if (c.kind !== "manual") throw new MockHttpError(409, "conflict", "smart collection");
    let count = 0;
    for (const row of this.expand(selection)) {
      if (op === "add" && !c.members.has(row.id)) {
        c.members.add(row.id);
        count += 1;
      } else if (op === "remove" && c.members.delete(row.id)) {
        count += 1;
      }
    }
    if (count > 0) {
      this.version += 1;
      this.emit({ type: "collections.changed" });
    }
    return count;
  }

  // ---------- 任务 ----------

  listJobs(
    status: JobStatus[] | null,
    limit: number,
    cursor: string | null,
    withFailedItems = false,
  ): JobPage {
    if (!Number.isInteger(limit) || limit < 1 || limit > 500) {
      throw new MockHttpError(400, "invalid_request", "limit out of range");
    }
    const all = [...this.jobs.values()]
      .filter((r) => !status || status.length === 0 || status.includes(r.job.status))
      .filter((r) => !withFailedItems || r.job.progress.failed > 0)
      .map((r) => this.snap(r))
      .sort((a, b) => cmpStr(b.created_at, a.created_at) || cmpStr(b.job_id, a.job_id));
    const offset = cursor ? Number(/^o(\d+)$/.exec(atobSafe(cursor))?.[1] ?? Number.NaN) : 0;
    if (Number.isNaN(offset)) throw new MockHttpError(400, "invalid_request", "invalid cursor");
    const items = all.slice(offset, offset + limit);
    return { items, next_cursor: offset + limit < all.length ? btoa(`o${offset + limit}`) : null };
  }

  private requireJob(id: string): JobRow {
    const j = this.jobs.get(id);
    if (!j) throw new MockHttpError(404, "not_found", "job not found");
    return j;
  }

  getJob(id: string): Job {
    return this.snap(this.requireJob(id));
  }

  /** 是否可以重试（契约 Job.retryable）：整体失败，或已结束且有可重试的失败项 */
  private retryable(j: JobRow): boolean {
    if (j.job.status === "failed") return true;
    if (j.job.status !== "done" && j.job.status !== "cancelled") return false;
    return j.items.some((it) => it.status === "failed" && isRetryableItem(it));
  }

  /** 对外输出的任务快照（带最新的 retryable） */
  private snap(j: JobRow): Job {
    j.job.retryable = this.retryable(j);
    return structuredClone(j.job);
  }

  /** 移除一个已结束的任务（契约 DELETE /api/jobs/{job_id}） */
  deleteJob(id: string) {
    const j = this.requireJob(id);
    if (j.job.status === "queued" || j.job.status === "running") {
      throw new MockHttpError(409, "conflict", "job not finished");
    }
    this.jobs.delete(id);
    for (const [sid, s] of this.sessions) if (s.jobId === id) this.sessions.delete(sid);
  }

  listJobItems(
    id: string,
    status: JobItemStatus[] | null,
    limit: number,
    cursor: string | null,
  ): JobItemPage {
    const j = this.requireJob(id);
    if (!Number.isInteger(limit) || limit < 1 || limit > 1000) {
      throw new MockHttpError(400, "invalid_request", "limit out of range");
    }
    const all = j.items.filter(
      (it) => !status || status.length === 0 || status.includes(it.status),
    );
    const offset = cursor ? Number(/^o(\d+)$/.exec(atobSafe(cursor))?.[1] ?? Number.NaN) : 0;
    if (Number.isNaN(offset)) throw new MockHttpError(400, "invalid_request", "invalid cursor");
    return {
      items: all.slice(offset, offset + limit).map((it) => structuredClone(it)),
      next_cursor: offset + limit < all.length ? btoa(`o${offset + limit}`) : null,
    };
  }

  private renumberQueue() {
    const queued = [...this.jobs.values()]
      .filter((j) => j.job.status === "queued" && j.job.queue_position !== null)
      .sort((a, b) => (a.job.queue_position ?? 0) - (b.job.queue_position ?? 0));
    queued.forEach((j, i) => {
      if (j.job.queue_position !== i + 1) {
        j.job.queue_position = i + 1;
        this.emitJob(j, true);
      }
    });
  }

  private enqueue(j: JobRow) {
    const max = Math.max(
      0,
      ...[...this.jobs.values()]
        .filter((x) => x.job.status === "queued" && x.job.queue_position !== null)
        .map((x) => x.job.queue_position ?? 0),
    );
    j.job.status = "queued";
    j.job.queue_position = max + 1;
    j.job.finished_at = null;
    j.job.eta_seconds = null;
    this.emitJob(j, true);
    this.kick();
  }

  private emitJob(j: JobRow, force: boolean) {
    const now = Date.now();
    if (!force && now - j.lastEmit < 250) return;
    j.lastEmit = now;
    this.emit({ type: "job.updated", job: this.snap(j) });
  }

  private finishJob(j: JobRow, status: JobStatus) {
    j.job.status = status;
    j.job.finished_at = isoSeconds(Date.now());
    j.job.eta_seconds = null;
    j.job.queue_position = null;
    if (j.job.kind === "import") {
      j.job.result = {
        kind: "import",
        added: j.added,
        duplicates: Math.max(0, j.job.progress.done - j.added),
        failed: j.job.progress.failed,
      };
    } else {
      j.job.result = { kind: "trash_purge", purged: j.job.progress.done };
    }
    this.emitJob(j, true);
    this.renumberQueue();
  }

  cancelJob(id: string): Job {
    const j = this.requireJob(id);
    if (j.job.status !== "queued" && j.job.status !== "running") {
      throw new MockHttpError(409, "conflict", "job already finished");
    }
    const skipPending = () => {
      for (const it of j.items) {
        if (it.status === "pending") {
          it.status = "skipped";
          j.job.progress.skipped += 1;
        }
      }
    };
    if (j.job.status === "queued") {
      skipPending();
      this.finishJob(j, "cancelled");
      // 未 finish 的上传会话同时失效
      for (const s of this.sessions.values()) if (s.jobId === id) s.finished = true;
    } else {
      j.cancelRequested = true;
    }
    return this.snap(j);
  }

  retryJob(id: string): Job {
    const j = this.requireJob(id);
    if (!this.retryable(j)) throw new MockHttpError(409, "conflict", "nothing to retry");
    if (j.job.status === "failed") {
      for (const it of j.items) it.status = "pending";
      j.job.progress = { done: 0, failed: 0, skipped: 0, total: j.items.length || null };
      // 整个任务重新执行；路径仍不可读时会再次失败
      j.failWith = j.job.error;
      j.job.error = null;
      j.job.first_item_error = null;
      j.job.result = null;
      j.added = 0;
    } else {
      // 只把可重试的失败项重新置为 pending；只因内容失败的项保持 failed
      for (const it of j.items) {
        if (it.status === "failed" && isRetryableItem(it)) {
          it.status = "pending";
          it.error = null;
          j.job.progress.failed -= 1;
        }
      }
      j.job.first_item_error = j.items.find((it) => it.status === "failed")?.error ?? null;
      j.job.result = null;
    }
    j.job.started_at = null;
    j.cancelRequested = false;
    this.enqueue(j);
    return this.snap(j);
  }

  clearFinished(): number {
    let count = 0;
    for (const [id, j] of this.jobs) {
      if (
        (j.job.status === "done" || j.job.status === "cancelled") &&
        j.job.progress.failed === 0
      ) {
        this.jobs.delete(id);
        count += 1;
      }
    }
    return count;
  }

  /** 推进任务队列：一次只运行一个任务 */
  private kick() {
    if (this.runnerActive || this.disposed) return;
    const next = [...this.jobs.values()]
      .filter((j) => j.job.status === "queued" && j.job.queue_position !== null)
      .sort((a, b) => (a.job.queue_position ?? 0) - (b.job.queue_position ?? 0))[0];
    if (!next) return;
    this.runnerActive = true;
    // 与后端一致：空闲时立即开始执行（run 在第一个 await 之前就把任务置为 running），
    // 因此创建、重试任务的响应可能已经是 running；任务很小时实时事件甚至可能先于响应报告结束
    void this.run(next);
  }

  private later(fn: () => void, ms: number) {
    const t = setTimeout(() => {
      this.timers.delete(t);
      if (!this.disposed) fn();
    }, ms);
    this.timers.add(t);
  }

  private sleep(ms: number): Promise<void> {
    // 延迟为 0 时不走定时器：setTimeout(0) 的实际间隔取决于平台（Windows 约 15.6ms），
    // 逐项累积会让「立即完成」的测试场景在不同平台上耗时相差十几倍
    if (ms <= 0) return Promise.resolve();
    return new Promise((resolve) => this.later(resolve, ms));
  }

  private async run(j: JobRow) {
    try {
      j.job.status = "running";
      j.job.queue_position = null;
      j.job.started_at = isoSeconds(Date.now());
      j.runStartedAt = Date.now();
      const p = j.job.progress;
      j.handledAtRunStart = p.done + p.failed + p.skipped;
      if (j.job.progress.total === null && j.items.length > 0)
        j.job.progress.total = j.items.length;
      this.emitJob(j, true);
      this.renumberQueue();
      if (j.failWith) {
        await this.sleep(this.itemDelayMs * 5);
        j.job.error = j.failWith;
        this.finishJob(j, "failed");
        return;
      }
      const changedIds: string[] = [];
      let lastFlush = Date.now();
      for (const item of j.items) {
        if (this.disposed) return;
        if (item.status !== "pending") continue;
        if (j.cancelRequested) break;
        await this.sleep(this.itemDelayMs);
        await this.processItem(j, item, changedIds);
        const handled = p.done + p.failed + p.skipped;
        const elapsed = (Date.now() - (j.runStartedAt ?? Date.now())) / 1000;
        const rate = (handled - j.handledAtRunStart) / Math.max(elapsed, 0.001);
        j.job.eta_seconds =
          p.total !== null && rate > 0 ? Math.max(0, (p.total - handled) / rate) : null;
        this.emitJob(j, false);
        if (changedIds.length > 0 && Date.now() - lastFlush > 1000) {
          this.changed(changedIds.splice(0));
          lastFlush = Date.now();
        }
      }
      if (j.job.kind === "trash_purge") this.rows = this.rows.filter((r) => !r.deleted);
      if (changedIds.length > 0 || j.job.kind === "trash_purge") {
        this.changed(j.job.kind === "trash_purge" ? null : changedIds);
        if (j.collectionId || j.job.kind === "trash_purge")
          this.emit({ type: "collections.changed" });
      }
      if (j.cancelRequested) {
        for (const it of j.items) {
          if (it.status === "pending") {
            it.status = "skipped";
            p.skipped += 1;
          }
        }
        this.finishJob(j, "cancelled");
      } else {
        this.finishJob(j, "done");
      }
    } finally {
      this.runnerActive = false;
      this.kick();
    }
  }

  private failItem(j: JobRow, item: JobItem, code: ErrorCode, message: string) {
    item.status = "failed";
    item.error = { code, message };
    j.job.progress.failed += 1;
    if (!j.job.first_item_error) j.job.first_item_error = { code, message };
  }

  private addSource(row: AssetRow, source: Source) {
    row.sources.push(source);
    row.search = `${row.title} ${row.sources.map((s) => s.original_name).join(" ")}`.toLowerCase();
  }

  private insertRow(row: AssetRow) {
    this.rows.unshift(row);
    this.byId.set(row.id, row);
  }

  private async processItem(j: JobRow, item: JobItem, changed: string[]) {
    const work = j.work.get(item.item_key);
    const now = Date.now();
    if (!work) {
      this.failItem(j, item, "internal", "missing work item");
      return;
    }
    if (work.kind === "purge") {
      const row = this.byId.get(work.assetId);
      if (row && row.status === "trashed") {
        row.deleted = true;
        this.byId.delete(row.id);
        for (const c of this.collections.values()) c.members.delete(row.id);
      }
      item.status = "done";
      j.job.progress.done += 1;
      return;
    }
    let id: string;
    let info: { mime: AssetMime; width: number; height: number } | null;
    let size: number;
    let blob: Blob | null = null;
    let seed: number;
    const source: Source = {
      source_id: this.newUlid(now),
      importer: work.kind === "upload" ? "builtin:upload" : "builtin:local",
      original_name: work.kind === "upload" ? work.file.name : work.label,
      original_path: work.kind === "path" ? work.path : null,
      site: null,
      url: null,
      author: null,
      fetched_at: isoSeconds(now),
    };
    if (work.kind === "upload") {
      const buf = await work.file.arrayBuffer();
      info = sniffImage(buf);
      if (!info) {
        this.failItem(j, item, "unsupported_media", `unsupported file type: ${work.file.name}`);
        return;
      }
      if (info.width * info.height > MAX_PIXELS) {
        this.failItem(j, item, "media_too_large", `too many pixels: ${work.file.name}`);
        return;
      }
      id = await sha256Hex(buf);
      size = Math.max(1, buf.byteLength);
      blob = new Blob([buf], { type: info.mime });
      seed = hash32(id);
    } else {
      if (work.unsupported) {
        this.failItem(j, item, "unsupported_media", `unsupported file type: ${work.label}`);
        return;
      }
      if (work.duplicateOf) {
        id = work.duplicateOf;
        info = null;
        size = 1;
        seed = 0;
      } else {
        const r = rng(work.seed);
        const [w, h] = SIZES[Math.floor(r() * SIZES.length)] ?? [1024, 1024];
        const mime = MIMES[Math.floor(r() * MIMES.length)] ?? "image/png";
        info = { mime, width: w, height: h };
        id = fakeSha256(work.seed);
        size = Math.round(w * h * 0.5);
        seed = hash32(id);
      }
    }
    const existing = this.byId.get(id);
    if (existing) {
      this.addSource(existing, source);
      item.status = "done";
      item.asset_id = id;
      j.job.progress.done += 1;
      if (j.collectionId) this.collections.get(j.collectionId)?.members.add(id);
      changed.push(id);
      return;
    }
    if (!info) {
      this.failItem(j, item, "internal", "duplicate source vanished");
      return;
    }
    const name = source.original_name.split("/").pop() ?? source.original_name;
    const title = name.replace(/\.[^.]+$/, "") || name;
    this.insertRow({
      id,
      title,
      mime: info.mime,
      width: Math.max(1, info.width),
      height: Math.max(1, info.height),
      byteSize: size,
      importedAt: now,
      status: "active",
      trashedAt: null,
      origin: "imported",
      sources: [source],
      search: `${title} ${source.original_name}`.toLowerCase(),
      seed,
      blob,
      deleted: false,
    });
    item.status = "done";
    item.asset_id = id;
    j.added += 1;
    j.job.progress.done += 1;
    if (j.collectionId) this.collections.get(j.collectionId)?.members.add(id);
    changed.push(id);
  }

  // ---------- 导入 ----------

  private checkCollectionTarget(id: string | null | undefined) {
    if (!id) return null;
    const c = this.requireCollection(id);
    if (c.kind !== "manual")
      throw new MockHttpError(400, "invalid_request", "target must be manual");
    return id;
  }

  private createPathJob(
    paths: string[],
    recursive: boolean,
    collectionId: string | null,
    forcedCount?: number,
  ): Job {
    const subject = paths.length === 1 ? (paths[0] ?? null) : paths.join(", ");
    const job = this.baseJob("import", subject, Date.now());
    const items: JobItem[] = [];
    const work: WorkItem[] = [];
    let failWith: JobError | null = null;
    for (const path of paths) {
      if (/missing|不存在/.test(path)) {
        failWith = { code: "not_found", message: `path is not readable: ${path}` };
        break;
      }
      const h = hash32(path);
      const count = forcedCount ?? 40 + (h % 120);
      for (let i = 0; i < count; i++) {
        const sub = recursive && i % 3 === 0 ? `sub_${i % 4}/` : "";
        const unsupported = i % 23 === 7;
        const dupRow =
          i % 11 === 3 ? this.rows[(h + i * 31) % Math.max(1, this.rows.length)] : undefined;
        const ext = unsupported ? "txt" : i % 2 === 0 ? "png" : "jpg";
        const label = `${sub}${unsupported ? "readme" : "img"}_${String(i).padStart(4, "0")}.${ext}`;
        const key = String(items.length);
        items.push({ item_key: key, label, status: "pending", error: null, asset_id: null });
        work.push({
          kind: "path",
          key,
          label,
          unsupported,
          duplicateOf: dupRow && !dupRow.deleted ? dupRow.id : null,
          seed: (h ^ (i * 2654435761)) >>> 0,
          path: `${path.replace(/\/+$/, "")}/${label}`,
        });
      }
    }
    job.progress.total = failWith ? null : items.length;
    const row = this.putJob(job, failWith ? [] : items, failWith ? [] : work, collectionId);
    row.failWith = failWith;
    this.enqueue(row);
    return this.snap(row);
  }

  importPaths(body: PathImportRequest): Job {
    if (!Array.isArray(body.paths) || body.paths.length === 0) {
      throw new MockHttpError(400, "invalid_request", "paths required");
    }
    const collectionId = this.checkCollectionTarget(body.collection_id);
    if (this.meta.mode === "server") {
      for (const p of body.paths) {
        const ok = this.roots.some(
          (r) => p === r.path || p.startsWith(`${r.path.replace(/\/+$/, "")}/`),
        );
        if (!ok || p.includes("/../") || p.endsWith("/..")) {
          throw new MockHttpError(403, "path_not_allowed", `path is outside import roots: ${p}`);
        }
      }
    }
    return this.createPathJob(body.paths, body.recursive ?? true, collectionId);
  }

  createUploadSession(
    collectionId: string | null | undefined,
    expected: number | null | undefined,
  ): UploadSession {
    const target = this.checkCollectionTarget(collectionId);
    if (
      expected !== undefined &&
      expected !== null &&
      (!Number.isInteger(expected) || expected < 1)
    ) {
      throw new MockHttpError(400, "invalid_request", "expected_files");
    }
    const job = this.baseJob("import", null, Date.now());
    job.progress.total = expected ?? null;
    const row = this.putJob(job, [], [], target);
    void row;
    const sessionId = this.newUlid();
    this.sessions.set(sessionId, {
      sessionId,
      jobId: job.job_id,
      collectionId: target,
      files: [],
      finished: false,
      lastActivity: Date.now(),
    });
    this.emitJob(this.requireJob(job.job_id), true);
    return { session_id: sessionId, job: this.snap(this.requireJob(job.job_id)) };
  }

  private requireSession(id: string): UploadSessionRow {
    const s = this.sessions.get(id);
    if (!s) throw new MockHttpError(404, "not_found", "upload session not found");
    if (!s.finished && Date.now() - s.lastActivity > 3600 * 1000) {
      // 空闲超过 1 小时：自动取消
      s.finished = true;
      const j = this.jobs.get(s.jobId);
      if (j && j.job.status === "queued") this.finishJob(j, "cancelled");
    }
    return s;
  }

  uploadFiles(sessionId: string, files: File[], bodyBytes: number): number {
    const s = this.requireSession(sessionId);
    if (s.finished) throw new MockHttpError(409, "conflict", "session already finished");
    if (bodyBytes > this.meta.limits.max_upload_batch_bytes) {
      throw new MockHttpError(413, "payload_too_large", "batch too large");
    }
    if (files.length === 0) throw new MockHttpError(400, "invalid_request", "no file parts");
    s.files.push(...files);
    s.lastActivity = Date.now();
    return files.length;
  }

  finishUpload(sessionId: string): Job {
    const s = this.requireSession(sessionId);
    if (s.finished) throw new MockHttpError(409, "conflict", "session already finished");
    s.finished = true;
    const j = this.requireJob(s.jobId);
    j.items = s.files.map((f, i) => ({
      item_key: String(i),
      label: f.name,
      status: "pending" as const,
      error: null,
      asset_id: null,
    }));
    j.work = new Map(
      s.files.map((file, i) => [String(i), { kind: "upload" as const, key: String(i), file }]),
    );
    j.job.progress.total = s.files.length;
    this.enqueue(j);
    return this.snap(j);
  }

  emptyTrash(): Job {
    const trashed = this.rows.filter((r) => !r.deleted && r.status === "trashed");
    const job = this.baseJob("trash_purge", null, Date.now());
    const items: JobItem[] = trashed.map((r, i) => ({
      item_key: String(i),
      label: r.title,
      status: "pending",
      error: null,
      asset_id: null,
    }));
    const work: WorkItem[] = trashed.map((r, i) => ({
      kind: "purge",
      key: String(i),
      assetId: r.id,
    }));
    job.progress.total = items.length;
    const row = this.putJob(job, items, work, null);
    this.enqueue(row);
    return this.snap(row);
  }

  // ---------- 媒体 ----------

  mediaSource(id: string): {
    width: number;
    height: number;
    seed: number;
    blob: Blob | null;
    mime: AssetMime;
  } {
    const row = this.byId.get(id);
    if (!row || row.deleted) throw new MockHttpError(404, "not_found", "asset not found");
    return { width: row.width, height: row.height, seed: row.seed, blob: row.blob, mime: row.mime };
  }

  /** 测试用：资源总数（含回收站） */
  get assetRowCount(): number {
    return this.rows.filter((r) => !r.deleted).length;
  }

  /** 测试用：第 i 个资源（按内部顺序） */
  assetAt(i: number): AssetSummary | null {
    const row = this.rows[i];
    return row ? this.summary(row) : null;
  }
}

/** 键集游标中用于比较的字段（comparator 只读取这些字段） */
type CursorRow = Pick<AssetRow, "id" | "importedAt" | "title" | "byteSize" | "width" | "height">;

function encodeAssetCursor(sort: AssetSort, r: AssetRow): string {
  const row: CursorRow = {
    id: r.id,
    importedAt: r.importedAt,
    title: r.title,
    byteSize: r.byteSize,
    width: r.width,
    height: r.height,
  };
  return btoa(encodeURIComponent(JSON.stringify({ sort, row })));
}

function decodeAssetCursor(cursor: string): { sort: AssetSort; row: CursorRow } | null {
  try {
    const v = JSON.parse(decodeURIComponent(atob(cursor))) as { sort?: unknown; row?: CursorRow };
    if (typeof v.sort !== "string" || !v.row || typeof v.row.id !== "string") return null;
    return { sort: v.sort as AssetSort, row: v.row };
  } catch {
    return null;
  }
}

/** 只因内容本身失败的项不可重试（契约 Job.retryable） */
const NON_RETRYABLE: ReadonlySet<ErrorCode> = new Set(["unsupported_media", "media_too_large"]);

function isRetryableItem(it: JobItem): boolean {
  return it.error !== null && !NON_RETRYABLE.has(it.error.code);
}

function atobSafe(s: string): string {
  try {
    return atob(s);
  } catch {
    return "";
  }
}
