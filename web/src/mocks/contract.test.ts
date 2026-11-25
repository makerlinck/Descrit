// mock 后端的契约一致性：每个接口的成功与错误响应、以及推送的事件，都用契约 schema 校验。
import { describe, expect, it } from "vitest";
import type { ApiEvent, AssetPage, Collection, Job, UploadSession } from "../api/types";
import { validateResponse, validateSchema } from "../test/contract";
import type { MockDb } from "./db";
import { installMockDb } from "./node";

const BASE = "http://localhost:3000";

interface Part {
  filename: string;
  data: Uint8Array;
}

/** 手工构造 multipart/form-data（jsdom 的 FormData 不能交给 Node 的 fetch 序列化） */
function multipart(parts: Part[]): { body: Uint8Array; contentType: string } {
  const boundary = "----descrit-test-boundary";
  const enc = new TextEncoder();
  const chunks: Uint8Array[] = [];
  for (const p of parts) {
    chunks.push(
      enc.encode(
        `--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="${p.filename}"\r\nContent-Type: application/octet-stream\r\n\r\n`,
      ),
    );
    chunks.push(p.data);
    chunks.push(enc.encode("\r\n"));
  }
  chunks.push(enc.encode(`--${boundary}--\r\n`));
  const total = chunks.reduce((s, c) => s + c.length, 0);
  const body = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) {
    body.set(c, off);
    off += c.length;
  }
  return { body, contentType: `multipart/form-data; boundary=${boundary}` };
}

async function call(
  method: string,
  template: string,
  path: string,
  init: { body?: unknown; form?: Part[]; status: number },
) {
  const headers: Record<string, string> = {};
  let body: BodyInit | undefined;
  if (init.form) {
    const m = multipart(init.form);
    headers["Content-Type"] = m.contentType;
    body = m.body as Uint8Array<ArrayBuffer>;
  } else if (init.body !== undefined) {
    headers["Content-Type"] = "application/json";
    body = typeof init.body === "string" ? init.body : JSON.stringify(init.body);
  }
  const res = await fetch(`${BASE}${path}`, { method, headers, body });
  expect(res.status, `${method} ${path}`).toBe(init.status);
  const type = res.headers.get("content-type") ?? "";
  const data = type.includes("application/json") ? await res.json() : null;
  const result = validateResponse(method, template, res.status, data);
  expect(result.errors, `${method} ${path} → ${res.status}`).toBe("");
  return data;
}

function pngBytes(width: number, height: number, salt: number): Uint8Array {
  const b = new Uint8Array(40);
  b.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
  const dv = new DataView(b.buffer);
  dv.setUint32(16, width);
  dv.setUint32(20, height);
  b[39] = salt;
  return b;
}

async function waitForJob(db: MockDb, jobId: string): Promise<Job> {
  for (let i = 0; i < 200; i++) {
    const job = db.getJob(jobId);
    if (job.status === "done" || job.status === "failed" || job.status === "cancelled") return job;
    await new Promise((r) => setTimeout(r, 5));
  }
  throw new Error("job did not finish");
}

