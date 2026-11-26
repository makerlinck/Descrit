// M3 编译配置、数据集、构建与产物、修补与导出的查询键与数据钩子。
// 失效规则（plan §4.4「缓存失效」，events.ts 中按 400 ms 合并）：
// - datasets.changed → 数据集列表与这些数据集的详情、漏斗、构建历史、导出记录，以及按数据集筛选的资源列表；
// - builds.changed → 这些构建的详情与运行、可见的产物页（节流）、产物详情与对比；
// - profiles.changed → profile 列表、详情与版本历史（编辑器中的配置不被覆盖，见 ProfileEditor）。
import {
  keepPreviousData,
  type QueryClient,
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { splitSelection } from "../lib/selection";
import { ApiRequestError, api, unwrap, unwrapVoid } from "./client";
import { isDeletedDone, isDeletedId, isDeletedQuery, markDeleted, unmarkDeleted } from "./deleted";
import { FALLBACK_LIMITS, queryKeys, refreshAssetLists, useMeta } from "./hooks";
import { reviewKeys } from "./review";
import type {
  AssetFilter,
  BuildCreate,
  BuildPatch,
  DatasetCreate,
  DatasetPatch,
  DatasetPreviewRequest,
  DatasetStatus,
  ExportCreate,
  ExportSpec,
  MemberChangeKind,
  OutputChangeKind,
  OutputStatus,
  PatchState,
  Profile,
  ProfileConfig,
  ProfileCreate,
  Selection,
  TargetCreate,
  TargetPatch,
} from "./types";

/** 产物表的筛选（plan §4.3：全部 / 正常 / 跳过 / 已修补 / 修补过期） */
export type OutputFilter = "all" | "ok" | "skipped" | "patched" | "stale";

export const OUTPUT_FILTERS: readonly OutputFilter[] = ["all", "ok", "skipped", "patched", "stale"];

/** 产物表的筛选 → 查询参数（status 与 patch 取交集） */
export function outputFilterQuery(f: OutputFilter): {
  status?: OutputStatus[];
  patch?: PatchState[];
} {
  switch (f) {
    case "all":
      return {};
    case "ok":
      return { status: ["ok"] };
    case "skipped":
      return { status: ["skipped"] };
    case "patched":
      return { status: ["patched"] };
    case "stale":
      return { patch: ["stale"] };
  }
}

export const datasetKeys = {
  profilesAll: ["profiles"] as const,
  profileList: ["profiles", "list"] as const,
  presets: ["profiles", "presets"] as const,
  profile: (id: string) => ["profiles", "one", id] as const,
  profileVersions: (id: string) => ["profiles", "versions", id] as const,
  profileVersion: (id: string, v: number) => ["profiles", "version", id, v] as const,

  datasetsAll: ["datasets"] as const,
  datasetLists: ["datasets", "list"] as const,
  datasetList: (statuses: readonly DatasetStatus[]) => ["datasets", "list", statuses] as const,
  dataset: (id: string) => ["datasets", "one", id] as const,
  funnel: (id: string) => ["datasets", "funnel", id] as const,
  builds: (id: string) => ["datasets", "builds", id] as const,
  preview: (id: string, req: DatasetPreviewRequest) => ["datasets", "preview", id, req] as const,

  buildsAll: ["builds"] as const,
  build: (id: string) => ["builds", "one", id] as const,
  outputs: (buildId: string, runId: string, filter: OutputFilter) =>
    ["builds", "outputs", buildId, runId, filter] as const,
  output: (buildId: string, runId: string, assetId: string) =>
    ["builds", "output", buildId, runId, assetId] as const,
  compare: (buildId: string, against: string | null) =>
    ["builds", "compare", buildId, against] as const,
  memberChanges: (buildId: string, against: string | null, change: MemberChangeKind | null) =>
    ["builds", "member-changes", buildId, against, change] as const,
  outputChanges: (
    buildId: string,
    runId: string,
    against: string,
    change: OutputChangeKind | null,
  ) => ["builds", "output-changes", buildId, runId, against, change] as const,

  exportsAll: ["exports"] as const,
  exportRoots: ["exports", "roots"] as const,
  exportList: (datasetId: string) => ["exports", "list", datasetId] as const,
};

// ---------- 本客户端删除了的对象（评审 N1，见 deleted.ts） ----------

/** 详情钩子：已确认删除的换成这个键与查询函数，不请求，给出与服务端相同的 404 */
function goneKey(id: string | null): readonly ["deleted", string] | null {
  return id !== null && isDeletedDone(id) ? ["deleted", id] : null;
}

const GONE_OPTIONS = {
  queryFn: (): Promise<never> =>
    Promise.reject(new ApiRequestError(404, "not_found", "deleted by this client")),
  retry: false,
  staleTime: Number.POSITIVE_INFINITY,
} as const;

// ---------- 失效 ----------

/** 构建相关的全部查询（详情、产物页、产物详情、对比）：键的第三项是 build_id */
function isBuildQuery(key: readonly unknown[], buildId: string): boolean {
  return key[0] === "builds" && key[2] === buildId;
}

/**
 * 构建范围的查询是否属于这个数据集：按缓存中该构建的详情判断；构建详情不在缓存中时视为属于（宁可多刷新）。
 * 显示构建范围数据的页面（构建详情）总是同时持有构建详情。已删除的构建不属于任何数据集。
 */
function inDataset(qc: QueryClient, key: readonly unknown[], datasetId: string): boolean {
  if (key[0] !== "builds" || isDeletedQuery(qc, key)) return false;
  const buildId = key[2];
  if (typeof buildId !== "string") return true;
  const ds = qc.getQueryData<{ dataset_id: string }>(datasetKeys.build(buildId))?.dataset_id;
  return ds === undefined || ds === datasetId;
}

/** 构建的详情、运行与统计（不含产物页） */
export function invalidateBuildDetail(qc: QueryClient, buildId: string) {
  if (isDeletedId(buildId)) return;
  void qc.invalidateQueries({ queryKey: datasetKeys.build(buildId) });
  void qc.invalidateQueries({
    predicate: (q) => isBuildQuery(q.queryKey, buildId) && q.queryKey[1] !== "outputs",
  });
}

/** 构建的产物页（编译进行中由事件节流调用） */
export function invalidateBuildOutputs(qc: QueryClient, buildId: string) {
  if (isDeletedId(buildId)) return;
  void qc.invalidateQueries({
    predicate: (q) => isBuildQuery(q.queryKey, buildId) && q.queryKey[1] === "outputs",
  });
}

type CompareData = { against: { build_id: string } } | undefined;

/**
 * 对比是否涉及这些构建（评审 N2）：本构建（键的第三项）在其中，或对比的另一边（against 的构建）在其中。
 * 对比摘要按自己缓存的 against 判断；产物变化的 against 是运行，按同一构建缓存的对比摘要的 against 判断。
 * 成员变化只取决于快照，不随编译、产物与修补变化，不在此列。
 */
function compareTouches(
  qc: QueryClient,
  q: { queryKey: readonly unknown[]; state: { data: unknown } },
  buildIds: ReadonlySet<string>,
): boolean {
  const key = q.queryKey;
  if (key[0] !== "builds" || (key[1] !== "compare" && key[1] !== "output-changes")) return false;
  if (isDeletedQuery(qc, key)) return false;
  const buildId = key[2];
  if (typeof buildId !== "string") return false;
  if (buildIds.has(buildId)) return true;
  if (key[1] === "compare") {
    const against = (q.state.data as CompareData)?.against?.build_id;
    return against !== undefined && buildIds.has(against);
  }
  return qc
    .getQueriesData<NonNullable<CompareData>>({ queryKey: ["builds", "compare", buildId] })
    .some(([, data]) => data?.against !== undefined && buildIds.has(data.against.build_id));
}

/**
 * builds.changed（编译进度、产物与修补，至多每秒一条）：只刷新随之变化的数据——数据集详情（latest_build）与列表、
 * 构建历史、这些构建的详情与运行、这个数据集的产物详情（latest_run）、涉及这些构建的对比摘要与产物变化（评审 N2）。
 * 漏斗、导出记录、成员网格与成员变化不随编译变化，不刷新（评审 #6）。产物页由调用方按节流另行刷新。
 */
export function invalidateBuildsChanged(
  qc: QueryClient,
  datasetId: string,
  buildIds: readonly string[],
) {
  void qc.invalidateQueries({ queryKey: datasetKeys.datasetLists });
  if (isDeletedId(datasetId)) return;
  void qc.invalidateQueries({ queryKey: datasetKeys.dataset(datasetId) });
  void qc.invalidateQueries({ queryKey: datasetKeys.builds(datasetId) });
  // 构建详情（运行与统计）；成员变化、产物页不在此（产物页由调用方节流刷新）
  for (const id of buildIds) {
    if (!isDeletedId(id)) void qc.invalidateQueries({ queryKey: datasetKeys.build(id) });
  }
  // 产物详情带 latest_run（1d90d29）：同一数据集中别的构建上的新运行可能改变它，这个数据集的产物详情都刷新
  void qc.invalidateQueries({
    predicate: (q) => q.queryKey[1] === "output" && inDataset(qc, q.queryKey, datasetId),
  });
  const changed = new Set(buildIds);
  void qc.invalidateQueries({ predicate: (q) => compareTouches(qc, q, changed) });
}

/**
 * datasets.changed：这个数据集下的全部数据（契约 5b6bcc6：构建的修改与删除、清除只推送本事件）——
 * 列表与详情、漏斗与分段计数、构建历史与构建范围的全部查询（详情、运行、产物、对比）、预览、导出记录、
 * 按数据集筛选的资源列表。datasetId 为 null 时（空数组）全部刷新。本客户端删除了的对象除外（评审 N1）。
 */
export function invalidateDataset(qc: QueryClient, datasetId: string | null) {
  void qc.invalidateQueries({ queryKey: datasetKeys.datasetLists });
  if (datasetId !== null && isDeletedId(datasetId)) return;
  const segments = (q: { queryKey: readonly unknown[] }) => {
    if (q.queryKey[0] !== "asset-total") return false;
    const f = q.queryKey[1] as { dataset_id?: string } | null;
    if (f?.dataset_id === undefined || isDeletedId(f.dataset_id)) return false;
    return datasetId === null || f.dataset_id === datasetId;
  };
  void qc.invalidateQueries({ predicate: segments });
  if (datasetId === null) {
    void qc.invalidateQueries({
      predicate: (q) =>
        (q.queryKey[0] === "datasets" ||
          q.queryKey[0] === "builds" ||
          q.queryKey[0] === "exports") &&
        !isDeletedQuery(qc, q.queryKey),
    });
    void refreshAssetLists(qc, {
      changed: null,
      only: (q) => q.filter.dataset_id !== undefined && !isDeletedId(q.filter.dataset_id),
    });
    return;
  }
  void qc.invalidateQueries({
    predicate: (q) =>
      q.queryKey[0] === "datasets" && q.queryKey[1] !== "list" && q.queryKey[2] === datasetId,
  });
  void qc.invalidateQueries({ queryKey: datasetKeys.exportList(datasetId) });
  void qc.invalidateQueries({ predicate: (q) => inDataset(qc, q.queryKey, datasetId) });
  void refreshAssetLists(qc, { changed: null, only: (q) => q.filter.dataset_id === datasetId });
}

export function invalidateProfile(qc: QueryClient, profileId: string | null) {
  if (profileId === null) {
    void qc.invalidateQueries({
      predicate: (q) => q.queryKey[0] === "profiles" && !isDeletedQuery(qc, q.queryKey),
    });
    return;
  }
  void qc.invalidateQueries({ queryKey: datasetKeys.profileList });
  if (isDeletedId(profileId)) return;
  void qc.invalidateQueries({ queryKey: datasetKeys.profile(profileId) });
  void qc.invalidateQueries({ queryKey: datasetKeys.profileVersions(profileId) });
}

// ---------- 编译配置 ----------

export function useProfiles() {
  return useQuery({
    queryKey: datasetKeys.profileList,
    queryFn: () => unwrap(api.GET("/api/profiles")),
    select: (d) => d.items,
  });
}

export function useProfilePresets() {
  return useQuery({
    queryKey: datasetKeys.presets,
    queryFn: () => unwrap(api.GET("/api/profiles/presets")),
    select: (d) => d.items,
    staleTime: Number.POSITIVE_INFINITY,
  });
}

export function useProfile(id: string | null) {
  const gone = goneKey(id);
  return useQuery({
    queryKey: gone ?? datasetKeys.profile(id ?? ""),
    queryFn: () =>
      unwrap(api.GET("/api/profiles/{profile_id}", { params: { path: { profile_id: id ?? "" } } })),
    enabled: id !== null,
    // 本客户端已删除的：「对象不存在」，不请求（评审 N1）
    ...(gone ? GONE_OPTIONS : {}),
  });
}

export function useProfileVersions(id: string | null) {
  return useInfiniteQuery({
    queryKey: datasetKeys.profileVersions(id ?? ""),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/profiles/{profile_id}/versions", {
          params: {
            path: { profile_id: id ?? "" },
            query: { limit: 100, ...(pageParam ? { cursor: pageParam } : {}) },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
    enabled: id !== null,
  });
}

/** 某个版本的配置；版本不可变，缓存不过期 */
export function useProfileVersion(id: string | null, version: number | null) {
  return useQuery({
    queryKey: datasetKeys.profileVersion(id ?? "", version ?? 0),
    queryFn: () =>
      unwrap(
        api.GET("/api/profiles/{profile_id}/versions/{version}", {
          params: { path: { profile_id: id ?? "", version: version ?? 1 } },
        }),
      ),
    enabled: id !== null && version !== null,
    staleTime: Number.POSITIVE_INFINITY,
  });
}

export function useCreateProfile() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: ProfileCreate) => unwrap(api.POST("/api/profiles", { body })),
    onSuccess: (p) => {
      qc.setQueryData(datasetKeys.profile(p.profile_id), p);
      invalidateProfile(qc, p.profile_id);
    },
  });
}

