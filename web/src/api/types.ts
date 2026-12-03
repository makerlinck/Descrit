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
export type ProposalAcceptance = S["ProposalAcceptance"];

// ---------- 标注、模型与设置（M2a） ----------
export type Annotator = S["Annotator"];
export type AnnotatorList = S["AnnotatorList"];
export type TaggerRun = S["TaggerRun"];
export type RegionRun = S["RegionRun"];
export type DescriptionRun = S["DescriptionRun"];
export type AnnotatorRun = S["AnnotatorRun"];
export type AnnotateRequest = S["AnnotateRequest"];
export type ModelId = S["ModelId"];
export type ExecutionProvider = S["ExecutionProvider"];
export type ModelProblem = S["ModelProblem"];
export type InferenceRuntime = S["InferenceRuntime"];
export type Model = S["Model"];
export type ModelList = S["ModelList"];
/** 运行库来源（InferenceRuntime.origin，不含 null） */
export type RuntimeOrigin = NonNullable<InferenceRuntime["origin"]>;
export type CatalogItemId = S["CatalogItemId"];
export type CatalogItemState = S["CatalogItemState"];
export type CatalogItem = S["CatalogItem"];
export type FetchRequest = S["FetchRequest"];
export type FetchResult = S["FetchResult"];
export type ModelTestRequest = S["ModelTestRequest"];
export type ModelTestResult = S["ModelTestResult"];
export type AutofillSettings = S["AutofillSettings"];
export type Settings = S["Settings"];
export type SettingsPatch = S["SettingsPatch"];
export type NlGateSettings = S["NlGateSettings"];

// ---------- 片段链接、NL 与区域条目提议（M4） ----------
export type ItemId = S["ItemId"];
export type NlLink = S["NlLink"];
export type NlLinkOrigin = NlLink["origin"];
export type NlProposalEntry = S["NlProposalEntry"];
export type NlGateCheck = S["NlGateCheck"];
export type NlGateCheckName = NlGateCheck["name"];
export type NlDisagreement = S["NlDisagreement"];
export type NlSignals = S["NlSignals"];
export type NlProposal = S["NlProposal"];
export type RegionQueryKind = S["RegionQueryKind"];
export type RegionQueryResult = S["RegionQueryResult"];
export type ItemProposalEntry = S["ItemProposalEntry"];
export type RegionQueryHit = S["RegionQueryHit"];
export type RegionOverlapPair = S["RegionOverlapPair"];
export type ItemsSignals = S["ItemsSignals"];
export type ItemsProposal = S["ItemsProposal"];

// ---------- 远程提供方与凭据（M4） ----------
export type ProviderName = S["ProviderName"];
export type CredentialName = S["CredentialName"];
export type ProviderRef = S["ProviderRef"];
export type RemoteProviderProblem = S["RemoteProviderProblem"];
export type LlmProtocol = S["LlmProtocol"];
export type LlmJsonMode = S["LlmJsonMode"];
export type LlmEndpointInput = S["LlmEndpointInput"];
export type LlmModelInput = S["LlmModelInput"];
export type LlmModel = S["LlmModel"];
export type LlmProviderInput = S["LlmProviderInput"];
export type LlmProvider = S["LlmProvider"];
export type LlmProviderList = S["LlmProviderList"];
export type LlmErrorKind = S["LlmErrorKind"];
export type LlmError = S["LlmError"];
export type LlmModelListing = S["LlmModelListing"];
export type LlmTestRequest = S["LlmTestRequest"];
export type LlmTestResult = S["LlmTestResult"];
export type RegionProviderInput = S["RegionProviderInput"];
export type RegionProvider = S["RegionProvider"];
export type RegionProviderList = S["RegionProviderList"];
export type RegionInfo = S["RegionInfo"];
export type RegionErrorKind = S["RegionErrorKind"];
export type RegionError = S["RegionError"];
export type RegionTestResult = S["RegionTestResult"];
export type CredentialInfo = S["CredentialInfo"];
export type CredentialList = S["CredentialList"];
export type CredentialPut = S["CredentialPut"];

