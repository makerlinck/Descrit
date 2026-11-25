// 契约类型的简称。所有类型都来自生成的 schema.d.ts，不手写接口结构。
import type { components } from "./schema";

type S = components["schemas"];

export type AssetId = S["AssetId"];
export type Ulid = S["Ulid"];
export type ApiError = S["Error"];
export type ErrorCode = S["ErrorCode"];
export type Health = S["Health"];
export type SessionCreate = S["SessionCreate"];
export type Meta = S["Meta"];

export type ReviewState = S["ReviewState"];
export type AssetStatus = S["AssetStatus"];
export type AssetOrigin = S["AssetOrigin"];
export type AssetSummary = S["AssetSummary"];
export type AssetDetail = S["AssetDetail"];
export type Source = S["Source"];
export type AssetPatch = S["AssetPatch"];
export type AssetFilter = S["AssetFilter"];
export type AssetSort = S["AssetSort"];
export type AssetQuery = S["AssetQuery"];
export type AssetPage = S["AssetPage"];
export type AssetMime = AssetSummary["mime"];

export type Selection = S["Selection"];
export type SelectionIds = S["SelectionIds"];
export type SelectionFilter = S["SelectionFilter"];
export type SelectionRequest = S["SelectionRequest"];
export type CountResult = S["CountResult"];
export type LibraryStats = S["LibraryStats"];

export type CollectionKind = S["CollectionKind"];
export type Collection = S["Collection"];
export type CollectionRef = S["CollectionRef"];
export type CollectionList = S["CollectionList"];
export type CollectionCreate = S["CollectionCreate"];
export type CollectionPatch = S["CollectionPatch"];

export type ImportRoots = S["ImportRoots"];
export type ImportRoot = ImportRoots["roots"][number];
export type PathImportRequest = S["PathImportRequest"];
export type UploadSessionCreate = S["UploadSessionCreate"];
export type UploadSession = S["UploadSession"];
export type UploadBatchResult = S["UploadBatchResult"];

export type JobKind = S["JobKind"];
export type JobStatus = S["JobStatus"];
export type ResourceClass = S["ResourceClass"];
export type JobItemStatus = S["JobItemStatus"];
export type JobProgress = S["JobProgress"];
export type JobError = S["JobError"];
export type ImportResult = S["ImportResult"];
export type TrashPurgeResult = S["TrashPurgeResult"];
export type JobResult = S["JobResult"];
export type Job = S["Job"];
export type JobPage = S["JobPage"];
export type JobItem = S["JobItem"];
export type JobItemPage = S["JobItemPage"];

export type ApiEvent = S["Event"];
export type JobUpdatedEvent = S["JobUpdatedEvent"];
export type AssetsChangedEvent = S["AssetsChangedEvent"];

export const REVIEW_STATES: readonly ReviewState[] = [
  "empty",
  "draft",
  "derived",
  "sampled",
  "verified",
];
export const ASSET_MIMES: readonly AssetMime[] = ["image/jpeg", "image/png", "image/webp"];
export const ASSET_SORTS: readonly AssetSort[] = [
  "imported_desc",
  "imported_asc",
  "title_asc",
  "title_desc",
  "size_desc",
  "size_asc",
  "pixels_desc",
  "pixels_asc",
];
export const ASSET_ORIGINS: readonly AssetOrigin[] = ["imported", "derived"];
export const JOB_STATUSES: readonly JobStatus[] = [
  "queued",
  "running",
  "done",
  "failed",
  "cancelled",
];
export const JOB_KINDS: readonly JobKind[] = ["import", "trash_purge"];
export const JOB_ITEM_STATUSES: readonly JobItemStatus[] = ["pending", "done", "failed", "skipped"];