export function useRenameProfile() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, name }: { id: string; name: string }) =>
      unwrap(
        api.PATCH("/api/profiles/{profile_id}", {
          params: { path: { profile_id: id } },
          body: { name },
        }),
      ),
    onSuccess: (p) => {
      qc.setQueryData(datasetKeys.profile(p.profile_id), p);
      invalidateProfile(qc, p.profile_id);
      // 目标卡片显示 profile 名称
      void qc.invalidateQueries({ queryKey: datasetKeys.datasetsAll });
    },
  });
}

export function useDeleteProfile() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      unwrapVoid(
        api.DELETE("/api/profiles/{profile_id}", { params: { path: { profile_id: id } } }),
      ),
    // 请求发出时记为已删除（失败时撤销）：之后的失效与事件不再拉取它（评审 N1）。
    // 已删除对象的查询只取消、不移除；调用方随后离开，查询在没有观察者之后按 gcTime 回收
    onMutate: (id) => {
      markDeleted(id, "pending");
    },
    // 删除失败：撤销，并补上 pending 期间被跳过的事件（让它的查询失效）
    onError: (_e, id) => {
      unmarkDeleted(id);
      invalidateProfile(qc, id);
    },
    onSuccess: (_v, id) => {
      markDeleted(id, "done");
      void qc.cancelQueries({ queryKey: datasetKeys.profile(id) });
      void qc.cancelQueries({ queryKey: datasetKeys.profileVersions(id) });
      void qc.invalidateQueries({ queryKey: datasetKeys.profileList });
    },
  });
}