// ---------- 提示词预设与调用记录（M4b） ----------
export type PromptPurpose = S["PromptPurpose"];
export type PromptPresetId = S["PromptPresetId"];
export type PromptPurposeInfo = S["PromptPurposeInfo"];
export type PromptPurposeList = S["PromptPurposeList"];
export type PromptVersionSummary = S["PromptVersionSummary"];
export type PromptVersion = S["PromptVersion"];
export type PromptPresetSummary = S["PromptPresetSummary"];
export type PromptPresetList = S["PromptPresetList"];
export type PromptPreset = S["PromptPreset"];
export type PromptPresetCreate = S["PromptPresetCreate"];
export type PromptPresetPatch = S["PromptPresetPatch"];
export type PromptVersionCreate = S["PromptVersionCreate"];
export type PromptRef = S["PromptRef"];
export type PromptUse = S["PromptUse"];
export type CallStep = S["CallStep"];
export type CallOutcome = S["CallOutcome"];
export type CallSummary = S["CallSummary"];
export type CallSummaryList = S["CallSummaryList"];
export type JobItemCallStep = S["JobItemCallStep"];
export type JobItemCallList = S["JobItemCallList"];
export type CallRecord = S["CallRecord"];
export type CallPrompt = S["CallPrompt"];
export type CallAttemptKind = S["CallAttemptKind"];
export type CallAttempt = S["CallAttempt"];
export type CallRequest = S["CallRequest"];
export type CallResponse = S["CallResponse"];
export type CallExtraction = S["CallExtraction"];
export type LlmReplyVerdict = S["LlmReplyVerdict"];
export type CallImage = S["CallImage"];

// ---------- 等价、参考词库与实体（M2b） ----------
export type EquivalenceMemberRef = S["EquivalenceMemberRef"];
export type EquivalenceMember = S["EquivalenceMember"];
export type LibraryMember = S["LibraryMember"];
export type ReferenceMember = S["ReferenceMember"];
export type EquivalenceGroup = S["EquivalenceGroup"];
export type EquivalenceCreate = S["EquivalenceCreate"];
export type EquivalenceRemove = S["EquivalenceRemove"];
export type EquivalenceRemoveResult = S["EquivalenceRemoveResult"];
export type TermUnifyRequest = S["TermUnifyRequest"];
export type TermUnifyPreview = S["TermUnifyPreview"];
export type TermUnifyResult = S["TermUnifyResult"];
export type ReferenceTermId = S["ReferenceTermId"];
export type ReferenceCategory = S["ReferenceCategory"];
export type ReferenceTermRef = S["ReferenceTermRef"];
export type ReferenceTermMatch = S["ReferenceTermMatch"];
export type ReferenceTermPage = S["ReferenceTermPage"];
export type ReferenceVocabulary = S["ReferenceVocabulary"];
export type ReferenceVocabularyList = S["ReferenceVocabularyList"];
export type ReferenceVocabularyImport = S["ReferenceVocabularyImport"];
export type ReferenceVocabularyOrder = S["ReferenceVocabularyOrder"];
export type ReferenceVocabularyPatch = S["ReferenceVocabularyPatch"];
export type EntityKind = S["EntityKind"];
export type EntityRef = S["EntityRef"];
export type EntityListItem = S["EntityListItem"];
export type Entity = S["Entity"];
export type EntityPage = S["EntityPage"];
export type EntityCreate = S["EntityCreate"];
export type EntityPatch = S["EntityPatch"];

// ---------- 抽检与问题（M2b） ----------
export type ReviewBatchStatus = S["ReviewBatchStatus"];
export type BatchVerdict = S["BatchVerdict"];
export type ReviewBatchRef = S["ReviewBatchRef"];
export type ReviewBatch = S["ReviewBatch"];
export type ReviewBatchPage = S["ReviewBatchPage"];
export type ReviewBatchCreate = S["ReviewBatchCreate"];
export type ReviewBatchPreviewRequest = S["ReviewBatchPreviewRequest"];
export type ReviewBatchPreview = S["ReviewBatchPreview"];
export type ReviewBatchMember = S["ReviewBatchMember"];
export type ReviewBatchMemberPage = S["ReviewBatchMemberPage"];
export type ReviewBatchJobResult = S["ReviewBatchJobResult"];
export type AssetBatchFilter = S["AssetBatchFilter"];
export type BaselineReviewBatch = S["BaselineReviewBatch"];
export type IssueKind = S["IssueKind"];
export type IssueStatus = S["IssueStatus"];
export type Issue = S["Issue"];
export type PendingProposalsIssue = S["PendingProposalsIssue"];
export type UnknownTermsIssue = S["UnknownTermsIssue"];
export type BatchFailedIssue = S["BatchFailedIssue"];
export type BatchDefectsIssue = S["BatchDefectsIssue"];
export type IssuePage = S["IssuePage"];
export type IssueKindCounts = S["IssueKindCounts"];
export type IssueStats = S["IssueStats"];
export type IssueSelection = S["IssueSelection"];
export type IssueActionRequest = S["IssueActionRequest"];
export type PatchStaleIssue = S["PatchStaleIssue"];

