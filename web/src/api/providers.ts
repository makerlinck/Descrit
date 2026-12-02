// M4 的远程提供方与凭据：LLM 提供方（端点 + 已启用的模型）、区域提供方、只写的凭据。
// 凭据的明文只经过 putCredential 的请求体：不进查询缓存与变更缓存（不用 useMutation 保存变量），不进 URL 与日志。
import { type QueryClient, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useCallback, useRef } from "react";
import { annotationKeys } from "./annotation";
import { ApiRequestError, api, unwrap, unwrapVoid } from "./client";
import type {
  CredentialInfo,
  LlmEndpointInput,
  LlmProvider,
  LlmProviderInput,
  LlmTestRequest,
  RegionProvider,
  RegionProviderInput,
} from "./types";

export const providerKeys = {
  llm: ["llm-providers"] as const,
  region: ["region-providers"] as const,
  credentials: ["credentials"] as const,
};

export function useLlmProviders(enabled = true) {
  return useQuery({
    queryKey: providerKeys.llm,
    queryFn: () => unwrap(api.GET("/api/llm/providers")).then((d) => d.items),
    enabled,
  });
}

export function useRegionProviders(enabled = true) {
  return useQuery({
    queryKey: providerKeys.region,
    queryFn: () => unwrap(api.GET("/api/region/providers")).then((d) => d.items),
    enabled,
  });
}

export function useCredentials(enabled = true) {
  return useQuery({
    queryKey: providerKeys.credentials,
    queryFn: () => unwrap(api.GET("/api/credentials")).then((d) => d.items),
    enabled,
  });
}

/** 列表中按名称替换或插入一项（按 name 升序），不等事件就显示保存的结果 */
function upsertByName<T extends { name: string }>(list: T[] | undefined, item: T): T[] | undefined {
  if (!list) return list;
  const rest = list.filter((x) => x.name !== item.name);
  return [...rest, item].sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
}

function removeByName<T extends { name: string }>(list: T[] | undefined, name: string) {
  return list?.filter((x) => x.name !== name);
}

/** 提供方变化之后：运行标注与自动填充的候选、凭据的引用方随之变化 */
function afterProviderChange(qc: QueryClient) {
  void qc.invalidateQueries({ queryKey: annotationKeys.annotators });
  void qc.invalidateQueries({ queryKey: annotationKeys.settings });
  void qc.invalidateQueries({ queryKey: providerKeys.credentials });
}

// ---------- LLM 提供方 ----------

/** 已保存的提供方 → 整体替换的请求体（模型按 key 对应，参数原样带上） */
export function toLlmInput(p: LlmProvider): LlmProviderInput {
  return {
    protocol: p.protocol,
    base_url: p.base_url,
    credential: p.credential,
    concurrency: p.concurrency,
    timeout_seconds: p.timeout_seconds,
    models: p.models.map((m) => ({
      key: m.key,
      model: m.model,
      json_mode: m.json_mode,
      max_output_tokens: m.max_output_tokens,
      max_image_edge: m.max_image_edge,
      revision: m.revision,
    })),
  };
}

export function toRegionInput(p: RegionProvider): RegionProviderInput {
  return {
    base_url: p.base_url,
    credential: p.credential,
    concurrency: p.concurrency,
    timeout_seconds: p.timeout_seconds,
    max_image_edge: p.max_image_edge,
  };
}

/**
 * 立即保存的修改（每次勾选、每个字段）：同一个提供方的修改依次执行，每次都在上一次保存的结果上修改，
 * 连续的修改不会因为基于同一份旧数据而互相覆盖。
 */
function useSerialSaver<P extends { name: string }, I>(
  key: readonly unknown[],
  name: string,
  toInput: (p: P) => I,
  put: (name: string, body: I) => Promise<P>,
) {
  const qc = useQueryClient();
  const chain = useRef<Promise<unknown>>(Promise.resolve());
  return useCallback(
    (update: (input: I) => I): Promise<P> => {
      const run = async () => {
        const cur = qc.getQueryData<P[]>(key)?.find((p) => p.name === name);
        if (!cur) throw new ApiRequestError(404, "not_found", "provider not found");
        const saved = await put(name, update(toInput(cur)));
        qc.setQueryData<P[]>(key, (list) => upsertByName(list, saved));
        afterProviderChange(qc);
        return saved;
      };
      const next = chain.current.then(run, run);
      chain.current = next.catch(() => undefined);
      return next;
    },
    [qc, key, name, toInput, put],
  );
}

