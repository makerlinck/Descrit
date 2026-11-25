// @vitest-environment node
// npm run dev 的代理与后端来源校验：启动真实的 Vite 开发服务器，后端是按契约 README 的规则实现的桩服务
// （Host 校验、写请求来源、WebSocket Origin）。浏览器的请求带开发服务器的 Origin，经代理后必须被接受。
import { createHash } from "node:crypto";
import http from "node:http";
import type { AddressInfo } from "node:net";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createServer, type ViteDevServer } from "vite";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { server as msw } from "../mocks/node";

const webDir = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const LOOPBACK = new Set(["127.0.0.1", "localhost", "[::1]"]);
const hostname = (host: string) =>
  host.startsWith("[") ? host.slice(0, host.indexOf("]") + 1) : (host.split(":")[0] ?? "");

interface Seen {
  method: string;
  path: string;
  host: string | undefined;
  origin: string | undefined;
}

let backend: http.Server;
let ownOrigin = "";
const seen: Seen[] = [];

/** 契约 README：Host 只接受 loopback；写请求带 Origin 时必须与服务自身来源完全一致，不带 Origin 时 Sec-Fetch-Site 须为 same-origin 或 none */
function allowed(req: http.IncomingMessage, upgrade: boolean): boolean {
  if (!LOOPBACK.has(hostname(req.headers.host ?? ""))) return false;
  const origin = req.headers.origin;
  const write = !["GET", "HEAD", "OPTIONS"].includes(req.method ?? "GET");
  if (upgrade || write) {
    if (origin !== undefined) return origin === ownOrigin;
    const site = req.headers["sec-fetch-site"];
    if (write && site !== undefined) return site === "same-origin" || site === "none";
  }
  return true;
}

let vite: ViteDevServer;
let vitePort = 0;

beforeAll(async () => {
  // MSW 会拦截 node:http；这个文件里需要真实的网络
  msw.close();
  backend = http.createServer((req, res) => {
    seen.push({
      method: req.method ?? "",
      path: req.url ?? "",
      host: req.headers.host,
      origin: req.headers.origin,
    });
    // 先读完请求体再响应，避免客户端仍在发送时连接被重置
    req.resume();
    req.on("end", () => {
      if (!allowed(req, false)) {
        res.writeHead(403, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ error: { code: "forbidden", message: "origin" } }));
        return;
      }
      res.writeHead(204).end();
    });
  });
  backend.on("upgrade", (req, socket) => {
    seen.push({
      method: "UPGRADE",
      path: req.url ?? "",
      host: req.headers.host,
      origin: req.headers.origin,
    });
    if (!allowed(req, true)) {
      socket.end("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
      return;
    }
    const accept = createHash("sha1")
      .update(`${req.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest("base64");
    socket.end(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
  });
  await new Promise<void>((r) => backend.listen(0, "127.0.0.1", r));
  const port = (backend.address() as AddressInfo).port;
  ownOrigin = `http://127.0.0.1:${port}`;

  process.env.DESCRIT_BACKEND = ownOrigin;
  vite = await createServer({
    configFile: resolve(webDir, "vite.config.ts"),
    root: webDir,
    mode: "development",
    logLevel: "silent",
    server: { port: 0, host: "127.0.0.1", watch: null },
    optimizeDeps: { noDiscovery: true, include: [] },
  });
  await vite.listen();
  const address = vite.httpServer?.address();
  if (!address || typeof address === "string") throw new Error("vite did not listen");
  vitePort = address.port;
}, 30_000);

afterAll(async () => {
  await vite?.close();
  await new Promise((r) => backend?.close(r));
  delete process.env.DESCRIT_BACKEND;
  msw.listen({ onUnhandledRequest: "error" });
});

function request(
  port: number,
  method: string,
  path: string,
  headers: Record<string, string>,
): Promise<number> {
  return new Promise((resolve, reject) => {
    let settled = false;
    const done = (status: number) => {
      settled = true;
      resolve(status);
    };
    const body = method === "POST" ? "{}" : undefined;
    const req = http.request(
      {
        host: "127.0.0.1",
        port,
        method,
        path,
        headers: body ? { ...headers, "Content-Length": String(body.length) } : headers,
        // 每个请求用新连接：Node 默认 keep-alive，握手被拒绝（桩服务 end 掉连接）后，
        // 连接可能被放回连接池，下一个请求复用它时偶发 ECONNRESET
        agent: false,
      },
      (res) => {
        res.resume();
        done(res.statusCode ?? 0);
      },
    );
    req.on("upgrade", (res, socket) => {
      socket.destroy();
      done(res.statusCode ?? 0);
    });
    // 响应之后的连接错误（例如对方关闭）不影响结果
    req.on("error", (e) => {
      if (!settled) reject(new Error(`${method} ${path} → ${e.message}`));
    });
    req.end(body);
  });
}

const browser = (origin: string) => ({
  Origin: origin,
  "Sec-Fetch-Site": "same-origin",
  "Content-Type": "application/json",
});
const upgrade = (origin: string) => ({
  Connection: "Upgrade",
  Upgrade: "websocket",
  "Sec-WebSocket-Version": "13",
  "Sec-WebSocket-Key": "dGhlIHNhbXBsZSBub25jZQ==",
  Origin: origin,
});

describe("开发代理与后端来源校验", () => {
  it("桩服务按契约拒绝来源不一致的写请求与握手（对照）", async () => {
    const port = Number(new URL(ownOrigin).port);
    expect(
      await request(port, "POST", "/api/session", browser(`http://127.0.0.1:${vitePort}`)),
    ).toBe(403);
    expect(await request(port, "GET", "/api/events", upgrade(`http://127.0.0.1:${vitePort}`))).toBe(
      403,
    );
    expect(await request(port, "POST", "/api/session", browser(ownOrigin))).toBe(204);
  });

  it("写请求经代理后 Origin 与 Host 都是后端自身的来源", async () => {
    for (const origin of [`http://localhost:${vitePort}`, `http://192.168.1.5:${vitePort}`]) {
      seen.length = 0;
      expect(await request(vitePort, "POST", "/api/assets/trash", browser(origin))).toBe(204);
      expect(await request(vitePort, "DELETE", "/api/session", browser(origin))).toBe(204);
      for (const s of seen) {
        expect(s.origin).toBe(ownOrigin);
        expect(`http://${s.host}`).toBe(ownOrigin);
      }
    }
  });

  it("不带 Origin 的请求原样转发", async () => {
    seen.length = 0;
    expect(
      await request(vitePort, "POST", "/api/imports/paths", {
        "Sec-Fetch-Site": "same-origin",
        "Content-Type": "application/json",
      }),
    ).toBe(204);
    expect(await request(vitePort, "GET", "/media/thumbs/abc?size=256", {})).toBe(204);
    expect(seen.every((s) => s.origin === undefined)).toBe(true);
  });

  it("事件 WebSocket 握手经代理后被接受", async () => {
    seen.length = 0;
    expect(
      await request(vitePort, "GET", "/api/events", upgrade(`http://192.168.1.5:${vitePort}`)),
    ).toBe(101);
    expect(seen[0]?.origin).toBe(ownOrigin);
  });
});
