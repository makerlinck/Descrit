// MSW handler：按契约实现 /api 与 /media 的全部接口，以及 /api/events（WebSocket）。
// 请求体与响应体都用契约生成的类型标注；数据来自 MockDb。

import { delay, HttpResponse, http, ws } from "msw";
import { eventsUrl } from "../api/client";
import type {
  AnnotateRequest,
  AnnotatorList,
  ApiError,
  AssetDetail,
  AssetPage,
  AssetPatch,
  AssetQuery,
  Baseline,
  BaselineCommit,
  BaselineCommitResult,
  BatchVerdict,
  Build,
  BuildCreate,
  BuildPage,
  BuildPatch,
  CallRecord,
  CallSummaryList,
  CollectionCreate,
  CollectionList,
  CollectionPatch,
  CompareSummary,
  CompileRun,
  CompileRunCreate,
  CountResult,
  CredentialInfo,
  CredentialList,
  CredentialPut,
  Dataset,
  DatasetCreate,
  DatasetFunnel,
  DatasetPage,
  DatasetPatch,
  DatasetPreview,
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
  ExportPage,
  ExportRecord,
  ExportRoots,
  FetchRequest,
  Health,
  ImportRoots,
  IssueActionRequest,
  IssueKind,
  IssuePage,
  IssueStats,
  IssueStatus,
  Job,
  JobItemCallList,
  JobItemPage,
  JobItemStatus,
  JobPage,
  JobStatus,
  LibraryStats,
  LlmEndpointInput,
  LlmModelListing,
  LlmProvider,
  LlmProviderInput,
  LlmProviderList,
  LlmTestRequest,
  LlmTestResult,
  MemberChangeKind,
  MemberChangePage,
  Meta,
  ModelList,
  ModelTestRequest,
  ModelTestResult,
  NlLanguageRequest,
  NlLanguageResult,
  OutputChangeKind,
  OutputChangePage,
  OutputDetail,
  OutputPage,
  OutputStatus,
  Patch,
  PatchPage,
  PatchRebase,
  PatchState,
  PatchWrite,
  PathImportRequest,
  Profile,
  ProfileCreate,
  ProfileList,
  ProfilePatch,
  ProfilePresetList,
  ProfileVersion,
  ProfileVersionCreate,
  ProfileVersionPage,
  PromptPreset,
  PromptPresetCreate,
  PromptPresetList,
  PromptPresetPatch,
  PromptPurposeList,
  PromptVersionCreate,
  Proposal,
  ProposalList,
  ProposalRejectRequest,
  ProposalStatus,
  ReferenceTermPage,
  ReferenceVocabulary,
  ReferenceVocabularyList,
  ReferenceVocabularyOrder,
  ReferenceVocabularyPatch,
  RegionProvider,
  RegionProviderInput,
  RegionProviderList,
  RegionTestResult,
  ReviewBatch,
  ReviewBatchCreate,
  ReviewBatchMemberPage,
  ReviewBatchPage,
  ReviewBatchPreview,
  ReviewBatchPreviewRequest,
  ReviewBatchStatus,
  RevisionDetail,
  RevisionPage,
  SelectionRequest,
  SessionCreate,
  Settings,
  SettingsPatch,
  Target,
  TargetCreate,
  TargetPatch,
  Term,
  TermCategory,
  TermCreate,
  TermPage,
  TermPatch,
  TermResolution,
  TermResolveRequest,
  TermUnifyPreview,
  TermUnifyRequest,
  UploadBatchResult,
  UploadSession,
  UploadSessionCreate,
} from "../api/types";
import {
  BATCH_VERDICTS,
  DATASET_STATUSES,
  ENTITY_KINDS,
  ISSUE_KINDS,
  ISSUE_STATUSES,
  JOB_ITEM_STATUSES,
  JOB_STATUSES,
  MEMBER_CHANGE_KINDS,
  OUTPUT_CHANGE_KINDS,
  OUTPUT_STATUSES,
  PATCH_STATES,
  PROPOSAL_STATUSES,
  REVIEW_BATCH_STATUSES,
  TERM_CATEGORIES,
} from "../api/types";
import { asciiFallbackName, downloadFileName } from "../lib/dragDrop";
import { type MockDb, MockHttpError } from "./db";
import { renderOriginal, renderThumbnail } from "./images";
import { parseMultipart } from "./multipart";

const ASSET_ID = /^[0-9a-f]{64}$/;
/** 合成缩略图的画面变体数 */
const THUMB_VARIANTS = 64;
const ULID = /^[0-9A-HJKMNP-TV-Z]{26}$/;
const MODEL_ID = /^[a-z0-9][a-z0-9._-]{0,63}$/;

function errorBody(code: ErrorCode, message: string, details?: Record<string, unknown>): ApiError {
  return { error: details ? { code, message, details } : { code, message } };
}

function errorResponse(
  status: number,
  code: ErrorCode,
  message: string,
  details?: Record<string, unknown>,
) {
  return HttpResponse.json<ApiError>(errorBody(code, message, details), { status });
}

type Handler = (args: {
  request: Request;
  params: Record<string, string | readonly string[] | undefined>;
}) => Response | Promise<Response>;

/** 统一处理鉴权与 MockHttpError */
function guarded(db: MockDb, fn: Handler, auth = true): Handler {
  return async (args) => {
    if (auth && !db.authenticated) return errorResponse(401, "unauthorized", "no session");
    try {
      return await fn(args);
    } catch (e) {
      if (e instanceof MockHttpError) return errorResponse(e.status, e.code, e.message, e.details);
      if (e instanceof SyntaxError) return errorResponse(400, "invalid_request", "malformed JSON");
      return errorResponse(500, "internal", String(e));
    }
  };
}

/** 远程提供方接口的模拟耗时（列出模型与测试为 factor 倍） */
async function remoteDelay(db: MockDb, factor = 1) {
  if (db.remoteDelayMs > 0) await delay(db.remoteDelayMs * factor);
}

function param(
  params: Record<string, string | readonly string[] | undefined>,
  key: string,
): string {
  const v = params[key];
  return typeof v === "string" ? v : "";
}

function assetId(params: Record<string, string | readonly string[] | undefined>): string {
  const id = param(params, "asset_id");
  if (!ASSET_ID.test(id)) throw new MockHttpError(404, "not_found", "invalid asset id");
  return id;
}

/** 提示词预设的 id（客户端按路径参数编码，内置预设的冒号可能被编码） */
function presetParam(params: Record<string, string | readonly string[] | undefined>): string {
  const raw = param(params, "preset_id");
  try {
    return decodeURIComponent(raw);
  } catch {
    throw new MockHttpError(404, "not_found", "invalid preset id");
  }
}

function termId(params: Record<string, string | readonly string[] | undefined>): number {
  const raw = param(params, "term_id");
  if (!/^[1-9][0-9]{0,9}$/.test(raw)) throw new MockHttpError(404, "not_found", "invalid term id");
  return Number(raw);
}

function ulidParam(
  params: Record<string, string | readonly string[] | undefined>,
  key: string,
): string {
  const id = param(params, key);
  if (!ULID.test(id)) throw new MockHttpError(404, "not_found", `invalid ${key}`);
  return id;
}

