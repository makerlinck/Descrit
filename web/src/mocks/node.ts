// 测试用：在 Node（jsdom）中用 MSW 拦截请求。每个测试可以换一个 MockDb。
import { setupServer } from "msw/node";
import { MockDb, type MockDbOptions } from "./db";
import { createHandlers } from "./handlers";

export const server = setupServer();

let current: MockDb | null = null;

export function installMockDb(opts: Partial<MockDbOptions> = {}): MockDb {
  current?.dispose();
  const db = new MockDb({ assetCount: 300, itemDelayMs: 0, seed: 7, remoteDelayMs: 40, ...opts });
  server.resetHandlers(...createHandlers(db));
  current = db;
  return db;
}

export function disposeMockDb() {
  current?.dispose();
  current = null;
}
