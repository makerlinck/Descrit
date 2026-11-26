// 应用根：查询客户端、路由与全局层（解锁对话框、导入面板、设置弹窗、轻提示）。
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { lazy, type ReactNode, Suspense, useLayoutEffect, useState } from "react";
import { createBrowserRouter, Navigate, type RouteObject, RouterProvider } from "react-router";
import { ApiRequestError } from "./api/client";
import { LibraryPage } from "./features/library/LibraryPage";
import { setCurrentRouter } from "./lib/currentLocation";
import { AppShell } from "./shell/AppShell";

// 任务中心按需加载（plan §4.4「代码分割」）
const JobsPage = lazy(() =>
  import("./features/jobs/JobsPage").then((m) => ({ default: m.JobsPage })),
);
const ReviewPage = lazy(() =>
  import("./features/review/ReviewPage").then((m) => ({ default: m.ReviewPage })),
);
const BatchPage = lazy(() =>
  import("./features/review/BatchPage").then((m) => ({ default: m.BatchPage })),
);
const IssuesPage = lazy(() =>
  import("./features/issues/IssuesPage").then((m) => ({ default: m.IssuesPage })),
);
const VocabPage = lazy(() =>
  import("./features/vocab/VocabPage").then((m) => ({ default: m.VocabPage })),
);
// M3：数据集与编译配置各页按需加载（plan §4.4「代码分割」）
const DatasetsPage = lazy(() =>
  import("./features/datasets/DatasetsPage").then((m) => ({ default: m.DatasetsPage })),
);
const DatasetPage = lazy(() =>
  import("./features/datasets/DatasetPage").then((m) => ({ default: m.DatasetPage })),
);
const BuildPage = lazy(() =>
  import("./features/datasets/BuildPage").then((m) => ({ default: m.BuildPage })),
);
const PreviewPage = lazy(() =>
  import("./features/datasets/PreviewPage").then((m) => ({ default: m.PreviewPage })),
);
const ProfilesPage = lazy(() =>
  import("./features/profiles/ProfilesPage").then((m) => ({ default: m.ProfilesPage })),
);
const ProfileEditor = lazy(() =>
  import("./features/profiles/ProfileEditor").then((m) => ({ default: m.ProfileEditor })),
);

function Lazy({ children }: { children: ReactNode }) {
  return <Suspense fallback={null}>{children}</Suspense>;
}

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
      {
        path: "jobs",
        element: (
          <Suspense fallback={null}>
            <JobsPage />
          </Suspense>
        ),
      },
      // M2b：抽检、问题、词表各自按需加载（plan §4.4「代码分割」）
      {
        path: "review",
        element: (
          <Suspense fallback={null}>
            <ReviewPage />
          </Suspense>
        ),
      },
      {
        path: "review/:batchId",
        element: (
          <Suspense fallback={null}>
            <BatchPage />
          </Suspense>
        ),
      },
      {
        path: "issues",
        element: (
          <Suspense fallback={null}>
            <IssuesPage />
          </Suspense>
        ),
      },
      {
        path: "vocab",
        element: (
          <Suspense fallback={null}>
            <VocabPage />
          </Suspense>
        ),
      },
      {
        path: "datasets",
        element: (
          <Lazy>
            <DatasetsPage />
          </Lazy>
        ),
      },
      {
        path: "datasets/:datasetId",
        element: (
          <Lazy>
            <DatasetPage />
          </Lazy>
        ),
      },
      {
        path: "datasets/:datasetId/builds/:buildId",
        element: (
          <Lazy>
            <BuildPage />
          </Lazy>
        ),
      },
      {
        path: "datasets/:datasetId/preview",
        element: (
          <Lazy>
            <PreviewPage />
          </Lazy>
        ),
      },
      {
        path: "profiles",
        element: (
          <Lazy>
            <ProfilesPage />
          </Lazy>
        ),
      },
      {
        path: "profiles/:profileId",
        element: (
          <Lazy>
            <ProfileEditor />
          </Lazy>
        ),
      },
      { path: "*", element: <Navigate to="/library" replace /> },
    ],
  },
];

export function App() {
  const [queryClient] = useState(createQueryClient);
  const [router] = useState(() => createBrowserRouter(routes));
  // 写地址栏时读取路由的当前地址（见 lib/currentLocation）
  useLayoutEffect(() => {
    setCurrentRouter(router);
    return () => setCurrentRouter(null);
  }, [router]);
  return (
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>
  );
}
