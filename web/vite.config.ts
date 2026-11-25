import { readFileSync } from "node:fs";
import react from "@vitejs/plugin-react";
import type { ProxyOptions } from "vite";
import { defineConfig } from "vitest/config";

/** 许可与版本在构建时从 package.json 读入：许可显示在关于页，版本供 mock 的 /api/meta 使用 */
const pkg = JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8")) as {
  license?: string;
  version?: string;
};

/** npm run dev 代理到的后端；环境变量 DESCRIT_BACKEND 可以覆盖 */
const backend = process.env.DESCRIT_BACKEND ?? "http://127.0.0.1:8080";

/**
 * 后端的来源校验（契约 README「写请求来源」「WebSocket Origin」）：带 Origin 的写请求与事件握手，
 * Origin 必须与服务自身的来源完全一致。浏览器发出的是开发服务器的来源（例如 http://localhost:5173
 * 或局域网地址），经代理时改写为后端自身的来源；Host 由 changeOrigin 改写。
 * 开发代理只在本机开发时使用，改写 Origin 的风险可以接受。
 */
const asBackendOrigin: ProxyOptions["configure"] = (proxy) => {
  proxy.on("proxyReq", (proxyReq) => {
    if (proxyReq.getHeader("origin")) proxyReq.setHeader("origin", new URL(backend).origin);
  });
};

export default defineConfig(({ mode }) => ({
  plugins: [react()],
  define: {
    __APP_LICENSE__: JSON.stringify(pkg.license ?? ""),
    __APP_VERSION__: JSON.stringify(pkg.version ?? ""),
  },
  // mock 模式额外提供 MSW 的 Service Worker 脚本；生产构建不包含它
  publicDir: mode === "mock" ? "public-mock" : false,
  server: {
    port: 5173,
    strictPort: false,
    proxy:
      mode === "mock"
        ? undefined
        : {
            "/api/events": {
              target: backend,
              ws: true,
              changeOrigin: true,
              rewriteWsOrigin: true,
            },
            "/api": { target: backend, changeOrigin: true, configure: asBackendOrigin },
            "/media": { target: backend, changeOrigin: true, configure: asBackendOrigin },
          },
  },
  build: {
    outDir: "dist",
    sourcemap: true,
    rolldownOptions: {
      output: {
        // React 单独成块：首屏仍一起加载，但单个块远离 500 kB 的上限（plan §4.4「代码分割」）
        codeSplitting: {
          groups: [{ name: "react", test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/ }],
        },
      },
    },
  },
  test: {
    environment: "jsdom",
    setupFiles: ["./src/test/setup.ts"],
    include: ["src/**/*.test.{ts,tsx}"],
    css: { modules: { classNameStrategy: "non-scoped" } },
    testTimeout: 30000,
  },
}));
