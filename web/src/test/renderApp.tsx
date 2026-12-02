// 组件测试工具：用内存路由渲染整个应用（外壳 + 页面），后端是 MSW 中的 MockDb。
import { QueryClientProvider } from "@tanstack/react-query";
import { render } from "@testing-library/react";
import { createMemoryRouter, RouterProvider } from "react-router";
import { createQueryClient, routes } from "../App";
import { setCurrentRouter } from "../lib/currentLocation";
import type { MockDb, MockDbOptions } from "../mocks/db";
import { installMockDb, server } from "../mocks/node";

export interface RecordedRequest {
  method: string;
  path: string;
  /** 查询参数（M3：产物表的筛选等） */
  search: string;
  body: unknown;
}

/** setup 在渲染之前修改 MockDb（例如预置基准内容或提议） */
export function renderApp(
  path = "/library",
  dbOpts: Partial<MockDbOptions> = {},
  setup?: (db: MockDb) => void,
) {
  const db = installMockDb(dbOpts);
  setup?.(db);
  const queryClient = createQueryClient();
  const router = createMemoryRouter(routes, { initialEntries: [path] });
  // 同 App：写地址栏时读取这个路由的当前地址（测试结束时取消登记）
  setCurrentRouter(router);
  const utils = render(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return { db, queryClient, router, ...utils };
}

/** 记录发往 /api 的请求（JSON 请求体会解析出来）。返回记录数组与停止函数 */
export function recordRequests(): { requests: RecordedRequest[]; stop: () => void } {
  const requests: RecordedRequest[] = [];
  const listener = ({ request }: { request: Request }) => {
    const url = new URL(request.url);
    if (!url.pathname.startsWith("/api/")) return;
    const entry: RecordedRequest = {
      method: request.method,
      path: url.pathname,
      search: url.search,
      body: null,
    };
    requests.push(entry);
    if ((request.headers.get("content-type") ?? "").includes("application/json")) {
      void request
        .clone()
        .json()
        .then((b: unknown) => {
          entry.body = b;
        })
        .catch(() => {});
    }
  };
  server.events.on("request:start", listener);
  return { requests, stop: () => server.events.removeListener("request:start", listener) };
}