export interface SavedVersion {
  profile: Profile;
  /** 产生了新版本（201）；配置与当前版本相同时为 false（200） */
  created: boolean;
}

/** 保存新版本。409 revision_conflict 时 ApiRequestError.details.current_revision 为当前版本 */
export async function saveProfileVersion(
  id: string,
  config: ProfileConfig,
  expectedVersion: number,
): Promise<SavedVersion> {
  const profile = await unwrap(
    api.POST("/api/profiles/{profile_id}/versions", {
      params: { path: { profile_id: id } },
      body: { config, expected_version: expectedVersion },
    }),
  );
  return { profile, created: profile.current_version !== expectedVersion };
}

export function useSaveProfileVersion() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({
      id,
      config,
      expectedVersion,
    }: {
      id: string;
      config: ProfileConfig;
      expectedVersion: number;
    }) => saveProfileVersion(id, config, expectedVersion),
    onSuccess: ({ profile }) => {
      qc.setQueryData(datasetKeys.profile(profile.profile_id), profile);
      invalidateProfile(qc, profile.profile_id);
      // 跟随最新版本的目标的 resolved_version 与 problems 随之变化
      void qc.invalidateQueries({ queryKey: datasetKeys.datasetsAll });
    },
  });
}

/** 409 revision_conflict 的当前版本；不是这类错误时为 null */
export function conflictVersion(e: unknown): number | null {
  if (!(e instanceof ApiRequestError) || e.code !== "revision_conflict") return null;
  const v = e.details?.current_revision;
  return typeof v === "number" ? v : null;
}

