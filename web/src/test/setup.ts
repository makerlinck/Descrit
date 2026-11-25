import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterAll, afterEach, beforeAll } from "vitest";
import { resetJobEvents, resetRefreshState } from "../api/hooks";
import { authStore } from "../auth/authStore";
import { disposeMockDb, server } from "../mocks/node";
import { ui } from "../shell/uiStore";

// 个别测试运行在 node 环境（例如开发代理），没有 DOM
const hasDom = typeof window !== "undefined";

if (hasDom) {
  // jsdom 没有这些浏览器 API；组件只用到它们的最小行为
  class ResizeObserverStub {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver ??= ResizeObserverStub as unknown as typeof ResizeObserver;
  Element.prototype.scrollTo ??= () => {};
  Element.prototype.scrollIntoView ??= () => {};
  window.matchMedia ??= ((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener() {},
    removeEventListener() {},
    addListener() {},
    removeListener() {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
}

beforeAll(() => server.listen({ onUnhandledRequest: "error" }));
afterEach(() => {
  if (hasDom) cleanup();
  disposeMockDb();
  resetJobEvents();
  resetRefreshState();
  authStore.reset();
  ui.reset();
  if (hasDom) localStorage.clear();
});
afterAll(() => server.close());
