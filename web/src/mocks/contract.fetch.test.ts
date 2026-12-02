// mock 后端的自动获取符合契约：listModels 的 catalog、运行库的 origin 与 verified；
// fetchCatalogItem 的 202 / 400 / 404 / 409；fetch 任务（按字节计数、结果、失败的错误码、取消与重试、
// 重试的 409 与 details）与事件；排队位置按资源类分别计算。
// 每个响应（含错误响应）与事件都用 contracts/openapi.yaml 的 schema 校验。
import { describe, expect, it } from "vitest";
import type { ApiEvent, Job, ModelList } from "../api/types";
import { validateResponse, validateSchema } from "../test/contract";
import type { MockDb } from "./db";
import { installMockDb } from "./node";

const BASE = "http://localhost:3000";
const F = "/api/models/catalog/{item_id}/fetch";
const fetchPath = (id: string) => `/api/models/catalog/${id}/fetch`;
const RETRY = "/api/jobs/{job_id}/retry";
const CANCEL = "/api/jobs/{job_id}/cancel";

async function call(
  method: string,
  template: string,
  path: string,
  init: { body?: unknown; status: number },
) {
  const headers: Record<string, string> = {};
  let body: string | undefined;
  if (init.body !== undefined) {
    headers["Content-Type"] = "application/json";
    body = typeof init.body === "string" ? init.body : JSON.stringify(init.body);
  }
  const res = await fetch(`${BASE}${path}`, { method, headers, body });
  const type = res.headers.get("content-type") ?? "";
  const data = type.includes("application/json") ? await res.json() : null;
  expect(res.status, `${method} ${path} ${JSON.stringify(data)}`).toBe(init.status);
  const result = validateResponse(method, template, res.status, data);
  expect(result.errors, `${method} ${path} → ${res.status}`).toBe("");
  return data;
}

async function waitForJob(db: MockDb, jobId: string): Promise<Job> {
  for (let i = 0; i < 400; i++) {
    const job = db.getJob(jobId);
    if (job.status === "done" || job.status === "failed" || job.status === "cancelled") return job;
    await new Promise((r) => setTimeout(r, 5));
  }
  throw new Error("job did not finish");
}

/** 等到条件成立（mock 的任务在微任务与定时器中推进） */
async function until(cond: () => boolean) {
  for (let i = 0; i < 400; i++) {
    if (cond()) return;
    await new Promise((r) => setTimeout(r, 5));
  }
  throw new Error("condition not met");
}

const models = () =>
  call("GET", "/api/models", "/api/models", { status: 200 }) as Promise<ModelList>;
const states = (list: ModelList) => list.catalog.map((c) => [c.item_id, c.state]);

function collect(db: MockDb): ApiEvent[] {
  const events: ApiEvent[] = [];
  db.subscribe((e) => events.push(e));
  return events;
}

function expectValidEvents(events: ApiEvent[]) {
  for (const e of events) {
    const r = validateSchema("Event", JSON.parse(JSON.stringify(e)));
    expect(r.errors, e.type).toBe("");
  }
}