/** 400 invalid_request 的 details.pointer（JSON Pointer）；没有时为 null */
export function errorPointer(e: unknown): string | null {
  if (!(e instanceof ApiRequestError) || e.code !== "invalid_request") return null;
  const p = e.details?.pointer;
  return typeof p === "string" ? p : null;
}

// ---------- 数据集 ----------

export function useDatasets(statuses: readonly DatasetStatus[]) {
  return useInfiniteQuery({
    queryKey: datasetKeys.datasetList(statuses),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/datasets", {
          params: {
            query: {
              limit: 100,
              status: [...statuses],
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
    placeholderData: keepPreviousData,
  });
}

export function useDataset(id: string | null) {
  const gone = goneKey(id);
  return useQuery({
    queryKey: gone ?? datasetKeys.dataset(id ?? ""),
    queryFn: () =>
      unwrap(api.GET("/api/datasets/{dataset_id}", { params: { path: { dataset_id: id ?? "" } } })),
    enabled: id !== null,
    // 本客户端已删除的：「对象不存在」，不请求（评审 N1）
    ...(gone ? GONE_OPTIONS : {}),
  });
}

async function addMembers(id: string, parts: readonly Selection[]): Promise<number> {
  let count = 0;
  for (const part of parts) {
    const res = await unwrap(
      api.POST("/api/datasets/{dataset_id}/members/add", {
        params: { path: { dataset_id: id } },
        body: { selection: part },
      }),
    );
    count += res.count;
  }
  return count;
}

/**
 * 新建数据集。ids 形式的选择超过 Meta.limits.max_selection_ids 时，先以第一段新建，再分段加入其余成员。
 */
export function useCreateDataset() {
  const qc = useQueryClient();
  const meta = useMeta();
  return useMutation({
    mutationFn: async (body: DatasetCreate) => {
      const maxIds = meta.data?.limits.max_selection_ids ?? FALLBACK_LIMITS.max_selection_ids;
      const parts = body.selection ? splitSelection(body.selection, maxIds) : [];
      const [first, ...rest] = parts;
      const created = await unwrap(
        api.POST("/api/datasets", {
          body: { ...body, ...(first ? { selection: first } : {}) },
        }),
      );
      if (rest.length === 0) return created;
      await addMembers(created.dataset_id, rest);
      return unwrap(
        api.GET("/api/datasets/{dataset_id}", {
          params: { path: { dataset_id: created.dataset_id } },
        }),
      );
    },
    onSuccess: (d) => {
      qc.setQueryData(datasetKeys.dataset(d.dataset_id), d);
      invalidateDataset(qc, d.dataset_id);
    },
  });
}

export function usePatchDataset() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: DatasetPatch }) =>
      unwrap(
        api.PATCH("/api/datasets/{dataset_id}", {
          params: { path: { dataset_id: id } },
          body: patch,
        }),
      ),
    onSuccess: (d) => {
      qc.setQueryData(datasetKeys.dataset(d.dataset_id), d);
      invalidateDataset(qc, d.dataset_id);
    },
  });
}

