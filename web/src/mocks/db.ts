// mock 后端的内存数据库。行为按契约实现：游标分页、Selection 展开、集合、回收站、
// 上传会话与导入任务（逐项处理、去重、来源合并）、清空回收站任务，以及实时事件。
// M2a：词表、基准与修订、提议、标注任务（固定分数表的假 tagger）、模型与设置。
// 所有对外返回的结构都用契约生成的类型标注。
import type {
  AnnotateRequest,
  Annotator,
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
  AutofillSettings,
  Baseline,
  BaselineChangedEvent,
  BaselineCommit,
  BaselineCommitResult,
  BaselineContent,
  BaselineItem,
  BaselineReviewBatch,
  BatchVerdict,
  BuildCreate,
  BuildPatch,
  CallRecord,
  CallSummary,
  CatalogItem,
  CatalogItemState,
  Collection,
  CollectionCreate,
  CollectionPatch,
  CollectionRef,
  CompileRunCreate,
  CountResult,
  DatasetCreate,
  DatasetPatch,
  DatasetPreviewRequest,
  DatasetStatus,
  Entity,
  EntityCreate,
  EntityKind,
  EntityPage,
  EntityPatch,
  EquivalenceCreate,
  EquivalenceGroup,
  EquivalenceRemove,
  EquivalenceRemoveResult,
  ErrorCode,
  ExportCreate,
  ImportRoot,
  InferenceRuntime,
  Issue,
  IssueActionRequest,
  IssueKind,
  IssuePage,
  IssueStats,
  IssueStatus,
  ItemsSignals,
  Job,
  JobError,
  JobItem,
  JobItemCallStep,
  JobItemPage,
  JobItemStatus,
  JobKind,
  JobPage,
  JobStatus,
  LibraryStats,
  MemberChangeKind,
  Meta,
  Model,
  ModelList,
  ModelProblem,
  ModelTestResult,
  NlGateSettings,
  NlLink,
  NlSignals,
  OutputChangeKind,
  OutputStatus,
  PatchRebase,
  PatchState,
  PatchWrite,
  PathImportRequest,
  ProfileCreate,
  ProfilePatch,
  ProfileVersionCreate,
  PromptRef,
  Proposal,
  ProposalAcceptance,
  ProposalRejection,
  ProposalStatus,
  Rating,
  RatingScores,
  ReferenceTermPage,
  ReferenceVocabulary,
  ReferenceVocabularyImport,
  ReferenceVocabularyList,
  ReferenceVocabularyOrder,
  ReferenceVocabularyPatch,
  RegionQueryHit,
  RegionQueryKind,
  ResourceClass,
  ReviewBatch,
  ReviewBatchCreate,
  ReviewBatchMemberPage,
  ReviewBatchPage,
  ReviewBatchPreview,
  ReviewBatchPreviewRequest,
  ReviewBatchStatus,
  ReviewState,
  RevisionAction,
  RevisionDetail,
  RevisionPage,
  RevisionSummary,
  Selection,
  Settings,
  SettingsPatch,
  Source,
  TargetCreate,
  TargetPatch,
  TermCategory,
  TermUnifyPreview,
  TermUnifyRequest,
  UploadSession,
} from "../api/types";
import {
  type DescriptionParams,
  descriptionOutput,
  type FixedQuery,
  nlKey,
  queryText,
  type RefTerm,
  type RegionParams,
  referenceTerms,
  regionOutput,
  regionParamsKey,
  type TermRelations,
} from "./acquisition";
import {
  canonical,
  cascadeLinks,
  emptyContent,
  isEmptyContent,
  nlVerdict,
  normalizeContent,
  RATING_ORDER,
  surfaceLinks,
  TAG_TABLE,
  type TaggerOutput,
  taggerOutput,
  topRating,
} from "./annotation";
import { CallStore, descriptionCall, regionCall, sentImage } from "./calls";
import {
  CATALOG,
  type CatalogEntry,
  catalogEntry,
  type FetchFailure,
  RUNTIME_VERSION,
} from "./catalog";
import { DatasetStore, type HostAsset } from "./datasets";
import { MockHttpError } from "./errors";
import { sniffImage } from "./images";
import { type IssueRow, IssueStore } from "./issues";
import { fakeSha256, hash32, isoSeconds, rng, sha256Hex, ulid } from "./prng";
import { DESCRIPTION_BUILTIN, PromptStore, type ResolvedPrompt } from "./prompts";
import type { RefEntry, RefTermRow } from "./reference";
import { RemoteStore } from "./remote";
import {
  checkTermName,
  defaultLocalizable,
  syntheticReferenceNames,
  TermStore,
  VOCAB_SEEDS,
} from "./vocab";

export { MockHttpError };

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
  /** 合成基准与提议（比例同 `dev-seed --baselines`）；默认开启 */
  seedBaselines?: boolean;
  /**
   * 推理运行库的状态：available 为用户放在数据目录中的运行库（未校验）；
   * managed 为自动获取安装的运行库（已校验）；runtime_missing 为没有运行库
   */
  modelRuntime?: "available" | "runtime_missing" | "managed";
  /** 是否预置模型目录中的三个模型；false 为空的模型目录（新用户） */
  seedModels?: boolean;
  /** 按清单安装过、但现在校验不符的清单项（运行库或模型；清单状态 damaged） */
  damagedModels?: string[];
  /** fetch 任务每下载 1/20 的模拟时间；默认 itemDelayMs × 10 */
  fetchStepMs?: number;
  /** 模拟的下载失败：清单项 → 所有来源都失败时的错误码（下载到一半时失败） */
  fetchFailures?: Record<string, FetchFailure>;
  /** 导入的 booru 参考词库（图站导出的 CSV）的词条数；性能测量时调大 */
  referenceTermCount?: number;
  /** 另外合成的资源库词条数（词表浏览的性能测量用） */
  extraTermCount?: number;
  /** 预置抽检批次（一个 open、一个已通过） */
  seedBatches?: boolean;
  /** 另外合成的已解决的历史问题数（问题列表分页的性能测量用） */
  historicalIssues?: number;
  /** 预置 M3 的 profile、数据集、目标与一个已完成的构建（dev-seed --datasets 的简化）；默认关闭 */
  seedDatasets?: boolean;
  /** M4：预置 LLM 提供方、区域提供方与凭据（见 remote.ts）；默认关闭 */
  seedRemote?: boolean;
  /** M4：远程提供方接口（列出模型、测试、保存）的模拟耗时；由 handler 等待 */
  remoteDelayMs?: number;
  /** M4b：预置一个有三个版本的用户提示词预设；默认开启 */
  seedPrompts?: boolean;
}

/** 一个修订（完整内容随修订保存） */
interface RevisionRec {
  revision: number;
  action: RevisionAction;
  actor: string;
  state: ReviewState;
  protected: boolean;
  proposalIds: string[];
  content: BaselineContent;
  createdAt: number;
}

interface BaselineRow {
  revision: number;
  state: ReviewState;
  protected: boolean;
  content: BaselineContent;
  /** 内容的规范化 JSON（判断空操作） */
  key: string;
  updatedAt: number | null;
  /** 修订历史；合成的基准在第一次读取时生成（null） */
  history: RevisionRec[] | null;
  /** 所在的 open 批次（同一时间至多一个） */
  openBatch?: string | null;
  /** 使它升为 sampled 的批次（只在 sampled 时） */
  sampledBy?: string | null;
}

interface EntryRow {
  key: string;
  op: "add" | "remove" | "set";
  tag?: string;
  rating?: Rating;
  /** LLM 的分歧没有校准过的置信度：null */
  confidence: number | null;
  /** LLM 分歧的理由 */
  reason?: string | null;
  /** nl 提议的条目 */
  nl?: string;
  nlLinks?: NlLink[];
  /** items 提议的条目 */
  item?: BaselineItem;
  query?: { kind: RegionQueryKind; text: string };
  score?: number | null;
  /** items 提议：并入这个条目的其它查询与标为重叠的查询 */
  alsoMatched?: RegionQueryHit[];
  overlaps?: string[];
  resolution: "open" | "accepted" | "rejected" | "applied";
}

interface ProposalRow {
  id: string;
  assetId: string;
  kind: "tags" | "rating" | "nl" | "items";
  provider: string;
  providerVersion: string;
  paramsHash: string;
  status: ProposalStatus;
  baseRevision: number;
  entries: EntryRow[];
  scores: RatingScores | null;
  /** nl 与 items 提议的信号 */
  signals?: NlSignals | ItemsSignals;
  /** nl 提议：生成它所用的提示词（预设、版本与正文的哈希） */
  prompt?: { preset: string; version: number; sha256: string; promptVersion: string };
  createdAt: number;
}

type AnnotateRun =
  | {
      type: "tagger";
      modelId: string;
      kinds: ("tags" | "rating")[];
      general: number;
      character: number;
    }
  | { type: "region"; provider: string; params: RegionParams }
  | {
      type: "description";
      provider: string;
      params: DescriptionParams;
      /** 引用的提示词预设；null 为内置预设 */
      prompt: PromptRef | null;
      /** 本次开始执行时解析出的版本与正文 */
      resolved: ResolvedPrompt | null;
    };

type TaggerRunState = Extract<AnnotateRun, { type: "tagger" }>;

/** 测试与演示用的远程标注失败 */
interface AnnotateFailure {
  code: "llm_unavailable" | "region_unavailable" | "provider_output_invalid" | "provider_refused";
  scope: "job" | "items";
  run?: "region" | "description";
}

interface AnnotateState {
  runs: AnnotateRun[];
  /** 含远程 run（区域、画面描述） */
  remote: boolean;
  autoFilled: number;
  proposed: number;
  unchanged: number;
  newTerms: number;
  importedTerms: number;
  /** 尚未推送的事件（按批合并，至多每秒一条） */
  baselineItems: Map<string, number>;
  proposalAssets: Set<string>;
  termsChanged: boolean;
}

const EMPTY_KEY = canonical(emptyContent());

/** 抽样的排序键：确定性哈希（mock 中代替 sha256(seed ‖ asset_id)），同一种子与成员必然得到同一组 */
function sampleKey(seed: string, assetId: string): string {
  return hash32(`${seed}${assetId}`).toString(16).padStart(8, "0") + assetId;
}

function newBaseline(): BaselineRow {
  return {
    revision: 0,
    state: "empty",
    protected: false,
    content: emptyContent(),
    key: EMPTY_KEY,
    updatedAt: null,
    history: [],
  };
}

/** 模型文件的 sha256（mock 中固定） */
const MODEL_SHA: Record<string, string> = {
  "wd-vit-tagger-v3": "35f23693620b668f4d53fd3c62bf65e40af739bc52c7eb0fbc49258b58d065b6",
  "wd-swinv2-tagger-v3": "67740df7ede9a53e50d6e29c6a5c0d6c862f1876c22545d810515bad3ae17bb1",
};
const WD14: string = "builtin:wd14";

function paramsHash(general: number, character: number): string {
  return `g${general}|c${character}`;
}

function satisfied(e: EntryRow, c: BaselineContent): boolean {
  if (e.item) return c.items.some((it) => it.id === e.item?.id);
  if (e.nl !== undefined) return c.nl === e.nl;
  if (e.op === "add") return c.tags.includes(e.tag ?? "");
  if (e.op === "remove") return !c.tags.includes(e.tag ?? "");
  return c.rating === e.rating;
}

