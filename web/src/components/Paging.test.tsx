// 按需翻页（M2b 评审 #1）：翻页失败后不立即重发（之前视口在末尾时 800 ms 内发出近 400 个请求），
// 末尾显示「重试」，由用户恢复；后台刷新进行中不翻页，刷新结束后接着翻页。
import { QueryClient, QueryClientProvider, useInfiniteQuery } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { usePaging } from "../api/paging";
import { t } from "../i18n/zh";
import { server } from "../mocks/node";
import { BASE_OPTS } from "../test/annotate";
import { renderApp } from "../test/renderApp";
import { VirtualList } from "./VirtualList";

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

interface State {
  calls: number;
  failNext: boolean;
  gate: Promise<void> | null;
}

/** 第一页 5 项（视口一开始就在末尾），之后的页按 failNext 决定是否失败 */
function List({ state }: { state: State }) {
  const q = useInfiniteQuery({
    queryKey: ["paging-test"],
    initialPageParam: 0,
    queryFn: async ({ pageParam }) => {
      state.calls += 1;
      if (state.gate) await state.gate;
      if (pageParam > 0 && state.failNext) throw new Error("page failed");
      return {
        items: Array.from({ length: 5 }, (_, i) => `item ${pageParam * 5 + i}`),
        next: pageParam < 3 ? pageParam + 1 : null,
      };
    },
    getNextPageParam: (last) => last.next,
    retry: false,
  });
  const items = q.data?.pages.flatMap((p) => p.items) ?? [];
  const paging = usePaging(q);
  return (
    <VirtualList
      items={items}
      rowHeight={36}
      getKey={(x) => x}
      renderRow={(x) => <span>{x}</span>}
      label="list"
      paging={paging}
    />
  );
}

function setup() {
  const state: State = { calls: 0, failNext: true, gate: null };
  const client = new QueryClient();
  render(
    <QueryClientProvider client={client}>
      <List state={state} />
    </QueryClientProvider>,
  );
  return { state, client };
}

describe("按需翻页", () => {
  it("翻页失败后不再自动请求；「重试」恢复，之后视口仍在末尾时接着翻页", async () => {
    const { state } = setup();
    expect(await screen.findByText("item 0")).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: t.common.retry })).toBeInTheDocument();
    const after = state.calls;
    expect(after).toBe(2);
    await act(() => sleep(800));
    // 第一页 + 一次失败的翻页，之后没有新的请求
    expect(state.calls).toBe(after);
    state.failNext = false;
    await userEvent.setup().click(screen.getByRole("button", { name: t.common.retry }));
    // 重试成功后视口仍在末尾，接着翻完剩下的页
    expect(await screen.findByText("item 19")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: t.common.retry })).toBeNull();
    expect(state.calls).toBe(after + 3);
  });

  it("后台刷新进行中不翻页（不取消刷新），刷新结束后接着翻页", async () => {
    const { state, client } = setup();
    state.failNext = false;
    let release = () => {};
    await waitFor(() => expect(screen.getByText("item 19")).toBeInTheDocument());
    // 重新开始：只保留第一页，同时有一次后台刷新挂起
    act(() => {
      client.setQueryData(["paging-test"], (d: { pages: unknown[]; pageParams: unknown[] }) => ({
        pages: d.pages.slice(0, 1),
        pageParams: d.pageParams.slice(0, 1),
      }));
    });
    state.gate = new Promise<void>((r) => {
      release = r;
    });
    const before = state.calls;
    act(() => {
      void client.refetchQueries({ queryKey: ["paging-test"] });
    });
    await act(() => sleep(300));
    // 只有刷新的那一个请求（挂起中）；没有发出翻页请求
    expect(state.calls).toBe(before + 1);
    state.gate = null;
    release();
    expect(await screen.findByText("item 19")).toBeInTheDocument();
  });
});

describe("问题队列的翻页", () => {
  it("下一页失败：列表末尾显示「重试」，不再自动请求；重试后加载", async () => {
    const { router } = renderApp("/library", { ...BASE_OPTS, historicalIssues: 300 });
    let failing = true;
    let cursorRequests = 0;
    server.use(
      http.get("*/api/issues", ({ request }) => {
        if (!new URL(request.url).searchParams.get("cursor")) return undefined;
        cursorRequests += 1;
        if (!failing) return undefined;
        return HttpResponse.json(
          { error: { code: "invalid_request", message: "boom" } },
          { status: 400 },
        );
      }),
    );
    act(() => {
      void router.navigate("/issues?status=resolved");
    });
    const list = await screen.findByRole("list", { name: t.issues.listLabel });
    await waitFor(() => expect(list.querySelectorAll("li").length).toBeGreaterThan(5));
    // 滚到已加载内容的末尾
    const scroller = list.parentElement as HTMLElement;
    act(() => {
      scroller.scrollTop = 100 * 44;
      fireEvent.scroll(scroller);
    });
    await waitFor(() => expect(cursorRequests).toBeGreaterThan(0));
    await act(() => sleep(800));
    // 只有一次失败的翻页（之前这里会形成请求风暴）
    expect(cursorRequests).toBe(1);
    expect(screen.getByRole("button", { name: t.common.retry })).toBeInTheDocument();
    failing = false;
    await userEvent.setup().click(screen.getByRole("button", { name: t.common.retry }));
    await waitFor(() => expect(screen.queryByRole("button", { name: t.common.retry })).toBeNull());
    expect(cursorRequests).toBeGreaterThanOrEqual(2);
  });
});
