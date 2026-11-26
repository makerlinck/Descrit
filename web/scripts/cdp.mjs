// 测量与走查脚本共用：启动无头 Chromium，经 DevTools 协议（Node 自带的 WebSocket）驱动页面。
// 环境变量 CHROME 指向 Chromium 可执行文件。
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function pageWsUrl(port) {
  for (let i = 0; i < 100; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      const page = list.find((t) => t.type === "page");
      if (page) return page.webSocketDebuggerUrl;
    } catch {
      // 浏览器尚未就绪
    }
    await sleep(100);
  }
  throw new Error("browser did not start (is CHROME runnable?)");
}

function connect(wsUrl) {
  const ws = new WebSocket(wsUrl);
  let id = 0;
  const pending = new Map();
  /** 事件（没有 id 的消息）的监听：method → 回调 */
  const listeners = new Map();
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data);
    if (msg.id === undefined && msg.method) {
      for (const cb of listeners.get(msg.method) ?? []) cb(msg.params);
      return;
    }
    const p = msg.id !== undefined ? pending.get(msg.id) : undefined;
    if (!p) return;
    pending.delete(msg.id);
    if (msg.error) p.reject(new Error(`${p.method}: ${msg.error.message}`));
    else p.resolve(msg.result);
  };
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      id += 1;
      pending.set(id, { resolve, reject, method });
      ws.send(JSON.stringify({ id, method, params }));
    });
  return new Promise((resolve, reject) => {
    const on = (method, cb) => {
      const list = listeners.get(method) ?? [];
      list.push(cb);
      listeners.set(method, list);
      return () =>
        listeners.set(
          method,
          (listeners.get(method) ?? []).filter((x) => x !== cb),
        );
    };
    ws.onopen = () => resolve({ send, on, close: () => ws.close() });
    ws.onerror = reject;
  });
}

/**
 * 启动浏览器并连接第一个页面。
 * @returns {{ send, evaluate, browser: string, close: () => Promise<void> }}
 */
export async function launch({ width = 1600, height = 1000 } = {}) {
  const chrome = process.env.CHROME;
  if (!chrome) throw new Error("CHROME is required (path to a Chromium binary)");
  const port = 9300 + Math.floor(Math.random() * 500);
  const profile = mkdtempSync(join(tmpdir(), "descrit-cdp-"));
  const proc = spawn(
    chrome,
    [
      "--headless",
      `--remote-debugging-port=${port}`,
      `--user-data-dir=${profile}`,
      `--window-size=${width},${height}`,
      "--no-first-run",
      "--no-default-browser-check",
      "about:blank",
    ],
    { stdio: "ignore" },
  );
  const close = async () => {
    proc.kill();
    await sleep(200);
    rmSync(profile, { recursive: true, force: true });
  };
  try {
    const cdp = await connect(await pageWsUrl(port));
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("DOM.enable");
    await cdp.send("Emulation.setDeviceMetricsOverride", {
      width,
      height,
      deviceScaleFactor: 1,
      mobile: false,
    });
    const version = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json();
    const evaluate = async (expression) => {
      const r = await cdp.send("Runtime.evaluate", {
        expression,
        awaitPromise: true,
        returnByValue: true,
      });
      if (r.exceptionDetails) {
        throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
      }
      return r.result.value;
    };
    return {
      send: cdp.send,
      on: cdp.on,
      evaluate,
      browser: version.Browser,
      close: async () => {
        cdp.close();
        await close();
      },
    };
  } catch (e) {
    await close();
    throw e;
  }
}