export function useLlmProviderSaver(name: string) {
  return useSerialSaver<LlmProvider, LlmProviderInput>(
    providerKeys.llm,
    name,
    toLlmInput,
    putLlmProvider,
  );
}

export function useRegionProviderSaver(name: string) {
  return useSerialSaver<RegionProvider, RegionProviderInput>(
    providerKeys.region,
    name,
    toRegionInput,
    putRegionProvider,
  );
}

export function putLlmProvider(name: string, body: LlmProviderInput): Promise<LlmProvider> {
  return unwrap(api.PUT("/api/llm/providers/{name}", { params: { path: { name } }, body }));
}

export function usePutLlmProvider() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ name, body }: { name: string; body: LlmProviderInput }) =>
      putLlmProvider(name, body),
    onSuccess: (p) => {
      qc.setQueryData<LlmProvider[]>(providerKeys.llm, (list) => upsertByName(list, p));
      afterProviderChange(qc);
    },
  });
}

export function useDeleteLlmProvider() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (name: string) =>
      unwrapVoid(api.DELETE("/api/llm/providers/{name}", { params: { path: { name } } })),
    onSuccess: (_, name) => {
      qc.setQueryData<LlmProvider[]>(providerKeys.llm, (list) => removeByName(list, name));
      afterProviderChange(qc);
    },
  });
}

/** 列出端点上的模型（同步执行，可能需要数秒） */
export function listLlmModels(body: LlmEndpointInput) {
  return unwrap(api.POST("/api/llm/providers/models", { body }));
}

export function testLlmModel(body: LlmTestRequest) {
  return unwrap(api.POST("/api/llm/providers/test", { body }));
}

// ---------- 区域提供方 ----------

export function putRegionProvider(
  name: string,
  body: RegionProviderInput,
): Promise<RegionProvider> {
  return unwrap(api.PUT("/api/region/providers/{name}", { params: { path: { name } }, body }));
}

export function useRegionProviderMutations() {
  const qc = useQueryClient();
  const put = useMutation({
    mutationFn: ({ name, body }: { name: string; body: RegionProviderInput }) =>
      putRegionProvider(name, body),
    onSuccess: (p) => {
      qc.setQueryData<RegionProvider[]>(providerKeys.region, (list) => upsertByName(list, p));
      afterProviderChange(qc);
    },
  });
  const remove = useMutation({
    mutationFn: (name: string) =>
      unwrapVoid(api.DELETE("/api/region/providers/{name}", { params: { path: { name } } })),
    onSuccess: (_, name) => {
      qc.setQueryData<RegionProvider[]>(providerKeys.region, (list) => removeByName(list, name));
      afterProviderChange(qc);
    },
  });
  return { put, remove };
}

export function testRegionProvider(body: RegionProviderInput) {
  return unwrap(api.POST("/api/region/providers/test", { body }));
}

// ---------- 凭据（只写） ----------

/**
 * 新建或替换凭据。明文只出现在这次请求的请求体中：调用方从输入框的 state 传入，成功后清空输入框。
 * 返回的 CredentialInfo 不含明文，写进凭据列表的缓存。
 */
export async function putCredential(
  qc: QueryClient,
  name: string,
  secret: string,
): Promise<CredentialInfo> {
  const info = await unwrap(
    api.PUT("/api/credentials/{name}", { params: { path: { name } }, body: { secret } }),
  );
  qc.setQueryData<CredentialInfo[]>(providerKeys.credentials, (list) => upsertByName(list, info));
  // 原先缺少这份凭据的提供方因此恢复
  void qc.invalidateQueries({ queryKey: providerKeys.llm });
  void qc.invalidateQueries({ queryKey: providerKeys.region });
  void qc.invalidateQueries({ queryKey: annotationKeys.annotators });
  return info;
}

export function useDeleteCredential() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (name: string) =>
      unwrapVoid(api.DELETE("/api/credentials/{name}", { params: { path: { name } } })),
    onSuccess: (_, name) => {
      qc.setQueryData<CredentialInfo[]>(providerKeys.credentials, (list) =>
        removeByName(list, name),
      );
    },
  });
}
