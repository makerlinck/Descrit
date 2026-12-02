import "@testing-library/jest-dom/vitest";
import { cleanup, configure } from "@testing-library/react";
import { afterAll, afterEach, beforeAll } from "vitest";
import { resetDeletedIds } from "../api/deleted";
import { resetEventsSync } from "../api/events";
import { resetJobEvents, resetRefreshState } from "../api/hooks";
import { authStore } from "../auth/authStore";
import { resetToasts } from "../components/toast";
import { providerSession } from "../features/settings/providerSession";
import { setCurrentRouter } from "../lib/currentLocation";
import { draftStore } from "../lib/draft";
import { resetReviewPrefs } from "../lib/reviewPrefs";
import { termCache } from "../lib/termCache";
import { disposeMockDb, server } from "../mocks/node";
import { ui } from "../shell/uiStore";

// 个别测试运行在 node 环境（例如开发代理），没有 DOM
const hasDom = typeof window !== "undefined";

// 单图视图、导入面板、设置弹窗与任务中心按需加载（React.lazy），标注模式的测试步骤也较多：
// 并行运行、机器较慢时第一次加载模块与一次提交可能超过默认的 1 秒等待。findBy / waitFor 的上限
// 放宽到 10 秒（只是失败时的上限，不影响成功时的耗时）
configure({ asyncUtilTimeout: 10_000 });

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
  // 调用记录中的图像以 Blob 读取后显示为对象 URL；jsdom 没有这两个函数
  let objectUrls = 0;
  URL.createObjectURL ??= () => `blob:test/${++objectUrls}`;
  URL.revokeObjectURL ??= () => {};
  // jsdom 不实现 inert：浏览器中 inert 子树里的元素不能获得焦点，focus() 不生效。
  // 测试中照此处理，否则在 inert 期间聚焦的代码在测试中通过、在浏览器中失效
  const focus = HTMLElement.prototype.focus;
  HTMLElement.prototype.focus = function (this: HTMLElement, options?: FocusOptions) {
    if (this.closest("[inert]")) return;
    focus.call(this, options);
  };
}

beforeAll(() => server.listen({ onUnhandledRequest: "error" }));
afterEach(() => {
  if (hasDom) cleanup();
  resetToasts();
  disposeMockDb();
  resetJobEvents();
  resetRefreshState();
  resetDeletedIds();
  resetEventsSync();
  authStore.reset();
  ui.reset();
  providerSession.reset();
  draftStore.reset();
  setCurrentRouter(null);
  termCache.reset();
  resetReviewPrefs();
  if (hasDom) localStorage.clear();
});
afterAll(() => server.close());