// ---------- 编译配置、数据集、构建与导出（M3） ----------
export type ParamName = S["ParamName"];
export type ParamRef = S["ParamRef"];
export type ParamDecl = S["ParamDecl"];
export type Bindings = S["Bindings"];
export type ProfileConfig = S["ProfileConfig"];
export type ProfileAdmission = S["ProfileAdmission"];
export type DeleteRule = S["DeleteRule"];
export type CategoryDeleteRule = S["CategoryDeleteRule"];
export type EntityIntrinsicsDeleteRule = S["EntityIntrinsicsDeleteRule"];
export type TermsDeleteRule = S["TermsDeleteRule"];
export type ItemLabelsDeleteRule = S["ItemLabelsDeleteRule"];
export type InsertRule = S["InsertRule"];
export type InsertPosition = S["InsertPosition"];
export type ConstantInsertRule = S["ConstantInsertRule"];
export type MapInsertRule = S["MapInsertRule"];
export type ProfileRender = S["ProfileRender"];
export type ProfileRef = S["ProfileRef"];
export type ProfileListItem = S["ProfileListItem"];
export type ProfileList = S["ProfileList"];
export type Profile = S["Profile"];
export type ProfileCreate = S["ProfileCreate"];
export type ProfilePatch = S["ProfilePatch"];
export type ProfileVersionCreate = S["ProfileVersionCreate"];
export type ProfileVersion = S["ProfileVersion"];
export type ProfileVersionSummary = S["ProfileVersionSummary"];
export type ProfileVersionPage = S["ProfileVersionPage"];
export type ProfilePreset = S["ProfilePreset"];
export type ProfilePresetList = S["ProfilePresetList"];
export type DatasetStatus = S["DatasetStatus"];
export type DatasetRef = S["DatasetRef"];
export type DatasetListItem = S["DatasetListItem"];
export type DatasetPage = S["DatasetPage"];
export type Dataset = S["Dataset"];
export type DatasetCreate = S["DatasetCreate"];
export type DatasetPatch = S["DatasetPatch"];
export type TargetRef = S["TargetRef"];
export type TargetProblem = S["TargetProblem"];
export type Target = S["Target"];
export type TargetCreate = S["TargetCreate"];
export type TargetPatch = S["TargetPatch"];
export type TargetFunnel = S["TargetFunnel"];
export type DatasetFunnel = S["DatasetFunnel"];
export type SkipReason = S["SkipReason"];
export type OutputWarning = S["OutputWarning"];
export type SkipCounts = S["SkipCounts"];
export type WarningCounts = S["WarningCounts"];
export type TraceRename = S["TraceRename"];
export type TraceTag = S["TraceTag"];
export type TraceItem = S["TraceItem"];
export type TraceInsert = S["TraceInsert"];
export type CompileTrace = S["CompileTrace"];
export type DatasetPreviewRequest = S["DatasetPreviewRequest"];
export type PreviewSample = S["PreviewSample"];
export type DatasetPreview = S["DatasetPreview"];
export type BuildRef = S["BuildRef"];
export type CompileRunStatus = S["CompileRunStatus"];
export type RunStats = S["RunStats"];
export type CompileRun = S["CompileRun"];
export type CompileRunCreate = S["CompileRunCreate"];
export type Build = S["Build"];
export type BuildPage = S["BuildPage"];
export type BuildCreate = S["BuildCreate"];
export type BuildPatch = S["BuildPatch"];
export type OutputStatus = S["OutputStatus"];
export type PatchState = S["PatchState"];
export type OutputSummary = S["OutputSummary"];
export type OutputPage = S["OutputPage"];
export type OutputDetail = S["OutputDetail"];
export type MemberChangeKind = S["MemberChangeKind"];
export type MemberChange = S["MemberChange"];
export type MemberChangePage = S["MemberChangePage"];
export type TargetCompare = S["TargetCompare"];
export type CompareSummary = S["CompareSummary"];
export type OutputChangeKind = S["OutputChangeKind"];
export type OutputChange = S["OutputChange"];
export type OutputChangePage = S["OutputChangePage"];
export type Patch = S["Patch"];
export type PatchPage = S["PatchPage"];
export type PatchWrite = S["PatchWrite"];
export type PatchRebase = S["PatchRebase"];
export type CompileResult = S["CompileResult"];
export type ExportSpec = S["ExportSpec"];
export type ExporterId = ExportSpec["exporter"];
export type FolderExportParams = S["FolderExportParams"];
export type JsonlExportParams = S["JsonlExportParams"];
export type ExportRoots = S["ExportRoots"];
export type ExportRoot = ExportRoots["roots"][number];
export type ExportCreate = S["ExportCreate"];
export type ExportStatus = S["ExportStatus"];
export type ExportRecord = S["ExportRecord"];
export type ExportPage = S["ExportPage"];
export type ExportResult = S["ExportResult"];
export type DatasetsChangedEvent = S["DatasetsChangedEvent"];
export type BuildsChangedEvent = S["BuildsChangedEvent"];
export type ProfilesChangedEvent = S["ProfilesChangedEvent"];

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
export const JOB_KINDS: readonly JobKind[] = [
  "import",
  "trash_purge",
  "annotate",
  "review_promote",
  "review_revoke",
  "term_unify",
  "compile",
  "export",
  "fetch",
];
export const RATINGS: readonly Rating[] = ["general", "sensitive", "questionable", "explicit"];
export const ITEM_LABELS: readonly ItemLabel[] = [
  "object",
  "watermark",
  "censor",
  "border",
  "style",
  "text",
];
export const TERM_CATEGORIES: readonly TermCategory[] = [
  "general",
  "character",
  "copyright",
  "artist",
  "meta",
  "unknown",
];
/** 标注模式词条区的分组顺序：unknown 醒目在前，general 最后 */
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
export const ENTITY_KINDS: readonly EntityKind[] = ["character", "copyright", "artist", "object"];
export const REFERENCE_CATEGORIES: readonly ReferenceCategory[] = [
  "general",
  "character",
  "copyright",
  "artist",
  "meta",
  "unknown",
  "exclude",
];
export const REVIEW_BATCH_STATUSES: readonly ReviewBatchStatus[] = [
  "open",
  "passed",
  "failed",
  "cancelled",
  "revoked",
];
export const ISSUE_KINDS: readonly IssueKind[] = [
  "pending_proposals",
  "unknown_terms",
  "batch_failed",
  "batch_defects",
  "patch_stale",
];
export const ISSUE_STATUSES: readonly IssueStatus[] = ["open", "dismissed", "resolved"];
export const BATCH_VERDICTS: readonly BatchVerdict[] = ["pending", "pass", "fixed"];