function intParam(url: URL, key: string, fallback: number): number {
  const raw = url.searchParams.get(key);
  if (raw === null) return fallback;
  const n = Number(raw);
  if (!Number.isInteger(n)) throw new MockHttpError(400, "invalid_request", `invalid ${key}`);
  return n;
}

function boolParam(url: URL, key: string, fallback: boolean): boolean {
  const raw = url.searchParams.get(key);
  if (raw === null) return fallback;
  if (raw === "true") return true;
  if (raw === "false") return false;
  throw new MockHttpError(400, "invalid_request", `invalid ${key}`);
}

function enumList<T extends string>(url: URL, key: string, allowed: readonly T[]): T[] | null {
  const values = url.searchParams.getAll(key);
  if (values.length === 0) return null;
  for (const v of values) {
    if (!(allowed as readonly string[]).includes(v))
      throw new MockHttpError(400, "invalid_request", `invalid ${key}`);
  }
  return values as T[];
}

async function json<T>(request: Request): Promise<T> {
  const text = await request.text();
  if (!text) throw new MockHttpError(400, "invalid_request", "missing body");
  const v = JSON.parse(text) as unknown;
  if (typeof v !== "object" || v === null || Array.isArray(v)) {
    throw new MockHttpError(400, "invalid_request", "body must be an object");
  }
  return v as T;
}

function selectionBody(body: SelectionRequest) {
  if (!body || typeof body !== "object") {
    throw new MockHttpError(400, "invalid_request", "invalid body");
  }
  const sel = body.selection as SelectionRequest["selection"] | undefined;
  if (!sel || (sel.kind !== "ids" && sel.kind !== "filter")) {
    throw new MockHttpError(400, "invalid_request", "invalid selection");
  }
  if (sel.kind === "filter" && (!sel.filter || typeof sel.filter !== "object")) {
    throw new MockHttpError(400, "invalid_request", "invalid filter");
  }
  if (sel.kind === "ids" && (!Array.isArray(sel.ids) || sel.ids.some((id) => !ASSET_ID.test(id)))) {
    throw new MockHttpError(400, "invalid_request", "invalid ids");
  }
  return sel;
}

