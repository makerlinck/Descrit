// 应用根：查询客户端、路由与全局层（解锁对话框、导入面板、设置弹窗、轻提示）。
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useState } from "react";
import { createBrowserRouter, Navigate, type RouteObject, RouterProvider } from "react-router";
import { ApiRequestError } from "./api/client";
import { JobsPage } from "./features/jobs/JobsPage";
import { LibraryPage } from "./features/library/LibraryPage";
import { AppShell } from "./shell/AppShell";

export function createQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        staleTime: 15_000,
        refetchOnWindowFocus: false,
        retry: (count, error) => {
          if (error instanceof ApiRequestError && error.status >= 400 && error.status < 500) {
            return false;
          }
          return count < 2;
        },
      },
      mutations: { retry: false },
    },
  });
}

export const routes: RouteObject[] = [
  {
    element: <AppShell />,
    children: [
      { index: true, element: <Navigate to="/library" replace /> },
      { path: "library", element: <LibraryPage /> },
      { path: "library/trash", element: <LibraryPage /> },
      { path: "library/collections/:collectionId", element: <LibraryPage /> },
      { path: "jobs", element: <JobsPage /> },
      { path: "*", element: <Navigate to="/library" replace /> },
    ],
  },
];

export function App() {
  const [queryClient] = useState(createQueryClient);
  const [router] = useState(() => createBrowserRouter(routes));
  return (
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>
  );
}
