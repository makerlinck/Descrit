// 本次会话中远程提供方的请求结果：获取的模型列表、按模型的测试结果、区域提供方的测试结果。
// 不保存到服务端或浏览器存储（刷新页面后重新获取）；内容不含凭据。
// 提供方表格的状态取该提供方最近一次请求（获取模型列表或测试）的结果。
import { useSyncExternalStore } from "react";
import type { LlmModelListing, LlmTestResult, RegionTestResult } from "../../api/types";

export interface RequestStatus {
  at: number;
  ok: boolean;
  latencyMs: number | null;
  /** 失败时的 HTTP 状态码（没有收到响应时为 null）与类别 */
  status: number | null;
  kind: string | null;
}

interface SessionState {
  llmStatus: ReadonlyMap<string, RequestStatus>;
  listings: ReadonlyMap<string, { at: number; result: LlmModelListing }>;
  /** 提供方名 + 模型 id → 测试结果 */
  tests: ReadonlyMap<string, { at: number; result: LlmTestResult }>;
  regionTests: ReadonlyMap<string, { at: number; result: RegionTestResult }>;
}

const EMPTY: SessionState = {
  llmStatus: new Map(),
  listings: new Map(),
  tests: new Map(),
  regionTests: new Map(),
};

let state: SessionState = EMPTY;
const listeners = new Set<() => void>();

function set(patch: Partial<SessionState>) {
  state = { ...state, ...patch };
  for (const l of listeners) l();
}

function withEntry<V>(m: ReadonlyMap<string, V>, key: string, value: V): Map<string, V> {
  const next = new Map(m);
  next.set(key, value);
  return next;
}

export function testKey(provider: string, model: string): string {
  return `${provider}\u0000${model}`;
}

export const providerSession = {
  get: () => state,
  subscribe(cb: () => void) {
    listeners.add(cb);
    return () => listeners.delete(cb);
  },
  recordListing(provider: string, result: LlmModelListing, at = Date.now()) {
    set({
      listings: withEntry(state.listings, provider, { at, result }),
      llmStatus: withEntry(state.llmStatus, provider, {
        at,
        ok: result.ok,
        latencyMs: null,
        status: result.error?.status ?? null,
        kind: result.error?.kind ?? null,
      }),
    });
  },
  recordTest(provider: string, model: string, result: LlmTestResult, at = Date.now()) {
    set({
      tests: withEntry(state.tests, testKey(provider, model), { at, result }),
      llmStatus: withEntry(state.llmStatus, provider, {
        at,
        ok: result.ok,
        latencyMs: result.latency_ms,
        status: result.error?.status ?? null,
        kind: result.error?.kind ?? null,
      }),
    });
  },
  recordRegionTest(provider: string, result: RegionTestResult, at = Date.now()) {
    set({ regionTests: withEntry(state.regionTests, provider, { at, result }) });
  },
  /** 提供方被删除：去掉它的全部记录 */
  forget(kind: "llm" | "region", provider: string) {
    if (kind === "region") {
      const regionTests = new Map(state.regionTests);
      regionTests.delete(provider);
      set({ regionTests });
      return;
    }
    const prefix = testKey(provider, "");
    const llmStatus = new Map(state.llmStatus);
    const listings = new Map(state.listings);
    llmStatus.delete(provider);
    listings.delete(provider);
    set({
      llmStatus,
      listings,
      tests: new Map([...state.tests].filter(([k]) => !k.startsWith(prefix))),
    });
  },
  /** 测试用 */
  reset() {
    state = EMPTY;
    for (const l of listeners) l();
  },
};

export function useProviderSession<T>(select: (s: SessionState) => T): T {
  return useSyncExternalStore(
    providerSession.subscribe,
    () => select(state),
    () => select(state),
  );
}