export function useDeleteDataset() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) =>
      unwrapVoid(
        api.DELETE("/api/datasets/{dataset_id}", { params: { path: { dataset_id: id } } }),
      ),
    onMutate: (id) => {
      markDeleted(id, "pending");
    },
    // 删除失败：撤销，并补上 pending 期间被跳过的事件（这个数据集下的全部数据失效）
    onError: (_e, id) => {
      unmarkDeleted(id);
      invalidateDataset(qc, id);
    },
    onSuccess: (_v, id) => {
      markDeleted(id, "done");
      // 不刷新这个数据集自己的查询（已删除，见 useDeleteProfile 的说明）：只刷新列表、导出记录与问题
      void qc.cancelQueries({
        predicate: (q) => q.queryKey[0] === "datasets" && q.queryKey[2] === id,
      });
      void qc.invalidateQueries({ queryKey: datasetKeys.datasetLists });
      void qc.invalidateQueries({ queryKey: reviewKeys.issuesAll });
      void qc.invalidateQueries({ queryKey: datasetKeys.profileList });
    },
  });
}

/** 加入或移除成员（与集合成员接口相同的形状；按 max_selection_ids 拆分） */
export function useDatasetMembers(kind: "add" | "remove") {
  const qc = useQueryClient();
  const meta = useMeta();
  return useMutation({
    mutationFn: async ({ id, selection }: { id: string; selection: Selection }) => {
      const maxIds = meta.data?.limits.max_selection_ids ?? FALLBACK_LIMITS.max_selection_ids;
      const parts = splitSelection(selection, maxIds);
      if (kind === "add") return addMembers(id, parts);
      let count = 0;
      for (const part of parts) {
        const res = await unwrap(
          api.POST("/api/datasets/{dataset_id}/members/remove", {
            params: { path: { dataset_id: id } },
            body: { selection: part },
          }),
        );
        count += res.count;
      }
      return count;
    },
    onSuccess: (_n, { id, selection }) => {
      void qc.invalidateQueries({ queryKey: datasetKeys.datasetLists });
      void qc.invalidateQueries({ queryKey: datasetKeys.dataset(id) });
      void qc.invalidateQueries({ queryKey: datasetKeys.funnel(id) });
      const ids = selection.kind === "ids" ? selection.ids : null;
      void refreshAssetLists(qc, {
        changed: ids,
        removed: kind === "remove" && ids ? new Set(ids) : undefined,
        only: (q) => q.filter.dataset_id === id,
      });
    },
  });
}

export function useFunnel(id: string | null) {
  return useQuery({
    queryKey: datasetKeys.funnel(id ?? ""),
    queryFn: () =>
      unwrap(
        api.GET("/api/datasets/{dataset_id}/funnel", {
          params: { path: { dataset_id: id ?? "" } },
        }),
      ),
    enabled: id !== null,
    // 漏斗按当前词表与基准实时计算，打开时重新请求（plan §3.4.11 最后一行）
    staleTime: 0,
  });
}