// ---------- M3 ----------
export const DATASET_STATUSES: readonly DatasetStatus[] = ["active", "archived"];
export const SKIP_REASONS: readonly SkipReason[] = [
  "review_state",
  "rating",
  "missing_tags",
  "missing_nl",
  "missing_items",
  "empty_output",
];
export const OUTPUT_WARNINGS: readonly OutputWarning[] = [
  "unannotated",
  "unreviewed",
  "empty_content",
];
export const OUTPUT_STATUSES: readonly OutputStatus[] = ["ok", "skipped", "patched"];
export const PATCH_STATES: readonly PatchState[] = ["none", "applied", "stale"];
export const COMPILE_RUN_STATUSES: readonly CompileRunStatus[] = [
  "queued",
  "running",
  "done",
  "failed",
  "cancelled",
];
export const MEMBER_CHANGE_KINDS: readonly MemberChangeKind[] = ["added", "removed", "revised"];
export const OUTPUT_CHANGE_KINDS: readonly OutputChangeKind[] = ["added", "removed", "changed"];
export const EXPORTERS: readonly ExporterId[] = ["builtin:folder", "builtin:jsonl"];
export const DELETE_RULE_TYPES: readonly DeleteRule["type"][] = [
  "category",
  "entity_intrinsics",
  "terms",
  "item_labels",
];
export const INSERT_RULE_TYPES: readonly InsertRule["type"][] = ["constant", "map"];
export const REQUIRE_FIELDS: readonly NonNullable<ProfileAdmission["require"]>[number][] = [
  "tags",
  "nl",
  "items",
];
export const TAG_ORDERS: readonly NonNullable<ProfileRender["tag_order"]>[] = [
  "baseline",
  "category",
  "shuffle",
];
/** 渲染的 category 排序（契约 ProfileRender.tag_order） */
export const CATEGORY_RENDER_ORDER: readonly TermCategory[] = [
  "character",
  "copyright",
  "artist",
  "general",
  "meta",
  "unknown",
];
