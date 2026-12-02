// npm run dev:mock：浏览器中用 MSW 的 Service Worker 模拟后端。
// 默认 10 万条资源；地址栏加 ?mock-assets=N 可以改变数量。
// M2b 的性能测量：?mock-terms=N 另外合成资源库词条，?mock-refterms=N 设置图站参考词库的词条数，
// ?mock-issues=N 另外合成已解决的历史问题。M3：?mock-no-datasets 不预置数据集。
// 自动获取：?mock-fresh 为空的数据目录（没有运行库与模型）；?mock-damaged=<item_id>,… 为校验不符的模型；
// ?mock-fetch-fail=<item_id>:<network_error|checksum_mismatch|internal>,… 让获取在下载到一半时失败。
// M4：?mock-no-remote 不预置 LLM 提供方、区域提供方与凭据。
// M4b：预置时另加一个 anthropic 协议的提供方，演示调用记录中 anthropic 形状的请求与回复。
import { setupWorker } from "msw/browser";
import type { FetchFailure } from "./catalog";
import { MockDb } from "./db";
import { createHandlers } from "./handlers";

export const DEFAULT_MOCK_ASSETS = 100_000;

export async function startMockWorker(): Promise<MockDb> {
  const params = new URLSearchParams(window.location.search);
  const count = Number(params.get("mock-assets") ?? DEFAULT_MOCK_ASSETS);
  const db = new MockDb({
    assetCount: Number.isFinite(count) && count >= 0 ? Math.floor(count) : DEFAULT_MOCK_ASSETS,
    // ?mock-idle：不放正在运行的演示任务（测量滚动性能时使用）
    seedRunningJob: params.get("mock-idle") === null,
    authenticated: params.get("mock-locked") === null,
    seedBatches: true,
    // M3：两份预设建的 profile、两个数据集与一个已完成的构建（?mock-no-datasets 关闭）
    seedDatasets: params.get("mock-no-datasets") === null,
    // M4：预置的 LLM 提供方、区域提供方与凭据（?mock-no-remote 关闭）；远程接口带模拟耗时
    seedRemote: params.get("mock-no-remote") === null,
    remoteDelayMs: 250,
    extraTermCount: count0(params.get("mock-terms")),
    referenceTermCount: count0(params.get("mock-refterms")) || undefined,
    historicalIssues: count0(params.get("mock-issues")),
    modelRuntime: params.get("mock-fresh") === null ? "available" : "runtime_missing",
    seedModels: params.get("mock-fresh") === null,
    damagedModels: list(params.get("mock-damaged")),
    fetchFailures: Object.fromEntries(
      list(params.get("mock-fetch-fail")).map((v) => {
        const [id, code] = v.split(":");
        return [id ?? "", (code ?? "network_error") as FetchFailure];
      }),
    ),
  });
  if (params.get("mock-no-remote") === null) {
    db.remote.putLlm("anthropic-local", {
      protocol: "anthropic",
      base_url: "http://127.0.0.1:8300/v1",
      credential: null,
      concurrency: 2,
      timeout_seconds: 120,
      models: [
        {
          model: "vision-sonnet",
          json_mode: "json_schema",
          max_output_tokens: 4096,
          max_image_edge: 1568,
          revision: null,
        },
      ],
    });
  }
  const worker = setupWorker(...createHandlers(db));
  await worker.start({
    onUnhandledRequest: "bypass",
    quiet: true,
    serviceWorker: { url: "/mockServiceWorker.js" },
  });
  (window as unknown as { __descritMock?: MockDb }).__descritMock = db;
  return db;
}

function list(raw: string | null): string[] {
  return (raw ?? "")
    .split(",")
    .map((v) => v.trim())
    .filter(Boolean);
}

function count0(raw: string | null): number {
  const n = Number(raw ?? 0);
  return Number.isFinite(n) && n > 0 ? Math.floor(n) : 0;
}