describe("mock 后端的自动获取符合契约", () => {
  it("模型列表：清单（先运行库再模型）、运行库的来源与校验", async () => {
    installMockDb();
    const seeded = await models();
    expect(seeded.runtime).toMatchObject({ origin: "data_dir", verified: false });
    // 手动放置的模型目录（manifest 为推断）为 present，按清单安装的为 installed
    expect(states(seeded)).toEqual([
      ["onnxruntime-cpu", "not_installed"],
      ["wd-vit-tagger-v3", "present"],
      ["wd-swinv2-tagger-v3", "installed"],
      ["wd-eva02-large-tagger-v3", "present"],
    ]);
    expect(seeded.catalog.every((c) => c.sources.length > 0 && c.job_id === null)).toBe(true);
    expect(seeded.catalog.filter((c) => c.recommended).map((c) => c.item_id)).toEqual([
      "onnxruntime-cpu",
      "wd-vit-tagger-v3",
    ]);

    installMockDb({
      modelRuntime: "runtime_missing",
      seedModels: false,
      damagedModels: ["wd-eva02-large-tagger-v3"],
    });
    const fresh = await models();
    expect(fresh.runtime).toMatchObject({ status: "unavailable", origin: null, verified: false });
    expect(states(fresh)).toEqual([
      ["onnxruntime-cpu", "not_installed"],
      ["wd-vit-tagger-v3", "not_installed"],
      ["wd-swinv2-tagger-v3", "not_installed"],
      ["wd-eva02-large-tagger-v3", "damaged"],
    ]);

    installMockDb({ modelRuntime: "managed" });
    const managed = await models();
    expect(managed.runtime).toMatchObject({
      status: "available",
      origin: "managed",
      verified: true,
      version: "1.32.0",
    });
    expect(managed.catalog[0]?.state).toBe("installed");
  });

  it("获取运行库：202 返回按字节计数的 fetch 任务，完成后安装并推送 settings.changed；之后 409", async () => {
    const db = installMockDb({ modelRuntime: "runtime_missing", seedModels: false });
    const events = collect(db);
    await call("POST", F, fetchPath("nope"), { body: {}, status: 404 });
    await call("POST", F, fetchPath("Not_An_Id"), { body: {}, status: 404 });
    await call("POST", F, fetchPath("onnxruntime-cpu"), {
      body: { source: "https://example.com" },
      status: 400,
    });
    await call("POST", F, fetchPath("onnxruntime-cpu"), { body: { other: 1 }, status: 400 });
    await call("POST", F, fetchPath("onnxruntime-cpu"), { body: "[]", status: 400 });

    const source = "https://api.nuget.org/v3-flatcontainer";
    const job = (await call("POST", F, fetchPath("onnxruntime-cpu"), {
      body: { source },
      status: 202,
    })) as Job;
    expect(job).toMatchObject({ kind: "fetch", subject: "onnxruntime-cpu", resource_class: "net" });
    expect(job.progress.total).toBe(184_391_411);
    const done = await waitForJob(db, job.job_id);
    expect(done.status).toBe("done");
    expect(done.progress).toEqual({
      done: 184_391_411,
      failed: 0,
      skipped: 0,
      total: 184_391_411,
    });
    expect(done.result).toEqual({
      kind: "fetch",
      item_id: "onnxruntime-cpu",
      version: "1.32.0",
      source,
      downloaded: 184_391_411,
      path: db.managedRuntimePath,
    });
    const items = await call("GET", "/api/jobs/{job_id}/items", `/api/jobs/${job.job_id}/items`, {
      status: 200,
    });
    expect(items.items.map((it: { label: string }) => it.label)).toEqual([
      "microsoft.ml.onnxruntime.1.32.0.nupkg",
    ]);

    const after = await models();
    expect(after.runtime).toMatchObject({ status: "available", origin: "managed", verified: true });
    expect(after.catalog[0]).toMatchObject({ state: "installed", job_id: null });
    const conflict = await call("POST", F, fetchPath("onnxruntime-cpu"), { body: {}, status: 409 });
    expect(conflict.error).toMatchObject({ code: "conflict", details: { state: "installed" } });

    expectValidEvents(events);
    const types = events.map((e) => e.type);
    expect(types).toContain("job.updated");
    expect(types).toContain("settings.changed");
  });

  it("获取模型：已存在（手动放置）409；进行中 409 带 job_id，清单为 fetching；完成后为 installed 的模型", async () => {
    installMockDb();
    const present = await call("POST", F, fetchPath("wd-vit-tagger-v3"), { body: {}, status: 409 });
    expect(present.error).toMatchObject({ code: "conflict", details: { state: "present" } });

    const db = installMockDb({ seedModels: false, fetchStepMs: 60_000 });
    const events = collect(db);
    const running = (await call("POST", F, fetchPath("wd-vit-tagger-v3"), {
      body: { source: "https://hf-mirror.com" },
      status: 202,
    })) as Job;
    // 空闲时立即开始：响应时已经 running，已下载第一块
    expect(running.status).toBe("running");
    expect(running.progress.done).toBeGreaterThan(0);
    const busy = await call("POST", F, fetchPath("wd-vit-tagger-v3"), { body: {}, status: 409 });
    expect(busy.error).toMatchObject({ code: "conflict", details: { job_id: running.job_id } });
    const list = await models();
    expect(list.catalog.find((c) => c.item_id === "wd-vit-tagger-v3")).toMatchObject({
      state: "fetching",
      job_id: running.job_id,
    });
    // 取消：不可重试，清单回到 not_installed
    await call("POST", CANCEL, `/api/jobs/${running.job_id}/cancel`, { status: 200 });
    const cancelled = await waitForJob(db, running.job_id);
    // 结果只在 done 时给出
    expect(cancelled).toMatchObject({ status: "cancelled", retryable: false, result: null });
    expect(cancelled.progress.skipped).toBe(0);
    await call("POST", RETRY, `/api/jobs/${running.job_id}/retry`, { status: 409 });
    expect(states(await models())).toContainEqual(["wd-vit-tagger-v3", "not_installed"]);
    expectValidEvents(events);
  });

  it("失败：network_error 与 checksum_mismatch，failed 可重试并从已下载的部分续传", async () => {
    const db = installMockDb({
      seedModels: false,
      fetchFailures: {
        "wd-vit-tagger-v3": "checksum_mismatch",
        "wd-swinv2-tagger-v3": "network_error",
      },
    });
    const events = collect(db);
    const vit = (await call("POST", F, fetchPath("wd-vit-tagger-v3"), {
      body: {},
      status: 202,
    })) as Job;
    const swin = (await call("POST", F, fetchPath("wd-swinv2-tagger-v3"), {
      body: {},
      status: 202,
    })) as Job;
    const failedVit = await waitForJob(db, vit.job_id);
    const failedSwin = await waitForJob(db, swin.job_id);
    expect(failedVit).toMatchObject({ status: "failed", retryable: true, result: null });
    expect(failedVit.error?.code).toBe("checksum_mismatch");
    expect(failedSwin.error?.code).toBe("network_error");
    // 按字节计数：failed 与 skipped 恒为 0
    expect(failedVit.progress.failed).toBe(0);
    expect(failedVit.progress.skipped).toBe(0);
    const partial = failedVit.progress.done;
    expect(partial).toBeGreaterThan(0);
    expect(states(await models())).toContainEqual(["wd-vit-tagger-v3", "not_installed"]);

    db.setFetchFailure("wd-vit-tagger-v3", null);
    const retried = (await call("POST", RETRY, `/api/jobs/${vit.job_id}/retry`, {
      status: 200,
    })) as Job;
    expect(retried.error).toBeNull();
    const done = await waitForJob(db, vit.job_id);
    expect(done.status).toBe("done");
    if (done.result?.kind !== "fetch") throw new Error("result");
    // 续传：本次只下载了剩下的部分
    expect(done.result.downloaded).toBe((done.progress.total ?? 0) - partial);
    const list = await models();
    expect(states(list)).toContainEqual(["wd-vit-tagger-v3", "installed"]);
    expect(list.items.find((m) => m.model_id === "wd-vit-tagger-v3")).toMatchObject({
      name: "WD ViT Tagger v3",
      manifest: "file",
      license: "apache-2.0",
    });
    expectValidEvents(events);
  });

  it("fetch 任务重试的 409：已有另一个任务带 details.job_id，已安装带 details.state", async () => {
    const db = installMockDb({
      seedModels: false,
      fetchStepMs: 20,
      fetchFailures: { "wd-vit-tagger-v3": "network_error" },
    });
    const events = collect(db);
    const failed = (await call("POST", F, fetchPath("wd-vit-tagger-v3"), {
      body: {},
      status: 202,
    })) as Job;
    expect(await waitForJob(db, failed.job_id)).toMatchObject({
      status: "failed",
      retryable: true,
    });
    db.setFetchFailure("wd-vit-tagger-v3", null);
    const other = (await call("POST", F, fetchPath("wd-vit-tagger-v3"), {
      body: {},
      status: 202,
    })) as Job;
    const busy = await call("POST", RETRY, `/api/jobs/${failed.job_id}/retry`, { status: 409 });
    expect(busy.error).toMatchObject({ code: "conflict", details: { job_id: other.job_id } });
    expect((await waitForJob(db, other.job_id)).status).toBe("done");
    const installed = await call("POST", RETRY, `/api/jobs/${failed.job_id}/retry`, {
      status: 409,
    });
    expect(installed.error).toMatchObject({ code: "conflict", details: { state: "installed" } });
    // 409 不改变原任务
    expect(db.getJob(failed.job_id)).toMatchObject({ status: "failed", retryable: true });
    expectValidEvents(events);
  });

  it("排队位置按资源类分别计算：CPU 类与网络类（fetch）各自从 1 开始", async () => {
    const db = installMockDb({ seedModels: false, fetchStepMs: 60_000, itemDelayMs: 60_000 });
    const events = collect(db);
    const importPath = (path: string) =>
      call("POST", "/api/imports/paths", "/api/imports/paths", {
        body: { paths: [path] },
        status: 202,
      }) as Promise<Job>;
    const fetchItem = (id: string) =>
      call("POST", F, fetchPath(id), { body: {}, status: 202 }) as Promise<Job>;
    const a = await importPath("/srv/descrit/import/one");
    const b = await importPath("/srv/descrit/import/two");
    const f1 = await fetchItem("wd-vit-tagger-v3");
    const f2 = await fetchItem("wd-swinv2-tagger-v3");
    const f3 = await fetchItem("wd-eva02-large-tagger-v3");
    expect(db.getJob(a.job_id)).toMatchObject({
      status: "running",
      resource_class: "cpu",
      queue_position: null,
    });
    expect(db.getJob(b.job_id)).toMatchObject({
      status: "queued",
      resource_class: "cpu",
      queue_position: 1,
    });
    // 网络类至多 2 个并发：第三个 fetch 在网络类中排第 1，与 CPU 类的排队无关
    expect([f1, f2].map((j) => db.getJob(j.job_id).status)).toEqual(["running", "running"]);
    expect(f3).toMatchObject({ status: "queued", resource_class: "net", queue_position: 1 });

    // 网络类腾出槽位：排队的 fetch 开始，CPU 类的排队不受影响
    await call("POST", CANCEL, `/api/jobs/${f1.job_id}/cancel`, { status: 200 });
    await waitForJob(db, f1.job_id);
    await until(() => db.getJob(f3.job_id).status === "running");
    expect(db.getJob(f3.job_id).queue_position).toBeNull();
    expect(db.getJob(b.job_id)).toMatchObject({ status: "queued", queue_position: 1 });
    expectValidEvents(events);
  });
});