export function useCreateTarget() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ datasetId, body }: { datasetId: string; body: TargetCreate }) =>
      unwrap(
        api.POST("/api/datasets/{dataset_id}/targets", {
          params: { path: { dataset_id: datasetId } },
          body,
        }),
      ),
    onSuccess: (target) => {
      invalidateDataset(qc, target.dataset_id);
      void qc.invalidateQueries({ queryKey: datasetKeys.profileList });
    },
  });
}

export function usePatchTarget() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: TargetPatch }) =>
      unwrap(
        api.PATCH("/api/targets/{target_id}", { params: { path: { target_id: id } }, body: patch }),
      ),
    onSuccess: (target) => {
      invalidateDataset(qc, target.dataset_id);
      void qc.invalidateQueries({ queryKey: datasetKeys.profileList });
    },
  });
}

export function useDeleteTarget() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id }: { id: string; datasetId: string }) =>
      unwrapVoid(api.DELETE("/api/targets/{target_id}", { params: { path: { target_id: id } } })),
    onSuccess: (_v, { datasetId }) => {
      invalidateDataset(qc, datasetId);
      void qc.invalidateQueries({ queryKey: datasetKeys.buildsAll });
      void qc.invalidateQueries({ queryKey: datasetKeys.profileList });
      void qc.invalidateQueries({ queryKey: reviewKeys.issuesAll });
    },
  });
}

const NO_PREVIEW: DatasetPreviewRequest = { sample_size: 50 };

/**
 * 预览（同步）。打开时总是重新请求（staleTime 0，评审 #3：目标的绑定、版本或成员可能已经变化），
 * datasets.changed 时随这个数据集一起失效；换一组样本由界面给新的 seed。
 */
export function usePreview(datasetId: string | null, req: DatasetPreviewRequest | null) {
  return useQuery({
    queryKey: datasetKeys.preview(datasetId ?? "", req ?? NO_PREVIEW),
    queryFn: ({ signal }) =>
      unwrap(
        api.POST("/api/datasets/{dataset_id}/preview", {
          params: { path: { dataset_id: datasetId ?? "" } },
          body: req ?? NO_PREVIEW,
          signal,
        }),
      ),
    enabled: datasetId !== null && req !== null,
    placeholderData: keepPreviousData,
    staleTime: 0,
    gcTime: 60_000,
  });
}

// ---------- 构建 ----------

export function useBuilds(datasetId: string | null) {
  return useInfiniteQuery({
    queryKey: datasetKeys.builds(datasetId ?? ""),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/datasets/{dataset_id}/builds", {
          params: {
            path: { dataset_id: datasetId ?? "" },
            query: { limit: 50, ...(pageParam ? { cursor: pageParam } : {}) },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
    enabled: datasetId !== null,
  });
}

export function useBuild(id: string | null) {
  const gone = goneKey(id);
  return useQuery({
    queryKey: gone ?? datasetKeys.build(id ?? ""),
    queryFn: () =>
      unwrap(api.GET("/api/builds/{build_id}", { params: { path: { build_id: id ?? "" } } })),
    enabled: id !== null,
    // 本客户端已删除的：「对象不存在」，不请求（评审 N1）
    ...(gone ? GONE_OPTIONS : {}),
  });
}

function afterBuildWrite(qc: QueryClient, datasetId: string, buildId: string | null) {
  invalidateDataset(qc, datasetId);
  if (buildId) invalidateBuildDetail(qc, buildId);
  void qc.invalidateQueries({ queryKey: ["jobs", "list"] });
}

export function useCreateBuild() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ datasetId, body }: { datasetId: string; body: BuildCreate }) =>
      unwrap(
        api.POST("/api/datasets/{dataset_id}/builds", {
          params: { path: { dataset_id: datasetId } },
          body,
        }),
      ),
    onSuccess: (b) => {
      qc.setQueryData(datasetKeys.build(b.build_id), b);
      afterBuildWrite(qc, b.dataset_id, null);
    },
  });
}

export function usePatchBuild() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, patch }: { id: string; patch: BuildPatch }) =>
      unwrap(
        api.PATCH("/api/builds/{build_id}", { params: { path: { build_id: id } }, body: patch }),
      ),
    onSuccess: (b) => {
      qc.setQueryData(datasetKeys.build(b.build_id), b);
      afterBuildWrite(qc, b.dataset_id, null);
    },
  });
}

