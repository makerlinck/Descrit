// mock 后端的 M4 接口符合契约：LLM 提供方（列出模型、测试、新建与修改、删除）、区域提供方、凭据、
// 标注提供方列表、含远程 run 的标注（202、409、400，任务与任务项，整体失败与逐项失败）、nl / items 提议与
// LLM 的分歧、拒绝、提交时的 accept、门槛与自动填充设置、词条的可定位（筛选与人工设置）。
// 每个响应（含错误响应）都经 HTTP 请求并用 contracts/openapi.yaml 的 schema 校验；推送的事件另外按 schema 校验。
// 凭据的明文不出现在任何响应与事件中。
import { describe, expect, it } from "vitest";
import type {
  AnnotatorList,
  ApiEvent,
  Baseline,
  Job,
  JobItemPage,
  LlmProviderList,
  NlProposal,
  ProposalList,
  TermPage,
} from "../api/types";
import { validateResponse, validateSchema } from "../test/contract";
import type { MockDb } from "./db";
import { installMockDb } from "./node";

const BASE = "http://localhost:3000";
const SECRET = "plain-secret-value-0123";

/** 全部响应体（JSON 文本），用于检查明文 */
const seen: string[] = [];

async function call(
  method: string,
  template: string,
  path: string,
  init: { body?: unknown; status: number },
): Promise<unknown> {
  const headers: Record<string, string> = {};
  let body: string | undefined;
  if (init.body !== undefined) {
    headers["Content-Type"] = "application/json";
    body = typeof init.body === "string" ? init.body : JSON.stringify(init.body);
  }
  const res = await fetch(`${BASE}${path}`, { method, headers, body });
  const type = res.headers.get("content-type") ?? "";
  const data = type.includes("application/json") ? await res.json() : null;
  seen.push(JSON.stringify(data));
  expect(res.status, `${method} ${path} ${JSON.stringify(data)}`).toBe(init.status);
  const result = validateResponse(method, template, res.status, data);
  expect(result.errors, `${method} ${path} → ${res.status}`).toBe("");
  return data;
}

function recordEvents(db: MockDb): ApiEvent[] {
  const events: ApiEvent[] = [];
  db.subscribe((e) => events.push(e));
  return events;
}

async function waitForJob(db: MockDb, jobId: string): Promise<Job> {
  for (let i = 0; i < 4000; i++) {
    const status = db.getJob(jobId).status;
    if (status === "done" || status === "failed" || status === "cancelled") {
      return (await call("GET", "/api/jobs/{job_id}", `/api/jobs/${jobId}`, {
        status: 200,
      })) as Job;
    }
    await new Promise((r) => setTimeout(r, 5));
  }
  throw new Error("job did not finish");
}

function open() {
  seen.length = 0;
  const db = installMockDb({
    seedRemote: true,
    seedJobs: false,
    seedCollections: false,
    remoteDelayMs: 1,
    itemDelayMs: 1,
  });
  return { db, events: recordEvents(db) };
}

function expectEvents(events: readonly ApiEvent[], types: readonly ApiEvent["type"][]) {
  for (const e of events) expect(validateSchema("Event", e).errors, e.type).toBe("");
  const got = new Set(events.map((e) => e.type));
  for (const type of types) expect(got.has(type), type).toBe(true);
  expect(JSON.stringify(events)).not.toContain(SECRET);
}

const LLM = "/api/llm/providers/{name}";
const REGION = "/api/region/providers/{name}";
const CRED = "/api/credentials/{name}";