/** 提议状态由条目推出（applied、superseded 不变） */
function deriveStatus(p: ProposalRow) {
  if (p.status !== "pending") return;
  if (p.entries.some((e) => e.resolution === "open")) return;
  p.status = p.entries.some((e) => e.resolution === "accepted") ? "accepted" : "rejected";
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
  baseline: BaselineRow;
  /** 该资源的提议（新的在后）；没有时为 null */
  proposals: ProposalRow[] | null;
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
  | { kind: "purge"; key: string; assetId: string }
  | { kind: "annotate"; key: string; assetId: string }
  | { kind: "unify"; key: string; assetId: string }
  | { kind: "batch"; key: string; assetId: string }
  /** M3 的编译与导出任务：一项为一个快照条目，由 DatasetStore 处理 */
  | { kind: "dataset"; key: string; assetId: string };

/** 抽检批次的成员 */
interface BatchMember {
  assetId: string;
  sampled: boolean;
  rank: number;
  entryRevision: number;
  /** 入批修订的内容（canonical），判断「与入批时相同」 */
  entryKey: string;
  entryProtected: boolean;
  verdict: BatchVerdict | null;
  verdictRevision: number | null;
  promotion: "promoted" | "skipped" | "revoked" | null;
  defect: boolean;
  /**
   * 资源已从回收站清除（19ec86a）：成员行只保留历史，不再算成员关系、不记结论与缺陷、不会被升级；
   * 同一文件之后再导入得到的资源（asset_id 相同）不是本批次的成员。计数按清除时的状态（抽中且 pending 的计入 excluded）
   */
  purged: boolean;
}

interface BatchRow {
  id: string;
  title: string;
  status: ReviewBatchStatus;
  sampleRate: number;
  seed: string;
  passThreshold: number;
  defectThreshold: number;
  members: BatchMember[];
  byAsset: Map<string, BatchMember>;
  createdAt: number;
  decidedAt: number | null;
  /** 决定时冻结的 verdicts、excluded 与 pass_rate（cfe5ae7；BatchFailedIssue.pass_rate 同样取它） */
  frozen: {
    pending: number;
    pass: number;
    fixed: number;
    excluded: number;
    passRate: number | null;
  } | null;
  closedAt: number | null;
  jobId: string | null;
  defects: number;
}

/** review_promote / review_revoke 任务的计数 */
interface BatchJobState {
  batchId: string;
  op: "promote" | "revoke";
  changed: number;
  skipped: number;
}

/** term_unify 任务的参数与计数 */
interface UnifyState {
  groupId: string;
  representative: string;
  others: Set<string>;
  rewritten: number;
  skipped: number;
}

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
  /** annotate 任务的参数与计数 */
  annotate: AnnotateState | null;
  /** term_unify 任务的参数与计数 */
  unify?: UnifyState;
  /** 抽检升级与撤销任务的计数 */
  batch?: BatchJobState;
  /** 抽检与统一任务中待推送的事件：按批合并，同一任务至多每秒一条（同标注任务） */
  pending?: { baseline: Map<string, number>; batches: Set<string> };
  /** fetch 任务：清单项、来源的尝试顺序，以及唤醒等待中的下载（取消时立即中止） */
  fetch?: { entry: CatalogEntry; sources: string[]; wake: (() => void) | null };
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

/** 十进制下的 (整数, 小数位数)：0.07 → [7, 2]（不受二进制浮点误差影响） */
function decimalParts(x: number): [number, number] {
  for (let d = 0; d <= 12; d++) {
    const scale = 10 ** d;
    const s = Math.round(x * scale);
    if (Math.abs(s / scale - x) <= Number.EPSILON * Math.max(1, Math.abs(x))) return [s, d];
  }
  return [Math.round(x * 1e12), 12];
}

/** 抽中数：max(1, ceil(n × rate))，按十进制计算（100 × 0.07 = 7） */
function sampleCount(n: number, rate: number): number {
  const [s, d] = decimalParts(rate);
  const num = n * s;
  const den = 10 ** d;
  return Math.max(1, Math.floor(num / den) + (num % den === 0 ? 0 : 1));
}

/** 1 − x，按十进制计算（1 − 0.7 = 0.3） */
function decimalComplement(x: number): number {
  const [s, d] = decimalParts(x);
  const den = 10 ** d;
  return (den - s) / den;
}

/** 不透明的游标：排序键的 JSON，base64 编码 */
function encodeKey(key: readonly unknown[]): string {
  return btoa(encodeURIComponent(JSON.stringify(key)));
}

function decodeKey(cursor: string): unknown[] | null {
  try {
    const v: unknown = JSON.parse(decodeURIComponent(atob(cursor)));
    return Array.isArray(v) ? v : null;
  } catch {
    return null;
  }
}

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
  /** 正在运行任务的资源类（fetch 以外的任务每类一次一个） */
  private runners = new Set<ResourceClass>();
  private disposed = false;
  private timers = new Set<ReturnType<typeof setTimeout>>();

  readonly terms = new TermStore();
  private batches = new Map<string, BatchRow>();
  private issues = new IssueStore((t) => this.newUlid(t));
  /** M3：profile、数据集、构建、产物、修补与导出 */
  readonly datasets: DatasetStore;
  /** 有尚未推送的问题变化（同一写操作或同一批任务只推送一条 issues.changed） */
  private issuesDirty = false;
  private proposalsById = new Map<string, ProposalRow>();
  private autofill: AutofillSettings = { tags: WD14, rating: WD14, nl: null, items: null };
  private nlGate: NlGateSettings = {
    min_chars: 40,
    max_chars: 4000,
    max_unaligned_ratio: 0.25,
    min_reference_coverage: 0.5,
  };
  private runtime: InferenceRuntime;
  private models: Model[];
  /** 模型文件本身的问题（与运行库无关）；运行库变为可用后据此恢复模型状态 */
  private fileProblems = new Map<string, ModelProblem>();
  /** 托管目录中的运行库（自动获取安装的） */
  private managedRuntime: "none" | "installed" | "damaged" = "none";
  private fetchStepMs: number;
  private fetchFailures = new Map<string, FetchFailure>();
  private runningFetches = 0;
  readonly modelsDir = "/srv/descrit/data/models";
  readonly managedRuntimePath =
    "/srv/descrit/data/runtime/managed/onnxruntime-1.32.0-cpu/libonnxruntime.so";
  /** 测试用：带 remove 条目的提议所在的资源 */
  removeFixtureAssetId: string | null = null;
  /** M4：LLM 提供方、区域提供方与凭据 */
  readonly remote: RemoteStore;
  /** M4：远程提供方接口的模拟耗时 */
  readonly remoteDelayMs: number;
  private annotateFailure: AnnotateFailure | null = null;
  /** M4b：提示词预设 */
  readonly prompts: PromptStore;
  /** M4b：标注任务的调用记录（每个资源每一步最近一次） */
  readonly calls = new CallStore();

  constructor(opts: MockDbOptions) {
    const seed = opts.seed ?? 20261125;
    this.random = rng(seed);
    this.remote = this.createRemote();
    if (opts.seedRemote) this.remote.seed();
    this.prompts = new PromptStore(
      () => this.emit({ type: "prompts.changed" }),
      (time) => this.newUlid(time),
    );
    // 预置的 id 用独立的随机数，不改变其余合成数据的随机序列
    if (opts.seedPrompts ?? true) this.prompts.seed(Date.now(), rng(seed ^ 0x5eed));
    this.remoteDelayMs = opts.remoteDelayMs ?? 0;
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
    this.runtime = this.initialRuntime(opts.modelRuntime ?? "available");
    if (opts.modelRuntime === "managed") this.managedRuntime = "installed";
    this.models = (opts.seedModels ?? true) ? this.initialModels() : [];
    for (const id of opts.damagedModels ?? []) this.markDamaged(id);
    this.fetchStepMs = opts.fetchStepMs ?? this.itemDelayMs * 10;
    for (const [id, code] of Object.entries(opts.fetchFailures ?? {})) {
      this.fetchFailures.set(id, code);
    }
    this.terms.now = () => Date.now();
    this.terms.countAssets = (names) => this.countAssetsWithAny(names);
    this.datasets = new DatasetStore({
      mode: this.meta.mode,
      terms: this.terms,
      issues: this.issues,
      now: () => Date.now(),
      newUlid: (time) => this.newUlid(time),
      emit: (e) => this.emit(e),
      markIssues: () => {
        this.issuesDirty = true;
      },
      flushIssues: () => this.flushIssues(),
      asset: (id) => {
        const row = this.byId.get(id);
        return row && !row.deleted ? this.hostAsset(row) : null;
      },
      expand: (sel) => this.expand(sel).map((r) => this.hostAsset(r)),
      createJob: (kind, subject, items, _ref) => this.createDatasetJob(kind, subject, items),
      job: (id) => this.jobs.get(id)?.job ?? null,
    });
    this.registerModelVocabularies(now);
    this.seedReferenceVocabularies(now, opts.referenceTermCount ?? 3000);
    if (opts.extraTermCount) this.seedExtraTerms(opts.extraTermCount);
    this.generateAssets(opts.assetCount, opts.trashedCount ?? Math.min(58, opts.assetCount), now);
    if (opts.seedBaselines ?? true) this.seedBaselines(now);
    this.seedVocabularyFixtures();
    // 与导入、模型登记之后相同：unknown 的词条在已启用的参考词库中有具体分类时改为该分类
    this.terms.completeUnknown();
    if (opts.seedBatches) this.seedBatches(now);
    this.syncAllIssues(now);
    if (opts.historicalIssues) {
      this.issues.seedHistory(
        opts.historicalIssues,
        this.rows.slice(0, 500).map((r) => r.id),
        now - 3600_000,
      );
    }
    this.issuesDirty = false;
    if (opts.seedCollections ?? true) this.seedCollections(now);
    if (opts.seedJobs ?? true) this.seedJobs(now);
    if (opts.seedDatasets) this.seedDatasets();
    this.issuesDirty = false;
    if (opts.seedRunningJob) this.seedRunningJob();
  }

  /** 远程提供方的事件；used_by 随 autofill 计算 */
  private createRemote(): RemoteStore {
    return new RemoteStore(
      (type) => this.emit({ type }),
      () => ({ nl: this.autofill.nl, items: this.autofill.items }),
    );
  }

  private hostAsset(row: AssetRow): HostAsset {
    return {
      id: row.id,
      title: row.title,
      mime: row.mime,
      status: row.status,
      revision: row.baseline.revision,
      state: row.baseline.state,
      content: row.baseline.content,
      contentKey: row.baseline.key,
    };
  }

  /** M3 的预置数据：1 000 个 verified / sampled 资源的数据集（含一个已完成的构建）与一个角色 LoRA 数据集 */
  private seedDatasets() {
    const active = this.rows.filter((r) => !r.deleted && r.status === "active");
    const verified = active
      .filter((r) => r.baseline.state === "verified" || r.baseline.state === "sampled")
      .slice(0, 1000)
      .map((r) => r.id);
    const chara = active.filter((r) => r.baseline.content.tags.includes("chara_8_(vale)"));
    const lora = [
      ...chara,
      ...active.filter((r) => r.baseline.state === "verified" && !chara.includes(r)).slice(0, 150),
    ].map((r) => r.id);
    this.datasets.seed({
      verifiedIds: verified,
      loraIds: lora,
      entityId: this.terms.entityIdByName("Chara 8"),
    });
  }

  private createDatasetJob(
    kind: "compile" | "export",
    subject: string,
    list: readonly { label: string; assetId: string }[],
  ): Job {
    const job = this.baseJob(kind, subject, Date.now());
    const items: JobItem[] = list.map((it, i) => ({
      item_key: String(i),
      label: it.label,
      status: "pending",
      error: null,
      asset_id: it.assetId,
    }));
    const work: WorkItem[] = list.map((it, i) => ({
      kind: "dataset",
      key: String(i),
      assetId: it.assetId,
    }));
    job.progress.total = items.length;
    const row = this.putJob(job, items, work, null);
    this.enqueue(row);
    return row.job;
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
      baseline: newBaseline(),
      proposals: null,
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
      // 与新建的导入任务相同为 cpu 类（排队位置按资源类分别计算，重试时排在同类的运行中任务之后）
      Object.assign(job, {
        status: "done",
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
      annotate: null,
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
      review_state: row.baseline.state,
      protected: row.baseline.protected,
      revision: row.baseline.revision,
      rating: row.baseline.content.rating,
      tag_count: row.baseline.content.tags.length,
      tags_preview: row.baseline.content.tags.slice(0, 8),
      pending_proposals: this.pendingCount(row),
      issue_count: this.issueCount(row),
    };
  }

  private pendingCount(row: AssetRow): number {
    if (!row.proposals) return 0;
    let n = 0;
    for (const p of row.proposals) if (p.status === "pending") n += 1;
    return n;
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
      const set = new Set(filter.review_states);
      checks.push((row) => set.has(row.baseline.state));
    }
    if (filter.protected !== undefined) {
      const want = filter.protected;
      checks.push((row) => (row.baseline.state === "draft" && row.baseline.protected) === want);
    }
    if (filter.ratings && filter.ratings.length > 0) {
      const set = new Set<Rating>(filter.ratings);
      checks.push(
        (row) => row.baseline.content.rating !== null && set.has(row.baseline.content.rating),
      );
    }
    if (filter.has_pending_proposals !== undefined) {
      const want = filter.has_pending_proposals;
      checks.push((row) => this.pendingCount(row) > 0 === want);
    }
    if (filter.has_issues !== undefined) {
      const want = filter.has_issues;
      checks.push((row) => this.issueCount(row) > 0 === want);
    }
    if (filter.review_batch !== undefined) {
      const rb = filter.review_batch;
      const batch = this.batches.get(rb.batch_id);
      if (!batch) return () => false;
      const verdicts = rb.verdicts && rb.verdicts.length > 0 ? new Set(rb.verdicts) : null;
      checks.push((row) => {
        const m = batch.byAsset.get(row.id);
        // 已清除的成员不算，清除后再导入的同一文件也不算
        if (!m || m.purged) return false;
        if (rb.sampled !== undefined && m.sampled !== rb.sampled) return false;
        if (verdicts && !(m.sampled && m.verdict !== null && verdicts.has(m.verdict))) return false;
        return true;
      });
    }
    if (filter.dataset_id !== undefined) {
      const members = this.datasets.membersOf(filter.dataset_id);
      if (!members) return () => false;
      checks.push((row) => members.has(row.id));
    }
    const has = (want: boolean | undefined, f: (c: BaselineContent) => boolean) => {
      if (want !== undefined) checks.push((row) => f(row.baseline.content) === want);
    };
    has(filter.has_tags, (c) => c.tags.length > 0);
    has(filter.has_nl, (c) => c.nl !== null);
    has(filter.has_items, (c) => c.items.length > 0);
    has(filter.has_rating, (c) => c.rating !== null);
    for (const name of filter.tags_include ?? []) {
      const names = this.terms.expand(name);
      if (!names) return () => false;
      checks.push((row) => row.baseline.content.tags.some((t) => names.has(t)));
    }
    const excluded: Set<string>[] = [];
    for (const name of filter.tags_exclude ?? []) {
      const names = this.terms.expand(name);
      if (names) excluded.push(names);
    }
    if (excluded.length > 0) {
      checks.push((row) => !row.baseline.content.tags.some((t) => excluded.some((s) => s.has(t))));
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
    // 数据集成员的变化不经过 version：按成员的版本区分（AssetFilter.dataset_id）
    const key = JSON.stringify([filter, sort, this.datasets.version]);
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
    this.checkFilter(q.filter);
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
    let draftProtected = 0;
    let pending = 0;
    let withIssues = 0;
    const by: LibraryStats["by_review_state"] = {
      empty: 0,
      draft: 0,
      derived: 0,
      sampled: 0,
      verified: 0,
    };
    for (const r of this.rows) {
      if (r.deleted) continue;
      if (r.status !== "active") {
        trashed += 1;
        continue;
      }
      active += 1;
      by[r.baseline.state] += 1;
      if (r.baseline.state === "draft" && r.baseline.protected) draftProtected += 1;
      if (this.pendingCount(r) > 0) pending += 1;
      if (this.issueCount(r) > 0) withIssues += 1;
    }
    const stats: LibraryStats = {
      active,
      trashed,
      by_review_state: by,
      draft_protected: draftProtected,
      with_issues: withIssues,
      with_pending_proposals: pending,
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
    this.checkFilter(selection.filter);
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
      this.emitMemberStatusChanged(changed);
      this.syncAssetIssues(changed.map((id) => this.byId.get(id) as AssetRow));
      this.flushIssues();
      this.datasets.onStatusChanged(changed);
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
      this.emitMemberStatusChanged(changed);
      this.syncAssetIssues(changed.map((id) => this.byId.get(id) as AssetRow));
      this.flushIssues();
      this.datasets.onStatusChanged(changed);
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
    // 提示词预设已被删除：重试的结果不会改变（契约 Job.retryable）
    if (j.job.status === "failed") return j.job.error?.code !== "prompt_not_found";
    // 被取消的 compile、export 与 annotate 任务可以重试：继续处理剩余的项（契约 Job.retryable）
    if (
      j.job.status === "cancelled" &&
      (j.job.kind === "compile" || j.job.kind === "export" || j.job.kind === "annotate")
    ) {
      return true;
    }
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

  /**
   * 某个资源类中参与排队的任务（按排队位置）。各资源类有各自的并发槽位，分别排队；
   * 未 finish 的上传会话为 queued 但不参与排队（queue_position 为 null）
   */
  private queuedIn(cls: ResourceClass): JobRow[] {
    return [...this.jobs.values()]
      .filter(
        (j) =>
          j.job.resource_class === cls &&
          j.job.status === "queued" &&
          j.job.queue_position !== null,
      )
      .sort((a, b) => (a.job.queue_position ?? 0) - (b.job.queue_position ?? 0));
  }

  /** 重新编号排队位置；不给资源类时每一类都重新编号 */
  private renumberQueue(cls?: ResourceClass) {
    const classes = cls ? [cls] : new Set([...this.jobs.values()].map((j) => j.job.resource_class));
    for (const c of classes) {
      this.queuedIn(c).forEach((j, i) => {
        if (j.job.queue_position !== i + 1) {
          j.job.queue_position = i + 1;
          this.emitJob(j, true);
        }
      });
    }
  }

  /** 排到所属资源类的队尾 */
  private enqueue(j: JobRow) {
    const queued = this.queuedIn(j.job.resource_class);
    j.job.status = "queued";
    j.job.queue_position = Math.max(0, ...queued.map((x) => x.job.queue_position ?? 0)) + 1;
    j.job.finished_at = null;
    j.job.eta_seconds = null;
    this.emitJob(j, true);
    if (j.job.kind === "fetch") this.kickFetch();
    else this.kick();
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
    } else if (j.job.kind === "annotate") {
      const a = j.annotate;
      j.job.result = {
        kind: "annotate",
        auto_filled: a?.autoFilled ?? 0,
        proposed: a?.proposed ?? 0,
        unchanged: a?.unchanged ?? 0,
        failed: j.job.progress.failed,
        new_terms: a?.newTerms ?? 0,
      };
    } else if (j.job.kind === "term_unify") {
      this.syncTermIssues();
      this.flushIssues();
      j.job.result = {
        kind: "term_unify",
        rewritten: j.unify?.rewritten ?? 0,
        skipped: j.unify?.skipped ?? 0,
      };
    } else if (j.job.kind === "trash_purge") {
      // 清空回收站减少了词条的 usage：unknown_terms 随之解决，推 issues.changed
      this.syncTermIssues();
      this.flushIssues();
      this.datasets.flush();
      j.job.result = { kind: "trash_purge", purged: j.job.progress.done };
    } else if (j.job.kind === "compile" || j.job.kind === "export") {
      j.job.result = this.datasets.finishJob(j.job, status);
    } else if (j.job.kind === "fetch") {
      // 结果在安装之后写入（runFetch）；失败与取消没有结果
    } else {
      this.finishBatchJob(j);
    }
    this.emitJob(j, true);
    this.renumberQueue(j.job.resource_class);
  }

  cancelJob(id: string): Job {
    const j = this.requireJob(id);
    // 抽检任务执行批次已经做出的决定，不能取消（63e3fe3）
    if (j.job.kind === "review_promote" || j.job.kind === "review_revoke") {
      throw new MockHttpError(409, "conflict", "review jobs cannot be cancelled");
    }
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
    if (j.job.kind === "fetch") {
      // fetch 任务按字节计数，failed 与 skipped 恒为 0；取消时删除已下载的部分（不可重试）
      if (j.job.status === "queued") {
        for (const it of j.items) if (it.status === "pending") it.status = "skipped";
        this.finishJob(j, "cancelled");
      } else {
        j.cancelRequested = true;
        j.fetch?.wake?.();
      }
      return this.snap(j);
    }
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
    if (j.job.kind === "fetch" && j.fetch) {
      // 清单项已是 installed 或 present，或已有另一个 fetch 任务：409；否则从已下载的部分续传
      const state = this.scannedState(j.fetch.entry);
      const other = this.activeFetch(j.fetch.entry.item.item_id);
      if (other) {
        throw new MockHttpError(409, "conflict", "another fetch job is running", {
          job_id: other.job.job_id,
        });
      }
      if (state === "installed" || state === "present") {
        throw new MockHttpError(409, "conflict", `item is ${state}`, { state });
      }
      for (const it of j.items) {
        if (it.status === "failed") {
          it.status = "pending";
          it.error = null;
        }
      }
      j.job.error = null;
      j.job.first_item_error = null;
      j.job.result = null;
      j.job.started_at = null;
      j.cancelRequested = false;
      this.enqueue(j);
      return this.snap(j);
    }
    // 编译运行或导出记录已被删除（删除了构建、目标或数据集）：409（0e865cf）
    if (
      (j.job.kind === "compile" || j.job.kind === "export") &&
      !this.datasets.jobSubjectExists(j.job.job_id)
    ) {
      throw new MockHttpError(409, "conflict", "run or export record deleted");
    }
    if (j.job.kind === "annotate") {
      // 标注：已完成的项不重做；跳过的项与可重试的失败项重新处理，提供方的配置在开始时重新读取
      for (const it of j.items) {
        if (it.status === "skipped") {
          it.status = "pending";
          j.job.progress.skipped -= 1;
        } else if (it.status === "failed" && isRetryableItem(it)) {
          it.status = "pending";
          it.error = null;
          j.job.progress.failed -= 1;
        }
      }
      j.job.error = null;
      j.job.first_item_error = j.items.find((it) => it.status === "failed")?.error ?? null;
      j.job.result = null;
    } else if (j.job.status === "failed") {
      for (const it of j.items) it.status = "pending";
      j.job.progress = { done: 0, failed: 0, skipped: 0, total: j.items.length || null };
      // 整个任务重新执行；路径仍不可读时会再次失败
      j.failWith = j.job.error;
      j.job.error = null;
      j.job.first_item_error = null;
      j.job.result = null;
      j.added = 0;
    } else if (
      j.job.status === "cancelled" &&
      (j.job.kind === "compile" || j.job.kind === "export")
    ) {
      // 被取消的编译与导出：跳过的项重新置为 pending，运行或导出记录回到 queued
      for (const it of j.items) {
        if (it.status === "skipped") {
          it.status = "pending";
          j.job.progress.skipped -= 1;
        }
      }
      j.job.result = null;
      this.datasets.requeued(j.job);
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

  /** 推进任务队列（fetch 以外）：每个资源类一次运行一个任务 */
  private kick() {
    if (this.disposed) return;
    const classes = new Set(
      [...this.jobs.values()]
        .filter((j) => j.job.kind !== "fetch" && j.job.status === "queued")
        .map((j) => j.job.resource_class),
    );
    for (const cls of classes) {
      if (this.runners.has(cls)) continue;
      const next = this.queuedIn(cls).find((j) => j.job.kind !== "fetch");
      if (!next) continue;
      this.runners.add(cls);
      // 与后端一致：空闲时立即开始执行（run 在第一个 await 之前就把任务置为 running），
      // 因此创建、重试任务的响应可能已经是 running；任务很小时实时事件甚至可能先于响应报告结束
      void this.run(next);
    }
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
      this.renumberQueue(j.job.resource_class);
      if (j.failWith) {
        await this.sleep(this.itemDelayMs * 5);
        j.job.error = j.failWith;
        this.finishJob(j, "failed");
        return;
      }
      if (j.annotate) {
        const error = this.prepareAnnotate(j.annotate) ?? this.tripBreaker(j);
        if (error) {
          if (j.annotate.remote) await this.sleep(this.remoteDelayMs);
          j.job.error = error;
          this.finishJob(j, "failed");
          return;
        }
      }
      const changedIds: string[] = [];
      let lastFlush = Date.now();
      // M3 的编译与导出：每 50 项才等待一次（浏览器中 10 万项的任务也能在几十秒内完成）
      const batched = j.job.kind === "compile" || j.job.kind === "export";
      let handledHere = 0;
      for (const item of j.items) {
        if (this.disposed) return;
        if (item.status !== "pending") continue;
        if (j.cancelRequested) break;
        if (!batched || handledHere % 50 === 0) await this.sleep(this.itemDelayMs);
        // 远程标注：每项等待一次请求的时间
        if (j.annotate?.remote) await this.sleep(this.remoteDelayMs);
        handledHere += 1;
        await this.processItem(j, item, changedIds);
        if (batched && Date.now() - lastFlush > 1000) {
          this.datasets.flush();
          lastFlush = Date.now();
        }
        const handled = p.done + p.failed + p.skipped;
        const elapsed = (Date.now() - (j.runStartedAt ?? Date.now())) / 1000;
        const rate = (handled - j.handledAtRunStart) / Math.max(elapsed, 0.001);
        j.job.eta_seconds =
          p.total !== null && rate > 0 ? Math.max(0, (p.total - handled) / rate) : null;
        this.emitJob(j, false);
        if (changedIds.length > 0 && Date.now() - lastFlush > 1000) {
          this.flushAnnotate(j);
          this.flushJobEvents(j);
          this.changed(changedIds.splice(0));
          lastFlush = Date.now();
        }
      }
      if (j.job.kind === "trash_purge") this.rows = this.rows.filter((r) => !r.deleted);
      this.flushAnnotate(j);
      this.flushJobEvents(j);
      if (changedIds.length > 0 || j.job.kind === "trash_purge") {
        this.changed(j.job.kind === "trash_purge" ? null : changedIds);
        if (j.collectionId || j.job.kind === "trash_purge")
          this.emit({ type: "collections.changed" });
      }
      // 标注之后智能集合的计数可能变化
      if (j.annotate) this.emit({ type: "collections.changed" });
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
      this.runners.delete(j.job.resource_class);
      this.kick();
    }
  }

  private failItem(j: JobRow, item: JobItem, code: ErrorCode, message: string, provider?: string) {
    const error: JobError =
      provider === undefined ? { code, message } : { code, message, provider };
    item.status = "failed";
    item.error = error;
    j.job.progress.failed += 1;
    if (!j.job.first_item_error) j.job.first_item_error = error;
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
    if (work.kind === "annotate") {
      this.annotateItem(j, item, work.assetId, changed);
      return;
    }
    if (work.kind === "unify") {
      this.unifyItem(j, item, work.assetId, changed);
      return;
    }
    if (work.kind === "batch") {
      this.batchItem(j, item, work.assetId, changed);
      return;
    }
    if (work.kind === "dataset") {
      const st = this.datasets.processItem(j.job, work.assetId);
      item.status = st;
      if (st === "done") j.job.progress.done += 1;
      else j.job.progress.skipped += 1;
      return;
    }
    if (work.kind === "purge") {
      const row = this.byId.get(work.assetId);
      if (row && row.status === "trashed") {
        // sampled 的资源被清除：使它升级的批次的 still_sampled 变化（cfe5ae7）
        if (row.baseline.state === "sampled" && row.baseline.sampledBy) {
          j.pending ??= { baseline: new Map(), batches: new Set() };
          j.pending.batches.add(row.baseline.sampledBy);
        }
        // 它在各批次中的成员行标为已清除（19ec86a）：同一文件再导入时不继承成员关系
        for (const batch of this.batches.values()) {
          const m = batch.byAsset.get(row.id);
          if (m && !m.purged) {
            m.purged = true;
            j.pending ??= { baseline: new Map(), batches: new Set() };
            j.pending.batches.add(batch.id);
          }
        }
        row.deleted = true;
        this.byId.delete(row.id);
        for (const c of this.collections.values()) c.members.delete(row.id);
        // 从数据集成员中移除；被快照引用的条目标为已清除
        this.datasets.onPurged(row.id);
        // 清空回收站同时删除基准、修订与提议，并减少词条的 usage
        this.terms.adjustUsage(row.baseline.content.tags, []);
        for (const p of row.proposals ?? []) this.proposalsById.delete(p.id);
        row.proposals = null;
        this.calls.deleteAsset(row.id);
        this.issues.deleteSubject("pending_proposals", row.id);
        this.issuesDirty = true;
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
      baseline: newBaseline(),
      proposals: null,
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

  // ---------- M2a · 合成数据 ----------

  private initialRuntime(state: "available" | "runtime_missing" | "managed"): InferenceRuntime {
    if (state === "managed") return this.managedRuntimeInfo();
    return state === "available"
      ? {
          status: "available",
          problem: null,
          version: "1.22.0",
          library_path: "/srv/descrit/data/runtime/libonnxruntime.so",
          origin: "data_dir",
          verified: false,
          execution_providers: ["cpu"],
          active: "cpu",
        }
      : {
          status: "unavailable",
          problem: "runtime_missing",
          version: null,
          library_path: null,
          origin: null,
          verified: false,
          execution_providers: [],
          active: null,
        };
  }

  private managedRuntimeInfo(): InferenceRuntime {
    return {
      status: "available",
      problem: null,
      version: RUNTIME_VERSION,
      library_path: this.managedRuntimePath,
      origin: "managed",
      verified: true,
      execution_providers: ["cpu"],
      active: "cpu",
    };
  }

  private makeModel(id: string, name: string, manifest: Model["manifest"]): Model {
    const ok = this.runtime.status === "available";
    return {
      model_id: id,
      name,
      task: "tagger",
      provider: WD14,
      status: ok ? "available" : "unavailable",
      problem: ok ? null : "runtime_missing",
      manifest,
      path: `${this.modelsDir}/${id}`,
      sha256: null,
      input_size: null,
      tag_count: TAG_TABLE.length,
      thresholds: { general: 0.35, character: 0.85 },
      reference_vocabulary_id: null,
      loaded: false,
      license: manifest === "file" ? "apache-2.0" : null,
      source_url: manifest === "file" ? `https://huggingface.co/SmilingWolf/${id}` : null,
    };
  }

  private initialModels(): Model[] {
    this.fileProblems.set("wd-eva02-large-tagger-v3", "files_missing");
    const models = [
      {
        ...this.makeModel("wd-eva02-large-tagger-v3", "wd-eva02-large-tagger-v3", "inferred"),
        tag_count: null,
      },
      this.makeModel("wd-swinv2-tagger-v3", "WD SwinV2 Tagger v3", "file"),
      this.makeModel("wd-vit-tagger-v3", "wd-vit-tagger-v3", "inferred"),
    ];
    for (const m of models) this.applyModelStatus(m);
    return models;
  }

  /** 模型状态：运行库不可用时 runtime_missing，否则为文件本身的问题 */
  private applyModelStatus(m: Model) {
    const fileProblem = this.fileProblems.get(m.model_id) ?? null;
    const runtimeOk = this.runtime.status === "available";
    m.problem = runtimeOk ? fileProblem : "runtime_missing";
    m.status = m.problem === null ? "available" : "unavailable";
  }

  /** 按清单安装过、但模型文件的 sha256 与 manifest 不符（清单状态 damaged） */
  private markDamaged(id: string) {
    const entry = catalogEntry(id);
    // 托管目录中的运行库校验不符；用户放置的运行库（若有）照常可用
    if (entry?.item.kind === "runtime") {
      this.managedRuntime = "damaged";
      return;
    }
    if (entry?.item.kind !== "model") return;
    let m = this.models.find((x) => x.model_id === id);
    if (!m) {
      m = this.makeModel(id, entry.item.name, "file");
      this.models.push(m);
    }
    m.manifest = "file";
    m.license = entry.item.license;
    m.source_url = entry.item.homepage;
    this.fileProblems.set(id, "checksum_mismatch");
    this.applyModelStatus(m);
  }

  /** 合成基准（比例同 `dev-seed --baselines`）：70% 有基准，draft 40%（八分之一 protected）、verified 30%；10% 有待审提议 */
  private seedBaselines(now: number) {
    const generals = VOCAB_SEEDS.filter(
      (s) => s.category === "general" && !s.traits?.includes("verbatim") && s.name !== "1girl",
    ).map((s) => s.name);
    const pick = (cat: TermCategory) =>
      VOCAB_SEEDS.filter((s) => s.category === cat).map((s) => s.name);
    const characters = pick("character");
    const copyrights = pick("copyright");
    const artists = pick("artist");
    const metas = pick("meta");
    const kaomoji = VOCAB_SEEDS.filter((s) => s.traits?.includes("verbatim")).map((s) => s.name);
    const sentences = [
      "A girl with long silver hair and red eyes stands in the rain on a city street at night.",
      "A woman in a red dress is holding an umbrella under the neon lights.",
      "The street is wet and the puddles reflect the lamps of the shops.",
      "She is looking at the viewer with a small smile while the rain falls behind her.",
    ];
    for (const row of this.rows) {
      const r = rng((row.seed ^ 0xba5e) >>> 0);
      const p = r();
      if (p < 0.3) continue;
      const state: ReviewState = p < 0.7 ? "draft" : "verified";
      const prot = state === "draft" && r() < 1 / 8;
      const tags: string[] = [];
      const add = (name: string | undefined) => {
        if (name && !tags.includes(name)) tags.push(name);
      };
      if (r() < 0.5) add("1girl");
      if (r() < 0.2) add(characters[Math.floor(r() * characters.length)]);
      if (r() < 0.12) add(copyrights[Math.floor(r() * copyrights.length)]);
      if (r() < 0.08) add(artists[Math.floor(r() * artists.length)]);
      const n = 3 + Math.floor(r() * 12);
      for (let k = 0; k < 40 && tags.length < n; k++) {
        add(generals[Math.floor(generals.length * r() ** 3)]);
      }
      if (r() < 0.25) add(metas[Math.floor(r() * metas.length)]);
      if (r() < 0.04) add(kaomoji[Math.floor(r() * kaomoji.length)]);
      if (r() < 0.03) {
        add("rain_veil");
        // 不在任何已启用参考词库中的词条（my-tags 未启用）：保持 unknown，作为 unknown_terms 问题的 fixture
        if (tags.length % 2 === 0) add("lamp_halo");
      }
      const pr = r();
      const rating: Rating =
        pr < 0.6 ? "general" : pr < 0.85 ? "sensitive" : pr < 0.95 ? "questionable" : "explicit";
      const nlPick = r();
      const nl =
        nlPick < 0.35
          ? (sentences[Math.floor(r() * sentences.length)] ?? null)
          : nlPick < 0.37
            ? "一个女孩站在雨夜的街道上。"
            : null;
      const items: BaselineContent["items"] = [];
      if (r() < 0.35) {
        const hw = row.width / 2;
        const hh = row.height / 2;
        const w = row.width * (0.25 + r() * 0.3);
        const h = row.height * (0.35 + r() * 0.4);
        const x0 = -hw + r() * (row.width - w);
        const y0 = -hh + r() * (row.height - h);
        const round = (v: number) => Math.round(v * 100) / 100;
        items.push({
          id: "it_1",
          label: "object",
          text: "Girl in a red dress.",
          content: null,
          bbox: [round(y0), round(x0), round(y0 + h), round(x0 + w)],
          terms: tags.slice(0, Math.min(3, tags.length)),
        });
        if (r() < 0.4) {
          items.push({
            id: "it_2",
            label: "watermark",
            text: "Signature, lower right.",
            content: row.seed % 2 === 0 ? "@mira_draws" : null,
            bbox: [round(hh * 0.8), round(hw * 0.6), round(hh * 0.95), round(hw * 0.95)],
            terms: [],
          });
        }
      }
      const nl_links = surfaceLinks(nl, tags, items);
      const content: BaselineContent = { tags, nl, nl_links, rating, items };
      const revision = state === "draft" ? (prot ? 2 : 1) : r() < 0.3 ? 3 : 2;
      row.baseline = {
        revision,
        state,
        protected: prot,
        content,
        key: canonical(content),
        updatedAt: Math.min(now, row.importedAt + revision * 3600_000),
        history: null,
      };
      for (const t of tags) this.terms.bump(t, 1);
    }
    const thresholds = { general: 0.35, character: 0.85 };
    const pv = this.providerVersion("wd-vit-tagger-v3");
    const ph = paramsHash(thresholds.general, thresholds.character);
    for (const row of this.rows) {
      const r = rng((row.seed ^ 0x9909) >>> 0);
      if (r() >= 0.1) continue;
      const out = taggerOutput(row.seed);
      const at = Math.min(now, row.importedAt + 2 * 3600_000);
      this.propose(row, "tags", out, thresholds, pv, ph, at);
      if (r() < 0.5) this.propose(row, "rating", out, thresholds, pv, ph, at);
    }
    this.seedRemoveFixture(now);
  }

  /** 带 remove 条目的提议（契约允许；WD14 不产生），用于显示测试 */
  private seedRemoveFixture(now: number) {
    const row = this.rows.find((r) => r.status === "active" && r.baseline.content.tags.length >= 2);
    if (!row) return;
    const victim = row.baseline.content.tags[row.baseline.content.tags.length - 1] ?? "";
    const p: ProposalRow = {
      id: this.newUlid(now),
      assetId: row.id,
      kind: "tags",
      provider: "plugin:demo-tagger",
      providerVersion: "demo-tagger@0.1.0",
      paramsHash: "",
      status: "pending",
      baseRevision: row.baseline.revision,
      entries: [
        {
          key: "add:wet_pavement_glow",
          op: "add",
          tag: "wet_pavement_glow",
          confidence: 0.64,
          resolution: "open",
        },
        {
          key: `remove:${victim}`,
          op: "remove",
          tag: victim,
          confidence: 0.12,
          resolution: "open",
        },
      ],
      scores: null,
      createdAt: now,
    };
    this.addProposal(row, p);
    this.removeFixtureAssetId = row.id;
  }

  // ---------- M2b · 参考词库的 fixture 与模型登记 ----------

  /** 模型的标签表登记为参考词库：默认启用、booru 预设，rating 行不登记 */
  private registerModelVocabularies(now: number) {
    for (const m of this.models) {
      if (m.tag_count === null || m.reference_vocabulary_id) continue;
      const entries: RefEntry[] = TAG_TABLE.map((t) => ({
        name: t.name,
        source: t.category === "character" ? "4" : "0",
        count: null,
      }));
      const v = this.terms.refs.add({
        id: this.newUlid(now - 30 * 86400_000),
        name: m.name,
        origin: { kind: "model", model_id: m.model_id, file_name: null, format: null },
        preset: "booru",
        entries,
        verbatim: TAG_TABLE.filter((t) => t.verbatim).map((t) => t.name),
        at: now - 30 * 86400_000,
      });
      m.reference_vocabulary_id = v.id;
    }
  }

  /** 两个导入的参考词库：图站导出的 CSV（数字来源分类与次数）与每行一个名称的列表 */
  private seedReferenceVocabularies(now: number, count: number) {
    const SOURCE: Partial<Record<TermCategory, string>> = {
      general: "0",
      artist: "1",
      copyright: "3",
      character: "4",
      meta: "5",
    };
    const entries: RefEntry[] = [];
    const taken = new Set<string>();
    let rank = 0;
    const push = (name: string, source: string) => {
      if (taken.has(name)) return;
      taken.add(name);
      entries.push({ name, source, count: Math.max(1, Math.round(2_000_000 / (rank + 8) ** 1.1)) });
      rank += 1;
    };
    for (const sd of VOCAB_SEEDS) {
      const source = SOURCE[sd.category];
      if (source && !sd.traits?.includes("verbatim") && sd.name !== "school uniform") {
        push(sd.name, source);
      }
    }
    for (const r of ["general", "sensitive", "questionable", "explicit"]) push(r, "9");
    for (const n of TAG_TABLE) push(n.name, n.category === "character" ? "4" : "0");
    for (const n of syntheticReferenceNames(Math.max(0, count - entries.length), taken))
      push(n, "0");
    this.terms.refs.add({
      id: this.newUlid(now - 20 * 86400_000),
      name: "danbooru-2024",
      origin: { kind: "file", model_id: null, file_name: "danbooru_2024.csv", format: "csv" },
      preset: "booru",
      entries,
      note: null,
      at: now - 20 * 86400_000,
    });
    const lines = [
      "lamp_halo",
      "rain_veil",
      "neon_reflection",
      "wet_asphalt",
      "light_trail",
      "bokeh",
      "film_grain",
      "lens_flare",
    ];
    this.terms.refs.add({
      id: this.newUlid(now - 10 * 86400_000),
      name: "my-tags",
      origin: { kind: "file", model_id: null, file_name: "my-tags.txt", format: "lines" },
      enabled: false,
      preset: "booru",
      entries: lines.map((name) => ({ name, source: "", count: null })),
      note: null,
      at: now - 10 * 86400_000,
    });
  }

  /** 词表浏览的性能测量：另外合成资源库词条（不出现在基准中） */
  private seedExtraTerms(n: number) {
    const taken = new Set([...this.terms.all()].map((r) => r.name));
    for (const name of syntheticReferenceNames(n, taken)) {
      this.terms.seed(`x_${name}`, "general");
    }
  }

  /**
   * 等价、弃用与实体的 fixture：school_uniform 与 school uniform 及 danbooru 的 school_uniform 等价
   * （可以统一）；long_hair 与 danbooru 的 long_hair 等价；Hair_Ornament 已弃用并替代为 hair_ornament，
   * close-up 已弃用没有替代；角色、作品与物件实体各一个
   */
  private seedVocabularyFixtures() {
    const t = this.terms;
    const danbooru = [...t.refs.vocabs.values()].find((v) => v.name === "danbooru-2024");
    const lib = (name: string) => t.byNameRow(name);
    const ref = (name: string) => danbooru?.byName.get(name);
    const a = lib("school_uniform");
    const b = lib("school uniform");
    const ra = ref("school_uniform");
    if (a && b && ra) {
      t.seedEquivalence([
        { kind: "library", termId: a.id },
        { kind: "library", termId: b.id },
        { kind: "reference", refId: ra.id },
      ]);
    }
    const lh = lib("long_hair");
    const rlh = ref("long_hair");
    if (lh && rlh) {
      t.seedEquivalence([
        { kind: "library", termId: lh.id },
        { kind: "reference", refId: rlh.id },
      ]);
    }
    const ho = lib("Hair_Ornament");
    const hor = lib("hair_ornament");
    if (ho && hor) t.patch(ho.id, { deprecated: true, replaced_by: hor.id });
    const cu = lib("close-up");
    if (cu) t.patch(cu.id, { deprecated: true });
    const chara = lib("chara_8_(vale)");
    const series = lib("series_15");
    const umbrella = lib("umbrella");
    const intrinsic = ["silver_hair", "red_eyes", "long_hair"]
      .map((n) => lib(n)?.id)
      .filter((x): x is number => x !== undefined);
    if (chara) {
      t.createEntity({
        kind: "character",
        name: "Chara 8",
        terms: [chara.id],
        intrinsics: intrinsic,
      });
    }
    if (series) t.createEntity({ kind: "copyright", name: "Series 15", terms: [series.id] });
    if (umbrella) {
      t.createEntity({ kind: "object", name: "Umbrella", terms: [umbrella.id], note: null });
    }
  }

  /** 含有任一词条的 active 资源数（实体的 asset_count） */
  private countAssetsWithAny(names: readonly string[]): number {
    if (names.length === 0) return 0;
    const set = new Set(names);
    let n = 0;
    for (const r of this.rows) {
      if (r.status === "active" && r.baseline.content.tags.some((x) => set.has(x))) n += 1;
    }
    return n;
  }

  /** 模型登记成的参考词库 */
  private modelVocab(modelId: string): string | null {
    return this.models.find((m) => m.model_id === modelId)?.reference_vocabulary_id ?? null;
  }

  /** 提议所属提供方的参考词库（provider_version 为 `<model_id>@<sha>`） */
  private proposalVocab(p: ProposalRow): string | null {
    return this.modelVocab(p.providerVersion.split("@")[0] ?? "");
  }

  private providerVersion(modelId: string): string {
    return `${modelId}@${(MODEL_SHA[modelId] ?? fakeSha256(hash32(modelId))).slice(0, 12)}`;
  }

  private addProposal(row: AssetRow, p: ProposalRow) {
    row.proposals = [...(row.proposals ?? []), p];
    this.proposalsById.set(p.id, p);
  }

  /** 筛选条件中 M2a 新增字段的校验（名称含逗号等时 400） */
  private checkFilter(filter: AssetFilter) {
    for (const key of ["tags_include", "tags_exclude"] as const) {
      const list = filter[key];
      if (list === undefined) continue;
      if (!Array.isArray(list) || list.length > 50)
        throw new MockHttpError(400, "invalid_request", key);
      list.forEach((n, i) => {
        checkTermName(n, `filter.${key}[${i}]`);
      });
    }
    if (filter.ratings?.some((r) => !RATING_ORDER.includes(r))) {
      throw new MockHttpError(400, "invalid_request", "ratings");
    }
  }

  // ---------- M2a · 基准 ----------

  private requireRow(id: string): AssetRow {
    const row = this.byId.get(id);
    if (!row || row.deleted) throw new MockHttpError(404, "not_found", "asset not found");
    return row;
  }

  /** 修订历史；合成的基准第一次读取时按种子生成 */
  private historyOf(row: AssetRow): RevisionRec[] {
    const b = row.baseline;
    if (b.history) return b.history;
    const at = (k: number) => Math.min(b.updatedAt ?? Date.now(), row.importedAt + k * 3600_000);
    const auto: BaselineContent = {
      tags: b.content.tags.slice(0, Math.max(1, b.content.tags.length - 1)),
      nl: null,
      nl_links: [],
      rating: b.content.rating,
      items: [],
    };
    const recs: RevisionRec[] = [
      {
        revision: 1,
        action: "auto_fill",
        actor: WD14,
        state: "draft",
        protected: false,
        proposalIds: [],
        content: b.revision === 1 ? b.content : auto,
        createdAt: at(1),
      },
    ];
    const human = (
      revision: number,
      action: RevisionAction,
      state: ReviewState,
      content: BaselineContent,
    ) =>
      recs.push({
        revision,
        action,
        actor: "human",
        state,
        protected: state === "draft",
        proposalIds: [],
        content,
        createdAt: at(revision),
      });
    if (b.revision === 2)
      human(2, b.state === "draft" ? "save_draft" : "verify", b.state, b.content);
    if (b.revision === 3) {
      human(2, "save_draft", "draft", cascadeLinks({ ...b.content, items: [] }));
      human(3, "verify", "verified", b.content);
    }
    b.history = recs;
    return recs;
  }

  private baselineOf(row: AssetRow): Baseline {
    const b = row.baseline;
    return {
      asset_id: row.id,
      revision: b.revision,
      review_state: b.state,
      protected: b.protected,
      reference_size: { width: row.width, height: row.height },
      content: structuredClone(b.content),
      terms: b.content.tags.map((name) => {
        const t = this.terms.resolveRow(name) ?? this.terms.ensureUnknown(name).row;
        return this.terms.brief(t);
      }),
      nl_language: b.content.nl === null ? null : nlVerdict(b.content.nl),
      updated_at: b.updatedAt === null ? null : isoSeconds(b.updatedAt),
      review_batch: this.baselineBatch(row),
    };
  }

  getBaseline(id: string): Baseline {
    return this.baselineOf(this.requireRow(id));
  }

  /** 人工提交：乐观锁、规范化与校验、状态表、空操作、提议的接受与拒绝 */
  commitBaseline(id: string, body: BaselineCommit): BaselineCommitResult {
    const row = this.requireRow(id);
    if (row.status === "trashed") throw new MockHttpError(409, "conflict", "asset is in trash");
    const action = (body as { action?: unknown }).action;
    if (
      action !== "verify" &&
      action !== "save_draft" &&
      action !== "revert" &&
      action !== "clear"
    ) {
      throw new MockHttpError(400, "invalid_request", "action", { path: "action" });
    }
    const expected = body.expected_revision;
    if (!Number.isInteger(expected) || expected < 0) {
      throw new MockHttpError(400, "invalid_request", "expected_revision", {
        path: "expected_revision",
      });
    }
    const b = row.baseline;
    if (expected !== b.revision) {
      throw new MockHttpError(409, "revision_conflict", "revision changed", {
        current_revision: b.revision,
      });
    }
    const size = { width: row.width, height: row.height };
    const history = this.historyOf(row);
    let content: BaselineContent;
    let rejects: ProposalRejection[] = [];
    let accepts: ProposalAcceptance[] = [];
    if (body.action === "verify" || body.action === "save_draft") {
      content = normalizeContent(body.content, this.terms, size);
      rejects = body.reject ?? [];
      if (!Array.isArray(rejects) || rejects.length > 100) {
        throw new MockHttpError(400, "invalid_request", "reject", { path: "reject" });
      }
      accepts = body.accept ?? [];
      if (!Array.isArray(accepts) || accepts.length > 100) {
        throw new MockHttpError(400, "invalid_request", "accept", { path: "accept" });
      }
    } else if (body.action === "revert") {
      const to = body.to_revision;
      const rec = Number.isInteger(to) && to >= 1 && to < b.revision ? history[to - 1] : undefined;
      if (!rec)
        throw new MockHttpError(400, "invalid_request", "to_revision", { path: "to_revision" });
      // 按当前词表重新规范化（别名可能已经变了）
      content = normalizeContent(rec.content, this.terms, size);
    } else {
      content = emptyContent();
    }
    // reject 的校验：提议属于该资源、key 存在、被拒绝的 open 条目不得被新内容满足
    const proposals = row.proposals ?? [];
    const rejectSets = new Map<ProposalRow, Set<string>>();
    rejects.forEach((rj, i) => {
      const p = proposals.find((x) => x.id === rj?.proposal_id);
      if (!p) {
        throw new MockHttpError(400, "invalid_request", "proposal", {
          path: `reject[${i}].proposal_id`,
        });
      }
      if (!Array.isArray(rj.keys) || rj.keys.length === 0) {
        throw new MockHttpError(400, "invalid_request", "keys", { path: `reject[${i}].keys` });
      }
      const set = rejectSets.get(p) ?? new Set<string>();
      for (const key of rj.keys) {
        const e = p.entries.find((x) => x.key === key);
        if (!e)
          throw new MockHttpError(400, "invalid_request", "key", { path: `reject[${i}].keys` });
        if (p.status === "pending" && e.resolution === "open" && satisfied(e, content)) {
          throw new MockHttpError(
            400,
            "invalid_request",
            "rejected entry is satisfied by content",
            {
              path: `reject[${i}].keys`,
            },
          );
        }
        set.add(key);
      }
      rejectSets.set(p, set);
    });
    // accept：只用于 nl 提议的 set 条目，content.nl 不得为 null，不得与 reject 重叠
    const acceptSets = new Map<ProposalRow, Set<string>>();
    accepts.forEach((ac, i) => {
      const p = proposals.find((x) => x.id === ac?.proposal_id);
      if (p?.kind !== "nl") {
        throw new MockHttpError(400, "invalid_request", "proposal", {
          path: `accept[${i}].proposal_id`,
        });
      }
      if (!Array.isArray(ac.keys) || ac.keys.length === 0 || content.nl === null) {
        throw new MockHttpError(400, "invalid_request", "keys", { path: `accept[${i}].keys` });
      }
      const set = acceptSets.get(p) ?? new Set<string>();
      for (const key of ac.keys) {
        if (!p.entries.some((e) => e.key === key) || rejectSets.get(p)?.has(key)) {
          throw new MockHttpError(400, "invalid_request", "key", { path: `accept[${i}].keys` });
        }
        set.add(key);
      }
      acceptSets.set(p, set);
    });
    let state: ReviewState;
    let prot = false;
    let recAction: RevisionAction;
    switch (body.action) {
      case "verify":
        state = "verified";
        recAction = b.state === "verified" ? "edit" : "verify";
        break;
      case "save_draft":
        state = "draft";
        prot = true;
        recAction = "save_draft";
        break;
      case "revert":
        state = "verified";
        recAction = "revert";
        break;
      default:
        state = "empty";
        recAction = "clear";
    }
    if (isEmptyContent(content)) {
      state = "empty";
      prot = false;
      recAction = "clear";
    }
    let proposalsChanged = false;
    for (const [p, keys] of rejectSets) {
      if (p.status !== "pending") continue;
      for (const e of p.entries) {
        if (e.resolution === "open" && keys.has(e.key)) {
          e.resolution = "rejected";
          proposalsChanged = true;
        }
      }
      deriveStatus(p);
    }
    const key = canonical(content);
    if (key === b.key && state === b.state && prot === b.protected) {
      // 空操作：不写修订；reject 照常生效
      if (proposalsChanged) {
        this.version += 1;
        this.emit({ type: "proposals.changed", asset_ids: [id] });
      }
      this.emit({ type: "assets.changed", asset_ids: [id] });
      this.emit({ type: "library.changed" });
      // 抽检结论按动作记录：没有产生新修订时 verdict_revision 为当时的修订（cfe5ae7）
      const verdict = this.recordBatchVerdict(row, body.action, {
        state: b.state,
        key: b.key,
        sampledBy: b.sampledBy ?? null,
      });
      this.syncAssetIssues([row]);
      this.flushIssues();
      return { changed: false, baseline: this.baselineOf(row), batch_verdict: verdict };
    }
    let newTerms = 0;
    for (const t of content.tags) {
      // 新词条的分类先看本次接受的提议条目所属提供方的参考词库
      const prefer = (row.proposals ?? [])
        .filter(
          (p) =>
            p.kind === "tags" &&
            p.status === "pending" &&
            p.entries.some((e) => e.op === "add" && e.tag === t),
        )
        .map((p) => this.proposalVocab(p))
        .filter((v): v is string => v !== null);
      if (this.terms.ensureForCommit(t, prefer).created) newTerms += 1;
    }
    this.terms.adjustUsage(b.content.tags, content.tags);
    const accepted = new Set<string>();
    for (const p of proposals) {
      if (p.status !== "pending") continue;
      if (body.action === "revert" || body.action === "clear") {
        p.status = "superseded";
        proposalsChanged = true;
        continue;
      }
      const explicit = acceptSets.get(p);
      for (const e of p.entries) {
        if (e.resolution === "open" && (satisfied(e, content) || explicit?.has(e.key))) {
          e.resolution = "accepted";
          accepted.add(p.id);
          proposalsChanged = true;
        }
      }
      deriveStatus(p);
    }
    const now = Date.now();
    const revision = b.revision + 1;
    const before = { state: b.state, key: b.key, sampledBy: b.sampledBy ?? null };
    history.push({
      revision,
      action: recAction,
      actor: "human",
      state,
      protected: prot,
      proposalIds: [...accepted],
      content,
      createdAt: now,
    });
    Object.assign(b, { revision, state, protected: prot, content, key, updatedAt: now });
    const verdict = this.recordBatchVerdict(row, body.action, before);
    this.version += 1;
    this.syncAssetIssues([row]);
    this.syncTermIssues();
    this.emit({ type: "baseline.changed", items: [{ asset_id: id, revision }] });
    this.emit({ type: "assets.changed", asset_ids: [id] });
    this.emit({ type: "library.changed" });
    if (proposalsChanged) this.emit({ type: "proposals.changed", asset_ids: [id] });
    if (newTerms > 0) this.emit({ type: "terms.changed" });
    if ([...this.collections.values()].some((c) => c.kind === "smart")) {
      this.emit({ type: "collections.changed" });
    }
    this.flushIssues();
    return { changed: true, baseline: this.baselineOf(row), batch_verdict: verdict };
  }

  private revisionSummary(rec: RevisionRec): RevisionSummary {
    return {
      revision: rec.revision,
      action: rec.action,
      actor: rec.actor,
      review_state: rec.state,
      protected: rec.protected,
      proposal_ids: [...rec.proposalIds],
      tag_count: rec.content.tags.length,
      item_count: rec.content.items.length,
      has_nl: rec.content.nl !== null,
      rating: rec.content.rating,
      created_at: isoSeconds(rec.createdAt),
    };
  }

  listRevisions(id: string, limit: number, cursor: string | null): RevisionPage {
    const row = this.requireRow(id);
    if (!Number.isInteger(limit) || limit < 1 || limit > 200) {
      throw new MockHttpError(400, "invalid_request", "limit out of range");
    }
    let before = Number.POSITIVE_INFINITY;
    if (cursor) {
      const m = /^r(\d+)$/.exec(atobSafe(cursor));
      if (!m) throw new MockHttpError(400, "invalid_request", "invalid cursor");
      before = Number(m[1]);
    }
    const all = [...this.historyOf(row)].reverse().filter((r) => r.revision < before);
    const page = all.slice(0, limit);
    const last = page[page.length - 1];
    return {
      items: page.map((r) => this.revisionSummary(r)),
      next_cursor: all.length > limit && last ? btoa(`r${last.revision}`) : null,
    };
  }

  getRevision(id: string, revision: number): RevisionDetail {
    const row = this.requireRow(id);
    const rec = this.historyOf(row)[revision - 1];
    if (!rec) throw new MockHttpError(404, "not_found", "revision not found");
    const {
      tag_count: _t,
      item_count: _i,
      has_nl: _n,
      rating: _r,
      ...summary
    } = this.revisionSummary(rec);
    return {
      ...summary,
      content: structuredClone(rec.content),
      terms: rec.content.tags
        .map((name) => this.terms.byNameRow(name))
        .filter((t) => t !== undefined)
        .map((t) => this.terms.brief(t)),
    };
  }

  nlLanguage(text: unknown) {
    if (typeof text !== "string" || text.length > 10000) {
      throw new MockHttpError(400, "invalid_request", "text");
    }
    return { verdict: nlVerdict(text) };
  }

  // ---------- M2a · 提议 ----------

  private toProposal(p: ProposalRow): Proposal {
    const common = {
      proposal_id: p.id,
      asset_id: p.assetId,
      provider: p.provider,
      provider_version: p.providerVersion,
      status: p.status,
      base_revision: p.baseRevision,
      created_at: isoSeconds(p.createdAt),
    };
    if (p.kind === "rating") {
      return {
        ...common,
        kind: "rating",
        entries: p.entries.map((e) => ({
          key: "set",
          op: "set",
          rating: e.rating ?? "general",
          confidence: e.confidence ?? 0,
          resolution: e.resolution,
        })),
        scores: p.scores ?? { general: 1, sensitive: 0, questionable: 0, explicit: 0 },
      };
    }
    if (p.kind === "nl") {
      return {
        ...common,
        kind: "nl",
        entries: p.entries.map((e) => ({
          key: e.key,
          op: "set",
          nl: e.nl ?? "",
          nl_links: structuredClone(e.nlLinks ?? []),
          resolution: e.resolution,
        })),
        signals: structuredClone(p.signals as NlSignals),
        ...(p.prompt
          ? {
              prompt: {
                preset: p.prompt.preset,
                name: this.prompts.nameOf(p.prompt.preset),
                version: p.prompt.version,
                sha256: p.prompt.sha256,
                prompt_version: p.prompt.promptVersion,
              },
            }
          : {}),
      };
    }
    if (p.kind === "items") {
      return {
        ...common,
        kind: "items",
        entries: p.entries.map((e) => ({
          key: e.key,
          op: "add",
          item: structuredClone(e.item as BaselineItem),
          query: { ...(e.query ?? { kind: "custom", text: "" }) },
          score: e.score ?? null,
          also_matched: structuredClone(e.alsoMatched ?? []),
          overlaps: [...(e.overlaps ?? [])],
          resolution: e.resolution,
        })),
        signals: structuredClone(p.signals as ItemsSignals),
      };
    }
    return {
      ...common,
      kind: "tags",
      entries: p.entries.map((e) => ({
        key: e.key,
        op: e.op === "remove" ? "remove" : "add",
        tag: e.tag ?? "",
        category: this.terms.proposalCategory(e.tag ?? "", this.proposalVocab(p)),
        in_library: this.terms.resolveRow(e.tag ?? "") !== undefined,
        confidence: e.confidence,
        reason: e.reason ?? null,
        resolution: e.resolution,
      })),
    };
  }

  listProposals(id: string, statuses: ProposalStatus[] | null): Proposal[] {
    const row = this.requireRow(id);
    const want = new Set(statuses && statuses.length > 0 ? statuses : ["pending"]);
    return (row.proposals ?? [])
      .filter((p) => want.has(p.status))
      .sort((a, b) => b.createdAt - a.createdAt || cmpStr(b.id, a.id))
      .slice(0, 100)
      .map((p) => this.toProposal(p));
  }

  rejectProposal(proposalId: string, keys: unknown): Proposal {
    const p = this.proposalsById.get(proposalId);
    const row = p ? this.byId.get(p.assetId) : undefined;
    if (!p || !row || row.deleted) throw new MockHttpError(404, "not_found", "proposal not found");
    if (p.status !== "pending") throw new MockHttpError(409, "conflict", "proposal is not pending");
    let wanted: Set<string> | null = null;
    if (keys !== undefined) {
      if (!Array.isArray(keys) || keys.length === 0) {
        throw new MockHttpError(400, "invalid_request", "keys", { path: "keys" });
      }
      for (const k of keys) {
        if (!p.entries.some((e) => e.key === k)) {
          throw new MockHttpError(400, "invalid_request", "unknown key", { path: "keys" });
        }
      }
      wanted = new Set(keys as string[]);
    }
    for (const e of p.entries) {
      if (e.resolution === "open" && (!wanted || wanted.has(e.key))) e.resolution = "rejected";
    }
    deriveStatus(p);
    this.version += 1;
    this.emit({ type: "proposals.changed", asset_ids: [p.assetId] });
    this.emit({ type: "assets.changed", asset_ids: [p.assetId] });
    this.emit({ type: "library.changed" });
    const owner = this.byId.get(p.assetId);
    if (owner) this.syncAssetIssues([owner]);
    this.flushIssues();
    return this.toProposal(p);
  }

  /**
   * 按提议的规则计算某个类型的待审提议并与最近一条比较：
   * proposed（新建）或 unchanged（没有条目、或与仍 pending 的上一条相同）
   */
  private propose(
    row: AssetRow,
    kind: "tags" | "rating",
    out: TaggerOutput,
    th: { general: number; character: number },
    pv: string,
    ph: string,
    at: number,
  ): "proposed" | "unchanged" {
    const b = row.baseline;
    let entries: EntryRow[] = [];
    if (kind === "tags") {
      const seen = new Set<string>();
      for (const t of [...out.tags].sort((x, y) => y.score - x.score)) {
        if (t.score < (t.category === "character" ? th.character : th.general)) continue;
        const name =
          this.terms.resolveForProvider(t.name, this.modelVocab(pv.split("@")[0] ?? ""))?.name ??
          t.name;
        if (seen.has(name) || b.content.tags.includes(name)) continue;
        seen.add(name);
        entries.push({
          key: `add:${name}`,
          op: "add",
          tag: name,
          confidence: t.score,
          resolution: "open",
        });
      }
    } else {
      const top = topRating(out.rating);
      if (top.value !== b.content.rating) {
        entries.push({
          key: "set",
          op: "set",
          rating: top.value,
          confidence: top.confidence,
          resolution: "open",
        });
      }
    }
    const last = [...(row.proposals ?? [])]
      .filter((p) => p.provider === WD14 && p.kind === kind)
      .sort((x, y) => y.createdAt - x.createdAt)[0];
    const same = last && last.providerVersion === pv && last.paramsHash === ph;
    if (same) {
      const rejected = new Set(
        last.entries.filter((e) => e.resolution === "rejected").map((e) => e.key),
      );
      entries = entries.filter((e) => !rejected.has(e.key));
    }
    if (same && last.status === "pending") {
      const open = last.entries.filter((e) => e.resolution === "open").map((e) => e.key);
      const keys = entries.map((e) => e.key);
      if (open.length === keys.length && keys.every((k) => open.includes(k))) return "unchanged";
    }
    if (entries.length === 0) {
      if (last?.status === "pending") last.status = "superseded";
      return "unchanged";
    }
    if (last?.status === "pending") last.status = "superseded";
    this.addProposal(row, {
      id: this.newUlid(at),
      assetId: row.id,
      kind,
      provider: WD14,
      providerVersion: pv,
      paramsHash: ph,
      status: "pending",
      baseRevision: b.revision,
      entries,
      scores: kind === "rating" ? { ...out.rating } : null,
      createdAt: at,
    });
    return "proposed";
  }

  // ---------- M2a · 词表（事件与缓存失效） ----------

  createTerm(body: Parameters<TermStore["create"]>[0]) {
    const term = this.terms.create(body);
    this.version += 1;
    this.emit({ type: "terms.changed" });
    return term;
  }

  patchTerm(id: number, body: Parameters<TermStore["patch"]>[1]) {
    const term = this.terms.patch(id, body);
    // 别名、蕴含、弃用与镜像影响筛选与补全
    this.afterTermsChanged();
    return term;
  }

  // ---------- M2b · 词表、参考词库、等价与实体 ----------

  /** 资源库词表变化：筛选结果与问题条件随之变化 */
  private afterTermsChanged() {
    this.version += 1;
    this.emit({ type: "terms.changed" });
    this.onTermsChanged();
  }

  /** 词表变化后重新判断 unknown_terms 问题 */
  private onTermsChanged() {
    this.syncTermIssues();
    this.flushIssues();
  }

  /** 参考词库变化后：unknown 词条按参考词库补全分类，推送事件 */
  private afterReferencesChanged() {
    const changed = this.terms.completeUnknown();
    this.emit({ type: "reference_vocabularies.changed" });
    if (changed.length > 0) this.afterTermsChanged();
  }

  referenceVocabularies(): ReferenceVocabularyList {
    return { items: this.terms.refs.ordered().map((v) => this.terms.refs.vocabulary(v)) };
  }

  referenceVocabulary(id: string): ReferenceVocabulary {
    return this.terms.refs.vocabulary(this.terms.refs.vocab(id));
  }

  importReferenceVocabulary(file: Uint8Array, fileName: string, raw: unknown): ReferenceVocabulary {
    if (file.byteLength > 64 * 1024 * 1024) {
      throw new MockHttpError(413, "payload_too_large", "file too large");
    }
    const o = raw as Partial<ReferenceVocabularyImport> | null;
    const name = typeof o?.name === "string" ? o.name.trim() : "";
    if (!o || !name || name.length > 120) throw new MockHttpError(400, "invalid_request", "name");
    if (o.format !== "csv" && o.format !== "json" && o.format !== "lines") {
      throw new MockHttpError(400, "invalid_request", "format");
    }
    if (
      o.category_preset !== undefined &&
      o.category_preset !== "booru" &&
      o.category_preset !== "none"
    ) {
      throw new MockHttpError(400, "invalid_request", "category_preset");
    }
    if ([...this.terms.refs.vocabs.values()].some((v) => v.name === name)) {
      throw new MockHttpError(409, "conflict", "name exists");
    }
    const options = { ...o, name, format: o.format } as ReferenceVocabularyImport;
    const entries = this.terms.refs.parse(new TextDecoder().decode(file), options);
    const now = Date.now();
    const v = this.terms.refs.add({
      id: this.newUlid(now),
      name,
      origin: { kind: "file", model_id: null, file_name: fileName || null, format: o.format },
      enabled: o.enabled ?? true,
      preset: o.category_preset ?? "booru",
      entries,
      note: o.note ?? null,
      at: now,
    });
    this.afterReferencesChanged();
    return this.terms.refs.vocabulary(v);
  }

  patchReferenceVocabulary(id: string, body: ReferenceVocabularyPatch): ReferenceVocabulary {
    const v = this.terms.refs.patch(id, body, Date.now());
    this.afterReferencesChanged();
    return this.terms.refs.vocabulary(v);
  }

  orderReferenceVocabularies(body: ReferenceVocabularyOrder): ReferenceVocabularyList {
    this.terms.refs.order(body?.vocabulary_ids);
    this.afterReferencesChanged();
    return this.referenceVocabularies();
  }

  deleteReferenceVocabulary(id: string) {
    const removed = this.terms.refs.remove(id);
    this.terms.dropReferences(removed);
    this.emit({ type: "reference_vocabularies.changed" });
    this.afterTermsChanged();
  }

  referenceTerms(p: {
    q: string | null;
    vocabIds: string[] | null;
    categories: TermCategory[] | null;
    limit: number;
    cursor: string | null;
  }): ReferenceTermPage {
    const refs = this.terms.refs;
    // 任一 vocabulary_id 不存在时 404
    for (const id of p.vocabIds ?? []) refs.vocab(id);
    let rows: RefTermRow[];
    let next: string | null = null;
    if (p.q !== null) {
      if (p.limit > 50) throw new MockHttpError(400, "invalid_request", "limit > 50 with q");
      rows = refs.suggest(p.q, p.vocabIds, p.categories, p.limit);
    } else {
      if (p.vocabIds?.length !== 1) {
        throw new MockHttpError(400, "invalid_request", "vocabulary_id");
      }
      const page = refs.browse(p.vocabIds[0] ?? "", p.categories, p.limit, p.cursor);
      rows = page.rows;
      next = page.next;
    }
    return {
      items: rows.map((r) => ({
        reference_term_id: r.id,
        vocabulary_id: r.vocabId,
        vocabulary_name: refs.vocabs.get(r.vocabId)?.name ?? "",
        name: r.name,
        category: refs.termCategory(r),
        count: r.count,
        library_term: this.terms.libraryTermForRef(r),
      })),
      next_cursor: next,
    };
  }

  addEquivalence(body: EquivalenceCreate): EquivalenceGroup {
    if (!body || typeof body !== "object") throw new MockHttpError(400, "invalid_request", "body");
    const g = this.terms.addEquivalence(body.a, body.b);
    this.afterTermsChanged();
    return g;
  }

  removeEquivalence(body: EquivalenceRemove): EquivalenceRemoveResult {
    if (!body || typeof body !== "object") throw new MockHttpError(400, "invalid_request", "body");
    const group = this.terms.removeEquivalence(body.member);
    this.afterTermsChanged();
    return { group };
  }

  equivalenceGroup(id: string): EquivalenceGroup {
    return this.terms.groupView(id);
  }

  /** 统一的代表词条与其它资源库成员；representative 不是组中的资源库词条时 400 */
  private unifyMembers(groupId: string, body: TermUnifyRequest) {
    const members = this.terms.groupLibraryTerms(groupId);
    // 不存在或不在组中都是 400（1cc23da）
    const rep = members.find((m) => m.id === body?.representative);
    if (!rep) {
      throw new MockHttpError(400, "invalid_request", "representative", { path: "representative" });
    }
    return { rep, others: members.filter((m) => m.id !== rep.id) };
  }

  unifyPreview(groupId: string, body: TermUnifyRequest): TermUnifyPreview {
    const { rep, others } = this.unifyMembers(groupId, body);
    const names = new Set(others.map((o) => o.name));
    const touched = new Set<string>();
    let openBatch = 0;
    const rewrites = others.map((o) => {
      const c = { total: 0, trashed: 0, draft: 0, derived: 0, sampled: 0, verified: 0 };
      for (const r of this.rows) {
        if (r.deleted || !r.baseline.content.tags.includes(o.name)) continue;
        c.total += 1;
        if (r.status === "trashed") c.trashed += 1;
        else if (r.baseline.state !== "empty") c[r.baseline.state] += 1;
      }
      return { term: this.terms.brief(o), ...c };
    });
    for (const r of this.rows) {
      if (r.deleted || !r.baseline.content.tags.some((t) => names.has(t))) continue;
      touched.add(r.id);
      if (this.openBatchOf(r) !== null) openBatch += 1;
    }
    return {
      group: this.terms.groupView(groupId),
      representative: this.terms.brief(rep),
      rewrites,
      total: touched.size,
      open_batch_members: openBatch,
    };
  }

  unifyTerms(groupId: string, body: TermUnifyRequest): Job {
    const { rep, others } = this.unifyMembers(groupId, body);
    if (others.length === 0) throw new MockHttpError(409, "conflict", "nothing to unify");
    for (const j of this.jobs.values()) {
      if (
        j.unify?.groupId === groupId &&
        (j.job.status === "queued" || j.job.status === "running")
      ) {
        throw new MockHttpError(409, "conflict", "unify running");
      }
    }
    if (body.deprecate_others && rep.deprecated) {
      throw new MockHttpError(409, "conflict", "representative is deprecated");
    }
    if (body.deprecate_others) {
      // 只在 deprecate_others 为 true 时（a1a8729）：组外以这些词条为替代的词条，替代改为 representative。
      // 先改替代，下面的弃用才不会因「仍是其它词条的替代」而冲突；为 false 时它们不弃用、仍是有效的替代，不动词表
      const otherIds = new Set(others.map((o) => o.id));
      for (const t of [...this.terms.all()]) {
        if (t.replacedBy !== null && otherIds.has(t.replacedBy) && !otherIds.has(t.id)) {
          this.terms.patch(t.id, { replaced_by: rep.id });
        }
      }
      for (const o of others) {
        this.terms.patch(o.id, { deprecated: true, replaced_by: rep.id });
      }
      this.afterTermsChanged();
    }
    const names = new Set(others.map((o) => o.name));
    const rows = this.rows.filter(
      (r) => !r.deleted && r.baseline.content.tags.some((t) => names.has(t)),
    );
    const job = this.baseJob("term_unify", rep.name, Date.now());
    const items: JobItem[] = rows.map((r) => ({
      item_key: r.id,
      label: r.title,
      status: "pending",
      error: null,
      asset_id: r.id,
    }));
    const work: WorkItem[] = rows.map((r) => ({ kind: "unify", key: r.id, assetId: r.id }));
    job.progress.total = items.length;
    const jr = this.putJob(job, items, work, null);
    jr.unify = { groupId, representative: rep.name, others: names, rewritten: 0, skipped: 0 };
    if (items.length === 0) {
      this.finishJob(jr, "done");
      return this.snap(jr);
    }
    this.enqueue(jr);
    return this.snap(jr);
  }

  /** 统一一个资源：其它成员换成代表词条，重复时保留靠前的位置；状态与 protected 不变 */
  private unifyItem(j: JobRow, item: JobItem, id: string, changed: string[]) {
    const u = j.unify;
    const row = this.byId.get(id);
    if (!u || !row || row.deleted) {
      if (u) u.skipped += 1;
      item.status = "skipped";
      j.job.progress.skipped += 1;
      return;
    }
    const b = row.baseline;
    const swap = (names: readonly string[]) => {
      const out: string[] = [];
      for (const n of names) {
        const v = u.others.has(n) ? u.representative : n;
        if (!out.includes(v)) out.push(v);
      }
      return out;
    };
    if (!b.content.tags.some((t) => u.others.has(t))) {
      u.skipped += 1;
      item.status = "done";
      j.job.progress.done += 1;
      return;
    }
    const rewritten: BaselineContent = {
      ...structuredClone(b.content),
      tags: swap(b.content.tags),
      nl_links: b.content.nl_links.map((l) => ({ ...l, terms: swap(l.terms) })),
      items: b.content.items.map((it) => ({ ...it, terms: swap(it.terms) })),
    };
    // 改写后的内容按提交的规则校验；不合法时计入 progress.failed（1cc23da）
    let content: BaselineContent;
    try {
      content = normalizeContent(rewritten, this.terms, { width: row.width, height: row.height });
    } catch (e) {
      item.status = "failed";
      item.error = {
        code: "invalid_request",
        message: e instanceof Error ? e.message : "invalid content",
      };
      j.job.progress.failed += 1;
      return;
    }
    this.terms.adjustUsage(b.content.tags, content.tags);
    const history = this.historyOf(row);
    const now = Date.now();
    const revision = b.revision + 1;
    history.push({
      revision,
      action: "term_unify",
      actor: "human",
      state: b.state,
      protected: b.protected,
      proposalIds: [],
      content,
      createdAt: now,
    });
    Object.assign(b, { revision, content, key: canonical(content), updatedAt: now });
    this.onUnifyRewrite(row);
    u.rewritten += 1;
    item.status = "done";
    j.job.progress.done += 1;
    changed.push(id);
    this.queueJobEvents(j, id, revision, null);
  }

  /** 统一改写开放批次成员时更新入批修订：拼写统一不影响资格与结论 */
  private onUnifyRewrite(row: AssetRow) {
    const b = this.openBatchOf(row);
    const m = b ? this.batches.get(b)?.byAsset.get(row.id) : undefined;
    if (m) {
      m.entryRevision = row.baseline.revision;
      m.entryKey = row.baseline.key;
    }
  }

  /** 资源所在的 open 批次 */
  private openBatchOf(row: AssetRow): string | null {
    return row.baseline.openBatch ?? null;
  }

  entities(
    kinds: EntityKind[] | null,
    contains: string | null,
    limit: number,
    cursor: string | null,
  ): EntityPage {
    return this.terms.listEntities(kinds, contains, limit, cursor);
  }

  entity(id: string): Entity {
    return this.terms.getEntity(id);
  }

  private afterEntitiesChanged() {
    this.emit({ type: "entities.changed" });
    this.afterTermsChanged();
  }

  createEntity(body: EntityCreate): Entity {
    const e = this.terms.createEntity(body);
    this.afterEntitiesChanged();
    return e;
  }

  patchEntity(id: string, body: EntityPatch): Entity {
    const e = this.terms.patchEntity(id, body);
    this.afterEntitiesChanged();
    return e;
  }

  deleteEntity(id: string) {
    this.terms.deleteEntity(id);
    this.afterEntitiesChanged();
  }

  // ---------- M2b · 问题队列 ----------

  /** 资源的 open 问题数（M2b 中即 pending_proposals 问题） */
  private issueCount(row: AssetRow): number {
    return this.issues.isOpen("pending_proposals", row.id) ? 1 : 0;
  }

  /** pending_proposals 的条件：active ∧ verified / sampled ∧ 有 pending 提议 */
  private syncAssetIssues(rows: readonly AssetRow[]) {
    const now = Date.now();
    const changed: string[] = [];
    for (const row of rows) {
      if (!row || row.deleted) continue;
      const cond =
        row.status === "active" &&
        (row.baseline.state === "verified" || row.baseline.state === "sampled") &&
        this.pendingCount(row) > 0;
      const before = this.issues.currentOf("pending_proposals", row.id);
      const beforeStatus = before?.status;
      this.issues.sync("pending_proposals", row.id, cond, now);
      if (this.issues.currentOf("pending_proposals", row.id)?.status !== beforeStatus) {
        changed.push(row.id);
      }
    }
    if (changed.length > 0) {
      this.issuesDirty = true;
      this.changed(changed);
    }
  }

  /** unknown_terms 的条件：分类为 unknown ∧ usage > 0 */
  private syncTermIssues() {
    const now = Date.now();
    let changed = false;
    for (const t of this.terms.all()) {
      const cond = t.category === "unknown" && t.usage > 0;
      const before = this.issues.currentOf("unknown_terms", String(t.id));
      if (!cond && !before) continue;
      const beforeStatus = before?.status;
      this.issues.sync("unknown_terms", String(t.id), cond, now);
      if (this.issues.currentOf("unknown_terms", String(t.id))?.status !== beforeStatus) {
        changed = true;
      }
    }
    if (changed) this.issuesDirty = true;
  }

  /** batch_defects 的条件：passed ∧ defects ≥ 3 ∧ 缺陷率 > defect_threshold */
  private syncBatchDefects(b: BatchRow) {
    const promoted = b.members.filter((m) => m.promotion === "promoted").length;
    const cond =
      b.status === "passed" &&
      b.defects >= 3 &&
      promoted > 0 &&
      b.defects / promoted > b.defectThreshold;
    if (this.issues.sync("batch_defects", b.id, cond, Date.now())) this.issuesDirty = true;
  }

  private syncAllIssues(now: number) {
    for (const row of this.rows) {
      const cond =
        row.status === "active" &&
        (row.baseline.state === "verified" || row.baseline.state === "sampled") &&
        this.pendingCount(row) > 0;
      if (cond) this.issues.sync("pending_proposals", row.id, true, now);
    }
    this.syncTermIssues();
  }

  private flushIssues() {
    if (!this.issuesDirty) return;
    this.issuesDirty = false;
    this.version += 1;
    this.emit({ type: "issues.changed" });
    this.emit({ type: "library.changed" });
  }

  private issueView(r: IssueRow): Issue | null {
    const common = {
      issue_id: r.id,
      status: r.status,
      resolved_by: r.resolvedBy,
      created_at: isoSeconds(r.createdAt),
      updated_at: isoSeconds(r.updatedAt),
      closed_at: r.closedAt === null ? null : isoSeconds(r.closedAt),
    };
    switch (r.kind) {
      case "pending_proposals": {
        const row = this.byId.get(r.subject);
        if (!row || row.deleted) return null;
        return {
          ...common,
          kind: "pending_proposals",
          asset: {
            asset_id: row.id,
            title: row.title,
            review_state: row.baseline.state,
            revision: row.baseline.revision,
            pending_proposals: this.pendingCount(row),
          },
        };
      }
      case "unknown_terms": {
        const t = this.terms.get(Number(r.subject));
        if (!t) return null;
        return { ...common, kind: "unknown_terms", term: this.terms.brief(t), usage: t.usage };
      }
      case "batch_failed": {
        const b = this.batches.get(r.subject);
        if (!b) return null;
        const v = this.batchView(b);
        return {
          ...common,
          kind: "batch_failed",
          batch: { batch_id: b.id, title: b.title, status: b.status },
          // 决定时的快照（7a00ee5）
          pass_rate: v.pass_rate ?? 0,
          pass_threshold: b.passThreshold,
        };
      }
      case "batch_defects": {
        const b = this.batches.get(r.subject);
        if (!b) return null;
        const v = this.batchView(b);
        return {
          ...common,
          kind: "batch_defects",
          batch: { batch_id: b.id, title: b.title, status: b.status },
          defects: v.defects,
          promoted: v.promotion.promoted,
          defect_rate: v.defect_rate ?? 0,
          defect_threshold: b.defectThreshold,
        };
      }
      case "patch_stale":
        return this.datasets.staleIssue(common, r.subject);
    }
  }

  listIssues(
    kinds: IssueKind[] | null,
    statuses: IssueStatus[] | null,
    limit: number,
    cursor: string | null,
  ): IssuePage {
    const page = this.issues.list(
      kinds,
      statuses ?? ["open"],
      limit,
      cursor,
      (r) => this.issueView(r) !== null,
    );
    return {
      items: page.rows.map((r) => this.issueView(r)).filter((x): x is Issue => x !== null),
      next_cursor: page.next,
    };
  }

  issueStats(): IssueStats {
    return this.issues.stats();
  }

  private issueAction(body: IssueActionRequest, op: "dismiss" | "resolve" | "reopen"): CountResult {
    const rows = this.issues.select(body?.selection);
    const now = Date.now();
    const changed =
      op === "dismiss"
        ? this.issues.dismiss(rows, now)
        : op === "resolve"
          ? this.issues.resolve(rows, now)
          : this.issues.reopen(rows, now);
    if (changed.length > 0) {
      const assets = changed.filter((r) => r.kind === "pending_proposals").map((r) => r.subject);
      this.issuesDirty = true;
      if (assets.length > 0) this.changed(assets);
      this.flushIssues();
    }
    return { count: changed.length };
  }

  dismissIssues(body: IssueActionRequest): CountResult {
    return this.issueAction(body, "dismiss");
  }

  resolveIssues(body: IssueActionRequest): CountResult {
    return this.issueAction(body, "resolve");
  }

  reopenIssues(body: IssueActionRequest): CountResult {
    return this.issueAction(body, "reopen");
  }

  // ---------- M3 · 编译配置、数据集、构建、修补与导出（DatasetStore） ----------

  listProfiles() {
    return this.datasets.listProfiles();
  }
  profilePresets() {
    return this.datasets.profilePresets();
  }
  createProfile(body: ProfileCreate) {
    return this.datasets.createProfile(body);
  }
  getProfile(id: string) {
    return this.datasets.getProfile(id);
  }
  patchProfile(id: string, body: ProfilePatch) {
    return this.datasets.patchProfile(id, body);
  }
  deleteProfile(id: string) {
    this.datasets.deleteProfile(id);
  }
  listProfileVersions(id: string, limit: number, cursor: string | null) {
    return this.datasets.listProfileVersions(id, limit, cursor);
  }
  saveProfileVersion(id: string, body: ProfileVersionCreate) {
    return this.datasets.saveProfileVersion(id, body);
  }
  getProfileVersion(id: string, version: number) {
    return this.datasets.getProfileVersion(id, version);
  }
  listDatasets(statuses: DatasetStatus[] | null, limit: number, cursor: string | null) {
    return this.datasets.listDatasets(statuses, limit, cursor);
  }
  createDataset(body: DatasetCreate) {
    return this.datasets.createDataset(body);
  }
  getDataset(id: string) {
    return this.datasets.getDataset(id);
  }
  patchDataset(id: string, body: DatasetPatch) {
    return this.datasets.patchDataset(id, body);
  }
  deleteDataset(id: string) {
    this.datasets.deleteDataset(id);
  }
  datasetMembers(id: string, selection: Selection, op: "add" | "remove"): CountResult {
    return this.datasets.datasetMembers(id, selection, op);
  }
  datasetFunnel(id: string) {
    return this.datasets.datasetFunnel(id);
  }
  createTarget(datasetId: string, body: TargetCreate) {
    return this.datasets.createTarget(datasetId, body);
  }
  patchTarget(id: string, body: TargetPatch) {
    return this.datasets.patchTarget(id, body);
  }
  deleteTarget(id: string) {
    this.datasets.deleteTarget(id);
  }
  previewDataset(datasetId: string, body: DatasetPreviewRequest) {
    return this.datasets.previewDataset(datasetId, body);
  }
  listBuilds(datasetId: string, limit: number, cursor: string | null) {
    return this.datasets.listBuilds(datasetId, limit, cursor);
  }
  createBuild(datasetId: string, body: BuildCreate) {
    return this.datasets.createBuild(datasetId, body);
  }
  getBuild(id: string) {
    return this.datasets.getBuild(id);
  }
  patchBuild(id: string, body: BuildPatch) {
    return this.datasets.patchBuild(id, body);
  }
  deleteBuild(id: string) {
    this.datasets.deleteBuild(id);
  }
  createCompileRun(buildId: string, body: CompileRunCreate) {
    return this.datasets.createCompileRun(buildId, body);
  }
  listOutputs(
    runId: string,
    statuses: OutputStatus[] | null,
    patches: PatchState[] | null,
    limit: number,
    cursor: string | null,
  ) {
    return this.datasets.listOutputs(runId, statuses, patches, limit, cursor);
  }
  getOutput(runId: string, assetId: string) {
    return this.datasets.getOutput(runId, assetId);
  }
  compareBuilds(buildId: string, against: string | null) {
    return this.datasets.compareBuilds(buildId, against);
  }
  buildMemberChanges(
    buildId: string,
    against: string | null,
    changes: MemberChangeKind[] | null,
    limit: number,
    cursor: string | null,
  ) {
    return this.datasets.buildMemberChanges(buildId, against, changes, limit, cursor);
  }
  outputChanges(
    runId: string,
    against: string,
    changes: OutputChangeKind[] | null,
    limit: number,
    cursor: string | null,
  ) {
    return this.datasets.outputChanges(runId, against, changes, limit, cursor);
  }
  listPatches(targetId: string, stale: boolean | null, limit: number, cursor: string | null) {
    return this.datasets.listPatches(targetId, stale, limit, cursor);
  }
  putPatch(targetId: string, assetId: string, body: PatchWrite) {
    return this.datasets.putPatch(targetId, assetId, body);
  }
  deletePatch(targetId: string, assetId: string) {
    this.datasets.deletePatch(targetId, assetId);
  }
  rebasePatch(targetId: string, assetId: string, body: PatchRebase) {
    return this.datasets.rebasePatch(targetId, assetId, body);
  }
  exportRoots() {
    return this.datasets.exportRoots();
  }
  createExport(runId: string, body: ExportCreate) {
    return this.datasets.createExport(runId, body);
  }
  listExports(datasetId: string | null, limit: number, cursor: string | null) {
    return this.datasets.listExports(datasetId, limit, cursor);
  }
  getExport(id: string) {
    return this.datasets.getExport(id);
  }

  // ---------- M2b · 抽检批次 ----------

  private requireBatch(id: string): BatchRow {
    const b = this.batches.get(id);
    if (!b) throw new MockHttpError(404, "not_found", "batch not found");
    return b;
  }

  /** 抽中、尚无结论、已不是 active 的成员 */
  /**
   * 成员移入或移出回收站：抽中且尚无结论的成员改变 open 批次的 excluded 与 decidable（748c4a8），
   * 推 review_batches.changed
   */
  private emitMemberStatusChanged(ids: readonly string[]) {
    const batchIds = new Set<string>();
    for (const id of ids) {
      const open = this.byId.get(id)?.baseline.openBatch;
      const m = open ? this.batches.get(open)?.byAsset.get(id) : undefined;
      if (open && m?.sampled && m.verdict === "pending") batchIds.add(open);
    }
    if (batchIds.size > 0) this.emit({ type: "review_batches.changed", batch_ids: [...batchIds] });
  }

  /** 决定时冻结 verdicts、excluded 与 pass_rate */
  private freeze(b: BatchRow, view: ReviewBatch) {
    b.frozen = {
      pending: view.verdicts.pending,
      pass: view.verdicts.pass,
      fixed: view.verdicts.fixed,
      excluded: view.excluded,
      passRate: view.pass_rate,
    };
  }

  private isExcluded(m: BatchMember): boolean {
    if (!m.sampled || m.verdict !== "pending") return false;
    if (m.purged) return true;
    const row = this.byId.get(m.assetId);
    return !row || row.deleted || row.status !== "active";
  }

  batchView(b: BatchRow): ReviewBatch {
    let pass = 0;
    let fixed = 0;
    let pending = 0;
    let excluded = 0;
    let promoted = 0;
    let skipped = 0;
    let revoked = 0;
    let stillSampled = 0;
    for (const m of b.members) {
      if (m.sampled) {
        if (m.verdict === "pass") pass += 1;
        else if (m.verdict === "fixed") fixed += 1;
        else {
          // pending 含 excluded：pending + pass + fixed = sampled_count（cfe5ae7）
          pending += 1;
          if (this.isExcluded(m)) excluded += 1;
        }
      }
      if (m.promotion === "promoted") promoted += 1;
      else if (m.promotion === "skipped") skipped += 1;
      else if (m.promotion === "revoked") revoked += 1;
      const row = this.byId.get(m.assetId);
      if (
        row &&
        !row.deleted &&
        row.baseline.state === "sampled" &&
        row.baseline.sampledBy === b.id
      ) {
        stillSampled += 1;
      }
    }
    // revoked 的成员也曾升级
    promoted += revoked;
    const sampled = b.members.filter((m) => m.sampled).length;
    // 决定之后冻结（cfe5ae7）：之后成员进出回收站不再改变 verdicts、excluded 与 pass_rate
    if (b.frozen) {
      ({ pending, pass, fixed, excluded } = b.frozen);
    }
    const S = sampled - excluded;
    const waiting = pending - excluded;
    const decidable =
      b.status === "open" && S >= 1 && (waiting === 0 || (pass + waiting) / S < b.passThreshold);
    const outcome = decidable
      ? waiting === 0 && pass / S >= b.passThreshold
        ? "passed"
        : "failed"
      : null;
    const passRate = b.frozen ? b.frozen.passRate : pass + fixed > 0 && S > 0 ? pass / S : null;
    const issue =
      (this.issues.isOpen("batch_failed", b.id) && this.issues.currentOf("batch_failed", b.id)) ||
      (this.issues.isOpen("batch_defects", b.id) && this.issues.currentOf("batch_defects", b.id)) ||
      null;
    return {
      batch_id: b.id,
      title: b.title,
      status: b.status,
      sample_rate: b.sampleRate,
      sample_seed: b.seed,
      pass_threshold: b.passThreshold,
      defect_threshold: b.defectThreshold,
      member_count: b.members.length,
      sampled_count: sampled,
      verdicts: { pending, pass, fixed },
      excluded,
      pass_rate: passRate,
      decidable,
      outcome_if_decided: outcome,
      promotion: { promoted, skipped, revoked, still_sampled: stillSampled },
      defects: b.defects,
      defect_rate: promoted > 0 ? b.defects / promoted : null,
      job_id: b.jobId,
      issue_id: issue ? issue.id : null,
      created_at: isoSeconds(b.createdAt),
      decided_at: b.decidedAt === null ? null : isoSeconds(b.decidedAt),
      closed_at: b.closedAt === null ? null : isoSeconds(b.closedAt),
    };
  }

  private checkRate(v: unknown, path: string): number {
    if (typeof v !== "number" || !(v > 0) || v > 1) {
      throw new MockHttpError(400, "invalid_request", path, { path });
    }
    return v;
  }

  /** 选择中可以入批的资源与三类跳过 */
  private batchEligibility(selection: Selection) {
    const rows = this.expand(selection);
    const skipped = { state: 0, in_open_batch: 0, inactive: 0 };
    // 不存在的 ID 计入 inactive（cfe5ae7）
    if (selection.kind === "ids") skipped.inactive += new Set(selection.ids).size - rows.length;
    const eligible: AssetRow[] = [];
    // 每个资源只计入一类，按 inactive → in_open_batch → state 的顺序判断
    for (const r of rows) {
      if (r.status !== "active") skipped.inactive += 1;
      else if (r.baseline.openBatch) skipped.in_open_batch += 1;
      else if (r.baseline.state !== "draft" && r.baseline.state !== "derived") skipped.state += 1;
      else eligible.push(r);
    }
    return { eligible, skipped };
  }

  previewBatch(body: ReviewBatchPreviewRequest): ReviewBatchPreview {
    const rate = this.checkRate(body?.sample_rate, "sample_rate");
    if (!body.selection) throw new MockHttpError(400, "invalid_request", "selection");
    const { eligible, skipped } = this.batchEligibility(body.selection);
    const n = eligible.length;
    return {
      eligible: n,
      skipped,
      sample_count: n === 0 ? 0 : sampleCount(n, rate),
    };
  }

  createBatch(body: ReviewBatchCreate, at = Date.now()): ReviewBatch {
    const title = typeof body?.title === "string" ? body.title.trim() : "";
    if (!title || title.length > 120) throw new MockHttpError(400, "invalid_request", "title");
    const rate = this.checkRate(body.sample_rate, "sample_rate");
    const pass = this.checkRate(body.pass_threshold, "pass_threshold");
    const defect =
      body.defect_threshold === undefined
        ? Math.max(decimalComplement(pass), 0.01)
        : this.checkRate(body.defect_threshold, "defect_threshold");
    let seed = body.sample_seed;
    if (seed !== undefined && (typeof seed !== "string" || seed.length < 1 || seed.length > 64)) {
      throw new MockHttpError(400, "invalid_request", "sample_seed");
    }
    seed ??= Array.from({ length: 16 }, () => Math.floor(this.random() * 16).toString(16)).join("");
    if (!body.selection) throw new MockHttpError(400, "invalid_request", "selection");
    const { eligible } = this.batchEligibility(body.selection);
    if (eligible.length === 0) throw new MockHttpError(409, "conflict", "no eligible assets");
    if (eligible.length > 100_000) throw new MockHttpError(400, "invalid_request", "too many");
    const id = this.newUlid(at);
    const s0 = seed;
    const order = [...eligible].sort((a, b) => cmpStr(sampleKey(s0, a.id), sampleKey(s0, b.id)));
    const k = sampleCount(order.length, rate);
    const members: BatchMember[] = order.map((r, i) => ({
      assetId: r.id,
      sampled: i < k,
      rank: i,
      entryRevision: r.baseline.revision,
      entryKey: r.baseline.key,
      entryProtected: r.baseline.protected,
      verdict: i < k ? "pending" : null,
      verdictRevision: null,
      promotion: null,
      defect: false,
      purged: false,
    }));
    const b: BatchRow = {
      id,
      title,
      status: "open",
      sampleRate: rate,
      seed,
      passThreshold: pass,
      defectThreshold: defect,
      members,
      byAsset: new Map(members.map((m) => [m.assetId, m])),
      createdAt: at,
      decidedAt: null,
      frozen: null,
      closedAt: null,
      jobId: null,
      defects: 0,
    };
    this.batches.set(id, b);
    for (const r of eligible) r.baseline.openBatch = id;
    this.version += 1;
    this.emit({ type: "review_batches.changed", batch_ids: [id] });
    this.changed(eligible.length <= 1000 ? eligible.map((r) => r.id) : null);
    return this.batchView(b);
  }

  getBatch(id: string): ReviewBatch {
    return this.batchView(this.requireBatch(id));
  }

  listBatches(
    statuses: ReviewBatchStatus[] | null,
    limit: number,
    cursor: string | null,
  ): ReviewBatchPage {
    const rows = [...this.batches.values()]
      .filter((b) => !statuses || statuses.includes(b.status))
      .sort((a, b) => b.createdAt - a.createdAt || cmpStr(b.id, a.id));
    // 游标为排序键（创建时间、batch_id）：上一页的最后一项不再符合筛选时仍能接着翻
    let start = 0;
    if (cursor !== null) {
      const key = decodeKey(cursor);
      if (!key || typeof key[0] !== "number" || typeof key[1] !== "string") {
        throw new MockHttpError(400, "invalid_request", "cursor");
      }
      const [at, id] = key as [number, string];
      start = rows.findIndex(
        (b) => b.createdAt < at || (b.createdAt === at && cmpStr(b.id, id) < 0),
      );
      if (start < 0) start = rows.length;
    }
    const slice = rows.slice(start, start + limit);
    const last = slice[slice.length - 1];
    return {
      items: slice.map((b) => this.batchView(b)),
      next_cursor:
        start + limit < rows.length && last ? encodeKey([last.createdAt, last.id]) : null,
    };
  }

  batchMembers(
    id: string,
    sampled: boolean | null,
    verdicts: BatchVerdict[] | null,
    limit: number,
    cursor: string | null,
  ): ReviewBatchMemberPage {
    const b = this.requireBatch(id);
    const rows = b.members
      .filter(
        (m) =>
          (sampled === null || m.sampled === sampled) &&
          (!verdicts || !m.sampled || (m.verdict !== null && verdicts.includes(m.verdict))),
      )
      .sort((x, y) => Number(y.sampled) - Number(x.sampled) || cmpStr(x.assetId, y.assetId));
    // 游标为排序键（抽中在前、asset_id）：上一页的最后一项不再符合筛选（例如有了结论）时仍能接着翻
    let start = 0;
    if (cursor !== null) {
      const m = /^([01]):([^:]+)$/.exec(cursor);
      if (!m) throw new MockHttpError(400, "invalid_request", "cursor");
      const rank = Number(m[1]);
      const asset = m[2] ?? "";
      start = rows.findIndex((x) => {
        const r = x.sampled ? 0 : 1;
        return r > rank || (r === rank && cmpStr(x.assetId, asset) > 0);
      });
      if (start < 0) start = rows.length;
    }
    const slice = rows.slice(start, start + limit);
    const last = slice[slice.length - 1];
    return {
      items: slice.map((m) => ({
        asset_id: m.assetId,
        // 已清除的成员：标题为空串（19ec86a）
        title: m.purged ? "" : (this.byId.get(m.assetId)?.title ?? ""),
        purged: m.purged,
        sampled: m.sampled,
        entry_revision: m.entryRevision,
        entry_protected: m.entryProtected,
        verdict: m.sampled ? m.verdict : null,
        verdict_revision: m.verdictRevision,
        promotion: m.promotion,
      })),
      next_cursor:
        start + limit < rows.length && last ? `${last.sampled ? 0 : 1}:${last.assetId}` : null,
    };
  }

  /** 决定、取消之后成员不再占用 open 批次的名额 */
  private releaseMembers(b: BatchRow) {
    for (const m of b.members) {
      const row = this.byId.get(m.assetId);
      if (row && row.baseline.openBatch === b.id) row.baseline.openBatch = null;
    }
  }

  decideBatch(id: string): ReviewBatch {
    const b = this.requireBatch(id);
    const view = this.batchView(b);
    if (!view.decidable || !view.outcome_if_decided) {
      throw new MockHttpError(409, "conflict", "batch is not decidable");
    }
    b.status = view.outcome_if_decided;
    b.decidedAt = Date.now();
    this.freeze(b, view);
    this.releaseMembers(b);
    if (b.status === "passed") {
      const members = b.members.filter((m) => !m.sampled);
      b.jobId = this.startBatchJob(
        b,
        "promote",
        members.map((m) => m.assetId),
      );
    } else {
      this.issues.openManual("batch_failed", b.id, Date.now());
      this.issuesDirty = true;
    }
    this.version += 1;
    this.emit({ type: "review_batches.changed", batch_ids: [b.id] });
    this.flushIssues();
    return this.batchView(b);
  }

  cancelBatch(id: string): ReviewBatch {
    const b = this.requireBatch(id);
    if (b.status !== "open") throw new MockHttpError(409, "conflict", "batch is not open");
    b.status = "cancelled";
    b.closedAt = Date.now();
    this.releaseMembers(b);
    this.version += 1;
    this.emit({ type: "review_batches.changed", batch_ids: [b.id] });
    return this.batchView(b);
  }

  revokeBatch(id: string): ReviewBatch {
    const b = this.requireBatch(id);
    if (b.status !== "passed") throw new MockHttpError(409, "conflict", "batch is not passed");
    const job = b.jobId ? this.jobs.get(b.jobId) : undefined;
    if (job && (job.job.status === "queued" || job.job.status === "running")) {
      throw new MockHttpError(409, "conflict", "promotion in progress");
    }
    b.status = "revoked";
    b.closedAt = Date.now();
    const targets = b.members
      .filter((m) => {
        const row = this.byId.get(m.assetId);
        return (
          row && !row.deleted && row.baseline.state === "sampled" && row.baseline.sampledBy === b.id
        );
      })
      .map((m) => m.assetId);
    b.jobId = this.startBatchJob(b, "revoke", targets);
    // 撤销时本批次的 batch_defects 问题自动解决
    if (this.issues.sync("batch_defects", b.id, false, Date.now())) this.issuesDirty = true;
    this.version += 1;
    this.emit({ type: "review_batches.changed", batch_ids: [b.id] });
    this.flushIssues();
    return this.batchView(b);
  }

  private startBatchJob(b: BatchRow, op: "promote" | "revoke", assetIds: string[]): string {
    const job = this.baseJob(
      op === "promote" ? "review_promote" : "review_revoke",
      b.title,
      Date.now(),
    );
    const items: JobItem[] = assetIds.map((id) => ({
      item_key: id,
      label: this.byId.get(id)?.title ?? id,
      status: "pending",
      error: null,
      asset_id: id,
    }));
    const work: WorkItem[] = assetIds.map((id) => ({ kind: "batch", key: id, assetId: id }));
    job.progress.total = items.length;
    const jr = this.putJob(job, items, work, null);
    jr.batch = { batchId: b.id, op, changed: 0, skipped: 0 };
    if (items.length === 0) this.finishJob(jr, "done");
    else this.enqueue(jr);
    return job.job_id;
  }

  /** 升级或撤销一个成员 */
  private batchItem(j: JobRow, item: JobItem, id: string, changed: string[]) {
    const st = j.batch;
    const b = st ? this.batches.get(st.batchId) : undefined;
    const m = b?.byAsset.get(id);
    const row = this.byId.get(id);
    const skip = () => {
      if (st) st.skipped += 1;
      if (m && st?.op === "promote") m.promotion = "skipped";
      item.status = "done";
      j.job.progress.done += 1;
    };
    // 已清除的成员不会被升级（同一 asset_id 再导入的资源也不是成员）
    if (!st || !b || !m || m.purged || !row || row.deleted) return skip();
    const rb = row.baseline;
    if (st.op === "promote") {
      // 处理到该成员时判断：不是其它 open 批次的成员（cfe5ae7）
      const eligible =
        row.status === "active" &&
        rb.revision === m.entryRevision &&
        (rb.state === "draft" || rb.state === "derived") &&
        (rb.openBatch === null || rb.openBatch === undefined);
      if (!eligible) return skip();
      this.writeSystemRevision(row, "batch_pass", `batch:${b.id}`, "sampled", false);
      rb.sampledBy = b.id;
      m.promotion = "promoted";
    } else {
      if (rb.state !== "sampled" || rb.sampledBy !== b.id) return skip();
      this.writeSystemRevision(row, "batch_revoke", `batch:${b.id}`, "draft", m.entryProtected);
      rb.sampledBy = null;
      m.promotion = "revoked";
    }
    st.changed += 1;
    item.status = "done";
    j.job.progress.done += 1;
    changed.push(id);
    this.syncAssetIssues([row]);
    this.queueJobEvents(j, id, rb.revision, b.id);
  }

  /** 抽检与统一任务的事件先记下，随任务的节奏合并推送（flushJobEvents） */
  private queueJobEvents(j: JobRow, assetId: string, revision: number, batchId: string | null) {
    j.pending ??= { baseline: new Map(), batches: new Set() };
    j.pending.baseline.set(assetId, revision);
    if (batchId) j.pending.batches.add(batchId);
  }

  private flushJobEvents(j: JobRow) {
    const p = j.pending;
    if (!p) return;
    if (p.baseline.size > 0) {
      this.emit({
        type: "baseline.changed",
        items:
          p.baseline.size > 1000
            ? []
            : [...p.baseline].map(([asset_id, revision]) => ({ asset_id, revision })),
      });
      p.baseline.clear();
    }
    if (p.batches.size > 0) {
      this.emit({ type: "review_batches.changed", batch_ids: [...p.batches] });
      p.batches.clear();
    }
  }

  /** 内容不变、状态改变的系统修订（批次升级与撤销） */
  private writeSystemRevision(
    row: AssetRow,
    action: RevisionAction,
    actor: string,
    state: ReviewState,
    prot: boolean,
  ) {
    const b = row.baseline;
    const history = this.historyOf(row);
    const now = Date.now();
    const revision = b.revision + 1;
    history.push({
      revision,
      action,
      actor,
      state,
      protected: prot,
      proposalIds: [],
      content: structuredClone(b.content),
      createdAt: now,
    });
    Object.assign(b, { revision, state, protected: prot, updatedAt: now });
    this.version += 1;
  }

  /** 抽检任务的结果 */
  private finishBatchJob(j: JobRow) {
    const st = j.batch;
    if (j.job.kind === "review_promote" || j.job.kind === "review_revoke") {
      j.job.result = { kind: j.job.kind, changed: st?.changed ?? 0, skipped: st?.skipped ?? 0 };
    }
    if (st) {
      const b = this.batches.get(st.batchId);
      if (b) this.syncBatchDefects(b);
      this.emit({ type: "review_batches.changed", batch_ids: [st.batchId] });
    }
    this.flushIssues();
  }

  /**
   * 人工提交的批次结论与事后缺陷，在写入新修订之后调用：
   * 抽中、pending 的成员：结果为 verified 时按内容与入批时比较记 pass / fixed，clear 记 fixed，存草稿不记；
   * sampled 资源的内容被人工改变：记一次事后缺陷
   */
  private recordBatchVerdict(
    row: AssetRow,
    action: BaselineCommit["action"],
    before: { state: ReviewState; key: string; sampledBy: string | null },
  ): "pass" | "fixed" | null {
    const b = row.baseline;
    let verdict: "pass" | "fixed" | null = null;
    const open = b.openBatch ? this.batches.get(b.openBatch) : undefined;
    const m = open?.byAsset.get(row.id);
    if (open && m?.sampled && m.verdict === "pending") {
      // 按动作记录（748c4a8）：verify、revert 与 clear 都记录，结果因内容为空而是 empty 时同样记录
      if (action === "verify" || action === "revert" || action === "clear") {
        verdict = b.key === m.entryKey ? "pass" : "fixed";
      }
      if (verdict) {
        m.verdict = verdict;
        m.verdictRevision = b.revision;
        this.emit({ type: "review_batches.changed", batch_ids: [open.id] });
      }
    }
    if (before.state === "sampled" && before.sampledBy) {
      const batch = this.batches.get(before.sampledBy);
      const bm = batch?.byAsset.get(row.id);
      if (batch && bm && before.key !== b.key && !bm.defect) {
        bm.defect = true;
        batch.defects += 1;
        this.syncBatchDefects(batch);
        this.emit({ type: "review_batches.changed", batch_ids: [batch.id] });
      }
      if (b.state !== "sampled") b.sampledBy = null;
    }
    return verdict;
  }

  /** Baseline.review_batch：所在的 open 批次，否则使它升为 sampled 的批次 */
  private baselineBatch(row: AssetRow): BaselineReviewBatch | null {
    const b = row.baseline;
    const id = b.openBatch ?? (b.state === "sampled" ? b.sampledBy : null);
    const batch = id ? this.batches.get(id) : undefined;
    const m = batch?.byAsset.get(row.id);
    if (!batch || !m || m.purged) return null;
    return {
      batch_id: batch.id,
      title: batch.title,
      status: batch.status,
      sampled: m.sampled,
      verdict: m.sampled ? m.verdict : null,
      entry_revision: m.entryRevision,
    };
  }

  /** 预置批次：一个已通过（未抽中的成员升为 sampled）与一个 open（部分结论） */
  private seedBatches(now: number) {
    // 取最早导入的草稿：资源库默认按导入时间倒序，最前面的草稿留给交互（走查从那里发起批次）
    const drafts = this.rows
      .filter((r) => r.status === "active" && r.baseline.state === "draft" && !r.baseline.openBatch)
      .reverse();
    if (drafts.length < 260) return;
    const passed = this.createBatch(
      {
        title: "雨夜街景 · 第一批",
        selection: { kind: "ids", ids: drafts.slice(0, 40).map((r) => r.id) },
        sample_rate: 0.1,
        pass_threshold: 0.9,
        sample_seed: "seed-passed",
      },
      now - 5 * 86400_000,
    );
    const pb = this.batches.get(passed.batch_id);
    if (pb) {
      for (const m of pb.members) {
        if (!m.sampled) continue;
        const row = this.byId.get(m.assetId);
        if (!row) continue;
        this.writeSystemRevision(row, "verify", "human", "verified", false);
        m.verdict = "pass";
        m.verdictRevision = row.baseline.revision;
      }
      this.freeze(pb, this.batchView(pb));
      pb.status = "passed";
      pb.decidedAt = now - 4 * 86400_000;
      this.releaseMembers(pb);
      for (const m of pb.members) {
        if (m.sampled) continue;
        const row = this.byId.get(m.assetId);
        if (!row) continue;
        this.writeSystemRevision(row, "batch_pass", `batch:${pb.id}`, "sampled", false);
        row.baseline.sampledBy = pb.id;
        m.promotion = "promoted";
      }
    }
    const open = this.createBatch(
      {
        title: "WD14 草稿抽检",
        selection: { kind: "ids", ids: drafts.slice(40, 240).map((r) => r.id) },
        sample_rate: 0.05,
        pass_threshold: 0.95,
        sample_seed: "seed-open",
      },
      now - 86400_000,
    );
    const ob = this.batches.get(open.batch_id);
    const first = ob?.members.find((m) => m.sampled);
    const row = first ? this.byId.get(first.assetId) : undefined;
    if (ob && first && row) {
      this.writeSystemRevision(row, "verify", "human", "verified", false);
      first.verdict = "pass";
      first.verdictRevision = row.baseline.revision;
    }
    this.version += 1;
  }

  // ---------- M2a · 标注 ----------

  annotators(): Annotator[] {
    return [
      {
        provider: WD14,
        kinds: ["tags", "rating"],
        available:
          this.runtime.status === "available" && this.models.some((m) => m.status === "available"),
        problem: null,
        model: null,
      },
      ...this.remote.annotators(),
    ];
  }

  private requireModel(id: unknown): Model {
    const m = this.models.find((x) => x.model_id === id);
    if (!m) throw new MockHttpError(404, "not_found", "model not found");
    return m;
  }

  annotate(body: AnnotateRequest): Job {
    const sel = body.selection;
    if (!sel || (sel.kind !== "ids" && sel.kind !== "filter")) {
      throw new MockHttpError(400, "invalid_request", "selection");
    }
    if (!Array.isArray(body.runs) || body.runs.length < 1 || body.runs.length > 4) {
      throw new MockHttpError(400, "invalid_request", "runs");
    }
    const providers = new Set<string>();
    const seen = { region: 0, description: 0 };
    const runs: AnnotateRun[] = body.runs.map((run, i) =>
      this.annotateRun(run, i, providers, seen),
    );
    // 远程提供方的检查在格式校验之后（不连接提供方）
    for (const run of runs) this.checkRemoteRun(run);
    const rows = this.expand(sel).filter((r) => r.status === "active");
    const subject = runs.map((r) => (r.type === "tagger" ? r.modelId : r.provider)).join(", ");
    const job = this.baseJob("annotate", subject, Date.now());
    job.resource_class = runs.some((r) => r.type === "description")
      ? "llm"
      : runs.some((r) => r.type === "region")
        ? "net"
        : this.runtime.active === "cpu" || this.runtime.active === null
          ? "cpu"
          : "gpu";
    const items: JobItem[] = rows.map((r) => ({
      item_key: r.id,
      label: r.title,
      status: "pending",
      error: null,
      asset_id: r.id,
    }));
    const work: WorkItem[] = rows.map((r) => ({ kind: "annotate", key: r.id, assetId: r.id }));
    job.progress.total = items.length;
    const jr = this.putJob(job, items, work, null);
    jr.annotate = {
      runs,
      remote: runs.some((r) => r.type !== "tagger"),
      autoFilled: 0,
      proposed: 0,
      unchanged: 0,
      newTerms: 0,
      importedTerms: 0,
      baselineItems: new Map(),
      proposalAssets: new Set(),
      termsChanged: false,
    };
    if (items.length === 0) {
      this.finishJob(jr, "done");
      return this.snap(jr);
    }
    this.enqueue(jr);
    return this.snap(jr);
  }

  /** 校验一个 run 的格式（400）与模型（404、409 model_unavailable） */
  private annotateRun(
    raw: unknown,
    i: number,
    providers: Set<string>,
    seen: { region: number; description: number },
  ): AnnotateRun {
    const path = `runs[${i}]`;
    const bad = (sub: string, message = `invalid ${sub}`) =>
      new MockHttpError(400, "invalid_request", message, { path: `${path}${sub}` });
    if (!raw || typeof raw !== "object") throw bad("");
    const run = raw as Record<string, unknown>;
    const provider = run.provider;
    if (typeof provider !== "string") throw bad(".provider");
    if (providers.has(provider)) throw bad(".provider", "duplicate provider");
    providers.add(provider);
    const known = (keys: string[]) => {
      for (const k of Object.keys(run))
        if (!keys.includes(k)) throw bad(`.${k}`, `unknown field ${k}`);
    };
    if (run.type === "tagger") {
      if (provider !== WD14) throw bad(".provider");
      const model = this.requireModel(run.model_id as string);
      const inRange = (v: unknown) => v === undefined || (typeof v === "number" && v > 0 && v < 1);
      if (!inRange(run.general_threshold) || !inRange(run.character_threshold)) {
        throw bad("", "threshold");
      }
      const kinds = (run.kinds as ("tags" | "rating")[] | undefined) ?? ["tags", "rating"];
      if (
        !Array.isArray(kinds) ||
        kinds.length === 0 ||
        kinds.some((k) => k !== "tags" && k !== "rating") ||
        new Set(kinds).size !== kinds.length
      ) {
        throw bad(".kinds");
      }
      if (model.status !== "available" || this.runtime.status !== "available") {
        throw new MockHttpError(409, "model_unavailable", "model unavailable", {
          problem: model.problem ?? this.runtime.problem ?? "load_failed",
        });
      }
      return {
        type: "tagger",
        modelId: model.model_id,
        kinds,
        general: (run.general_threshold as number | undefined) ?? model.thresholds.general,
        character: (run.character_threshold as number | undefined) ?? model.thresholds.character,
      };
    }
    if (run.type === "region") {
      known(["type", "provider", "queries", "max_boxes_per_query", "merge_related", "overlap_iou"]);
      seen.region += 1;
      if (seen.region > 1) throw bad(".type", "at most one region run");
      if (!/^region:[a-z0-9][a-z0-9._-]{0,63}$/.test(provider)) throw bad(".provider");
      const q = (run.queries ?? {}) as Record<string, unknown>;
      if (typeof q !== "object" || q === null) throw bad(".queries");
      for (const k of Object.keys(q)) {
        if (!["localizable_terms", "custom", "fixed"].includes(k)) throw bad(`.queries.${k}`);
      }
      const localizable = q.localizable_terms ?? true;
      if (typeof localizable !== "boolean") throw bad(".queries.localizable_terms");
      const custom = q.custom ?? [];
      if (!Array.isArray(custom) || custom.length > 16) throw bad(".queries.custom");
      const trimmed = custom.map((c, k) => {
        const v = typeof c === "string" ? c.trim() : "";
        const control = [...v].some((ch) => ch.charCodeAt(0) < 0x20 || ch.charCodeAt(0) === 0x7f);
        if (v.length < 1 || v.length > 64 || control) throw bad(`.queries.custom[${k}]`);
        return v;
      });
      if (new Set(trimmed).size !== trimmed.length) throw bad(".queries.custom");
      const fixed = q.fixed ?? [];
      if (
        !Array.isArray(fixed) ||
        fixed.some((f) => f !== "watermark" && f !== "text" && f !== "border") ||
        new Set(fixed).size !== fixed.length
      ) {
        throw bad(".queries.fixed");
      }
      if (!localizable && trimmed.length === 0 && fixed.length === 0) {
        throw bad(".queries", "no queries");
      }
      const maxBoxes = run.max_boxes_per_query ?? 4;
      if (
        typeof maxBoxes !== "number" ||
        !Number.isInteger(maxBoxes) ||
        maxBoxes < 1 ||
        maxBoxes > 16
      ) {
        throw bad(".max_boxes_per_query");
      }
      const mergeRelated = run.merge_related ?? true;
      if (typeof mergeRelated !== "boolean") throw bad(".merge_related");
      const overlapIou = run.overlap_iou ?? 0.8;
      if (typeof overlapIou !== "number" || !(overlapIou >= 0.5 && overlapIou <= 0.95)) {
        throw bad(".overlap_iou");
      }
      return {
        type: "region",
        provider,
        params: {
          localizable,
          custom: trimmed,
          fixed: fixed as FixedQuery[],
          maxBoxes,
          mergeRelated,
          overlapIou,
        },
      };
    }
    if (run.type === "description") {
      known(["type", "provider", "references", "max_reference_terms", "prompt"]);
      seen.description += 1;
      if (seen.description > 1) throw bad(".type", "at most one description run");
      if (!/^llm:[a-z0-9][a-z0-9._-]{0,63}\/[a-z0-9][a-z0-9._-]{0,63}$/.test(provider)) {
        throw bad(".provider");
      }
      const refs = (run.references ?? {}) as Record<string, unknown>;
      if (typeof refs !== "object" || refs === null) throw bad(".references");
      const flag = (k: string) => {
        const v = refs[k] ?? true;
        if (typeof v !== "boolean") throw bad(`.references.${k}`);
        return v;
      };
      for (const k of Object.keys(refs)) {
        if (!["character", "localizable", "other_general", "regions"].includes(k)) {
          throw bad(`.references.${k}`);
        }
      }
      const maxTerms = run.max_reference_terms ?? 48;
      if (
        typeof maxTerms !== "number" ||
        !Number.isInteger(maxTerms) ||
        maxTerms < 0 ||
        maxTerms > 128
      ) {
        throw bad(".max_reference_terms");
      }
      // 提示词：预设（用途为画面描述）与版本存在，否则 400（details.path 为 runs[i].prompt）
      const prompt =
        run.prompt === undefined ? null : this.prompts.checkRef(run.prompt, `${path}.prompt`);
      return {
        type: "description",
        provider,
        params: {
          character: flag("character"),
          localizable: flag("localizable"),
          otherGeneral: flag("other_general"),
          regions: flag("regions"),
          maxTerms,
        },
        prompt,
        resolved: null,
      };
    }
    throw bad(".type");
  }

  /** 远程提供方（或模型）不存在、引用的凭据不存在：409 */
  private checkRemoteRun(run: AnnotateRun) {
    const problem = this.remoteProblem(run);
    if (!problem) return;
    throw new MockHttpError(409, problem.code, `${run.type} provider unavailable`, {
      provider: problem.provider,
      problem: problem.problem,
    });
  }

  private remoteProblem(
    run: AnnotateRun,
  ): { code: "llm_unavailable" | "region_unavailable"; provider: string; problem: string } | null {
    if (run.type === "region") {
      const p = this.remote.regionProvider(run.provider);
      const problem = !p
        ? "not_found"
        : !this.remote.hasCredential(p.credential)
          ? "credential_missing"
          : null;
      return problem ? { code: "region_unavailable", provider: run.provider, problem } : null;
    }
    if (run.type === "description") {
      const found = this.remote.llmModel(run.provider);
      const problem = !found
        ? "not_found"
        : !this.remote.hasCredential(found.provider.credential)
          ? "credential_missing"
          : null;
      return problem ? { code: "llm_unavailable", provider: run.provider, problem } : null;
    }
    return null;
  }

  /**
   * 开始处理资源之前：加载模型会话；读取远程提供方的配置（区域提供方另读 /info）。
   * 模型不可用、提供方不存在或缺少凭据、/info 不是 descrit.region.v1：任务整体失败
   */
  private prepareAnnotate(a: AnnotateState): JobError | null {
    let settingsChanged = false;
    for (const run of a.runs) {
      if (run.type !== "tagger") {
        const problem = this.remoteProblem(run);
        if (problem) {
          return {
            code: problem.code,
            message: `${problem.provider}: ${problem.problem}`,
            provider: problem.provider,
          };
        }
        if (run.type === "region") {
          const p = this.remote.regionProvider(run.provider);
          if (!p || !this.remote.regionInfo(p.baseUrl)) {
            return {
              code: "region_unavailable",
              message: `${run.provider}: /info failed`,
              provider: run.provider,
            };
          }
        }
        // 提示词在每次开始执行时解析（跟随最新的取这时的最新版本）；预设已被删除时任务整体失败
        if (run.type === "description") {
          run.resolved = this.prompts.resolve(run.prompt);
          if (!run.resolved) {
            return {
              code: "prompt_not_found",
              message: `prompt preset ${run.prompt?.preset ?? DESCRIPTION_BUILTIN} not found`,
            };
          }
        }
        continue;
      }
      const m = this.models.find((x) => x.model_id === run.modelId);
      if (m?.status !== "available") {
        return {
          code: "model_unavailable",
          message: `model unavailable: ${m?.problem ?? "files_missing"}`,
        };
      }
      if (!m.loaded) {
        this.loadModel(m);
        settingsChanged = true;
      }
    }
    if (settingsChanged) this.emit({ type: "settings.changed" });
    return null;
  }

  /**
   * 立即熔断（setAnnotateFailure 的 scope 为 job）：第一项的这一步发出请求后失败，任务整体失败。
   * 这一项保持 pending、没有 error，调用记录照常写入，带这一步的错误
   */
  private tripBreaker(j: JobRow): JobError | null {
    const a = j.annotate;
    const failing = a ? this.failingRun(a) : null;
    const f = this.annotateFailure;
    if (!a || !failing || f?.scope !== "job") return null;
    const error: JobError = {
      code: f.code,
      message: "circuit breaker: provider unavailable",
      provider: failing.provider,
    };
    const item = j.items.find((it) => it.status === "pending");
    const row = item?.asset_id ? this.byId.get(item.asset_id) : undefined;
    if (row && !row.deleted && row.status === "active") {
      this.writeFailedCalls(row, a, failing, j.job.job_id, {
        code: f.code,
        message: `${failing.type}: ${f.code}`,
        provider: failing.provider,
      });
    }
    return error;
  }

  /**
   * 测试与演示用：远程标注失败（scope job：任务整体失败；items：每一项失败）。
   * run 为出错的 run 的类型，默认按错误码（region_unavailable 为区域，其余为画面描述）
   */
  setAnnotateFailure(failure: AnnotateFailure | null) {
    this.annotateFailure = failure;
  }

  /** 任务项各步的调用记录（只有 annotate 任务的项有，其它任务的项为空列表） */
  listJobItemCalls(jobId: string, itemKey: string): JobItemCallStep[] {
    const j = this.requireJob(jobId);
    const item = j.items.find((it) => it.item_key === itemKey);
    if (!item) throw new MockHttpError(404, "not_found", "job item not found");
    if (j.job.kind !== "annotate") return [];
    const steps = (j.annotate?.runs ?? []).flatMap((r) => (r.type === "tagger" ? [] : [r.type]));
    return this.calls.forJobItem(jobId, itemKey, item.asset_id ?? null, steps);
  }

  /** 资源各步最近一次的调用记录（回收站中的资源照常返回） */
  listAssetCalls(assetId: string): CallSummary[] {
    const row = this.byId.get(assetId);
    if (!row || row.deleted) throw new MockHttpError(404, "not_found", "asset not found");
    return this.calls.forAsset(assetId);
  }

  /** 完整的记录；prompt.name 为预设现在的名称（改名之后随之变化，已被删除时为 null） */
  getCall(callId: string): CallRecord {
    const r = this.calls.get(callId);
    if (r.prompt) r.prompt.name = this.prompts.nameOf(r.prompt.preset);
    return r;
  }

  /** 重新生成的发送图像：资源的画面、发送的尺寸与比对结果；资源已被清除时 404 */
  callImage(callId: string, index: number) {
    const { image, assetId, match } = this.calls.image(callId, index);
    return { image, source: this.mediaSource(assetId), match };
  }

  /** setAnnotateFailure 指定的出错的远程 run；没有时取第一个远程 run */
  private failingRun(a: AnnotateState): Exclude<AnnotateRun, { type: "tagger" }> | null {
    const f = this.annotateFailure;
    if (!f || !a.remote) return null;
    const type = f.run ?? (f.code === "region_unavailable" ? "region" : "description");
    const remote = a.runs.filter(
      (r): r is Exclude<AnnotateRun, { type: "tagger" }> => r.type !== "tagger",
    );
    return remote.find((r) => r.type === type) ?? remote[0] ?? null;
  }

  private loadModel(m: Model) {
    m.loaded = true;
    m.sha256 = MODEL_SHA[m.model_id] ?? fakeSha256(hash32(m.model_id));
    m.input_size = 448;
  }

  private annotateItem(j: JobRow, item: JobItem, assetId: string, changed: string[]) {
    const a = j.annotate;
    const row = this.byId.get(assetId);
    if (!a || !row || row.deleted || row.status !== "active") {
      this.failItem(j, item, "not_found", "asset is gone or in trash");
      return;
    }
    const failing = this.failingRun(a);
    if (failing && this.annotateFailure?.scope === "items") {
      const code = this.annotateFailure.code;
      this.failItem(j, item, code, `${failing.type}: ${code}`, failing.provider);
      this.writeFailedCalls(row, a, failing, j.job.job_id, item.error as JobError);
      return;
    }
    const b = row.baseline;
    const now = Date.now();
    const out = taggerOutput(row.seed);
    const canFill = b.state === "empty" || (b.state === "draft" && !b.protected);
    const next: BaselineContent = structuredClone(b.content);
    const applied: ProposalRow[] = [];
    let touched = false;
    /** 本次 tagger 的结果（含进入待审的），作为区域与描述的参考 */
    const tagged = new Map<string, { category: TermCategory; confidence: number }>();
    const taggers = a.runs.filter((r): r is TaggerRunState => r.type === "tagger");
    for (const run of taggers) {
      if (!run.kinds.includes("tags")) continue;
      const vocab = this.modelVocab(run.modelId);
      for (const t of out.tags) {
        if (t.score < (t.category === "character" ? run.character : run.general)) continue;
        const name = this.terms.resolveForProvider(t.name, vocab)?.name ?? t.name;
        if (!tagged.has(name)) tagged.set(name, { category: t.category, confidence: t.score });
      }
    }
    for (const run of taggers) {
      const pv = this.providerVersion(run.modelId);
      const ph = paramsHash(run.general, run.character);
      for (const kind of run.kinds) {
        const supersede = () => {
          for (const p of row.proposals ?? []) {
            if (p.provider === WD14 && p.kind === kind && p.status === "pending") {
              p.status = "superseded";
              touched = true;
            }
          }
        };
        if (canFill && this.autofill[kind] === WD14) {
          supersede();
          if (kind === "tags") {
            const sel = out.tags
              .filter((t) => t.score >= (t.category === "character" ? run.character : run.general))
              .sort((x, y) =>
                x.category !== y.category
                  ? x.category === "character"
                    ? -1
                    : 1
                  : y.score - x.score,
              );
            const vocab = this.modelVocab(run.modelId);
            const resolveName = (n: string) => this.terms.resolveForProvider(n, vocab)?.name ?? n;
            const names = [...new Set(sel.map((t) => resolveName(t.name)))];
            const before = next.tags;
            if (canonical(names) === canonical(before)) {
              a.unchanged += 1;
              continue;
            }
            const entries: EntryRow[] = sel
              .map((t) => resolveName(t.name))
              .filter((n, i, arr) => arr.indexOf(n) === i && !b.content.tags.includes(n))
              .map((n) => ({
                key: `add:${n}`,
                op: "add" as const,
                tag: n,
                confidence: sel.find((t) => t.name === n)?.score ?? 1,
                resolution: "applied" as const,
              }));
            next.tags = names;
            const keep = new Set(names);
            next.items = next.items.map((it) => ({
              ...it,
              terms: it.terms.filter((t) => keep.has(t)),
            }));
            applied.push(this.appliedProposal(row, "tags", pv, ph, entries, null, now));
            a.autoFilled += 1;
          } else {
            const top = topRating(out.rating);
            if (next.rating === top.value) {
              a.unchanged += 1;
              continue;
            }
            next.rating = top.value;
            applied.push(
              this.appliedProposal(
                row,
                "rating",
                pv,
                ph,
                [
                  {
                    key: "set",
                    op: "set",
                    rating: top.value,
                    confidence: top.confidence,
                    resolution: "applied",
                  },
                ],
                { ...out.rating },
                now,
              ),
            );
            a.autoFilled += 1;
          }
        } else {
          const before = (row.proposals ?? []).map((p) => `${p.id}:${p.status}`).join();
          const r = this.propose(
            row,
            kind,
            out,
            { general: run.general, character: run.character },
            pv,
            ph,
            now,
          );
          if (r === "proposed") a.proposed += 1;
          else a.unchanged += 1;
          if ((row.proposals ?? []).map((p) => `${p.id}:${p.status}`).join() !== before)
            touched = true;
        }
      }
    }
    const remote = this.remoteAnnotate(row, a, next, canFill, tagged, now, j.job.job_id);
    applied.push(...remote.applied);
    if (remote.touched) touched = true;
    if (applied.length > 0) {
      next.nl_links = cascadeLinks(next).nl_links;
      this.historyOf(row);
      // 只有自动填充写进基准的名称才新建词条（分类取自模型的参考词库）
      const vocab = this.modelVocab(taggers[0]?.modelId ?? "");
      for (const t of next.tags) {
        if (!this.terms.resolveRow(t)) {
          this.terms.createForProvider(t, vocab);
          a.newTerms += 1;
          a.termsChanged = true;
        }
      }
      this.terms.adjustUsage(b.content.tags, next.tags);
      for (const p of applied) this.addProposal(row, p);
      const revision = b.revision + 1;
      b.history?.push({
        revision,
        action: "auto_fill",
        actor: applied[0]?.provider ?? WD14,
        state: "draft",
        protected: false,
        proposalIds: applied.map((p) => p.id),
        content: next,
        createdAt: now,
      });
      Object.assign(b, {
        revision,
        state: "draft",
        protected: false,
        content: next,
        key: canonical(next),
        updatedAt: now,
      });
      a.baselineItems.set(row.id, revision);
      touched = true;
    }
    if (touched) {
      a.proposalAssets.add(row.id);
      changed.push(row.id);
      this.version += 1;
      this.syncAssetIssues([row]);
    }
    item.status = "done";
    j.job.progress.done += 1;
  }

  /** 参考词条：写入后的基准 tags 在前，加上本次 tagger 的结果 */
  private refTerms(
    tags: readonly string[],
    tagged: ReadonlyMap<string, { category: TermCategory; confidence: number }>,
  ): RefTerm[] {
    const names = [...tags, ...[...tagged.keys()].filter((n) => !tags.includes(n))];
    return names.map((name) => {
      const row = this.terms.resolveRow(name);
      const category = row?.category ?? tagged.get(name)?.category ?? "unknown";
      return {
        name,
        category,
        localizable: row
          ? (row.localizableManual ?? defaultLocalizable(row))
          : defaultLocalizable({ name, category, traits: [] }),
        confidence: tagged.get(name)?.confidence ?? null,
      };
    });
  }

  /** 区域查询之间的关系所需的词表事实：等价类与（按等价类的）蕴含 */
  private termRelations(): TermRelations {
    return {
      sameClass: (a, b) => this.terms.classNames(a)?.has(b) ?? false,
      implies: (specific, generic) => this.terms.expand(generic)?.has(specific) ?? false,
    };
  }

  /** 同一提供方、同一类型仍在待审的提议改为 superseded */
  private supersede(row: AssetRow, provider: string, kind: ProposalRow["kind"]): boolean {
    let changed = false;
    for (const p of row.proposals ?? []) {
      if (p.provider === provider && p.kind === kind && p.status === "pending") {
        p.status = "superseded";
        changed = true;
      }
    }
    return changed;
  }

  /**
   * 同一提供方、同一次运行的参数（provider_version 与 params_hash 都相同，与服务端一致）被拒绝过的条目键；
   * 参数不同时拒绝不沿用
   */
  private rejectedKeys(
    row: AssetRow,
    provider: string,
    kind: ProposalRow["kind"],
    run: { pv: string; ph: string },
  ): Set<string> {
    const out = new Set<string>();
    for (const p of row.proposals ?? []) {
      if (p.provider !== provider || p.kind !== kind) continue;
      if (p.providerVersion !== run.pv || p.paramsHash !== run.ph) continue;
      for (const e of p.entries) if (e.resolution === "rejected") out.add(e.key);
    }
    return out;
  }

  /** 与仍在待审的上一条相同（同一次运行的参数，且 open 条目的键相同）：不新建 */
  private samePending(
    row: AssetRow,
    provider: string,
    kind: ProposalRow["kind"],
    run: { pv: string; ph: string },
    keys: readonly string[],
  ): boolean {
    const last = (row.proposals ?? []).find(
      (p) => p.provider === provider && p.kind === kind && p.status === "pending",
    );
    if (!last || last.providerVersion !== run.pv || last.paramsHash !== run.ph) return false;
    const open = last.entries.filter((e) => e.resolution === "open").map((e) => e.key);
    return open.length === keys.length && keys.every((k) => open.includes(k));
  }

  /**
   * 区域与画面描述（在 tagger 之后依次执行）：主来源且可以填入时写进 next（items 整体替换；
   * nl 另需通过门槛且为空），其余为待审的提议；描述认为与画面矛盾、且在写入后 tags 中的词条为 tags 提议的 remove 条目
   */
  private remoteAnnotate(
    row: AssetRow,
    a: AnnotateState,
    next: BaselineContent,
    canFill: boolean,
    tagged: ReadonlyMap<string, { category: TermCategory; confidence: number }>,
    now: number,
    jobId: string,
  ): { applied: ProposalRow[]; touched: boolean } {
    const applied: ProposalRow[] = [];
    let touched = false;
    const b = row.baseline;
    /** 这一项中各步产生的提议（写进调用记录的 proposal_ids） */
    const stepIds = { region: [] as string[], description: [] as string[] };
    const make = (
      status: "pending" | "applied",
      kind: ProposalRow["kind"],
      provider: string,
      providerVersion: string,
      paramsHash: string,
      entries: EntryRow[],
      signals?: NlSignals | ItemsSignals,
    ): ProposalRow => {
      const p: ProposalRow = {
        id: this.newUlid(now),
        assetId: row.id,
        kind,
        provider,
        providerVersion,
        paramsHash,
        status,
        baseRevision: b.revision,
        entries,
        scores: null,
        signals,
        createdAt: now,
      };
      stepIds[kind === "items" ? "region" : "description"].push(p.id);
      return p;
    };
    const pending = (p: ProposalRow) => {
      this.addProposal(row, p);
      touched = true;
    };
    /** 本次区域的结果（含进入待审的），作为描述的区域参考 */
    let found: BaselineItem[] = [];
    for (const run of a.runs) {
      if (run.type !== "region") continue;
      const rp = this.remote.regionProvider(run.provider);
      const info = rp ? this.remote.regionInfo(rp.baseUrl) : null;
      if (!rp || !info) continue;
      const pv = `${info.model}@${info.revision ?? "-"}`;
      const ph = regionParamsKey(run.params);
      const out = regionOutput({
        seed: row.seed,
        provider: run.provider,
        model: info.model,
        size: { width: row.width, height: row.height },
        terms: this.refTerms(next.tags, tagged),
        params: run.params,
        maxQueries: info.max_queries,
        relations: this.termRelations(),
      });
      const rejected = this.rejectedKeys(row, run.provider, "items", { pv, ph });
      const entries = out.entries.filter((e) => !rejected.has(e.key));
      found = entries.map((e) => e.item);
      const rows = (resolution: EntryRow["resolution"]): EntryRow[] =>
        entries.map((e) => ({
          key: e.key,
          op: "add",
          confidence: null,
          item: structuredClone(e.item),
          query: { ...e.query },
          score: e.score,
          alsoMatched: structuredClone(e.also_matched),
          overlaps: [...e.overlaps],
          resolution,
        }));
      if (canFill && this.autofill.items === run.provider) {
        if (this.supersede(row, run.provider, "items")) touched = true;
        const tags = new Set(next.tags);
        next.items = entries.map((e) => ({
          ...structuredClone(e.item),
          terms: e.item.terms.filter((t) => tags.has(t)),
        }));
        applied.push(make("applied", "items", run.provider, pv, ph, rows("applied"), out.signals));
        a.autoFilled += 1;
        continue;
      }
      const keys = entries.map((e) => e.key);
      if (entries.length === 0 && out.signals.not_located.length === 0) {
        if (this.supersede(row, run.provider, "items")) touched = true;
        a.unchanged += 1;
      } else if (this.samePending(row, run.provider, "items", { pv, ph }, keys)) {
        a.unchanged += 1;
      } else {
        this.supersede(row, run.provider, "items");
        pending(make("pending", "items", run.provider, pv, ph, rows("open"), out.signals));
        a.proposed += 1;
      }
    }
    for (const run of a.runs) {
      if (run.type === "region") {
        this.writeRegionCall(
          row,
          run,
          jobId,
          now,
          this.refTerms(next.tags, tagged),
          stepIds.region,
        );
      }
    }
    for (const run of a.runs) {
      if (run.type !== "description") continue;
      const m = this.remote.llmModel(run.provider);
      if (!m) continue;
      const pv = `${m.model.model}@${m.model.revision ?? "-"}`;
      const resolved = run.resolved ?? this.prompts.resolve(null);
      // 参数只计正文的哈希（不计预设的 id、名称与版本号）
      const ph = `${JSON.stringify(run.params)}|${resolved?.sha256 ?? ""}`;
      const refs = referenceTerms(this.refTerms(next.tags, tagged), run.params);
      const regions = run.params.regions
        ? [...next.items, ...found.filter((it) => !next.items.some((x) => x.id === it.id))].slice(
            0,
            24,
          )
        : [];
      // 用户预设的正文不同，mock 的描述随之变化；内置预设保持原来的结果
      const userPrompt = resolved && resolved.preset !== DESCRIPTION_BUILTIN;
      const d = descriptionOutput({
        seed: userPrompt ? row.seed ^ hash32(resolved.sha256) : row.seed,
        provider: run.provider,
        refs,
        regions,
        gate: this.nlGate,
      });
      const promptOf = (p: ProposalRow): ProposalRow => {
        if (resolved) {
          p.prompt = {
            preset: resolved.preset,
            version: resolved.version,
            sha256: resolved.sha256,
            promptVersion: resolved.promptVersion,
          };
        }
        return p;
      };
      const key = nlKey(d.nl);
      const signals: NlSignals = {
        ...d.signals,
        base_nl_empty: next.nl === null,
        disagreements_outside_base: d.disagreements.filter((x) => !next.tags.includes(x.term)),
      };
      const entry = (resolution: EntryRow["resolution"]): EntryRow => ({
        key,
        op: "set",
        confidence: null,
        nl: d.nl,
        nlLinks: structuredClone(d.links),
        resolution,
      });
      if (this.rejectedKeys(row, run.provider, "nl", { pv, ph }).has(key)) {
        a.unchanged += 1;
      } else if (
        canFill &&
        this.autofill.nl === run.provider &&
        d.signals.gate.passed &&
        next.nl === null
      ) {
        if (this.supersede(row, run.provider, "nl")) touched = true;
        next.nl = d.nl;
        next.nl_links = structuredClone(d.links);
        applied.push(
          promptOf(make("applied", "nl", run.provider, pv, ph, [entry("applied")], signals)),
        );
        a.autoFilled += 1;
      } else if (this.samePending(row, run.provider, "nl", { pv, ph }, [key])) {
        a.unchanged += 1;
      } else {
        this.supersede(row, run.provider, "nl");
        pending(promptOf(make("pending", "nl", run.provider, pv, ph, [entry("open")], signals)));
        a.proposed += 1;
      }
      // 分歧：同一提供方名下的 tags 提议，只有带理由的 remove 条目
      const rejected = this.rejectedKeys(row, run.provider, "tags", { pv, ph });
      const removes: EntryRow[] = d.disagreements
        .filter((x) => next.tags.includes(x.term) && !rejected.has(`remove:${x.term}`))
        .map((x) => ({
          key: `remove:${x.term}`,
          op: "remove",
          tag: x.term,
          confidence: null,
          reason: x.reason,
          resolution: "open",
        }));
      const keys = removes.map((e) => e.key);
      if (removes.length > 0 && !this.samePending(row, run.provider, "tags", { pv, ph }, keys)) {
        this.supersede(row, run.provider, "tags");
        pending(make("pending", "tags", run.provider, pv, ph, removes));
      }
      this.writeDescriptionCall(row, run, jobId, now, {
        refs,
        regions,
        output: d,
        paramsHash: ph,
        proposalIds: stepIds.description,
        failure: null,
      });
    }
    return { applied, touched };
  }

  // ---------- M4b · 调用记录 ----------

  /**
   * 一项失败时的调用记录（什么结果都不写，调用记录照常写入）：出错的一步为 failed；
   * 在它之前执行的区域定位为 ok（没有写入提议），之后的步骤没有执行
   */
  private writeFailedCalls(
    row: AssetRow,
    a: AnnotateState,
    failing: Exclude<AnnotateRun, { type: "tagger" }>,
    jobId: string,
    error: JobError,
  ) {
    const now = Date.now();
    const none = new Map<string, { category: TermCategory; confidence: number }>();
    const failure = { code: error.code, error };
    const terms = this.refTerms(row.baseline.content.tags, none);
    for (const run of a.runs) {
      if (run.type === "region") {
        this.writeRegionCall(row, run, jobId, now, terms, [], run === failing ? failure : null);
        if (run === failing) return;
      }
    }
    if (failing.type !== "description") return;
    const refs = referenceTerms(terms, failing.params);
    const regions = failing.params.regions ? row.baseline.content.items.slice(0, 24) : [];
    this.writeDescriptionCall(row, failing, jobId, now, {
      refs,
      regions,
      output: descriptionOutput({
        seed: row.seed,
        provider: failing.provider,
        refs,
        regions,
        gate: this.nlGate,
      }),
      paramsHash: `${JSON.stringify(failing.params)}|${failing.resolved?.sha256 ?? ""}`,
      proposalIds: [],
      failure,
    });
  }

  /** 区域定位的调用记录：按本资源的查询确定性地合成请求与回复 */
  private writeRegionCall(
    row: AssetRow,
    run: Extract<AnnotateRun, { type: "region" }>,
    jobId: string,
    now: number,
    terms: RefTerm[],
    proposalIds: string[],
    failure: { code: ErrorCode; error: JobError } | null = null,
  ) {
    const rp = this.remote.regionProvider(run.provider);
    const info = rp ? this.remote.regionInfo(rp.baseUrl) : null;
    if (!rp || !info) return;
    const out = regionOutput({
      seed: row.seed,
      provider: run.provider,
      model: info.model,
      size: { width: row.width, height: row.height },
      terms,
      params: run.params,
      maxQueries: info.max_queries,
      relations: this.termRelations(),
    });
    const W = row.width;
    const H = row.height;
    const r4 = (v: number) => Math.round(Math.min(1, Math.max(0, v)) * 10000) / 10000;
    this.calls.put(
      regionCall({
        callId: this.newUlid(now),
        assetId: row.id,
        jobId,
        itemKey: row.id,
        provider: run.provider,
        providerVersion: `${info.model}@${info.revision ?? "-"}`,
        paramsHash: fakeSha256(hash32(regionParamsKey(run.params))),
        baseUrl: rp.baseUrl,
        model: info.model,
        revision: info.revision,
        image: sentImage(row.id, { width: W, height: H }, rp.maxImageEdge),
        maxBoxes: run.params.maxBoxes,
        // 提供方的回复：合并与 64 个上限之前的全部框
        queries: out.signals.queries.map((q) => {
          const mine = out.located.filter(
            (e) => e.query.kind === q.kind && e.query.text === q.text,
          );
          return {
            kind: q.kind,
            text: q.text,
            status: q.status,
            // abs_centralized 的 [y0, x0, y1, x1] 换回相对于图像的 [x_min, y_min, x_max, y_max]
            boxes: mine.map((e) => {
              const bb = e.item.bbox;
              return [
                r4(((bb[1] ?? 0) + W / 2) / W),
                r4(((bb[0] ?? 0) + H / 2) / H),
                r4(((bb[3] ?? 0) + W / 2) / W),
                r4(((bb[2] ?? 0) + H / 2) / H),
              ];
            }),
            content: mine.map((e) => e.item.content),
          };
        }),
        started: now,
        seed: row.seed,
        failure: failure ? "region_unavailable" : null,
        error: failure?.error ?? null,
        proposalIds,
      }),
    );
  }

  /** 画面描述的调用记录：system 为预设正文 + 换行 + 输出约定，user 为图像与 References */
  private writeDescriptionCall(
    row: AssetRow,
    run: Extract<AnnotateRun, { type: "description" }>,
    jobId: string,
    now: number,
    d: {
      refs: readonly RefTerm[];
      regions: readonly BaselineItem[];
      output: ReturnType<typeof descriptionOutput>;
      paramsHash: string;
      proposalIds: string[];
      failure: { code: ErrorCode; error: JobError } | null;
    },
  ) {
    const m = this.remote.llmModel(run.provider);
    const resolved = run.resolved ?? this.prompts.resolve(run.prompt);
    if (!m || !resolved) return;
    const W = row.width;
    const H = row.height;
    const regionIds = new Map<string, string>();
    const regions = d.regions
      .filter((it) => it.label !== "border" && it.label !== "style")
      .slice(0, 24)
      .map((it, i) => {
        const id = `R${i + 1}`;
        regionIds.set(it.id, id);
        const bb = it.bbox;
        const pm = (v: number, size: number) =>
          Math.round(Math.min(1, Math.max(0, (v + size / 2) / size)) * 1000);
        return {
          id,
          label: it.label,
          terms: [...it.terms],
          box: [pm(bb[1] ?? 0, W), pm(bb[0] ?? 0, H), pm(bb[3] ?? 0, W), pm(bb[2] ?? 0, H)],
        };
      });
    const nl = d.output.nl;
    const failure = d.failure?.code;
    this.calls.put(
      descriptionCall({
        callId: this.newUlid(now),
        assetId: row.id,
        jobId,
        itemKey: row.id,
        provider: run.provider,
        providerVersion: `${m.model.model}@${m.model.revision ?? "-"}`,
        paramsHash: fakeSha256(hash32(d.paramsHash)),
        protocol: m.provider.protocol,
        baseUrl: m.provider.baseUrl,
        model: m.model.model,
        jsonMode: m.model.json_mode,
        maxTokens: m.model.max_output_tokens,
        image: sentImage(row.id, { width: W, height: H }, m.model.max_image_edge),
        prompt: {
          preset: resolved.preset,
          name: this.prompts.nameOf(resolved.preset),
          version: resolved.version,
          sha256: resolved.sha256,
          prompt_version: resolved.promptVersion,
          body_length: resolved.body.length,
          body: resolved.body,
        },
        outputContract: this.prompts.outputContract(),
        references: {
          terms: d.refs.map((t) => ({ name: t.name, wording: queryText(t.name) })),
          regions,
        },
        reply: {
          nl,
          links: d.output.links
            .filter((l) => l.origin === "model")
            .map((l) => ({
              text: nl.slice(l.span[0] ?? 0, l.span[1] ?? 0),
              terms: [...l.terms],
              region: l.item ? (regionIds.get(l.item) ?? null) : null,
            })),
          disagreements: d.output.disagreements.map((x) => ({ term: x.term, reason: x.reason })),
        },
        started: now,
        seed: row.seed,
        failure:
          failure === "llm_unavailable" ||
          failure === "provider_output_invalid" ||
          failure === "provider_refused"
            ? failure
            : null,
        error: d.failure?.error ?? null,
        proposalIds: d.proposalIds,
      }),
    );
  }

  private appliedProposal(
    row: AssetRow,
    kind: "tags" | "rating",
    pv: string,
    ph: string,
    entries: EntryRow[],
    scores: RatingScores | null,
    at: number,
  ): ProposalRow {
    return {
      id: this.newUlid(at),
      assetId: row.id,
      kind,
      provider: WD14,
      providerVersion: pv,
      paramsHash: ph,
      status: "applied",
      baseRevision: row.baseline.revision,
      entries,
      scores,
      createdAt: at,
    };
  }

  /** 标注任务中按批推送 baseline.changed / proposals.changed / terms.changed */
  private flushAnnotate(j: JobRow) {
    const a = j.annotate;
    if (!a) return;
    if (a.baselineItems.size > 0) {
      const items: BaselineChangedEvent["items"] =
        a.baselineItems.size > 1000
          ? []
          : [...a.baselineItems].map(([asset_id, revision]) => ({ asset_id, revision }));
      this.emit({ type: "baseline.changed", items });
      a.baselineItems.clear();
    }
    if (a.proposalAssets.size > 0) {
      this.emit({
        type: "proposals.changed",
        asset_ids: a.proposalAssets.size > 1000 ? [] : [...a.proposalAssets],
      });
      a.proposalAssets.clear();
    }
    if (a.termsChanged) {
      this.emit({ type: "terms.changed" });
      a.termsChanged = false;
      this.syncTermIssues();
    }
    this.flushIssues();
  }

  // ---------- M2a · 模型与设置 ----------

  modelList(): ModelList {
    return {
      models_dir: this.modelsDir,
      runtime: structuredClone(this.runtime),
      items: [...this.models]
        .sort((a, b) => cmpStr(a.model_id, b.model_id))
        .map((m) => structuredClone(m)),
      catalog: CATALOG.map((e) => this.catalogItem(e)),
    };
  }

  // ---------- 自动获取 ----------

  /** 清单项当前的 fetch 任务（排队或执行中） */
  private activeFetch(id: string): JobRow | null {
    for (const j of this.jobs.values()) {
      if (j.job.kind !== "fetch" || j.job.subject !== id) continue;
      if (j.job.status === "queued" || j.job.status === "running") return j;
    }
    return null;
  }

  /** 扫描时的状态（不含 fetching） */
  private scannedState(e: CatalogEntry): Exclude<CatalogItemState, "fetching"> {
    if (e.item.kind === "runtime") {
      return this.managedRuntime === "none"
        ? "not_installed"
        : this.managedRuntime === "installed"
          ? "installed"
          : "damaged";
    }
    const m = this.models.find((x) => x.model_id === e.item.item_id);
    if (!m) return "not_installed";
    if (m.manifest !== "file") return "present";
    const p = this.fileProblems.get(m.model_id);
    return p === undefined || p === "load_failed" ? "installed" : "damaged";
  }

  private catalogItem(e: CatalogEntry): CatalogItem {
    const active = this.activeFetch(e.item.item_id);
    return {
      ...structuredClone(e.item),
      destination:
        e.item.kind === "runtime" ? this.managedRuntimePath : `${this.modelsDir}/${e.item.item_id}`,
      state: active ? "fetching" : this.scannedState(e),
      job_id: active ? active.job.job_id : null,
    };
  }

  /**
   * 测试用：直接加入一个待审的 nl、items 提议或 LLM 的分歧（tags 提议，只有带理由的 remove 条目），
   * 替换同一提供方同类的待审提议，推送 proposals.changed。返回 proposal_id
   */
  injectProposal(
    assetId: string,
    p:
      | {
          kind: "nl";
          provider: string;
          nl: string;
          links: NlLink[];
          signals?: Partial<NlSignals>;
          /** 生成时所用的提示词（预设与版本）；不传时提议没有 prompt */
          prompt?: { preset: string; version: number };
        }
      | {
          kind: "items";
          provider: string;
          entries: {
            item: BaselineItem;
            query: { kind: RegionQueryKind; text: string };
            score: number | null;
            also_matched?: RegionQueryHit[];
            overlaps?: string[];
          }[];
          signals?: Partial<ItemsSignals>;
        }
      | { kind: "tags"; provider: string; removes: { tag: string; reason: string }[] },
  ): string {
    const row = this.requireRow(assetId);
    const now = Date.now();
    const entries: EntryRow[] =
      p.kind === "tags"
        ? p.removes.map((x) => ({
            key: `remove:${x.tag}`,
            op: "remove",
            tag: x.tag,
            confidence: null,
            reason: x.reason,
            resolution: "open",
          }))
        : p.kind === "nl"
          ? [
              {
                key: nlKey(p.nl),
                op: "set",
                confidence: null,
                nl: p.nl,
                nlLinks: structuredClone(p.links),
                resolution: "open",
              },
            ]
          : p.entries.map((e) => ({
              key: `add:${e.item.id}`,
              op: "add",
              confidence: null,
              item: structuredClone(e.item),
              query: { ...e.query },
              score: e.score,
              alsoMatched: structuredClone(e.also_matched ?? []),
              overlaps: [...(e.overlaps ?? [])],
              resolution: "open",
            }));
    const signals: NlSignals | ItemsSignals | undefined =
      p.kind === "tags"
        ? undefined
        : p.kind === "nl"
          ? {
              links_total: p.links.filter((l) => l.origin === "model").length,
              links_dropped: { unaligned: 0, unresolved: 0, crossing: 0 },
              reference_terms: [],
              covered_terms: [],
              gate: { passed: true, checks: [] },
              base_nl_empty: row.baseline.content.nl === null,
              disagreements_outside_base: [],
              ...p.signals,
            }
          : {
              queries: [],
              truncated_queries: 0,
              not_located: [],
              dropped_boxes: 0,
              dropped_results: 0,
              merged_boxes: 0,
              overlap_pairs: [],
              ...p.signals,
            };
    this.supersede(row, p.provider, p.kind);
    const id = this.newUlid(now);
    this.addProposal(row, {
      id,
      assetId,
      kind: p.kind,
      provider: p.provider,
      providerVersion: "test@-",
      paramsHash: "{}",
      status: "pending",
      baseRevision: row.baseline.revision,
      entries,
      scores: null,
      signals,
      ...(p.kind === "nl" && p.prompt ? { prompt: this.promptUse(p.prompt) } : {}),
      createdAt: now,
    });
    this.syncAssetIssues([row]);
    this.emit({ type: "proposals.changed", asset_ids: [assetId] });
    return id;
  }

  /** 测试用：按预设与版本取提示词（预设必须存在） */
  private promptUse(ref: { preset: string; version: number }) {
    const r = this.prompts.resolve(ref);
    if (!r) throw new Error(`prompt ${ref.preset} v${ref.version} not found`);
    return {
      preset: r.preset,
      version: r.version,
      sha256: r.sha256,
      promptVersion: r.promptVersion,
    };
  }

  /** 测试用：运行库变为可用（例如在配置中指定了运行库），推送 settings.changed */
  setRuntimeAvailable() {
    this.runtime = this.initialRuntime("available");
    for (const m of this.models) this.applyModelStatus(m);
    this.emit({ type: "settings.changed" });
  }

  /** 测试用：改变（或清除）某个清单项的模拟下载失败 */
  setFetchFailure(id: string, code: FetchFailure | null) {
    if (code === null) this.fetchFailures.delete(id);
    else this.fetchFailures.set(id, code);
  }

  fetchCatalogItem(id: string, body: Record<string, unknown>): Job {
    const entry = catalogEntry(id);
    if (!entry) throw new MockHttpError(404, "not_found", "catalog item not found");
    for (const key of Object.keys(body)) {
      if (key !== "source") throw new MockHttpError(400, "invalid_request", `unknown field ${key}`);
    }
    const sources = entry.item.sources;
    const source = body.source;
    if (source !== undefined && (typeof source !== "string" || !sources.includes(source))) {
      throw new MockHttpError(400, "invalid_request", "source is not one of the item's sources", {
        pointer: "/source",
      });
    }
    const active = this.activeFetch(id);
    if (active) {
      throw new MockHttpError(409, "conflict", "a fetch job is already running", {
        job_id: active.job.job_id,
      });
    }
    const state = this.scannedState(entry);
    if (state === "installed" || state === "present") {
      throw new MockHttpError(409, "conflict", `item is ${state}`, { state });
    }
    const job = this.baseJob("fetch", id, Date.now());
    job.resource_class = "net";
    job.progress.total = entry.item.size;
    const items: JobItem[] = entry.files.map((f, i) => ({
      item_key: String(i),
      label: f.name,
      status: "pending",
      error: null,
      asset_id: null,
    }));
    const row = this.putJob(job, items);
    row.fetch = {
      entry,
      sources:
        typeof source === "string"
          ? [source, ...sources.filter((s) => s !== source)]
          : [...sources],
      wake: null,
    };
    this.enqueue(row);
    return this.snap(row);
  }

  /** fetch 任务属于网络类（至多 2 个并发），与其它资源类的任务分别排队 */
  private kickFetch() {
    if (this.disposed) return;
    while (this.runningFetches < 2) {
      const next = this.queuedIn("net").find((j) => j.job.kind === "fetch");
      if (!next) break;
      // 与后端一致：有空闲时立即开始（创建任务的响应可能已经是 running）
      next.job.status = "running";
      next.job.queue_position = null;
      this.runningFetches += 1;
      void this.runFetch(next).finally(() => {
        this.runningFetches -= 1;
        this.kickFetch();
      });
    }
    this.renumberQueue("net");
  }

  private async runFetch(j: JobRow) {
    const f = j.fetch;
    const p = j.job.progress;
    if (!f) {
      j.job.error = { code: "internal", message: "fetch state missing" };
      this.finishJob(j, "failed");
      return;
    }
    const total = f.entry.item.size;
    j.job.started_at = isoSeconds(Date.now());
    j.runStartedAt = Date.now();
    j.handledAtRunStart = p.done;
    this.emitJob(j, true);
    const failure = this.fetchFailures.get(f.entry.item.item_id) ?? null;
    const failAt = failure ? Math.floor(total / 2) : null;
    const step = Math.ceil(total / 20);
    // 步长较长（浏览器演示、测试中停在某个进度）时每一步都推送；否则按 250 ms 节流
    const force = this.fetchStepMs >= 250;
    const fileAt = (done: number) => {
      let end = 0;
      for (const [i, file] of f.entry.files.entries()) {
        end += file.size;
        if (done < end) return i;
      }
      return f.entry.files.length - 1;
    };
    while (p.done < total) {
      if (this.disposed) return;
      if (j.cancelRequested) {
        for (const it of j.items) if (it.status === "pending") it.status = "skipped";
        this.finishJob(j, "cancelled");
        return;
      }
      if (failAt !== null && failure && p.done >= failAt) {
        const item = j.items[fileAt(p.done)];
        const error = { code: failure, message: `all sources failed (${failure})` };
        if (item) {
          item.status = "failed";
          item.error = error;
        }
        j.job.error = error;
        this.finishJob(j, "failed");
        return;
      }
      p.done = Math.min(total, p.done + step, failAt !== null && p.done < failAt ? failAt : total);
      let end = 0;
      for (const [i, file] of f.entry.files.entries()) {
        end += file.size;
        const it = j.items[i];
        if (it && p.done >= end && it.status === "pending") it.status = "done";
      }
      const elapsed = (Date.now() - (j.runStartedAt ?? Date.now())) / 1000;
      const rate = (p.done - j.handledAtRunStart) / Math.max(elapsed, 0.001);
      j.job.eta_seconds = rate > 0 ? Math.max(0, (total - p.done) / rate) : null;
      this.emitJob(j, force);
      if (this.fetchStepMs > 0) {
        await new Promise<void>((resolve) => {
          f.wake = resolve;
          this.later(resolve, this.fetchStepMs);
        });
        f.wake = null;
      } else {
        await Promise.resolve();
      }
    }
    if (this.disposed) return;
    if (j.cancelRequested) {
      this.finishJob(j, "cancelled");
      return;
    }
    this.installCatalogItem(f.entry);
    j.job.result = {
      kind: "fetch",
      item_id: f.entry.item.item_id,
      version: f.entry.item.version,
      source: f.sources[0] ?? "",
      downloaded: p.done - j.handledAtRunStart,
      path:
        f.entry.item.kind === "runtime"
          ? this.managedRuntimePath
          : `${this.modelsDir}/${f.entry.item.item_id}`,
    };
    this.finishJob(j, "done");
    // 安装后重新扫描（与 rescanModels 相同）
    this.emit({ type: "settings.changed" });
  }

  /** 安装：运行库放到托管目录（运行库不可用时立即生效）；模型写成带 manifest 的模型目录（damaged 时替换） */
  private installCatalogItem(e: CatalogEntry) {
    if (e.item.kind === "runtime") {
      this.managedRuntime = "installed";
      // 已加载的运行库在进程内不会更换：只在运行库仍不可用时生效
      if (this.runtime.status !== "available") {
        this.runtime = this.managedRuntimeInfo();
        for (const m of this.models) this.applyModelStatus(m);
      }
      return;
    }
    const id = e.item.item_id;
    this.fileProblems.delete(id);
    const fresh = this.makeModel(id, e.item.name, "file");
    fresh.license = e.item.license;
    fresh.source_url = e.item.homepage;
    const at = this.models.findIndex((m) => m.model_id === id);
    if (at >= 0) {
      fresh.reference_vocabulary_id = this.models[at]?.reference_vocabulary_id ?? null;
      this.models[at] = fresh;
    } else {
      this.models.push(fresh);
    }
    this.applyModelStatus(fresh);
    if (!fresh.reference_vocabulary_id) {
      this.registerModelVocabularies(Date.now());
      this.emit({ type: "reference_vocabularies.changed" });
    }
  }

  rescanModels(): ModelList {
    this.emit({ type: "settings.changed" });
    return this.modelList();
  }

  testModel(id: string, assetId: string | undefined): ModelTestResult {
    const m = this.requireModel(id);
    let seed = 0x5eed;
    if (assetId !== undefined) seed = this.requireRow(assetId).seed;
    if (m.status !== "available" || this.runtime.status !== "available") {
      throw new MockHttpError(409, "model_unavailable", "model unavailable", {
        problem: m.problem ?? this.runtime.problem ?? "load_failed",
      });
    }
    const wasLoaded = m.loaded;
    if (!wasLoaded) {
      this.loadModel(m);
      this.emit({ type: "settings.changed" });
    }
    const out = taggerOutput(seed);
    const top = topRating(out.rating);
    return {
      execution_provider: "cpu",
      load_ms: wasLoaded ? 0 : 1840,
      run_ms: 132.5,
      tags: out.tags
        .filter(
          (t) =>
            t.score >= (t.category === "character" ? m.thresholds.character : m.thresholds.general),
        )
        .sort((x, y) => y.score - x.score)
        .slice(0, 50)
        .map((t) => ({ name: t.name, category: t.category, confidence: t.score })),
      rating: { value: top.value, scores: { ...out.rating } },
    };
  }

  settings(): Settings {
    return { autofill: { ...this.autofill }, nl_gate: { ...this.nlGate } };
  }

  patchSettings(body: SettingsPatch): Settings {
    if (!body || typeof body !== "object" || Object.keys(body).length === 0) {
      throw new MockHttpError(400, "invalid_request", "empty patch");
    }
    for (const k of Object.keys(body)) {
      if (k !== "autofill" && k !== "nl_gate") throw new MockHttpError(400, "invalid_request", k);
    }
    let gate = this.nlGate;
    if (body.nl_gate !== undefined) {
      const g = body.nl_gate;
      if (!g || typeof g !== "object" || Object.keys(g).length === 0) {
        throw new MockHttpError(400, "invalid_request", "nl_gate", { path: "nl_gate" });
      }
      const limits: Record<string, [number, number, boolean]> = {
        min_chars: [0, 10000, true],
        max_chars: [1, 10000, true],
        max_unaligned_ratio: [0, 1, false],
        min_reference_coverage: [0, 1, false],
      };
      for (const [k, v] of Object.entries(g)) {
        const lim = limits[k];
        const ok =
          lim &&
          typeof v === "number" &&
          Number.isFinite(v) &&
          v >= lim[0] &&
          v <= lim[1] &&
          (!lim[2] || Number.isInteger(v));
        if (!ok) throw new MockHttpError(400, "invalid_request", k, { path: `nl_gate.${k}` });
      }
      gate = { ...gate, ...g };
      if (gate.max_chars < gate.min_chars) {
        throw new MockHttpError(400, "invalid_request", "max_chars < min_chars", {
          path: "nl_gate.max_chars",
        });
      }
    }
    if (body.autofill === undefined) {
      this.nlGate = gate;
      this.emit({ type: "settings.changed" });
      return this.settings();
    }
    if (!body.autofill || typeof body.autofill !== "object") {
      throw new MockHttpError(400, "invalid_request", "autofill");
    }
    const entries = Object.entries(body.autofill);
    if (entries.length === 0) throw new MockHttpError(400, "invalid_request", "empty patch");
    const next = { ...this.autofill };
    for (const [kind, provider] of entries) {
      if (!(kind in next)) throw new MockHttpError(400, "invalid_request", `unknown kind ${kind}`);
      if (provider !== null) {
        const ok = this.annotators().some(
          (a) => a.provider === provider && a.kinds.includes(kind as "tags"),
        );
        if (!ok)
          throw new MockHttpError(400, "invalid_request", "provider", { path: `autofill.${kind}` });
      }
      next[kind as keyof AutofillSettings] = provider as string | null;
    }
    const prev = this.autofill;
    this.autofill = next;
    this.nlGate = gate;
    this.emit({ type: "settings.changed" });
    // used_by 随之变化
    if (prev.nl !== next.nl) this.emit({ type: "llm_providers.changed" });
    if (prev.items !== next.items) this.emit({ type: "region_providers.changed" });
    return this.settings();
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

/**
 * 只因内容本身失败的项不可重试（契约 Job.retryable）；annotate 的失败项中，
 * 资源已不存在或已移入回收站（not_found）同样不可重试
 */
const NON_RETRYABLE: ReadonlySet<ErrorCode> = new Set([
  "unsupported_media",
  "media_too_large",
  "not_found",
  "provider_refused",
  "invalid_request",
]);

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
