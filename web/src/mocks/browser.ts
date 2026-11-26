// npm run dev:mock：浏览器中用 MSW 的 Service Worker 模拟后端。
// 默认 10 万条资源（F3）；地址栏加 ?mock-assets=N 可以改变数量。
// M2b 的性能测量：?mock-terms=N 另外合成资源库词条，?mock-refterms=N 设置图站参考词库的词条数，
// ?mock-issues=N 另外合成已解决的历史问题。M3：?mock-no-datasets 不预置数据集。
import { setupWorker } from "msw/browser";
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
    extraTermCount: count0(params.get("mock-terms")),
    referenceTermCount: count0(params.get("mock-refterms")) || undefined,
    historicalIssues: count0(params.get("mock-issues")),
  });
  const worker = setupWorker(...createHandlers(db));
  await worker.start({
    onUnhandledRequest: "bypass",
    quiet: true,
    serviceWorker: { url: "/mockServiceWorker.js" },
  });
  (window as unknown as { __descritMock?: MockDb }).__descritMock = db;
  return db;
}

function count0(raw: string | null): number {
  const n = Number(raw ?? 0);
  return Number.isFinite(n) && n > 0 ? Math.floor(n) : 0;
}