describe("mock 后端 M4 符合契约 · 远程提供方与凭据", () => {
  it("LLM 提供方：列表、列出模型（成功与各类失败）、测试、新建与修改、400、409、删除", async () => {
    const { events } = open();
    const list = (await call("GET", "/api/llm/providers", "/api/llm/providers", {
      status: 200,
    })) as LlmProviderList;
    expect(list.items.length).toBeGreaterThan(0);
    const models = "/api/llm/providers/models";
    for (const base_url of [
      "http://127.0.0.1:11434/v1",
      "http://127.0.0.1:8080/v1",
      "http://unreachable.example.net/v1",
      "http://slow.example.net/v1",
      "https://hub.example.net/v1",
    ]) {
      await call("POST", models, models, { body: { protocol: "openai", base_url }, status: 200 });
    }
    await call("POST", models, models, {
      body: { protocol: "openai", base_url: "https://hub.example.net/v1", credential: "nope" },
      status: 200,
    });
    await call("POST", models, models, {
      body: { protocol: "openai", base_url: "ftp://x" },
      status: 400,
    });
    const test = "/api/llm/providers/test";
    const endpoint = { protocol: "openai", base_url: "http://127.0.0.1:11434/v1" };
    for (const model of ["qwen2.5vl:7b", "llama3-chat", "vision-nojson", "vision-refuse"]) {
      await call("POST", test, test, { body: { endpoint, model: { model } }, status: 200 });
    }
    await call("POST", test, test, { body: { endpoint, model: { model: "" } }, status: 400 });

    const provider = {
      protocol: "openai",
      base_url: "http://127.0.0.1:9000/v1",
      credential: null,
      concurrency: 2,
      timeout_seconds: 60,
      models: [{ model: "Vision-X" }, { model: "vision-y", json_mode: "json_object" }],
    };
    await call("PUT", LLM, "/api/llm/providers/newp", { body: provider, status: 201 });
    await call("PUT", LLM, "/api/llm/providers/newp", {
      body: { ...provider, concurrency: 3 },
      status: 200,
    });
    await call("PUT", LLM, "/api/llm/providers/models", { body: provider, status: 400 });
    await call("PUT", LLM, "/api/llm/providers/Bad_Name", { body: provider, status: 400 });
    await call("PUT", LLM, "/api/llm/providers/newp", {
      body: { ...provider, base_url: "http://169.254.169.254/v1" },
      status: 400,
    });
    // 被自动填充引用的模型不能移除，提供方不能删除
    await call("PATCH", "/api/settings", "/api/settings", {
      body: { autofill: { nl: "llm:newp/vision-x" } },
      status: 200,
    });
    await call("PUT", LLM, "/api/llm/providers/newp", {
      body: { ...provider, models: [{ model: "vision-y" }] },
      status: 409,
    });
    await call("DELETE", LLM, "/api/llm/providers/newp", { status: 409 });
    await call("PATCH", "/api/settings", "/api/settings", {
      body: { autofill: { nl: null } },
      status: 200,
    });
    await call("DELETE", LLM, "/api/llm/providers/newp", { status: 204 });
    await call("DELETE", LLM, "/api/llm/providers/newp", { status: 404 });
    expectEvents(events, ["llm_providers.changed", "settings.changed"]);
  });

  it("区域提供方：列表、测试（成功与失败）、新建与修改、400、409、删除", async () => {
    const { events } = open();
    await call("GET", "/api/region/providers", "/api/region/providers", { status: 200 });
    const test = "/api/region/providers/test";
    for (const base_url of [
      "http://127.0.0.1:8100",
      "http://unreachable.example.net",
      "http://legacy.example.net",
    ]) {
      await call("POST", test, test, { body: { base_url }, status: 200 });
    }
    await call("POST", test, test, { body: { base_url: "nope" }, status: 400 });
    const provider = {
      base_url: "http://127.0.0.1:8100",
      credential: null,
      concurrency: 2,
      timeout_seconds: 30,
      max_image_edge: 1024,
    };
    await call("PUT", REGION, "/api/region/providers/loc2", { body: provider, status: 201 });
    await call("PUT", REGION, "/api/region/providers/loc2", {
      body: { ...provider, concurrency: 4 },
      status: 200,
    });
    await call("PUT", REGION, "/api/region/providers/test", { body: provider, status: 400 });
    await call("PATCH", "/api/settings", "/api/settings", {
      body: { autofill: { items: "region:loc2" } },
      status: 200,
    });
    await call("DELETE", REGION, "/api/region/providers/loc2", { status: 409 });
    await call("PATCH", "/api/settings", "/api/settings", {
      body: { autofill: { items: null } },
      status: 200,
    });
    await call("DELETE", REGION, "/api/region/providers/loc2", { status: 204 });
    await call("DELETE", REGION, "/api/region/providers/loc2", { status: 404 });
    expectEvents(events, ["region_providers.changed", "settings.changed"]);
  });

  it("凭据：列表、新建与替换、400、被引用时 409、删除；明文不出现在任何响应与事件中", async () => {
    const { events } = open();
    await call("GET", "/api/credentials", "/api/credentials", { status: 200 });
    await call("PUT", CRED, "/api/credentials/new-key", {
      body: { secret: SECRET },
      status: 201,
    });
    await call("PUT", CRED, "/api/credentials/new-key", {
      body: { secret: `${SECRET}-2` },
      status: 200,
    });
    await call("PUT", CRED, "/api/credentials/new-key", { body: { secret: "" }, status: 400 });
    await call("PUT", CRED, "/api/credentials/Bad", { body: { secret: SECRET }, status: 400 });
    // 引用它的提供方
    await call("PUT", REGION, "/api/region/providers/uses-key", {
      body: { base_url: "http://127.0.0.1:8100", credential: "new-key" },
      status: 201,
    });
    await call("GET", "/api/credentials", "/api/credentials", { status: 200 });
    await call("DELETE", CRED, "/api/credentials/new-key", { status: 409 });
    await call("DELETE", REGION, "/api/region/providers/uses-key", { status: 204 });
    await call("DELETE", CRED, "/api/credentials/new-key", { status: 204 });
    await call("DELETE", CRED, "/api/credentials/new-key", { status: 404 });
    expect(seen.join("\n")).not.toContain(SECRET);
    expectEvents(events, ["credentials.changed", "region_providers.changed"]);
  });
});

