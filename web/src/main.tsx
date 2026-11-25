import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { exchangeTokenFromHash } from "./auth/session";
import { initTheme } from "./lib/theme";
import "./styles/fonts";
import "./styles/tokens.css";
import "./styles/global.css";

async function boot() {
  initTheme();
  // mock 模式（npm run dev:mock）：构建时 MODE 为常量，生产构建会去掉这段代码与 mock 模块
  if (import.meta.env.MODE === "mock") {
    const { startMockWorker } = await import("./mocks/browser");
    await startMockWorker();
  }
  await exchangeTokenFromHash();
  const root = document.getElementById("root");
  if (root) {
    createRoot(root).render(
      <StrictMode>
        <App />
      </StrictMode>,
    );
  }
}

void boot();
