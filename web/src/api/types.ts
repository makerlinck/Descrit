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

export type AnnotateResult = S["AnnotateResult"];

export type ApiEvent = S["Event"];
export type JobUpdatedEvent = S["JobUpdatedEvent"];
export type AssetsChangedEvent = S["AssetsChangedEvent"];
export type BaselineChangedEvent = S["BaselineChangedEvent"];
export type ProposalsChangedEvent = S["ProposalsChangedEvent"];

// ---------- 词表（M2a） ----------
export type TermId = S["TermId"];
export type TermName = S["TermName"];
export type TermCategory = S["TermCategory"];
export type TermTrait = S["TermTrait"];
export type TermBrief = S["TermBrief"];
export type Term = S["Term"];
export type TermMatch = S["TermMatch"];
export type TermPage = S["TermPage"];
export type TermCreate = S["TermCreate"];
export type TermPatch = S["TermPatch"];
export type TermResolveRequest = S["TermResolveRequest"];
export type TermResolution = S["TermResolution"];
export type TermResolutionItem = TermResolution["items"][number];

// ---------- 基准（M2a） ----------
export type Rating = S["Rating"];
export type ItemLabel = S["ItemLabel"];
export type BBox = S["BBox"];
export type BaselineItem = S["BaselineItem"];
export type BaselineContent = S["BaselineContent"];
export type ReferenceSize = S["ReferenceSize"];
export type NlVerdict = S["NlVerdict"];
export type Baseline = S["Baseline"];
export type ProposalRejection = S["ProposalRejection"];
export type BaselineCommit = S["BaselineCommit"];
export type BaselineVerify = S["BaselineVerify"];
export type BaselineSaveDraft = S["BaselineSaveDraft"];
export type BaselineRevert = S["BaselineRevert"];
export type BaselineClear = S["BaselineClear"];
export type BaselineCommitResult = S["BaselineCommitResult"];
export type RevisionAction = S["RevisionAction"];
export type RevisionSummary = S["RevisionSummary"];
export type RevisionPage = S["RevisionPage"];
export type RevisionDetail = S["RevisionDetail"];
export type NlLanguageRequest = S["NlLanguageRequest"];
export type NlLanguageResult = S["NlLanguageResult"];

// ---------- 提议（M2a） ----------
export type ProviderId = S["ProviderId"];
export type ProposalKind = S["ProposalKind"];
export type ProposalStatus = S["ProposalStatus"];
export type EntryResolution = S["EntryResolution"];
export type TagProposalEntry = S["TagProposalEntry"];
export type RatingProposalEntry = S["RatingProposalEntry"];
export type RatingScores = S["RatingScores"];
export type TagsProposal = S["TagsProposal"];
export type RatingProposal = S["RatingProposal"];
export type Proposal = S["Proposal"];
export type ProposalList = S["ProposalList"];
export type ProposalRejectRequest = S["ProposalRejectRequest"];

// ---------- 标注、模型与设置（M2a） ----------
export type Annotator = S["Annotator"];
export type AnnotatorList = S["AnnotatorList"];
export type Wd14Run = S["Wd14Run"];
export type AnnotatorRun = S["AnnotatorRun"];
export type AnnotateRequest = S["AnnotateRequest"];
export type ModelId = S["ModelId"];
export type ExecutionProvider = S["ExecutionProvider"];
export type ModelProblem = S["ModelProblem"];
export type InferenceRuntime = S["InferenceRuntime"];
export type Model = S["Model"];
export type ModelList = S["ModelList"];
export type ModelTestRequest = S["ModelTestRequest"];
export type ModelTestResult = S["ModelTestResult"];
export type AutofillSettings = S["AutofillSettings"];
export type Settings = S["Settings"];
export type SettingsPatch = S["SettingsPatch"];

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
export const JOB_KINDS: readonly JobKind[] = ["import", "trash_purge", "annotate"];
export const RATINGS: readonly Rating[] = ["general", "sensitive", "questionable", "explicit"];
export const ITEM_LABELS: readonly ItemLabel[] = [
  "object",
  "watermark",
  "censor",
  "border",
  "style",
];
export const TERM_CATEGORIES: readonly TermCategory[] = [
  "general",
  "character",
  "copyright",
  "artist",
  "meta",
  "unknown",
];
/** 标注模式词条区的分组顺序：unknown 醒目在前，general 最后（plan §4.3） */
export const TERM_CATEGORY_ORDER: readonly TermCategory[] = [
  "unknown",
  "character",
  "copyright",
  "artist",
  "meta",
  "general",
];
export const TERM_TRAITS: readonly TermTrait[] = ["framing", "directional", "quality", "verbatim"];
export const PROPOSAL_STATUSES: readonly ProposalStatus[] = [
  "pending",
  "applied",
  "accepted",
  "rejected",
  "superseded",
];
export const JOB_ITEM_STATUSES: readonly JobItemStatus[] = ["pending", "done", "failed", "skipped"];