describe("mock 后端 M4 符合契约 · 标注与提议", () => {
  const DESCRIPTION = {
    type: "description",
    provider: "llm:vlm-local/vision-7b",
    references: { character: true, localizable: true, other_general: true, regions: true },
    max_reference_terms: 48,
  };
  const REGION_RUN = {
    type: "region",
    provider: "region:locate-local",
    queries: { localizable_terms: true, custom: ["neon sign"], fixed: ["watermark", "text"] },
    max_boxes_per_query: 4,
  };

  it("标注提供方；含远程 run 的标注：202、409、400；任务与任务项；nl / items / 分歧提议；拒绝与 accept", async () => {
    const { db, events } = open();
    const annotators = (await call("GET", "/api/annotators", "/api/annotators", {
      status: 200,
    })) as AnnotatorList;
    expect(annotators.items.some((a) => a.provider.startsWith("llm:"))).toBe(true);
    expect(annotators.items.some((a) => a.provider.startsWith("region:"))).toBe(true);
    const ids = db
      .queryAssets({ filter: { status: "active" }, limit: 6 })
      .items.map((a) => a.asset_id);
    const selection = { kind: "ids", ids };

    // 409：凭据缺失、提供方不存在
    await call("POST", "/api/annotate", "/api/annotate", {
      body: { selection, runs: [{ ...DESCRIPTION, provider: "llm:lab-remote/lab-vision" }] },
      status: 409,
    });
    await call("POST", "/api/annotate", "/api/annotate", {
      body: { selection, runs: [{ ...REGION_RUN, provider: "region:missing" }] },
      status: 409,
    });
    // 400：同类 run 重复、没有 run、参数越界
    await call("POST", "/api/annotate", "/api/annotate", {
      body: { selection, runs: [DESCRIPTION, DESCRIPTION] },
      status: 400,
    });
    await call("POST", "/api/annotate", "/api/annotate", {
      body: { selection, runs: [] },
      status: 400,
    });
    await call("POST", "/api/annotate", "/api/annotate", {
      body: { selection, runs: [{ ...REGION_RUN, max_boxes_per_query: 0 }] },
      status: 400,
    });

    const job = (await call("POST", "/api/annotate", "/api/annotate", {
      body: { selection, runs: [REGION_RUN, DESCRIPTION] },
      status: 202,
    })) as Job;
    const done = await waitForJob(db, job.job_id);
    expect(done.status).toBe("done");
    await call("GET", "/api/jobs/{job_id}/items", `/api/jobs/${job.job_id}/items`, {
      status: 200,
    });

    const kinds = new Set<string>();
    let nl: NlProposal | null = null;
    let nlAsset = "";
    for (const id of ids) {
      const page = (await call(
        "GET",
        "/api/assets/{asset_id}/proposals",
        `/api/assets/${id}/proposals?status=pending&status=applied`,
        { status: 200 },
      )) as ProposalList;
      for (const p of page.items) {
        kinds.add(p.kind === "tags" && p.provider.startsWith("llm:") ? "disagreement" : p.kind);
        if (p.kind === "nl" && p.status === "pending" && !nl) {
          nl = p;
          nlAsset = id;
        }
      }
    }
    expect([...kinds]).toEqual(expect.arrayContaining(["nl", "items"]));
    if (!nl) throw new Error("no pending nl proposal");

    // 拒绝一个区域条目
    const items = (
      (await call("GET", "/api/assets/{asset_id}/proposals", `/api/assets/${nlAsset}/proposals`, {
        status: 200,
      })) as ProposalList
    ).items.find((p) => p.kind === "items");
    if (items?.kind === "items" && items.entries[0]) {
      await call(
        "POST",
        "/api/proposals/{proposal_id}/reject",
        `/api/proposals/${items.proposal_id}/reject`,
        { body: { keys: [items.entries[0].key] }, status: 200 },
      );
    }

    // 提交时接受 nl：nl 为空时 400；接受之后再编辑也算接受
    const base = (await call(
      "GET",
      "/api/assets/{asset_id}/baseline",
      `/api/assets/${nlAsset}/baseline`,
      {
        status: 200,
      },
    )) as Baseline;
    const entry = nl.entries[0];
    if (!entry) throw new Error("nl entry");
    const accept = [{ proposal_id: nl.proposal_id, keys: [entry.key] }];
    await call("POST", "/api/assets/{asset_id}/baseline", `/api/assets/${nlAsset}/baseline`, {
      body: {
        action: "save_draft",
        expected_revision: base.revision,
        content: { ...base.content, nl: null, nl_links: [] },
        accept,
      },
      status: 400,
    });
    await call("POST", "/api/assets/{asset_id}/baseline", `/api/assets/${nlAsset}/baseline`, {
      body: {
        action: "save_draft",
        expected_revision: base.revision,
        content: { ...base.content, nl: `${entry.nl} Edited.`, nl_links: [] },
        accept,
      },
      status: 200,
    });
    const after = (await call(
      "GET",
      "/api/assets/{asset_id}/proposals",
      `/api/assets/${nlAsset}/proposals?status=accepted`,
      { status: 200 },
    )) as ProposalList;
    expect(after.items.some((p) => p.proposal_id === nl?.proposal_id)).toBe(true);
    expectEvents(events, ["job.updated", "proposals.changed", "baseline.changed"]);
  });

  it("远程失败：任务整体失败（llm_unavailable）与逐项失败（provider_output_invalid、region_unavailable、provider_refused）；错误带出错的提供方", async () => {
    const { db, events } = open();
    const ids = db
      .queryAssets({ filter: { status: "active" }, limit: 3 })
      .items.map((a) => a.asset_id);
    const selection = { kind: "ids", ids };
    const cases = [
      { failure: { code: "llm_unavailable", scope: "job" }, runs: [DESCRIPTION], retry: true },
      {
        failure: { code: "provider_output_invalid", scope: "items" },
        runs: [DESCRIPTION],
        retry: true,
      },
      { failure: { code: "region_unavailable", scope: "items" }, runs: [REGION_RUN], retry: true },
      {
        failure: { code: "provider_refused", scope: "items", run: "region" },
        runs: [REGION_RUN, DESCRIPTION],
        retry: false,
      },
    ] as const;
    for (const c of cases) {
      db.setAnnotateFailure(c.failure);
      const job = (await call("POST", "/api/annotate", "/api/annotate", {
        body: { selection, runs: c.runs },
        status: 202,
      })) as Job;
      const done = await waitForJob(db, job.job_id);
      const failing = "run" in c.failure ? REGION_RUN : (c.runs[0] ?? DESCRIPTION);
      if (c.failure.scope === "job") {
        expect(done.status).toBe("failed");
        expect(done.error).toMatchObject({ code: c.failure.code, provider: failing.provider });
      } else {
        expect(done.first_item_error).toMatchObject({
          code: c.failure.code,
          provider: failing.provider,
        });
      }
      expect(done.retryable).toBe(c.retry);
      const page = (await call("GET", "/api/jobs/{job_id}/items", `/api/jobs/${job.job_id}/items`, {
        status: 200,
      })) as JobItemPage;
      expect(page.items.length).toBeGreaterThan(0);
    }
    db.setAnnotateFailure(null);
    expectEvents(events, ["job.updated"]);
  });

  it("设置：门槛与 nl / items 的自动填充来源（200、400）", async () => {
    const { events } = open();
    await call("GET", "/api/settings", "/api/settings", { status: 200 });
    await call("PATCH", "/api/settings", "/api/settings", {
      body: {
        nl_gate: { min_chars: 20, max_unaligned_ratio: 0.3 },
        autofill: { nl: "llm:vlm-local/vision-7b", items: "region:locate-local" },
      },
      status: 200,
    });
    await call("PATCH", "/api/settings", "/api/settings", {
      body: { nl_gate: { max_chars: 10 } },
      status: 400,
    });
    await call("PATCH", "/api/settings", "/api/settings", {
      body: { autofill: { nl: "region:locate-local" } },
      status: 400,
    });
    await call("PATCH", "/api/settings", "/api/settings", {
      body: { nl_gate: { min_reference_coverage: 2 } },
      status: 400,
    });
    expectEvents(events, ["settings.changed"]);
  });
});

describe("mock 后端 M4 符合契约 · 可定位", () => {
  it("按可定位筛选；人工设置与回到默认规则；非法值 400", async () => {
    const { events } = open();
    const page = (await call("GET", "/api/terms", "/api/terms?localizable=true&limit=50", {
      status: 200,
    })) as TermPage;
    expect(page.items.every((x) => x.localizable)).toBe(true);
    const off = (await call("GET", "/api/terms", "/api/terms?localizable=false&limit=50", {
      status: 200,
    })) as TermPage;
    const term = off.items[0];
    if (!term) throw new Error("no term");
    const path = `/api/terms/${term.term_id}`;
    await call("PATCH", "/api/terms/{term_id}", path, { body: { localizable: true }, status: 200 });
    await call("PATCH", "/api/terms/{term_id}", path, { body: { localizable: null }, status: 200 });
    await call("PATCH", "/api/terms/{term_id}", path, {
      body: { localizable: "yes" },
      status: 400,
    });
    expectEvents(events, ["terms.changed"]);
  });
});