export function useDeleteBuild() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id }: { id: string; datasetId: string }) =>
      unwrapVoid(api.DELETE("/api/builds/{build_id}", { params: { path: { build_id: id } } })),
    onMutate: ({ id }) => {
      markDeleted(id, "pending");
    },
    // 删除失败（例如编译进行中的 409）：撤销，并补上 pending 期间被跳过的事件（这个构建的全部查询失效，
    // 否则最后一条 builds.changed 被跳过时页面停在「编译中」）
    onError: (_e, { id }) => {
      unmarkDeleted(id);
      void qc.invalidateQueries({ predicate: (q) => isBuildQuery(q.queryKey, id) });
    },
    onSuccess: (_v, { id, datasetId }) => {
      markDeleted(id, "done");
      // 不刷新这个构建自己的查询（已删除）：只刷新数据集详情、列表与构建历史
      void qc.cancelQueries({ predicate: (q) => isBuildQuery(q.queryKey, id) });
      void qc.invalidateQueries({ queryKey: datasetKeys.datasetLists });
      void qc.invalidateQueries({ queryKey: datasetKeys.dataset(datasetId) });
      void qc.invalidateQueries({ queryKey: datasetKeys.builds(datasetId) });
      void qc.invalidateQueries({ queryKey: reviewKeys.issuesAll });
    },
  });
}

/** 为已有构建补编译一个目标 */
export function useCreateRun() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({
      buildId,
      targetId,
      force,
    }: {
      buildId: string;
      targetId: string;
      force?: boolean;
    }) =>
      unwrap(
        api.POST("/api/builds/{build_id}/runs", {
          params: { path: { build_id: buildId } },
          body: { target_id: targetId, force: force ?? false },
        }),
      ),
    onSuccess: (run) => {
      invalidateBuildDetail(qc, run.build_id);
      const b = qc.getQueryData<{ dataset_id: string }>(datasetKeys.build(run.build_id));
      if (b) invalidateDataset(qc, b.dataset_id);
      void qc.invalidateQueries({ queryKey: ["jobs", "list"] });
    },
  });
}

/** 产物表：按快照顺序，游标分页；total 为满足筛选的总数 */
export function useOutputs(buildId: string, runId: string | null, filter: OutputFilter) {
  const result = useInfiniteQuery({
    queryKey: datasetKeys.outputs(buildId, runId ?? "", filter),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/runs/{run_id}/outputs", {
          params: {
            path: { run_id: runId ?? "" },
            query: {
              limit: 200,
              ...outputFilterQuery(filter),
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
    enabled: runId !== null,
    placeholderData: keepPreviousData,
  });
  const pages = result.data?.pages;
  const total = pages && pages.length > 0 ? (pages[pages.length - 1]?.total ?? 0) : 0;
  return { ...result, total };
}

export function useOutput(buildId: string, runId: string | null, assetId: string | null) {
  return useQuery({
    queryKey: datasetKeys.output(buildId, runId ?? "", assetId ?? ""),
    queryFn: () =>
      unwrap(
        api.GET("/api/runs/{run_id}/outputs/{asset_id}", {
          params: { path: { run_id: runId ?? "", asset_id: assetId ?? "" } },
        }),
      ),
    enabled: runId !== null && assetId !== null,
  });
}

export function useCompare(buildId: string, against: string | null, enabled = true) {
  return useQuery({
    queryKey: datasetKeys.compare(buildId, against),
    queryFn: () =>
      unwrap(
        api.GET("/api/builds/{build_id}/compare", {
          params: { path: { build_id: buildId }, query: against ? { against } : {} },
        }),
      ),
    enabled,
  });
}

export function useMemberChanges(
  buildId: string,
  against: string | null,
  change: MemberChangeKind | null,
  enabled = true,
) {
  return useInfiniteQuery({
    queryKey: datasetKeys.memberChanges(buildId, against, change),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/builds/{build_id}/compare/members", {
          params: {
            path: { build_id: buildId },
            query: {
              limit: 200,
              ...(against ? { against } : {}),
              ...(change ? { change: [change] } : {}),
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
    enabled,
  });
}

export function useOutputChanges(
  buildId: string,
  runId: string | null,
  against: string | null,
  change: OutputChangeKind | null,
) {
  return useInfiniteQuery({
    queryKey: datasetKeys.outputChanges(buildId, runId ?? "", against ?? "", change),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/runs/{run_id}/compare", {
          params: {
            path: { run_id: runId ?? "" },
            query: {
              against: against ?? "",
              limit: 200,
              ...(change ? { change: [change] } : {}),
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
    enabled: runId !== null && against !== null,
  });
}

// ---------- 修补 ----------

/** 修补写入、rebase、丢弃之后：该构建的产物与详情、数据集（open_patch_stale）、问题 */
function afterPatch(qc: QueryClient, buildId: string, datasetId: string) {
  invalidateBuildDetail(qc, buildId);
  invalidateBuildOutputs(qc, buildId);
  invalidateDataset(qc, datasetId);
  void qc.invalidateQueries({ queryKey: reviewKeys.issuesAll });
}

interface PatchTarget {
  targetId: string;
  assetId: string;
  /** 刷新用 */
  buildId: string;
  datasetId: string;
}

export function usePutPatch() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (v: PatchTarget & { runId: string; text: string; note: string | null }) =>
      unwrap(
        api.PUT("/api/targets/{target_id}/patches/{asset_id}", {
          params: { path: { target_id: v.targetId, asset_id: v.assetId } },
          body: { run_id: v.runId, text: v.text, note: v.note },
        }),
      ),
    onSuccess: (_p, v) => afterPatch(qc, v.buildId, v.datasetId),
  });
}

export function useRebasePatch() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (v: PatchTarget & { runId: string }) =>
      unwrap(
        api.POST("/api/targets/{target_id}/patches/{asset_id}/rebase", {
          params: { path: { target_id: v.targetId, asset_id: v.assetId } },
          body: { run_id: v.runId },
        }),
      ),
    onSuccess: (_p, v) => afterPatch(qc, v.buildId, v.datasetId),
  });
}

