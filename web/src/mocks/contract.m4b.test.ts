// mock 后端的 M4b 接口符合契约：提示词预设（用途、列表、新建、保存新版本 201 / 200、改名、删除、内置预设只读、
// 400、404、409）、运行标注时引用提示词（400 的 details.path、prompt_not_found 不可重试）、nl 提议的 prompt、
// 调用记录（任务项各步的 current / superseded / none、资源的记录、完整的记录、重新生成的图像与它的响应头）。
// 每个 JSON 响应（含错误响应）都经 HTTP 请求并用 contracts/openapi.yaml 的 schema 校验；推送的事件另外按 schema 校验。
import { describe, expect, it } from "vitest";
import type {
  ApiEvent,
  CallRecord,
  CallSummaryList,
  Job,
  JobItemCallList,
  JobItemPage,
  NlProposal,
  PromptPreset,
  PromptPresetList,
  ProposalList,
} from "../api/types";
import { validateResponse, validateSchema } from "../test/contract";
import type { MockDb } from "./db";
import { installMockDb } from "./node";

const BASE = "http://localhost:3000";
const BUILTIN = "builtin:acquire.description";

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
  expect(res.status, `${method} ${path} ${JSON.stringify(data)}`).toBe(init.status);
  const result = validateResponse(method, template, res.status, data);
  expect(result.errors, `${method} ${path} → ${res.status}`).toBe("");
  return data;
}