describe("mock 后端符合契约", () => {
  it("系统接口与鉴权", async () => {
    const db = installMockDb({ authenticated: false });
    await call("GET", "/api/health", "/api/health", { status: 200 });
    await call("GET", "/api/meta", "/api/meta", { status: 401 });
    await call("POST", "/api/session", "/api/session", { body: { token: "wrong" }, status: 401 });
    await call("POST", "/api/session", "/api/session", { body: "[1]", status: 400 });
    await call("POST", "/api/session", "/api/session", { body: { token: db.token }, status: 204 });
    await call("GET", "/api/meta", "/api/meta", { status: 200 });
    await call("GET", "/api/library/stats", "/api/library/stats", { status: 200 });
    await call("DELETE", "/api/session", "/api/session", { status: 204 });
    await call("DELETE", "/api/session", "/api/session", { status: 204 });
  });

  it("资源查询、详情、修改与回收站", async () => {
    installMockDb();
    const page = (await call("POST", "/api/assets/query", "/api/assets/query", {
      body: { filter: {}, limit: 50 },
      status: 200,
    })) as AssetPage;
    expect(page.items).toHaveLength(50);
    expect(page.next_cursor).not.toBeNull();
    const page2 = (await call("POST", "/api/assets/query", "/api/assets/query", {
      body: { filter: {}, limit: 50, cursor: page.next_cursor },
      status: 200,
    })) as AssetPage;
    expect(page2.items[0]?.asset_id).not.toBe(page.items[0]?.asset_id);
    await call("POST", "/api/assets/query", "/api/assets/query", {
      body: {
        filter: { mime: ["image/png"], min_width: 1000, text: "rain" },
        sort: "title_asc",
        limit: 10,
      },
      status: 200,
    });
    await call("POST", "/api/assets/query", "/api/assets/query", {
      body: { filter: {}, limit: 501 },
      status: 400,
    });

    const id = page.items[0]?.asset_id ?? "";
    await call("GET", "/api/assets/{asset_id}", `/api/assets/${id}`, { status: 200 });
    await call("GET", "/api/assets/{asset_id}", "/api/assets/not-a-hash", { status: 404 });
    await call("GET", "/api/assets/{asset_id}", `/api/assets/${"0".repeat(64)}`, { status: 404 });
    await call("PATCH", "/api/assets/{asset_id}", `/api/assets/${id}`, {
      body: { title: "renamed" },
      status: 200,
    });
    await call("PATCH", "/api/assets/{asset_id}", `/api/assets/${id}`, {
      body: { title: "" },
      status: 400,
    });

    const trashed = await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "ids", ids: [id] } },
      status: 200,
    });
    expect(trashed).toEqual({ count: 1 });
    const detail = await call("GET", "/api/assets/{asset_id}", `/api/assets/${id}`, {
      status: 200,
    });
    expect(detail.trashed_at).not.toBeNull();
    await call("POST", "/api/assets/restore", "/api/assets/restore", {
      body: { selection: { kind: "filter", filter: { status: "trashed" }, except: [] } },
      status: 200,
    });
    await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "nope" } },
      status: 400,
    });
  });

  it("集合", async () => {
    installMockDb();
    const list = await call("GET", "/api/collections", "/api/collections", { status: 200 });
    expect(list.items.length).toBeGreaterThan(0);
    const parent = (await call("POST", "/api/collections", "/api/collections", {
      body: { name: "父", kind: "manual" },
      status: 201,
    })) as Collection;
    const child = (await call("POST", "/api/collections", "/api/collections", {
      body: { name: "子", kind: "manual", parent_id: parent.collection_id },
      status: 201,
    })) as Collection;
    const smart = (await call("POST", "/api/collections", "/api/collections", {
      body: { name: "PNG", kind: "smart", filter: { mime: ["image/png"] } },
      status: 201,
    })) as Collection;
    await call("POST", "/api/collections", "/api/collections", {
      body: { name: "", kind: "manual" },
      status: 400,
    });
    await call(
      "PATCH",
      "/api/collections/{collection_id}",
      `/api/collections/${parent.collection_id}`,
      {
        body: { parent_id: child.collection_id },
        status: 409,
      },
    );
    await call(
      "PATCH",
      "/api/collections/{collection_id}",
      `/api/collections/${child.collection_id}`,
      {
        body: { parent_id: null, name: "子 2" },
        status: 200,
      },
    );
    const add = await call(
      "POST",
      "/api/collections/{collection_id}/members/add",
      `/api/collections/${parent.collection_id}/members/add`,
      { body: { selection: { kind: "filter", filter: { mime: ["image/jpeg"] } } }, status: 200 },
    );
    expect(add.count).toBeGreaterThan(0);
    await call(
      "POST",
      "/api/collections/{collection_id}/members/remove",
      `/api/collections/${parent.collection_id}/members/remove`,
      {
        body: { selection: { kind: "filter", filter: { collection_id: parent.collection_id } } },
        status: 200,
      },
    );
    await call(
      "POST",
      "/api/collections/{collection_id}/members/add",
      `/api/collections/${smart.collection_id}/members/add`,
      { body: { selection: { kind: "filter", filter: {} } }, status: 409 },
    );
    await call(
      "DELETE",
      "/api/collections/{collection_id}",
      `/api/collections/${parent.collection_id}`,
      {
        status: 204,
      },
    );
    await call(
      "DELETE",
      "/api/collections/{collection_id}",
      `/api/collections/${parent.collection_id}`,
      {
        status: 404,
      },
    );
  });

  it("导入、任务与事件", async () => {
    const db = installMockDb({ maxUploadBatchBytes: 4096 });
    const events: ApiEvent[] = [];
    db.subscribe((e) => events.push(e));

    await call("GET", "/api/imports/roots", "/api/imports/roots", { status: 200 });
    await call("POST", "/api/imports/paths", "/api/imports/paths", {
      body: { paths: ["/etc/passwd"] },
      status: 403,
    });
    const pathJob = (await call("POST", "/api/imports/paths", "/api/imports/paths", {
      body: { paths: ["/srv/descrit/import/set_a"], recursive: true },
      status: 202,
    })) as Job;

    const session = (await call("POST", "/api/imports/uploads", "/api/imports/uploads", {
      body: { collection_id: null, expected_files: 3 },
      status: 201,
    })) as UploadSession;
    expect(session.job.queue_position).toBeNull();
    const form: Part[] = [
      { filename: "dir/a.png", data: pngBytes(640, 480, 1) },
      { filename: "dir/b.png", data: pngBytes(640, 480, 1) },
      { filename: "dir/c.txt", data: new TextEncoder().encode("hello") },
    ];
    await call(
      "POST",
      "/api/imports/uploads/{session_id}/files",
      `/api/imports/uploads/${session.session_id}/files`,
      { form, status: 200 },
    );
    const big: Part[] = [{ filename: "big.png", data: new Uint8Array(8192) }];
    await call(
      "POST",
      "/api/imports/uploads/{session_id}/files",
      `/api/imports/uploads/${session.session_id}/files`,
      { form: big, status: 413 },
    );
    const finished = (await call(
      "POST",
      "/api/imports/uploads/{session_id}/finish",
      `/api/imports/uploads/${session.session_id}/finish`,
      { status: 200 },
    )) as Job;
    await call(
      "POST",
      "/api/imports/uploads/{session_id}/finish",
      `/api/imports/uploads/${session.session_id}/finish`,
      { status: 409 },
    );

    const uploadJob = await waitForJob(db, finished.job_id);
    expect(uploadJob.status).toBe("done");
    expect(uploadJob.result).toEqual({ kind: "import", added: 1, duplicates: 1, failed: 1 });
    expect(uploadJob.progress.failed).toBe(1);
    await waitForJob(db, pathJob.job_id);

    await call("GET", "/api/jobs", "/api/jobs?status=done&status=failed&limit=5", { status: 200 });
    await call("GET", "/api/jobs", "/api/jobs?status=bogus", { status: 400 });
    await call("GET", "/api/jobs/{job_id}", `/api/jobs/${uploadJob.job_id}`, { status: 200 });
    const items = await call(
      "GET",
      "/api/jobs/{job_id}/items",
      `/api/jobs/${uploadJob.job_id}/items?status=failed`,
      {
        status: 200,
      },
    );
    expect(items.items).toHaveLength(1);
    await call("GET", "/api/jobs/{job_id}/items", `/api/jobs/${uploadJob.job_id}/items?limit=0`, {
      status: 400,
    });
    await call("POST", "/api/jobs/{job_id}/cancel", `/api/jobs/${uploadJob.job_id}/cancel`, {
      status: 409,
    });
    // 上传任务唯一的失败项是不支持的格式：不可重试
    expect(uploadJob.retryable).toBe(false);
    await call("POST", "/api/jobs/{job_id}/retry", `/api/jobs/${uploadJob.job_id}/retry`, {
      status: 409,
    });
    // 预置的部分失败任务含可重试的读取错误：重试只重置这些项，之后不再可重试
    const scans = db
      .listJobs(["done"], 100, null, true)
      .items.find((j) => j.subject === "/mnt/nas/pictures/scans");
    if (!scans) throw new Error("seeded partial job missing");
    expect(scans.retryable).toBe(true);
    const retried = (await call(
      "POST",
      "/api/jobs/{job_id}/retry",
      `/api/jobs/${scans.job_id}/retry`,
      {
        status: 200,
      },
    )) as Job;
    // 后端立即开始执行：重试的响应可能已是 running
    expect(["queued", "running"]).toContain(retried.status);
    const afterRetry = await waitForJob(db, scans.job_id);
    expect(afterRetry.progress.failed).toBeGreaterThan(0);
    expect(afterRetry.progress.failed).toBeLessThan(scans.progress.failed);
    expect(afterRetry.retryable).toBe(false);
    await call("POST", "/api/jobs/{job_id}/retry", `/api/jobs/${scans.job_id}/retry`, {
      status: 409,
    });
    await call("POST", "/api/jobs/{job_id}/retry", `/api/jobs/${pathJob.job_id}/retry`, {
      status: db.getJob(pathJob.job_id).retryable ? 200 : 409,
    });
    await waitForJob(db, pathJob.job_id);

    // with_failed_items：只返回有失败项的任务，与 status 取交集
    const withFailed = (await call("GET", "/api/jobs", "/api/jobs?with_failed_items=true", {
      status: 200,
    })) as { items: Job[] };
    expect(withFailed.items.length).toBeGreaterThan(0);
    for (const j of withFailed.items) expect(j.progress.failed).toBeGreaterThan(0);
    const doneWithFailed = (await call(
      "GET",
      "/api/jobs",
      "/api/jobs?status=done&with_failed_items=true",
      { status: 200 },
    )) as { items: Job[] };
    for (const j of doneWithFailed.items) {
      expect(j.status).toBe("done");
      expect(j.progress.failed).toBeGreaterThan(0);
    }
    await call("GET", "/api/jobs", "/api/jobs?with_failed_items=maybe", { status: 400 });

    // 移除单个任务：已结束的（含有失败项的）可以移除；排队中的 409；不存在的 404
    await call("DELETE", "/api/jobs/{job_id}", `/api/jobs/${uploadJob.job_id}`, { status: 204 });
    await call("GET", "/api/jobs/{job_id}", `/api/jobs/${uploadJob.job_id}`, { status: 404 });
    await call("DELETE", "/api/jobs/{job_id}", `/api/jobs/${uploadJob.job_id}`, { status: 404 });
    const pending = (await call("POST", "/api/imports/uploads", "/api/imports/uploads", {
      body: { collection_id: null, expected_files: 1 },
      status: 201,
    })) as UploadSession;
    await call("DELETE", "/api/jobs/{job_id}", `/api/jobs/${pending.job.job_id}`, { status: 409 });
    await call("POST", "/api/jobs/{job_id}/cancel", `/api/jobs/${pending.job.job_id}/cancel`, {
      status: 200,
    });
    await call("GET", "/api/jobs/{job_id}", "/api/jobs/01ARZ3NDEKTSV4RRFFQ69G5FAV", {
      status: 404,
    });
    await call("DELETE", "/api/jobs/finished", "/api/jobs/finished", { status: 200 });

    const empty = (await call("POST", "/api/trash/empty", "/api/trash/empty", {
      status: 202,
    })) as Job;
    await waitForJob(db, empty.job_id);

    expect(events.length).toBeGreaterThan(0);
    for (const e of events) {
      const r = validateSchema("Event", JSON.parse(JSON.stringify(e)));
      expect(r.errors, e.type).toBe("");
    }
    const types = new Set(events.map((e) => e.type));
    expect(types).toContain("job.updated");
    expect(types).toContain("assets.changed");
    expect(types).toContain("library.changed");
  });

  it("取消排队中的任务时剩余项记为 skipped", async () => {
    const db = installMockDb({ itemDelayMs: 50 });
    const a = (await call("POST", "/api/imports/paths", "/api/imports/paths", {
      body: { paths: ["/srv/descrit/import/one"] },
      status: 202,
    })) as Job;
    const b = (await call("POST", "/api/imports/paths", "/api/imports/paths", {
      body: { paths: ["/srv/descrit/import/two"] },
      status: 202,
    })) as Job;
    const cancelled = (await call(
      "POST",
      "/api/jobs/{job_id}/cancel",
      `/api/jobs/${b.job_id}/cancel`,
      {
        status: 200,
      },
    )) as Job;
    expect(cancelled.status).toBe("cancelled");
    expect(cancelled.progress.skipped).toBe(cancelled.progress.total);
    await call("POST", "/api/jobs/{job_id}/cancel", `/api/jobs/${a.job_id}/cancel`, {
      status: 200,
    });
    const done = await waitForJob(db, a.job_id);
    expect(done.status).toBe("cancelled");
  });

  it("媒体", async () => {
    const db = installMockDb();
    const id = db.assetAt(0)?.asset_id ?? "";
    const res = await fetch(`${BASE}/media/thumbs/${id}?size=512`);
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toBe("image/jpeg");
    await call("GET", "/media/thumbs/{asset_id}", `/media/thumbs/${id}?size=100`, { status: 400 });
    await call("GET", "/media/thumbs/{asset_id}", `/media/thumbs/${"f".repeat(64)}`, {
      status: 404,
    });
    const orig = await fetch(`${BASE}/media/originals/${id}`);
    expect(orig.status).toBe(200);
  });

  it("10 万条资源的游标分页", () => {
    const started = performance.now();
    const db = installMockDb({ assetCount: 100_000, seedCollections: false, seedJobs: false });
    let page = db.queryAssets({ filter: {}, limit: 500 });
    expect(page.total).toBe(100_000 - 58);
    let pages = 1;
    while (page.next_cursor && pages < 5) {
      page = db.queryAssets({ filter: {}, limit: 500, cursor: page.next_cursor });
      pages += 1;
    }
    expect(page.items).toHaveLength(500);
    const r = validateResponse("POST", "/api/assets/query", 200, JSON.parse(JSON.stringify(page)));
    expect(r.errors).toBe("");
    expect(performance.now() - started).toBeLessThan(10_000);
  });
});
