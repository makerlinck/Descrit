// npm run dev:mock：浏览器中用 MSW 的 Service Worker 模拟后端。
// 默认 10 万条资源（F3）；地址栏加 ?mock-assets=N 可以改变数量。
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