function open() {
  const db = installMockDb({
    seedRemote: true,
    seedJobs: false,
    seedCollections: false,
    remoteDelayMs: 1,
    itemDelayMs: 1,
  });
  const events: ApiEvent[] = [];
  db.subscribe((e) => events.push(e));
  return { db, events };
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

const P = "/api/prompts/{preset_id}";
const V = "/api/prompts/{preset_id}/versions";
const enc = encodeURIComponent;

describe("mock 后端 M4b 符合契约 · 提示词预设", () => {
  it("用途、列表、新建、保存新版本、改名、删除；内置预设只读；400、404、409；prompts.changed", async () => {
    const { events } = open();
    await call("GET", "/api/prompts/purposes", "/api/prompts/purposes", { status: 200 });
    const list = (await call("GET", "/api/prompts", "/api/prompts", {
      status: 200,
    })) as PromptPresetList;
    expect(list.items[0]?.preset_id).toBe(BUILTIN);
    await call("GET", "/api/prompts", "/api/prompts?purpose=acquire.description", { status: 200 });
    await call("GET", "/api/prompts", "/api/prompts?purpose=nope", { status: 400 });
    await call("GET", P, `/api/prompts/${enc(BUILTIN)}`, { status: 200 });
    await call("GET", P, "/api/prompts/01JZZZZZZZZZZZZZZZZZZZZZZZ", { status: 404 });

    const created = (await call("POST", "/api/prompts", "/api/prompts", {
      body: { purpose: "acquire.description", name: " 简短 ", body: "Describe the image.\r\n" },
      status: 201,
    })) as PromptPreset;
    // 名称与正文规范化：去掉首尾空白，CRLF 换成 LF
    expect(created.name).toBe("简短");
    expect(created.versions[0]?.body).toBe("Describe the image.");
    const id = created.preset_id;
    // 409：名称与已有的预设（含内置预设的名称）相同
    for (const name of ["简短", "默认"]) {
      await call("POST", "/api/prompts", "/api/prompts", {
        body: { purpose: "acquire.description", name, body: "x" },
        status: 409,
      });
    }
    // 400：正文为空、超过上限、含控制字符；未知字段；未知用途
    for (const body of [
      { purpose: "acquire.description", name: "a", body: "   " },
      { purpose: "acquire.description", name: "a", body: "x".repeat(8001) },
      { purpose: "acquire.description", name: "a", body: "a\u0007b" },
      { purpose: "acquire.description", name: "a", body: "x", extra: 1 },
      { purpose: "nope", name: "a", body: "x" },
    ]) {
      await call("POST", "/api/prompts", "/api/prompts", { body, status: 400 });
    }
    // 正文与最新版本相同：200，不产生新版本；不同：201
    const same = (await call("POST", V, `/api/prompts/${id}/versions`, {
      body: { body: "Describe the image." },
      status: 200,
    })) as PromptPreset;
    expect(same.versions.length).toBe(1);
    const v2 = (await call("POST", V, `/api/prompts/${id}/versions`, {
      body: { body: "Describe the image in detail." },
      status: 201,
    })) as PromptPreset;
    expect(v2.versions.map((v) => v.version)).toEqual([2, 1]);
    await call("PATCH", P, `/api/prompts/${id}`, { body: { name: "简短二" }, status: 200 });
    await call("PATCH", P, `/api/prompts/${id}`, { body: { name: "详细描述" }, status: 409 });
    await call("PATCH", P, `/api/prompts/${id}`, { body: { name: "" }, status: 400 });
    // 内置预设：保存、改名与删除都是 409
    await call("POST", V, `/api/prompts/${enc(BUILTIN)}/versions`, {
      body: { body: "x" },
      status: 409,
    });
    await call("PATCH", P, `/api/prompts/${enc(BUILTIN)}`, { body: { name: "x" }, status: 409 });
    await call("DELETE", P, `/api/prompts/${enc(BUILTIN)}`, { status: 409 });
    await call("DELETE", P, `/api/prompts/${id}`, { status: 204 });
    await call("DELETE", P, `/api/prompts/${id}`, { status: 404 });
    await call("POST", V, `/api/prompts/${id}/versions`, { body: { body: "x" }, status: 404 });

    for (const e of events) expect(validateSchema("Event", e).errors, e.type).toBe("");
    expect(events.filter((e) => e.type === "prompts.changed").length).toBeGreaterThanOrEqual(4);
  });
});

describe("mock 后端 M4b 符合契约 · 标注引用提示词与调用记录", () => {
  const DESCRIPTION = {
    type: "description",
    provider: "llm:vlm-local/vision-7b",
    references: { character: true, localizable: true, other_general: true, regions: true },
    max_reference_terms: 48,
  };
  const REGION_RUN = {
    type: "region",
    provider: "region:locate-local",
    queries: { localizable_terms: true, custom: ["neon sign"], fixed: ["watermark"] },
    max_boxes_per_query: 4,
  };

  it("prompt 的 400；nl 提议的 prompt；任务项与资源的调用记录；完整的记录与图像；被覆盖；预设删除之后", async () => {
    const { db } = open();
    const ids = db
      .queryAssets({ filter: { status: "active" }, limit: 4 })
      .items.map((a) => a.asset_id);
    const selection = { kind: "ids", ids };
    const user = (
      (await call("GET", "/api/prompts", "/api/prompts", { status: 200 })) as PromptPresetList
    ).items.find((p) => !p.builtin);
    if (!user) throw new Error("no seeded preset");

    // 400：预设不存在、版本不存在、格式不对；details.path 指向这个 run 的 prompt
    for (const prompt of [
      { preset: "01JZZZZZZZZZZZZZZZZZZZZZZZ", version: null },
      { preset: user.preset_id, version: 99 },
      { preset: "nope" },
    ]) {
      const err = (await call("POST", "/api/annotate", "/api/annotate", {
        body: { selection, runs: [REGION_RUN, { ...DESCRIPTION, prompt }] },
        status: 400,
      })) as { error: { details?: { path?: string } } };
      expect(err.error.details?.path).toBe("runs[1].prompt");
    }

    const job = (await call("POST", "/api/annotate", "/api/annotate", {
      body: {
        selection,
        runs: [REGION_RUN, { ...DESCRIPTION, prompt: { preset: user.preset_id, version: 2 } }],
      },
      status: 202,
    })) as Job;
    expect((await waitForJob(db, job.job_id)).status).toBe("done");

    // 任务项各步：current
    const asset = ids[0] as string;
    const steps = (await call(
      "GET",
      "/api/jobs/{job_id}/items/{item_key}/calls",
      `/api/jobs/${job.job_id}/items/${asset}/calls`,
      { status: 200 },
    )) as JobItemCallList;
    expect(steps.items.map((x) => [x.step, x.state])).toEqual([
      ["region", "current"],
      ["description", "current"],
    ]);
    await call(
      "GET",
      "/api/jobs/{job_id}/items/{item_key}/calls",
      `/api/jobs/${job.job_id}/items/missing/calls`,
      { status: 404 },
    );

    // 资源的记录与完整的记录：prompt 为所用的预设与版本，system 消息的前 body_length 个码元是正文
    const summaries = (await call(
      "GET",
      "/api/assets/{asset_id}/calls",
      `/api/assets/${asset}/calls`,
      { status: 200 },
    )) as CallSummaryList;
    const desc = summaries.items.find((x) => x.step === "description");
    if (!desc) throw new Error("no description call");
    const record = (await call("GET", "/api/calls/{call_id}", `/api/calls/${desc.call_id}`, {
      status: 200,
    })) as CallRecord;
    expect(record.prompt).toMatchObject({ preset: user.preset_id, version: 2, name: user.name });
    const req = JSON.parse(record.attempts[0]?.request.body ?? "{}");
    const system: string = req.messages[0].content;
    const v2 = db.prompts.get(user.preset_id).versions.find((v) => v.version === 2);
    expect(system.slice(0, record.prompt?.body_length)).toBe(v2?.body);
    expect(JSON.stringify(req)).toContain('{"$image":0}');
    await call("GET", "/api/calls/{call_id}", "/api/calls/01JZZZZZZZZZZZZZZZZZZZZZZZ", {
      status: 404,
    });

    // 重新生成的图像：JPEG，带比对结果，不缓存
    const img = await fetch(`${BASE}/api/calls/${desc.call_id}/images/0`);
    expect(img.status).toBe(200);
    expect(img.headers.get("content-type")).toBe("image/jpeg");
    expect(["match", "mismatch"]).toContain(img.headers.get("X-Descrit-Image-Match"));
    expect(img.headers.get("Cache-Control")).toBe("no-store");
    await call(
      "GET",
      "/api/calls/{call_id}/images/{index}",
      `/api/calls/${desc.call_id}/images/5`,
      {
        status: 404,
      },
    );

    // nl 提议记下所用的提示词
    const proposals = (await call(
      "GET",
      "/api/assets/{asset_id}/proposals",
      `/api/assets/${asset}/proposals?status=pending&status=applied`,
      { status: 200 },
    )) as ProposalList;
    const nl = proposals.items.find(
      (p): p is NlProposal => p.kind === "nl" && desc.proposal_ids.includes(p.proposal_id),
    );
    expect(nl?.prompt).toMatchObject({ preset: user.preset_id, version: 2, name: user.name });

    // 改名：记录中的名称为读取时的名称
    await call("PATCH", P, `/api/prompts/${user.preset_id}`, {
      body: { name: "改过的名称" },
      status: 200,
    });
    const renamed = (await call("GET", "/api/calls/{call_id}", `/api/calls/${desc.call_id}`, {
      status: 200,
    })) as CallRecord;
    expect(renamed.prompt?.name).toBe("改过的名称");

    // 之后的任务再运行描述：前一个任务的这一步被覆盖；区域定位没有再运行，仍是 current
    const later = (await call("POST", "/api/annotate", "/api/annotate", {
      body: { selection: { kind: "ids", ids: [asset] }, runs: [DESCRIPTION] },
      status: 202,
    })) as Job;
    await waitForJob(db, later.job_id);
    const after = (await call(
      "GET",
      "/api/jobs/{job_id}/items/{item_key}/calls",
      `/api/jobs/${job.job_id}/items/${asset}/calls`,
      { status: 200 },
    )) as JobItemCallList;
    expect(after.items).toEqual([
      expect.objectContaining({ step: "region", state: "current" }),
      { step: "description", state: "superseded", call: null, superseded_by: later.job_id },
    ]);

    // 预设被删除：提议与记录中的名称为 null，版本与哈希不变
    await call("DELETE", P, `/api/prompts/${user.preset_id}`, { status: 204 });
    const other = ids[1] as string;
    const otherDesc = (
      (await call("GET", "/api/assets/{asset_id}/calls", `/api/assets/${other}/calls`, {
        status: 200,
      })) as CallSummaryList
    ).items.find((x) => x.step === "description");
    if (!otherDesc) throw new Error("no description call");
    const p2 = (await call(
      "GET",
      "/api/assets/{asset_id}/proposals",
      `/api/assets/${other}/proposals?status=pending&status=applied`,
      { status: 200 },
    )) as ProposalList;
    const nl2 = p2.items.find(
      (p): p is NlProposal => p.kind === "nl" && otherDesc.proposal_ids.includes(p.proposal_id),
    );
    expect(nl2?.prompt).toMatchObject({ preset: user.preset_id, version: 2, name: null });
    const gone = (await call("GET", "/api/calls/{call_id}", `/api/calls/${otherDesc.call_id}`, {
      status: 200,
    })) as CallRecord;
    expect(gone.prompt).toMatchObject({
      preset: user.preset_id,
      version: 2,
      name: null,
      sha256: record.prompt?.sha256,
    });
  });

  it("立即熔断：项保持 pending、没有 error，记录带这一步的错误；预设已被删除（prompt_not_found）时不写记录也不替换；失败的项写入调用记录", async () => {
    const { db } = open();
    const ids = db
      .queryAssets({ filter: { status: "active" }, limit: 2 })
      .items.map((a) => a.asset_id);
    const created = (await call("POST", "/api/prompts", "/api/prompts", {
      body: { purpose: "acquire.description", name: "临时", body: "Describe it." },
      status: 201,
    })) as PromptPreset;
    // 先让任务整体失败（可以重试），删除预设之后再重试
    db.setAnnotateFailure({ code: "llm_unavailable", scope: "job" });
    const job = (await call("POST", "/api/annotate", "/api/annotate", {
      body: {
        selection: { kind: "ids", ids },
        runs: [{ ...DESCRIPTION, prompt: { preset: created.preset_id, version: null } }],
      },
      status: 202,
    })) as Job;
    expect((await waitForJob(db, job.job_id)).retryable).toBe(true);
    db.setAnnotateFailure(null);
    const pending = (await call(
      "GET",
      "/api/jobs/{job_id}/items",
      `/api/jobs/${job.job_id}/items`,
      { status: 200 },
    )) as JobItemPage;
    expect(pending.items.map((it) => [it.status, it.error])).toEqual([
      ["pending", null],
      ["pending", null],
    ]);
    // 熔断发生在第一项的请求上
    const first = pending.items[0]?.item_key;
    const second = pending.items[1]?.asset_id;
    const tripped = (await call(
      "GET",
      "/api/jobs/{job_id}/items/{item_key}/calls",
      `/api/jobs/${job.job_id}/items/${first}/calls`,
      { status: 200 },
    )) as JobItemCallList;
    expect(tripped.items).toEqual([
      expect.objectContaining({
        step: "description",
        state: "current",
        call: expect.objectContaining({
          outcome: "failed",
          error: expect.objectContaining({ code: "llm_unavailable" }),
        }),
      }),
    ]);
    const trippedCall = tripped.items[0]?.call?.call_id;
    await call("DELETE", P, `/api/prompts/${created.preset_id}`, { status: 204 });
    await call("POST", "/api/jobs/{job_id}/retry", `/api/jobs/${job.job_id}/retry`, {
      status: 200,
    });
    const failed = await waitForJob(db, job.job_id);
    expect(failed.status).toBe("failed");
    expect(failed.error?.code).toBe("prompt_not_found");
    expect(failed.retryable).toBe(false);
    await call("POST", "/api/jobs/{job_id}/retry", `/api/jobs/${job.job_id}/retry`, {
      status: 409,
    });
    // 一个请求都没有发出：记录不变
    const kept = (await call(
      "GET",
      "/api/jobs/{job_id}/items/{item_key}/calls",
      `/api/jobs/${job.job_id}/items/${first}/calls`,
      { status: 200 },
    )) as JobItemCallList;
    expect(kept.items[0]?.call?.call_id).toBe(trippedCall);
    expect(
      (
        (await call("GET", "/api/assets/{asset_id}/calls", `/api/assets/${second}/calls`, {
          status: 200,
        })) as CallSummaryList
      ).items,
    ).toEqual([]);

    // 逐项失败：区域定位成功（没有写入提议），描述失败
    db.setAnnotateFailure({ code: "provider_output_invalid", scope: "items" });
    const items = (await call("POST", "/api/annotate", "/api/annotate", {
      body: { selection: { kind: "ids", ids }, runs: [REGION_RUN, DESCRIPTION] },
      status: 202,
    })) as Job;
    await waitForJob(db, items.job_id);
    db.setAnnotateFailure(null);
    const steps = (await call(
      "GET",
      "/api/jobs/{job_id}/items/{item_key}/calls",
      `/api/jobs/${items.job_id}/items/${ids[0]}/calls`,
      { status: 200 },
    )) as JobItemCallList;
    expect(steps.items.map((x) => [x.step, x.state, x.call?.outcome])).toEqual([
      ["region", "current", "ok"],
      ["description", "current", "failed"],
    ]);
    expect(steps.items[0]?.call?.proposal_ids).toEqual([]);
    const failedCall = (await call(
      "GET",
      "/api/calls/{call_id}",
      `/api/calls/${steps.items[1]?.call?.call_id}`,
      { status: 200 },
    )) as CallRecord;
    expect(failedCall.error?.code).toBe("provider_output_invalid");
    expect(failedCall.attempts.map((a) => a.kind)).toContain("repair");
  });

  it("superseded 按写入顺序：较早的任务重试后替换了较新任务的记录；没有尝试的记录不写入", async () => {
    const { db } = open();
    const asset = db.queryAssets({ filter: { status: "active" }, limit: 1 }).items[0]
      ?.asset_id as string;
    const selection = { kind: "ids", ids: [asset] };
    const steps = async (jobId: string) =>
      (
        (await call(
          "GET",
          "/api/jobs/{job_id}/items/{item_key}/calls",
          `/api/jobs/${jobId}/items/${asset}/calls`,
          { status: 200 },
        )) as JobItemCallList
      ).items;
    db.setAnnotateFailure({ code: "llm_unavailable", scope: "items" });
    const older = (await call("POST", "/api/annotate", "/api/annotate", {
      body: { selection, runs: [DESCRIPTION] },
      status: 202,
    })) as Job;
    await waitForJob(db, older.job_id);
    db.setAnnotateFailure(null);
    const newer = (await call("POST", "/api/annotate", "/api/annotate", {
      body: { selection, runs: [DESCRIPTION] },
      status: 202,
    })) as Job;
    await waitForJob(db, newer.job_id);
    expect(await steps(older.job_id)).toEqual([
      { step: "description", state: "superseded", call: null, superseded_by: newer.job_id },
    ]);

    // 较早的任务重试：它的记录替换了较新任务的记录
    await call("POST", "/api/jobs/{job_id}/retry", `/api/jobs/${older.job_id}/retry`, {
      status: 200,
    });
    await waitForJob(db, older.job_id);
    expect(await steps(older.job_id)).toEqual([
      expect.objectContaining({ step: "description", state: "current" }),
    ]);
    expect(await steps(newer.job_id)).toEqual([
      { step: "description", state: "superseded", call: null, superseded_by: older.job_id },
    ]);

    // 没有尝试的记录（一个请求都没有发出）不写入，也不替换
    const current = (await steps(older.job_id))[0]?.call?.call_id;
    const empty = db.getCall(current as string);
    db.calls.put({
      ...empty,
      call_id: "01JCA770000000000000000009",
      job_id: newer.job_id,
      attempts: [],
      attempt_count: 0,
    });
    expect((await steps(older.job_id))[0]?.call?.call_id).toBe(current);
    expect((await steps(newer.job_id))[0]?.superseded_by).toBe(older.job_id);
  });
});