export function useDeletePatch() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (v: PatchTarget) =>
      unwrapVoid(
        api.DELETE("/api/targets/{target_id}/patches/{asset_id}", {
          params: { path: { target_id: v.targetId, asset_id: v.assetId } },
        }),
      ),
    onSuccess: (_v, v) => afterPatch(qc, v.buildId, v.datasetId),
  });
}

// ---------- 导出 ----------

export function useExportRoots() {
  return useQuery({
    queryKey: datasetKeys.exportRoots,
    queryFn: () => unwrap(api.GET("/api/exports/roots")),
    select: (d) => d.roots,
    staleTime: 5 * 60 * 1000,
  });
}

export function useExports(datasetId: string | null) {
  return useInfiniteQuery({
    queryKey: datasetKeys.exportList(datasetId ?? ""),
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      unwrap(
        api.GET("/api/exports", {
          params: {
            query: {
              limit: 50,
              ...(datasetId ? { dataset_id: datasetId } : {}),
              ...(pageParam ? { cursor: pageParam } : {}),
            },
          },
          signal,
        }),
      ),
    getNextPageParam: (last) => last.next_cursor,
    enabled: datasetId !== null,
  });
}

export function useCreateExport() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ runId, body }: { runId: string; body: ExportCreate; datasetId: string }) =>
      unwrap(api.POST("/api/runs/{run_id}/exports", { params: { path: { run_id: runId } }, body })),
    onSuccess: (rec, { datasetId }) => {
      void qc.invalidateQueries({ queryKey: datasetKeys.exportList(datasetId) });
      void qc.invalidateQueries({ queryKey: ["jobs", "list"] });
      if (rec.job_id) void qc.invalidateQueries({ queryKey: queryKeys.job(rec.job_id) });
    },
  });
}

/**
 * zip 下载的地址（GET /api/runs/{run_id}/export.zip）：导出器与参数作为查询参数；
 * 未给出的取目标上的设置（契约）。用普通的 <a href download>，会话 cookie 鉴权（plan §4.1）。
 */
export function exportZipUrl(runId: string, spec: ExportSpec | null): string {
  const p = new URLSearchParams();
  if (spec) {
    p.set("exporter", spec.exporter);
    if (spec.exporter === "builtin:folder") {
      if (spec.subdir) p.set("subdir", spec.subdir);
      if (spec.caption_extension) p.set("caption_extension", spec.caption_extension);
    }
    if (spec.include_images !== undefined) p.set("include_images", String(spec.include_images));
  }
  const q = p.toString();
  return `/api/runs/${runId}/export.zip${q ? `?${q}` : ""}`;
}

/**
 * 满足筛选的资源数（POST /api/assets/query，limit 1 只取 total）：漏斗中一级的阻塞分成几段时，
 * 每段的数量（plan §4.3「每一级的阻塞数可以点击」）。打开时重新请求。
 */
export function useAssetTotal(filter: AssetFilter | null) {
  return useQuery({
    queryKey: ["asset-total", filter] as const,
    queryFn: ({ signal }) =>
      unwrap(api.POST("/api/assets/query", { body: { filter: filter ?? {}, limit: 1 }, signal })),
    select: (d) => d.total,
    enabled: filter !== null,
    staleTime: 0,
  });
}
