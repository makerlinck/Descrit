// M4b 的提示词预设：用途（输出约定）、预设列表（每项带最新版本的摘要）、预设详情（全部版本），以及新建、保存新版本、改名与删除。
// 修改之后直接写入详情的缓存并让列表失效；其它客户端的修改经 prompts.changed 让两者失效（编辑中的正文在组件的本地状态中，不受影响）。
import { type QueryClient, useQuery } from "@tanstack/react-query";
import { ApiRequestError, api, unwrap, unwrapVoid } from "./client";
import type { PromptPreset, PromptPresetCreate, PromptPresetSummary } from "./types";

export const promptKeys = {
  all: ["prompts"] as const,
  purposes: ["prompts", "purposes"] as const,
  list: ["prompts", "list"] as const,
  preset: (id: string) => ["prompts", "one", id] as const,
};

export function usePromptPurposes(enabled = true) {
  return useQuery({
    queryKey: promptKeys.purposes,
    queryFn: () => unwrap(api.GET("/api/prompts/purposes")).then((d) => d.items),
    // 输出约定随程序版本变化，会话中不变
    staleTime: Number.POSITIVE_INFINITY,
    enabled,
  });
}

/** 全部用途的预设（按用途的固定顺序，内置在前） */
export function usePromptPresets(enabled = true) {
  return useQuery({
    queryKey: promptKeys.list,
    queryFn: () => unwrap(api.GET("/api/prompts")).then((d) => d.items),
    enabled,
  });
}

export function usePromptPreset(id: string | null) {
  return useQuery({
    queryKey: promptKeys.preset(id ?? ""),
    queryFn: ({ signal }) =>
      unwrap(
        api.GET("/api/prompts/{preset_id}", { params: { path: { preset_id: id ?? "" } }, signal }),
      ),
    enabled: id !== null,
  });
}

/** 详情转成列表中的一项（最新版本的摘要） */
function summaryOf(p: PromptPreset): PromptPresetSummary {
  const v = p.versions[0];
  return {
    preset_id: p.preset_id,
    purpose: p.purpose,
    name: p.name,
    builtin: p.builtin,
    latest: {
      version: v?.version ?? 1,
      sha256: v?.sha256 ?? "",
      created_at: v?.created_at ?? null,
    },
    created_at: p.created_at,
    updated_at: p.updated_at,
  };
}

/**
 * 修改之后：写入详情的缓存，并立即改动列表的缓存（新建的预设马上出现在列表中，选中它时不会被当成已删除），
 * 再让列表失效（按服务端的顺序重新排列）
 */
function afterChange(qc: QueryClient, preset: PromptPreset | null, removed?: string) {
  if (preset) qc.setQueryData(promptKeys.preset(preset.preset_id), preset);
  if (removed) qc.removeQueries({ queryKey: promptKeys.preset(removed), exact: true });
  qc.setQueryData<PromptPresetSummary[]>(promptKeys.list, (old) => {
    if (!old) return old;
    const rest = old.filter((x) => x.preset_id !== (preset?.preset_id ?? removed));
    if (!preset) return rest;
    const i = old.findIndex((x) => x.preset_id === preset.preset_id);
    const next = [...rest];
    next.splice(i < 0 ? next.length : i, 0, summaryOf(preset));
    return next;
  });
  void qc.invalidateQueries({ queryKey: promptKeys.list });
}

export async function createPromptPreset(
  qc: QueryClient,
  body: PromptPresetCreate,
): Promise<PromptPreset> {
  const p = await unwrap(api.POST("/api/prompts", { body }));
  afterChange(qc, p);
  return p;
}

/** 保存新版本。created 为 false 时正文与最新版本相同，没有产生新版本（200） */
export async function savePromptVersion(
  qc: QueryClient,
  presetId: string,
  body: string,
): Promise<{ preset: PromptPreset; created: boolean }> {
  let status = 0;
  const preset = await unwrap(
    api
      .POST("/api/prompts/{preset_id}/versions", {
        params: { path: { preset_id: presetId } },
        body: { body },
      })
      .then((r) => {
        status = r.response.status;
        return r;
      }),
  );
  afterChange(qc, preset);
  return { preset, created: status === 201 };
}

export async function renamePromptPreset(
  qc: QueryClient,
  presetId: string,
  name: string,
): Promise<PromptPreset> {
  const p = await unwrap(
    api.PATCH("/api/prompts/{preset_id}", {
      params: { path: { preset_id: presetId } },
      body: { name },
    }),
  );
  afterChange(qc, p);
  return p;
}

/** 删除预设；404（已在别处被删除）同样算成功 */
export async function deletePromptPreset(qc: QueryClient, presetId: string): Promise<void> {
  try {
    await unwrapVoid(
      api.DELETE("/api/prompts/{preset_id}", { params: { path: { preset_id: presetId } } }),
    );
  } catch (e) {
    if (!(e instanceof ApiRequestError && e.status === 404)) throw e;
  }
  afterChange(qc, null, presetId);
}