/** 下载的 Content-Disposition：ASCII 回退名与 RFC 5987 的 filename* */
function contentDisposition(name: string): string {
  const star = encodeURIComponent(name).replace(
    /['()*]/g,
    (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`,
  );
  return `attachment; filename="${asciiFallbackName(name)}"; filename*=UTF-8''${star}`;
}

/** 缩略图缓存（按 asset_id 与 size） */
class ThumbCache {
  private map = new Map<string, Promise<Uint8Array | Blob>>();
  constructor(private limit: number) {}
  get(key: string, make: () => Promise<Uint8Array | Blob>): Promise<Uint8Array | Blob> {
    const hit = this.map.get(key);
    if (hit) {
      this.map.delete(key);
      this.map.set(key, hit);
      return hit;
    }
    const p = make();
    this.map.set(key, p);
    if (this.map.size > this.limit) {
      const first = this.map.keys().next().value;
      if (first !== undefined) this.map.delete(first);
    }
    return p;
  }
}

function binary(body: Uint8Array | Blob, contentType: string, cache = true): Response {
  const headers: Record<string, string> = { "Content-Type": contentType };
  if (cache) headers["Cache-Control"] = "public, max-age=31536000, immutable";
  const payload = body instanceof Blob ? body : new Blob([body as Uint8Array<ArrayBuffer>]);
  return new HttpResponse(payload, { status: 200, headers });
}

export function createHandlers(db: MockDb) {
  const thumbs = new ThumbCache(4000);
  const events = ws.link(eventsUrl());

  return [
    // ---------- 系统 ----------
    http.get(
      "*/api/health",
      guarded(
        db,
        () => HttpResponse.json<Health>({ status: "ok", version: db.meta.version }),
        false,
      ),
    ),
    http.post(
      "*/api/session",
      guarded(
        db,
        async ({ request }) => {
          const body = await json<SessionCreate>(request);
          if (typeof body.token !== "string" || body.token.length === 0) {
            throw new MockHttpError(400, "invalid_request", "token required");
          }
          if (!db.createSession(body.token))
            return errorResponse(401, "unauthorized", "invalid token");
          return new HttpResponse(null, { status: 204 });
        },
        false,
      ),
    ),
    http.delete(
      "*/api/session",
      guarded(
        db,
        () => {
          db.deleteSession();
          return new HttpResponse(null, { status: 204 });
        },
        false,
      ),
    ),
    http.get(
      "*/api/meta",
      guarded(db, () => HttpResponse.json<Meta>(db.meta)),
    ),
    http.get(
      "*/api/library/stats",
      guarded(db, () => HttpResponse.json<LibraryStats>(db.stats())),
    ),

    // ---------- 资源 ----------
    http.post(
      "*/api/assets/query",
      guarded(db, async ({ request }) => {
        const q = await json<AssetQuery>(request);
        if (!q.filter || typeof q.filter !== "object") {
          throw new MockHttpError(400, "invalid_request", "filter required");
        }
        return HttpResponse.json<AssetPage>(db.queryAssets(q));
      }),
    ),
    http.post(
      "*/api/assets/trash",
      guarded(db, async ({ request }) => {
        const sel = selectionBody(await json<SelectionRequest>(request));
        return HttpResponse.json<CountResult>({ count: db.trash(sel) });
      }),
    ),
    http.post(
      "*/api/assets/restore",
      guarded(db, async ({ request }) => {
        const sel = selectionBody(await json<SelectionRequest>(request));
        return HttpResponse.json<CountResult>({ count: db.restore(sel) });
      }),
    ),
    http.get(
      "*/api/assets/:asset_id",
      guarded(db, ({ params }) => HttpResponse.json<AssetDetail>(db.getAsset(assetId(params)))),
    ),
    http.patch(
      "*/api/assets/:asset_id",
      guarded(db, async ({ request, params }) => {
        const id = assetId(params);
        const body = await json<AssetPatch>(request);
        if (typeof body.title !== "string")
          throw new MockHttpError(400, "invalid_request", "title required");
        return HttpResponse.json<AssetDetail>(db.patchAsset(id, body.title));
      }),
    ),
    http.post(
      "*/api/trash/empty",
      guarded(db, () => HttpResponse.json<Job>(db.emptyTrash(), { status: 202 })),
    ),

    // ---------- 集合 ----------
    http.get(
      "*/api/collections",
      guarded(db, () => HttpResponse.json<CollectionList>({ items: db.listCollections() })),
    ),
    http.post(
      "*/api/collections",
      guarded(db, async ({ request }) => {
        const body = await json<CollectionCreate>(request);
        if (body.kind !== "manual" && body.kind !== "smart") {
          throw new MockHttpError(400, "invalid_request", "invalid kind");
        }
        return HttpResponse.json(db.createCollection(body), { status: 201 });
      }),
    ),
    http.patch(
      "*/api/collections/:collection_id",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "collection_id");
        const body = await json<CollectionPatch>(request);
        return HttpResponse.json(db.patchCollection(id, body));
      }),
    ),
    http.delete(
      "*/api/collections/:collection_id",
      guarded(db, ({ params }) => {
        db.deleteCollection(ulidParam(params, "collection_id"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.post(
      "*/api/collections/:collection_id/members/add",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "collection_id");
        const sel = selectionBody(await json<SelectionRequest>(request));
        return HttpResponse.json<CountResult>({ count: db.members(id, sel, "add") });
      }),
    ),
    http.post(
      "*/api/collections/:collection_id/members/remove",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "collection_id");
        const sel = selectionBody(await json<SelectionRequest>(request));
        return HttpResponse.json<CountResult>({ count: db.members(id, sel, "remove") });
      }),
    ),

    // ---------- 导入 ----------
    http.get(
      "*/api/imports/roots",
      guarded(db, () => HttpResponse.json<ImportRoots>({ roots: db.roots })),
    ),
    http.post(
      "*/api/imports/paths",
      guarded(db, async ({ request }) => {
        const body = await json<PathImportRequest>(request);
        return HttpResponse.json<Job>(db.importPaths(body), { status: 202 });
      }),
    ),
    http.post(
      "*/api/imports/uploads",
      guarded(db, async ({ request }) => {
        const text = await request.text();
        const body = (text ? JSON.parse(text) : {}) as UploadSessionCreate;
        return HttpResponse.json<UploadSession>(
          db.createUploadSession(body.collection_id, body.expected_files),
          { status: 201 },
        );
      }),
    ),
    http.post(
      "*/api/imports/uploads/:session_id/files",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "session_id");
        const body = await request.arrayBuffer();
        const parts = parseMultipart(body, request.headers.get("content-type"));
        if (!parts) throw new MockHttpError(400, "invalid_request", "multipart body required");
        const files = parts
          .filter((p) => p.name === "file" && p.filename !== null)
          .map(
            (p) =>
              new File([p.data as Uint8Array<ArrayBuffer>], p.filename ?? "", {
                type: p.contentType ?? "",
              }),
          );
        const bytes = body.byteLength;
        return HttpResponse.json<UploadBatchResult>({ received: db.uploadFiles(id, files, bytes) });
      }),
    ),
    http.post(
      "*/api/imports/uploads/:session_id/finish",
      guarded(db, ({ params }) =>
        HttpResponse.json<Job>(db.finishUpload(ulidParam(params, "session_id"))),
      ),
    ),

    // ---------- 任务 ----------
    http.get(
      "*/api/jobs",
      guarded(db, ({ request }) => {
        const url = new URL(request.url);
        const status = enumList<JobStatus>(url, "status", JOB_STATUSES);
        const limit = intParam(url, "limit", 100);
        const withFailed = url.searchParams.get("with_failed_items");
        if (withFailed !== null && withFailed !== "true" && withFailed !== "false") {
          throw new MockHttpError(400, "invalid_request", "with_failed_items must be a boolean");
        }
        return HttpResponse.json<JobPage>(
          db.listJobs(status, limit, url.searchParams.get("cursor"), withFailed === "true"),
        );
      }),
    ),
    http.delete(
      "*/api/jobs/finished",
      guarded(db, () => HttpResponse.json<CountResult>({ count: db.clearFinished() })),
    ),
    http.get(
      "*/api/jobs/:job_id",
      guarded(db, ({ params }) => HttpResponse.json<Job>(db.getJob(ulidParam(params, "job_id")))),
    ),
    http.delete(
      "*/api/jobs/:job_id",
      guarded(db, ({ params }) => {
        db.deleteJob(ulidParam(params, "job_id"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.get(
      "*/api/jobs/:job_id/items",
      guarded(db, ({ request, params }) => {
        const id = ulidParam(params, "job_id");
        const url = new URL(request.url);
        const status = enumList<JobItemStatus>(url, "status", JOB_ITEM_STATUSES);
        const limit = intParam(url, "limit", 200);
        return HttpResponse.json<JobItemPage>(
          db.listJobItems(id, status, limit, url.searchParams.get("cursor")),
        );
      }),
    ),
    http.post(
      "*/api/jobs/:job_id/cancel",
      guarded(db, ({ params }) =>
        HttpResponse.json<Job>(db.cancelJob(ulidParam(params, "job_id"))),
      ),
    ),
    http.post(
      "*/api/jobs/:job_id/retry",
      guarded(db, ({ params }) => HttpResponse.json<Job>(db.retryJob(ulidParam(params, "job_id")))),
    ),

    // ---------- M2a · 词表 ----------
    http.get(
      "*/api/terms",
      guarded(db, ({ request }) => {
        const url = new URL(request.url);
        const q = url.searchParams.get("q");
        if (q !== null && (q.length < 1 || q.length > 200)) {
          throw new MockHttpError(400, "invalid_request", "q");
        }
        const categories = enumList<TermCategory>(url, "category", TERM_CATEGORIES);
        const limit = intParam(url, "limit", 20);
        if (limit < 1 || limit > 500) throw new MockHttpError(400, "invalid_request", "limit");
        const contains = url.searchParams.get("contains");
        if (contains !== null && (contains.length < 1 || contains.length > 200)) {
          throw new MockHttpError(400, "invalid_request", "contains");
        }
        const sort = url.searchParams.get("sort") ?? "name";
        if (sort !== "name" && sort !== "usage") {
          throw new MockHttpError(400, "invalid_request", "sort");
        }
        return HttpResponse.json<TermPage>(
          db.terms.list({
            q,
            inUse: boolParam(url, "in_use", false),
            contains,
            sort,
            includeDeprecated: boolParam(url, "include_deprecated", false),
            categories,
            localizable: url.searchParams.has("localizable")
              ? boolParam(url, "localizable", false)
              : null,
            limit,
            cursor: url.searchParams.get("cursor"),
          }),
        );
      }),
    ),
    http.post(
      "*/api/terms",
      guarded(db, async ({ request }) => {
        const body = await json<TermCreate>(request);
        return HttpResponse.json<Term>(db.createTerm(body), { status: 201 });
      }),
    ),
    http.post(
      "*/api/terms/resolve",
      guarded(db, async ({ request }) => {
        const body = await json<TermResolveRequest>(request);
        return HttpResponse.json<TermResolution>({ items: db.terms.resolve(body.names) });
      }),
    ),
    http.get(
      "*/api/terms/:term_id",
      guarded(db, ({ params }) => {
        const row = db.terms.get(termId(params));
        if (!row) throw new MockHttpError(404, "not_found", "term not found");
        return HttpResponse.json<Term>(db.terms.term(row));
      }),
    ),
    http.patch(
      "*/api/terms/:term_id",
      guarded(db, async ({ request, params }) => {
        const id = termId(params);
        const body = await json<TermPatch>(request);
        return HttpResponse.json<Term>(db.patchTerm(id, body));
      }),
    ),

    // ---------- M2b · 等价 ----------
    http.post(
      "*/api/equivalences",
      guarded(db, async ({ request }) =>
        HttpResponse.json<EquivalenceGroup>(
          db.addEquivalence(await json<EquivalenceCreate>(request)),
        ),
      ),
    ),
    http.post(
      "*/api/equivalences/remove",
      guarded(db, async ({ request }) =>
        HttpResponse.json<EquivalenceRemoveResult>(
          db.removeEquivalence(await json<EquivalenceRemove>(request)),
        ),
      ),
    ),
    http.get(
      "*/api/equivalences/:group_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<EquivalenceGroup>(db.equivalenceGroup(ulidParam(params, "group_id"))),
      ),
    ),
    http.post(
      "*/api/equivalences/:group_id/unify/preview",
      guarded(db, async ({ request, params }) =>
        HttpResponse.json<TermUnifyPreview>(
          db.unifyPreview(ulidParam(params, "group_id"), await json<TermUnifyRequest>(request)),
        ),
      ),
    ),
    http.post(
      "*/api/equivalences/:group_id/unify",
      guarded(db, async ({ request, params }) =>
        HttpResponse.json<Job>(
          db.unifyTerms(ulidParam(params, "group_id"), await json<TermUnifyRequest>(request)),
          { status: 202 },
        ),
      ),
    ),

    // ---------- M2b · 参考词库 ----------
    http.get(
      "*/api/reference-vocabularies",
      guarded(db, () => HttpResponse.json<ReferenceVocabularyList>(db.referenceVocabularies())),
    ),
    http.post(
      "*/api/reference-vocabularies",
      guarded(db, async ({ request }) => {
        const body = await request.arrayBuffer();
        const parts = parseMultipart(body, request.headers.get("content-type"));
        if (!parts) throw new MockHttpError(400, "invalid_request", "multipart body required");
        const file = parts.find((x) => x.name === "file");
        const options = parts.find((x) => x.name === "options");
        if (!file || !options) throw new MockHttpError(400, "invalid_request", "file and options");
        let parsed: unknown;
        try {
          parsed = JSON.parse(new TextDecoder().decode(options.data));
        } catch {
          throw new MockHttpError(400, "invalid_request", "options");
        }
        return HttpResponse.json<ReferenceVocabulary>(
          db.importReferenceVocabulary(file.data, file.filename ?? "", parsed),
          { status: 201 },
        );
      }),
    ),
    http.post(
      "*/api/reference-vocabularies/order",
      guarded(db, async ({ request }) =>
        HttpResponse.json<ReferenceVocabularyList>(
          db.orderReferenceVocabularies(await json<ReferenceVocabularyOrder>(request)),
        ),
      ),
    ),
    http.get(
      "*/api/reference-vocabularies/:vocabulary_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<ReferenceVocabulary>(
          db.referenceVocabulary(ulidParam(params, "vocabulary_id")),
        ),
      ),
    ),
    http.patch(
      "*/api/reference-vocabularies/:vocabulary_id",
      guarded(db, async ({ request, params }) =>
        HttpResponse.json<ReferenceVocabulary>(
          db.patchReferenceVocabulary(
            ulidParam(params, "vocabulary_id"),
            await json<ReferenceVocabularyPatch>(request),
          ),
        ),
      ),
    ),
    http.delete(
      "*/api/reference-vocabularies/:vocabulary_id",
      guarded(db, ({ params }) => {
        db.deleteReferenceVocabulary(ulidParam(params, "vocabulary_id"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.get(
      "*/api/reference-terms",
      guarded(db, ({ request }) => {
        const url = new URL(request.url);
        const q = url.searchParams.get("q");
        if (q !== null && (q.length < 1 || q.length > 200)) {
          throw new MockHttpError(400, "invalid_request", "q");
        }
        const ids = url.searchParams.getAll("vocabulary_id");
        for (const id of ids) {
          if (!ULID.test(id)) throw new MockHttpError(400, "invalid_request", "vocabulary_id");
        }
        const limit = intParam(url, "limit", 20);
        if (limit < 1 || limit > 500) throw new MockHttpError(400, "invalid_request", "limit");
        return HttpResponse.json<ReferenceTermPage>(
          db.referenceTerms({
            q,
            vocabIds: ids.length > 0 ? ids : null,
            categories: enumList<TermCategory>(url, "category", TERM_CATEGORIES),
            limit,
            cursor: url.searchParams.get("cursor"),
          }),
        );
      }),
    ),

    // ---------- M2b · 实体 ----------
    http.get(
      "*/api/entities",
      guarded(db, ({ request }) => {
        const url = new URL(request.url);
        const contains = url.searchParams.get("contains");
        if (contains !== null && (contains.length < 1 || contains.length > 120)) {
          throw new MockHttpError(400, "invalid_request", "contains");
        }
        const limit = intParam(url, "limit", 100);
        if (limit < 1 || limit > 500) throw new MockHttpError(400, "invalid_request", "limit");
        return HttpResponse.json<EntityPage>(
          db.entities(
            enumList<EntityKind>(url, "kind", ENTITY_KINDS),
            contains,
            limit,
            url.searchParams.get("cursor"),
          ),
        );
      }),
    ),
    http.post(
      "*/api/entities",
      guarded(db, async ({ request }) =>
        HttpResponse.json<Entity>(db.createEntity(await json<EntityCreate>(request)), {
          status: 201,
        }),
      ),
    ),
    http.get(
      "*/api/entities/:entity_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<Entity>(db.entity(ulidParam(params, "entity_id"))),
      ),
    ),
    http.patch(
      "*/api/entities/:entity_id",
      guarded(db, async ({ request, params }) =>
        HttpResponse.json<Entity>(
          db.patchEntity(ulidParam(params, "entity_id"), await json<EntityPatch>(request)),
        ),
      ),
    ),
    http.delete(
      "*/api/entities/:entity_id",
      guarded(db, ({ params }) => {
        db.deleteEntity(ulidParam(params, "entity_id"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),

    // ---------- M2b · 抽检批次 ----------
    http.get(
      "*/api/review-batches",
      guarded(db, ({ request }) => {
        const url = new URL(request.url);
        const limit = intParam(url, "limit", 50);
        if (limit < 1 || limit > 200) throw new MockHttpError(400, "invalid_request", "limit");
        return HttpResponse.json<ReviewBatchPage>(
          db.listBatches(
            enumList<ReviewBatchStatus>(url, "status", REVIEW_BATCH_STATUSES),
            limit,
            url.searchParams.get("cursor"),
          ),
        );
      }),
    ),
    http.post(
      "*/api/review-batches",
      guarded(db, async ({ request }) => {
        const body = await json<ReviewBatchCreate>(request);
        // Selection 与批量操作相同的校验：kind 不对、ids 不合法时 400
        selectionBody(body as unknown as SelectionRequest);
        return HttpResponse.json<ReviewBatch>(db.createBatch(body), { status: 201 });
      }),
    ),
    http.post(
      "*/api/review-batches/preview",
      guarded(db, async ({ request }) => {
        const body = await json<ReviewBatchPreviewRequest>(request);
        selectionBody(body as unknown as SelectionRequest);
        return HttpResponse.json<ReviewBatchPreview>(db.previewBatch(body));
      }),
    ),
    http.get(
      "*/api/review-batches/:batch_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<ReviewBatch>(db.getBatch(ulidParam(params, "batch_id"))),
      ),
    ),
    http.get(
      "*/api/review-batches/:batch_id/members",
      guarded(db, ({ request, params }) => {
        const id = ulidParam(params, "batch_id");
        const url = new URL(request.url);
        const limit = intParam(url, "limit", 200);
        if (limit < 1 || limit > 1000) throw new MockHttpError(400, "invalid_request", "limit");
        const sampled = url.searchParams.get("sampled");
        if (sampled !== null && sampled !== "true" && sampled !== "false") {
          throw new MockHttpError(400, "invalid_request", "sampled");
        }
        return HttpResponse.json<ReviewBatchMemberPage>(
          db.batchMembers(
            id,
            sampled === null ? null : sampled === "true",
            enumList<BatchVerdict>(url, "verdict", BATCH_VERDICTS),
            limit,
            url.searchParams.get("cursor"),
          ),
        );
      }),
    ),
    http.post(
      "*/api/review-batches/:batch_id/decide",
      guarded(db, ({ params }) =>
        HttpResponse.json<ReviewBatch>(db.decideBatch(ulidParam(params, "batch_id"))),
      ),
    ),
    http.post(
      "*/api/review-batches/:batch_id/cancel",
      guarded(db, ({ params }) =>
        HttpResponse.json<ReviewBatch>(db.cancelBatch(ulidParam(params, "batch_id"))),
      ),
    ),
    http.post(
      "*/api/review-batches/:batch_id/revoke",
      guarded(db, ({ params }) =>
        HttpResponse.json<ReviewBatch>(db.revokeBatch(ulidParam(params, "batch_id"))),
      ),
    ),

    // ---------- M2b · 问题队列 ----------
    http.get(
      "*/api/issues",
      guarded(db, ({ request }) => {
        const url = new URL(request.url);
        const limit = intParam(url, "limit", 100);
        if (limit < 1 || limit > 500) throw new MockHttpError(400, "invalid_request", "limit");
        return HttpResponse.json<IssuePage>(
          db.listIssues(
            enumList<IssueKind>(url, "kind", ISSUE_KINDS),
            enumList<IssueStatus>(url, "status", ISSUE_STATUSES),
            limit,
            url.searchParams.get("cursor"),
          ),
        );
      }),
    ),
    http.get(
      "*/api/issues/stats",
      guarded(db, () => HttpResponse.json<IssueStats>(db.issueStats())),
    ),
    http.post(
      "*/api/issues/dismiss",
      guarded(db, async ({ request }) =>
        HttpResponse.json<CountResult>(db.dismissIssues(await json<IssueActionRequest>(request))),
      ),
    ),
    http.post(
      "*/api/issues/resolve",
      guarded(db, async ({ request }) =>
        HttpResponse.json<CountResult>(db.resolveIssues(await json<IssueActionRequest>(request))),
      ),
    ),
    http.post(
      "*/api/issues/reopen",
      guarded(db, async ({ request }) =>
        HttpResponse.json<CountResult>(db.reopenIssues(await json<IssueActionRequest>(request))),
      ),
    ),

    // ---------- M3 · 编译配置 ----------
    http.get(
      "*/api/profiles",
      guarded(db, () => HttpResponse.json<ProfileList>(db.listProfiles())),
    ),
    http.post(
      "*/api/profiles",
      guarded(db, async ({ request }) =>
        HttpResponse.json<Profile>(db.createProfile(await json<ProfileCreate>(request)), {
          status: 201,
        }),
      ),
    ),
    http.get(
      "*/api/profiles/presets",
      guarded(db, () => HttpResponse.json<ProfilePresetList>(db.profilePresets())),
    ),
    http.get(
      "*/api/profiles/:profile_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<Profile>(db.getProfile(ulidParam(params, "profile_id"))),
      ),
    ),
    http.patch(
      "*/api/profiles/:profile_id",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "profile_id");
        return HttpResponse.json<Profile>(db.patchProfile(id, await json<ProfilePatch>(request)));
      }),
    ),
    http.delete(
      "*/api/profiles/:profile_id",
      guarded(db, ({ params }) => {
        db.deleteProfile(ulidParam(params, "profile_id"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.get(
      "*/api/profiles/:profile_id/versions",
      guarded(db, ({ request, params }) => {
        const id = ulidParam(params, "profile_id");
        const url = new URL(request.url);
        return HttpResponse.json<ProfileVersionPage>(
          db.listProfileVersions(id, intParam(url, "limit", 100), url.searchParams.get("cursor")),
        );
      }),
    ),
    http.post(
      "*/api/profiles/:profile_id/versions",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "profile_id");
        const r = db.saveProfileVersion(id, await json<ProfileVersionCreate>(request));
        return HttpResponse.json<Profile>(r.profile, { status: r.created ? 201 : 200 });
      }),
    ),
    http.get(
      "*/api/profiles/:profile_id/versions/:version",
      guarded(db, ({ params }) => {
        const id = ulidParam(params, "profile_id");
        const raw = param(params, "version");
        if (!/^[1-9][0-9]{0,9}$/.test(raw)) throw new MockHttpError(404, "not_found", "version");
        return HttpResponse.json<ProfileVersion>(db.getProfileVersion(id, Number(raw)));
      }),
    ),

    // ---------- M3 · 数据集 ----------
    http.get(
      "*/api/datasets",
      guarded(db, ({ request }) => {
        const url = new URL(request.url);
        return HttpResponse.json<DatasetPage>(
          db.listDatasets(
            enumList<DatasetStatus>(url, "status", DATASET_STATUSES),
            intParam(url, "limit", 100),
            url.searchParams.get("cursor"),
          ),
        );
      }),
    ),
    http.post(
      "*/api/datasets",
      guarded(db, async ({ request }) => {
        const body = await json<DatasetCreate>(request);
        if (body.selection !== undefined) selectionBody(body as unknown as SelectionRequest);
        return HttpResponse.json<Dataset>(db.createDataset(body), { status: 201 });
      }),
    ),
    http.get(
      "*/api/datasets/:dataset_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<Dataset>(db.getDataset(ulidParam(params, "dataset_id"))),
      ),
    ),
    http.patch(
      "*/api/datasets/:dataset_id",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "dataset_id");
        return HttpResponse.json<Dataset>(db.patchDataset(id, await json<DatasetPatch>(request)));
      }),
    ),
    http.delete(
      "*/api/datasets/:dataset_id",
      guarded(db, ({ params }) => {
        db.deleteDataset(ulidParam(params, "dataset_id"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.post(
      "*/api/datasets/:dataset_id/members/add",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "dataset_id");
        const sel = selectionBody(await json<SelectionRequest>(request));
        return HttpResponse.json<CountResult>(db.datasetMembers(id, sel, "add"));
      }),
    ),
    http.post(
      "*/api/datasets/:dataset_id/members/remove",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "dataset_id");
        const sel = selectionBody(await json<SelectionRequest>(request));
        return HttpResponse.json<CountResult>(db.datasetMembers(id, sel, "remove"));
      }),
    ),
    http.get(
      "*/api/datasets/:dataset_id/funnel",
      guarded(db, ({ params }) =>
        HttpResponse.json<DatasetFunnel>(db.datasetFunnel(ulidParam(params, "dataset_id"))),
      ),
    ),
    http.post(
      "*/api/datasets/:dataset_id/targets",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "dataset_id");
        return HttpResponse.json<Target>(db.createTarget(id, await json<TargetCreate>(request)), {
          status: 201,
        });
      }),
    ),
    http.patch(
      "*/api/targets/:target_id",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "target_id");
        return HttpResponse.json<Target>(db.patchTarget(id, await json<TargetPatch>(request)));
      }),
    ),
    http.delete(
      "*/api/targets/:target_id",
      guarded(db, ({ params }) => {
        db.deleteTarget(ulidParam(params, "target_id"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.post(
      "*/api/datasets/:dataset_id/preview",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "dataset_id");
        return HttpResponse.json<DatasetPreview>(
          db.previewDataset(id, await json<DatasetPreviewRequest>(request)),
        );
      }),
    ),

    // ---------- M3 · 构建与产物 ----------
    http.get(
      "*/api/datasets/:dataset_id/builds",
      guarded(db, ({ request, params }) => {
        const id = ulidParam(params, "dataset_id");
        const url = new URL(request.url);
        return HttpResponse.json<BuildPage>(
          db.listBuilds(id, intParam(url, "limit", 50), url.searchParams.get("cursor")),
        );
      }),
    ),
    http.post(
      "*/api/datasets/:dataset_id/builds",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "dataset_id");
        const text = await request.text();
        const body = (text ? JSON.parse(text) : {}) as BuildCreate;
        if (typeof body !== "object" || body === null || Array.isArray(body)) {
          throw new MockHttpError(400, "invalid_request", "body must be an object");
        }
        return HttpResponse.json<Build>(db.createBuild(id, body), { status: 201 });
      }),
    ),
    http.get(
      "*/api/builds/:build_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<Build>(db.getBuild(ulidParam(params, "build_id"))),
      ),
    ),
    http.patch(
      "*/api/builds/:build_id",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "build_id");
        return HttpResponse.json<Build>(db.patchBuild(id, await json<BuildPatch>(request)));
      }),
    ),
    http.delete(
      "*/api/builds/:build_id",
      guarded(db, ({ params }) => {
        db.deleteBuild(ulidParam(params, "build_id"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.post(
      "*/api/builds/:build_id/runs",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "build_id");
        return HttpResponse.json<CompileRun>(
          db.createCompileRun(id, await json<CompileRunCreate>(request)),
          { status: 201 },
        );
      }),
    ),
    http.get(
      "*/api/runs/:run_id/outputs",
      guarded(db, ({ request, params }) => {
        const id = ulidParam(params, "run_id");
        const url = new URL(request.url);
        return HttpResponse.json<OutputPage>(
          db.listOutputs(
            id,
            enumList<OutputStatus>(url, "status", OUTPUT_STATUSES),
            enumList<PatchState>(url, "patch", PATCH_STATES),
            intParam(url, "limit", 200),
            url.searchParams.get("cursor"),
          ),
        );
      }),
    ),
    http.get(
      "*/api/runs/:run_id/outputs/:asset_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<OutputDetail>(db.getOutput(ulidParam(params, "run_id"), assetId(params))),
      ),
    ),
    http.get(
      "*/api/builds/:build_id/compare",
      guarded(db, ({ request, params }) => {
        const id = ulidParam(params, "build_id");
        const url = new URL(request.url);
        return HttpResponse.json<CompareSummary>(
          db.compareBuilds(id, url.searchParams.get("against")),
        );
      }),
    ),
    http.get(
      "*/api/builds/:build_id/compare/members",
      guarded(db, ({ request, params }) => {
        const id = ulidParam(params, "build_id");
        const url = new URL(request.url);
        return HttpResponse.json<MemberChangePage>(
          db.buildMemberChanges(
            id,
            url.searchParams.get("against"),
            enumList<MemberChangeKind>(url, "change", MEMBER_CHANGE_KINDS),
            intParam(url, "limit", 200),
            url.searchParams.get("cursor"),
          ),
        );
      }),
    ),
    http.get(
      "*/api/runs/:run_id/compare",
      guarded(db, ({ request, params }) => {
        const id = ulidParam(params, "run_id");
        const url = new URL(request.url);
        const against = url.searchParams.get("against");
        if (against === null) throw new MockHttpError(400, "invalid_request", "against required");
        return HttpResponse.json<OutputChangePage>(
          db.outputChanges(
            id,
            against,
            enumList<OutputChangeKind>(url, "change", OUTPUT_CHANGE_KINDS),
            intParam(url, "limit", 200),
            url.searchParams.get("cursor"),
          ),
        );
      }),
    ),
    http.get(
      "*/api/targets/:target_id/patches",
      guarded(db, ({ request, params }) => {
        const id = ulidParam(params, "target_id");
        const url = new URL(request.url);
        const raw = url.searchParams.get("stale");
        return HttpResponse.json<PatchPage>(
          db.listPatches(
            id,
            raw === null ? null : boolParam(url, "stale", false),
            intParam(url, "limit", 200),
            url.searchParams.get("cursor"),
          ),
        );
      }),
    ),
    http.put(
      "*/api/targets/:target_id/patches/:asset_id",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "target_id");
        return HttpResponse.json<Patch>(
          db.putPatch(id, assetId(params), await json<PatchWrite>(request)),
        );
      }),
    ),
    http.delete(
      "*/api/targets/:target_id/patches/:asset_id",
      guarded(db, ({ params }) => {
        db.deletePatch(ulidParam(params, "target_id"), assetId(params));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.post(
      "*/api/targets/:target_id/patches/:asset_id/rebase",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "target_id");
        return HttpResponse.json<Patch>(
          db.rebasePatch(id, assetId(params), await json<PatchRebase>(request)),
        );
      }),
    ),

    // ---------- M3 · 导出 ----------
    http.get(
      "*/api/exports/roots",
      guarded(db, () => HttpResponse.json<ExportRoots>(db.exportRoots())),
    ),
    http.post(
      "*/api/runs/:run_id/exports",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "run_id");
        return HttpResponse.json<ExportRecord>(
          db.createExport(id, await json<ExportCreate>(request)),
          { status: 202 },
        );
      }),
    ),
    http.get(
      "*/api/runs/:run_id/export.zip",
      guarded(db, ({ request, params }) => {
        const id = ulidParam(params, "run_id");
        const url = new URL(request.url);
        const q = (k: string) => url.searchParams.get(k) ?? undefined;
        const zip = db.datasets.exportZip(id, {
          exporter: q("exporter"),
          subdir: q("subdir"),
          caption_extension: q("caption_extension"),
          include_images: q("include_images"),
        });
        // 直接用字节（jsdom 的 Blob 不能交给 Node 的 Response）
        return new HttpResponse(zip.bytes as Uint8Array<ArrayBuffer>, {
          status: 200,
          headers: {
            "Content-Type": "application/zip",
            "Content-Disposition": contentDisposition(zip.filename),
          },
        });
      }),
    ),
    http.get(
      "*/api/exports",
      guarded(db, ({ request }) => {
        const url = new URL(request.url);
        const ds = url.searchParams.get("dataset_id");
        if (ds !== null && !ULID.test(ds)) {
          throw new MockHttpError(400, "invalid_request", "dataset_id");
        }
        return HttpResponse.json<ExportPage>(
          db.listExports(ds, intParam(url, "limit", 50), url.searchParams.get("cursor")),
        );
      }),
    ),
    http.get(
      "*/api/exports/:export_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<ExportRecord>(db.getExport(ulidParam(params, "export_id"))),
      ),
    ),

    // ---------- M2a · 基准 ----------
    http.get(
      "*/api/assets/:asset_id/baseline",
      guarded(db, ({ params }) => HttpResponse.json<Baseline>(db.getBaseline(assetId(params)))),
    ),
    http.post(
      "*/api/assets/:asset_id/baseline",
      guarded(db, async ({ request, params }) => {
        const id = assetId(params);
        const body = await json<BaselineCommit>(request);
        return HttpResponse.json<BaselineCommitResult>(db.commitBaseline(id, body));
      }),
    ),
    http.get(
      "*/api/assets/:asset_id/baseline/revisions",
      guarded(db, ({ request, params }) => {
        const id = assetId(params);
        const url = new URL(request.url);
        return HttpResponse.json<RevisionPage>(
          db.listRevisions(id, intParam(url, "limit", 50), url.searchParams.get("cursor")),
        );
      }),
    ),
    http.get(
      "*/api/assets/:asset_id/baseline/revisions/:revision",
      guarded(db, ({ params }) => {
        const id = assetId(params);
        const raw = param(params, "revision");
        if (!/^[1-9][0-9]{0,9}$/.test(raw)) throw new MockHttpError(404, "not_found", "revision");
        return HttpResponse.json<RevisionDetail>(db.getRevision(id, Number(raw)));
      }),
    ),
    http.post(
      "*/api/nl/language",
      guarded(db, async ({ request }) => {
        const body = await json<NlLanguageRequest>(request);
        return HttpResponse.json<NlLanguageResult>(db.nlLanguage(body.text));
      }),
    ),

    // ---------- M2a · 提议 ----------
    http.get(
      "*/api/assets/:asset_id/proposals",
      guarded(db, ({ request, params }) => {
        const id = assetId(params);
        const url = new URL(request.url);
        const status = enumList<ProposalStatus>(url, "status", PROPOSAL_STATUSES);
        return HttpResponse.json<ProposalList>({ items: db.listProposals(id, status) });
      }),
    ),
    http.post(
      "*/api/proposals/:proposal_id/reject",
      guarded(db, async ({ request, params }) => {
        const id = ulidParam(params, "proposal_id");
        const text = await request.text();
        const body = (text ? JSON.parse(text) : {}) as ProposalRejectRequest;
        if (typeof body !== "object" || body === null || Array.isArray(body)) {
          throw new MockHttpError(400, "invalid_request", "body must be an object");
        }
        return HttpResponse.json<Proposal>(db.rejectProposal(id, body.keys));
      }),
    ),

    // ---------- M2a · 标注、模型与设置 ----------
    // 标注提供方列表与提交标注读取远程提供方的配置：与远程提供方接口同样带模拟耗时
    http.get(
      "*/api/annotators",
      guarded(db, async () => {
        await remoteDelay(db);
        return HttpResponse.json<AnnotatorList>({ items: db.annotators() });
      }),
    ),
    http.post(
      "*/api/annotate",
      guarded(db, async ({ request }) => {
        const body = await json<AnnotateRequest>(request);
        await remoteDelay(db);
        return HttpResponse.json<Job>(db.annotate(body), { status: 202 });
      }),
    ),
    http.get(
      "*/api/models",
      guarded(db, () => HttpResponse.json<ModelList>(db.modelList())),
    ),
    http.post(
      "*/api/models/rescan",
      guarded(db, () => HttpResponse.json<ModelList>(db.rescanModels())),
    ),
    http.post(
      "*/api/models/catalog/:item_id/fetch",
      guarded(db, async ({ request, params }) => {
        const id = param(params, "item_id");
        if (!MODEL_ID.test(id)) throw new MockHttpError(404, "not_found", "invalid item id");
        const body = await json<FetchRequest>(request);
        return HttpResponse.json<Job>(db.fetchCatalogItem(id, body as Record<string, unknown>), {
          status: 202,
        });
      }),
    ),
    http.post(
      "*/api/models/:model_id/test",
      guarded(db, async ({ request, params }) => {
        const id = param(params, "model_id");
        if (!MODEL_ID.test(id)) throw new MockHttpError(404, "not_found", "invalid model id");
        const text = await request.text();
        const body = (text ? JSON.parse(text) : {}) as ModelTestRequest;
        if (body.asset_id !== undefined && !ASSET_ID.test(body.asset_id)) {
          throw new MockHttpError(400, "invalid_request", "asset_id");
        }
        return HttpResponse.json<ModelTestResult>(db.testModel(id, body.asset_id));
      }),
    ),
    http.get(
      "*/api/settings",
      guarded(db, () => HttpResponse.json<Settings>(db.settings())),
    ),
    http.patch(
      "*/api/settings",
      guarded(db, async ({ request }) => {
        const body = await json<SettingsPatch>(request);
        return HttpResponse.json<Settings>(db.patchSettings(body));
      }),
    ),

    // ---------- M4 · 远程提供方与凭据（带模拟耗时） ----------
    http.get(
      "*/api/llm/providers",
      guarded(db, async () => {
        await remoteDelay(db);
        return HttpResponse.json<LlmProviderList>({ items: db.remote.listLlm() });
      }),
    ),
    http.post(
      "*/api/llm/providers/models",
      guarded(db, async ({ request }) => {
        const body = await json<LlmEndpointInput>(request);
        await remoteDelay(db, 3);
        return HttpResponse.json<LlmModelListing>(db.remote.listModels(body));
      }),
    ),
    http.post(
      "*/api/llm/providers/test",
      guarded(db, async ({ request }) => {
        const body = await json<LlmTestRequest>(request);
        await remoteDelay(db, 3);
        return HttpResponse.json<LlmTestResult>(db.remote.testLlm(body));
      }),
    ),
    http.put(
      "*/api/llm/providers/:name",
      guarded(db, async ({ request, params }) => {
        const body = await json<LlmProviderInput>(request);
        await remoteDelay(db);
        const r = db.remote.putLlm(param(params, "name"), body);
        return HttpResponse.json<LlmProvider>(r.provider, { status: r.created ? 201 : 200 });
      }),
    ),
    http.delete(
      "*/api/llm/providers/:name",
      guarded(db, async ({ params }) => {
        await remoteDelay(db);
        db.remote.deleteLlm(param(params, "name"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.get(
      "*/api/region/providers",
      guarded(db, async () => {
        await remoteDelay(db);
        return HttpResponse.json<RegionProviderList>({ items: db.remote.listRegion() });
      }),
    ),
    http.post(
      "*/api/region/providers/test",
      guarded(db, async ({ request }) => {
        const body = await json<RegionProviderInput>(request);
        await remoteDelay(db, 3);
        return HttpResponse.json<RegionTestResult>(db.remote.testRegion(body));
      }),
    ),
    http.put(
      "*/api/region/providers/:name",
      guarded(db, async ({ request, params }) => {
        const body = await json<RegionProviderInput>(request);
        await remoteDelay(db);
        const r = db.remote.putRegion(param(params, "name"), body);
        return HttpResponse.json<RegionProvider>(r.provider, { status: r.created ? 201 : 200 });
      }),
    ),
    http.delete(
      "*/api/region/providers/:name",
      guarded(db, async ({ params }) => {
        await remoteDelay(db);
        db.remote.deleteRegion(param(params, "name"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.get(
      "*/api/credentials",
      guarded(db, async () => {
        await remoteDelay(db);
        return HttpResponse.json<CredentialList>({ items: db.remote.listCredentials() });
      }),
    ),
    http.put(
      "*/api/credentials/:name",
      guarded(db, async ({ request, params }) => {
        const body = await json<CredentialPut>(request);
        await remoteDelay(db);
        const r = db.remote.putCredential(param(params, "name"), body);
        return HttpResponse.json<CredentialInfo>(r.info, { status: r.created ? 201 : 200 });
      }),
    ),
    http.delete(
      "*/api/credentials/:name",
      guarded(db, async ({ params }) => {
        await remoteDelay(db);
        db.remote.deleteCredential(param(params, "name"));
        return new HttpResponse(null, { status: 204 });
      }),
    ),

    // ---------- M4b · 提示词预设 ----------
    http.get(
      "*/api/prompts/purposes",
      guarded(db, () => HttpResponse.json<PromptPurposeList>({ items: db.prompts.purposes() })),
    ),
    http.get(
      "*/api/prompts",
      guarded(db, ({ request }) => {
        const purpose = new URL(request.url).searchParams.get("purpose");
        return HttpResponse.json<PromptPresetList>({ items: db.prompts.list(purpose) });
      }),
    ),
    http.post(
      "*/api/prompts",
      guarded(db, async ({ request }) => {
        const body = await json<PromptPresetCreate>(request);
        return HttpResponse.json<PromptPreset>(db.prompts.create(body), { status: 201 });
      }),
    ),
    http.get(
      "*/api/prompts/:preset_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<PromptPreset>(db.prompts.get(presetParam(params))),
      ),
    ),
    http.patch(
      "*/api/prompts/:preset_id",
      guarded(db, async ({ request, params }) => {
        const id = presetParam(params);
        const body = await json<PromptPresetPatch>(request);
        return HttpResponse.json<PromptPreset>(db.prompts.rename(id, body));
      }),
    ),
    http.delete(
      "*/api/prompts/:preset_id",
      guarded(db, ({ params }) => {
        db.prompts.delete(presetParam(params));
        return new HttpResponse(null, { status: 204 });
      }),
    ),
    http.post(
      "*/api/prompts/:preset_id/versions",
      guarded(db, async ({ request, params }) => {
        const id = presetParam(params);
        const body = await json<PromptVersionCreate>(request);
        const r = db.prompts.saveVersion(id, body);
        return HttpResponse.json<PromptPreset>(r.preset, { status: r.created ? 201 : 200 });
      }),
    ),

    // ---------- M4b · 调用记录 ----------
    http.get(
      "*/api/jobs/:job_id/items/:item_key/calls",
      guarded(db, ({ params }) => {
        const id = ulidParam(params, "job_id");
        const key = decodeURIComponent(param(params, "item_key"));
        return HttpResponse.json<JobItemCallList>({ items: db.listJobItemCalls(id, key) });
      }),
    ),
    http.get(
      "*/api/assets/:asset_id/calls",
      guarded(db, ({ params }) =>
        HttpResponse.json<CallSummaryList>({ items: db.listAssetCalls(assetId(params)) }),
      ),
    ),
    http.get(
      "*/api/calls/:call_id",
      guarded(db, ({ params }) =>
        HttpResponse.json<CallRecord>(db.getCall(ulidParam(params, "call_id"))),
      ),
    ),
    http.get(
      "*/api/calls/:call_id/images/:index",
      guarded(db, async ({ params }) => {
        const id = ulidParam(params, "call_id");
        const raw = param(params, "index");
        if (!/^(0|[1-9][0-9]{0,5})$/.test(raw)) {
          throw new MockHttpError(404, "not_found", "invalid image index");
        }
        const { image, source, match } = db.callImage(id, Number(raw));
        // 按发送时的尺寸重新生成（mock 中为合成画面或上传的文件缩放后的 JPEG）
        const body = await renderThumbnail(source, Math.max(image.width, image.height));
        const res = binary(body, "image/jpeg", false);
        res.headers.set("Cache-Control", "no-store");
        res.headers.set("X-Descrit-Image-Match", match);
        return res;
      }),
    ),

    // ---------- 媒体 ----------
    http.get(
      "*/media/thumbs/:asset_id",
      guarded(db, async ({ request, params }) => {
        const id = assetId(params);
        const url = new URL(request.url);
        const size = intParam(url, "size", 256);
        if (size !== 256 && size !== 512)
          throw new MockHttpError(400, "invalid_request", "size must be 256 or 512");
        const src = db.mediaSource(id);
        // 合成资源按「画面变体 × 宽高 × 尺寸」缓存，滚动 10 万条时不必逐张绘制；上传的真实图片按资源缓存
        const key = src.blob
          ? `${id}:${size}`
          : `v${src.seed % THUMB_VARIANTS}:${src.width}x${src.height}:${size}`;
        const body = await thumbs.get(key, () =>
          renderThumbnail(src.blob ? src : { ...src, seed: src.seed % THUMB_VARIANTS }, size),
        );
        return binary(body, "image/jpeg");
      }),
    ),
    http.get(
      "*/media/originals/:asset_id",
      guarded(db, async ({ params, request }) => {
        const id = assetId(params);
        const src = db.mediaSource(id);
        const body = await renderOriginal(src, src.mime);
        const res = binary(body, src.blob?.type || src.mime);
        // 只有 download=true 生效（其它值按未提供处理）；名称与前端 DownloadURL 同一规则
        if (new URL(request.url).searchParams.get("download") === "true") {
          const name = downloadFileName(db.getAsset(id).title, src.mime, id);
          const star = encodeURIComponent(name).replace(
            /['()*]/g,
            (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`,
          );
          res.headers.set(
            "Content-Disposition",
            `attachment; filename="${asciiFallbackName(name)}"; filename*=UTF-8''${star}`,
          );
        }
        return res;
      }),
    ),

    // ---------- 实时事件 ----------
    events.addEventListener("connection", ({ client }) => {
      if (!db.authenticated) {
        client.close(1008, "unauthorized");
        return;
      }
      const unsubscribe = db.subscribe((event) => client.send(JSON.stringify(event)));
      client.addEventListener("close", unsubscribe);
    }),
  ];
}
