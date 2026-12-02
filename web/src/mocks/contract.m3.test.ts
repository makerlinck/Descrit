// mock 后端的 M3 接口符合契约：编译配置与版本、数据集与成员、目标与漏斗、预览、构建与运行、产物与对比、
// 修补与 patch_stale、导出与 zip。每个响应（含错误响应）都经 HTTP 请求并用 contracts/openapi.yaml 的 schema 校验；
// 新事件、patch_stale 问题与结束的 compile / export 任务另外按 schema 校验。
import { describe, expect, it } from "vitest";
import type {
  ApiEvent,
  Build,
  CompareSummary,
  CompileRun,
  Dataset,
  DatasetFunnel,
  DatasetPage,
  DatasetPreview,
  ExportPage,
  ExportRecord,
  ExportRoots,
  IssuePage,
  Job,
  MemberChangePage,
  OutputChangePage,
  OutputDetail,
  OutputPage,
  Patch,
  PatchPage,
  Profile,
  ProfileConfig,
  ProfileList,
  ProfilePresetList,
  ProfileVersion,
  ProfileVersionPage,
  Target,
} from "../api/types";
import { validateResponse, validateSchema } from "../test/contract";
import type { MockDb } from "./db";
import { installMockDb } from "./node";
import { ref } from "./profileConfig";

const BASE = "http://localhost:3000";
const NO_ULID = "01HZZZZZZZZZZZZZZZZZZZZZZZ";
const NO_ASSET = "f".repeat(64);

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

async function waitForJob(db: MockDb, jobId: string): Promise<Job> {
  for (let i = 0; i < 2000; i++) {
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

async function waitBuild(db: MockDb, b: Build): Promise<Build> {
  for (const r of b.runs) {
    const job = await waitForJob(db, r.job_id ?? "");
    expect(job.kind).toBe("compile");
    expect(validateSchema("Job", job).errors).toBe("");
  }
  return (await call("GET", "/api/builds/{build_id}", `/api/builds/${b.build_id}`, {
    status: 200,
  })) as Build;
}

function recordEvents(db: MockDb): ApiEvent[] {
  const events: ApiEvent[] = [];
  db.subscribe((e) => events.push(e));
  return events;
}

/** booru 预设的 profile、verified 资源的数据集与一个 booru 目标 */
async function setup(_db: MockDb) {
  const presets = (await call("GET", "/api/profiles/presets", "/api/profiles/presets", {
    status: 200,
  })) as ProfilePresetList;
  const booru = presets.items.find((p) => p.preset_id === "booru_tags");
  if (!booru) throw new Error("preset");
  const profile = (await call("POST", "/api/profiles", "/api/profiles", {
    body: { name: booru.name, config: booru.config },
    status: 201,
  })) as Profile;
  const dataset = (await call("POST", "/api/datasets", "/api/datasets", {
    body: {
      name: "雨夜",
      description: null,
      selection: { kind: "filter", filter: { review_states: ["verified"] } },
    },
    status: 201,
  })) as Dataset;
  const target = (await call(
    "POST",
    "/api/datasets/{dataset_id}/targets",
    `/api/datasets/${dataset.dataset_id}/targets`,
    { body: { name: "booru", profile_id: profile.profile_id }, status: 201 },
  )) as Target;
  return { profile, dataset, target };
}

async function build(db: MockDb, datasetId: string, body: Record<string, unknown> = {}) {
  const b = (await call(
    "POST",
    "/api/datasets/{dataset_id}/builds",
    `/api/datasets/${datasetId}/builds`,
    { body, status: 201 },
  )) as Build;
  return waitBuild(db, b);
}

function verifyEdit(db: MockDb, assetId: string, tags: string[]) {
  const base = db.getBaseline(assetId);
  const items = base.content.items.map((it) => ({
    ...it,
    terms: it.terms.filter((t) => tags.includes(t)),
  }));
  db.commitBaseline(assetId, {
    action: "verify",
    expected_revision: base.revision,
    content: { ...base.content, tags, items, nl_links: [] },
  });
}

describe("mock 后端 M3 符合契约 · 编译配置", () => {
  it("profile：新建补全默认值、列表、详情、改名、版本（相同配置 200、冲突 409）、删除", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const events = recordEvents(db);
    const P = "/api/profiles";
    const minimal = {
      schema: "descrit.profile.v1",
      admission: { review_states: ["verified"] },
      render: { format: "tags" },
    };
    const p = (await call("POST", P, P, {
      body: { name: "  最小  ", config: minimal },
      status: 201,
    })) as Profile;
    expect(p.name).toBe("最小");
    expect(p.current_version).toBe(1);
    expect(p.config).toEqual({
      schema: "descrit.profile.v1",
      params: {},
      admission: { review_states: ["verified"], ratings: null, require: [] },
      delete: [],
      insert: [],
      render: {
        format: "tags",
        target_vocabulary: null,
        tag_order: "baseline",
        shuffle_seed: null,
        underscore: "keep",
        escape_parens: false,
        separator: ", ",
      },
    });
    await call("POST", P, P, { body: { name: "最小", config: minimal }, status: 409 });
    await call("POST", P, P, {
      body: { name: "x", config: { ...minimal, nl_deletion: {} } },
      status: 400,
    });
    const list = (await call("GET", P, P, { status: 200 })) as ProfileList;
    expect(list.items.map((x) => x.name)).toEqual(["最小"]);
    const D = "/api/profiles/{profile_id}";
    await call("GET", D, `${P}/${p.profile_id}`, { status: 200 });
    await call("GET", D, `${P}/${NO_ULID}`, { status: 404 });
    const renamed = (await call("PATCH", D, `${P}/${p.profile_id}`, {
      body: { name: "改名" },
      status: 200,
    })) as Profile;
    expect(renamed.current_version).toBe(1);
    await call("PATCH", D, `${P}/${p.profile_id}`, { body: { name: "" }, status: 400 });
    await call("PATCH", D, `${P}/${NO_ULID}`, { body: { name: "y" }, status: 404 });
    const other = (await call("POST", P, P, {
      body: { name: "另一个", config: minimal },
      status: 201,
    })) as Profile;
    await call("PATCH", D, `${P}/${other.profile_id}`, { body: { name: "改名" }, status: 409 });
    // 版本
    const V = "/api/profiles/{profile_id}/versions";
    const same = (await call("POST", V, `${P}/${p.profile_id}/versions`, {
      body: { config: p.config, expected_version: 1 },
      status: 200,
    })) as Profile;
    expect(same.current_version).toBe(1);
    const v2 = (await call("POST", V, `${P}/${p.profile_id}/versions`, {
      body: {
        config: { ...p.config, render: { ...p.config.render, underscore: "space" } },
        expected_version: 1,
      },
      status: 201,
    })) as Profile;
    expect(v2.current_version).toBe(2);
    const conflict = (await call("POST", V, `${P}/${p.profile_id}/versions`, {
      body: { config: p.config, expected_version: 1 },
      status: 409,
    })) as { error: { code: string; details: { current_revision: number } } };
    expect(conflict.error.code).toBe("revision_conflict");
    expect(conflict.error.details.current_revision).toBe(2);
    await call("POST", V, `${P}/${p.profile_id}/versions`, {
      body: { config: { ...p.config, schema: "x" }, expected_version: 2 },
      status: 400,
    });
    // 先校验再比较（0e865cf）：配置不合法且 expected_version 过期时为 400，不是 409
    await call("POST", V, `${P}/${p.profile_id}/versions`, {
      body: { config: { ...p.config, schema: "x" }, expected_version: 1 },
      status: 400,
    });
    await call("POST", V, `${P}/${NO_ULID}/versions`, {
      body: { config: p.config, expected_version: 1 },
      status: 404,
    });
    const versions = (await call("GET", V, `${P}/${p.profile_id}/versions?limit=1`, {
      status: 200,
    })) as ProfileVersionPage;
    expect(versions.items.map((v) => v.version)).toEqual([2]);
    const rest = (await call(
      "GET",
      V,
      `${P}/${p.profile_id}/versions?limit=1&cursor=${encodeURIComponent(versions.next_cursor ?? "")}`,
      { status: 200 },
    )) as ProfileVersionPage;
    expect(rest.items.map((v) => v.version)).toEqual([1]);
    expect(rest.next_cursor).toBeNull();
    await call("GET", V, `${P}/${p.profile_id}/versions?limit=0`, { status: 400 });
    await call("GET", V, `${P}/${NO_ULID}/versions`, { status: 404 });
    const GV = "/api/profiles/{profile_id}/versions/{version}";
    const one = (await call("GET", GV, `${P}/${p.profile_id}/versions/1`, {
      status: 200,
    })) as ProfileVersion;
    expect(one.config.render.underscore).toBe("keep");
    await call("GET", GV, `${P}/${p.profile_id}/versions/9`, { status: 404 });
    // 删除：被目标引用时 409（details.target_id）
    const ds = db.createDataset({ name: "d" });
    const t = db.createTarget(ds.dataset_id, { name: "t", profile_id: p.profile_id });
    const ref409 = (await call("DELETE", D, `${P}/${p.profile_id}`, { status: 409 })) as {
      error: { details: { target_id: string } };
    };
    expect(ref409.error.details.target_id).toBe(t.target_id);
    await call("DELETE", D, `${P}/${other.profile_id}`, { status: 204 });
    await call("DELETE", D, `${P}/${other.profile_id}`, { status: 404 });
    // 事件
    const kinds = new Set(events.map((e) => e.type));
    expect(kinds.has("profiles.changed")).toBe(true);
    for (const e of events) expect(validateSchema("Event", e).errors).toBe("");
  });

  it("配置校验：400 带 details.pointer（参数位置与类型、M3 子集外的取值、空列表、未知键）", async () => {
    installMockDb({ itemDelayMs: 0 });
    const base: Record<string, unknown> = {
      schema: "descrit.profile.v1",
      params: { trigger: { type: "string" }, entity: { type: "entity", required: true } },
      admission: { review_states: ["verified"] },
      render: { format: "tags" },
    };
    const cases: [Record<string, unknown>, string][] = [
      [{ ...base, schema: "descrit.profile.v2" }, "/schema"],
      [{ ...base, translation: null }, "/translation"],
      [{ ...base, admission: { review_states: [] } }, "/admission/review_states"],
      [{ ...base, render: { format: "nl" } }, "/render/format"],
      [{ ...base, delete: [{ type: "plugin", plugin: "x" }] }, "/delete/0/type"],
      [{ ...base, insert: [{ type: "bucket" }] }, "/insert/0/position"],
      [{ ...base, insert: [{ type: "bucket", position: "head" }] }, "/insert/0/type"],
      [{ ...base, delete: [{ type: "category", categories: [] }] }, "/delete/0/categories"],
      [
        { ...base, delete: [{ type: "entity_intrinsics", entities: [ref("trigger")] }] },
        "/delete/0/entities/0",
      ],
      [
        { ...base, delete: [{ type: "entity_intrinsics", entities: [ref("nope")] }] },
        "/delete/0/entities/0",
      ],
      [
        { ...base, insert: [{ type: "constant", tokens: ["a", ref("entity")], position: "head" }] },
        "/insert/0/tokens/1",
      ],
      [
        {
          ...base,
          insert: [{ type: "constant", tokens: [`x_${ref("trigger")}`], position: "tail" }],
        },
        "/insert/0/tokens/0",
      ],
      [{ ...base, delete: [{ type: "terms", terms: [ref("trigger")] }] }, "/delete/0/terms/0"],
      [{ ...base, render: { format: "tags", bogus: 1 } }, "/render/bogus"],
    ];
    for (const [config, pointer] of cases) {
      const err = (await call("POST", "/api/profiles", "/api/profiles", {
        body: { name: `p${pointer}`, config },
        status: 400,
      })) as { error: { code: string; details: { pointer: string } } };
      expect(err.error.code).toBe("invalid_request");
      expect(err.error.details.pointer, JSON.stringify(config)).toBe(pointer);
    }
    // 预设原样可以保存
    const presets = (await call("GET", "/api/profiles/presets", "/api/profiles/presets", {
      status: 200,
    })) as ProfilePresetList;
    expect(presets.items.map((p) => p.preset_id)).toEqual(["booru_tags", "character_lora"]);
    for (const p of presets.items) {
      const saved = (await call("POST", "/api/profiles", "/api/profiles", {
        body: { name: p.name, config: p.config },
        status: 201,
      })) as Profile;
      expect(saved.config).toEqual(p.config);
    }
  });
});

describe("mock 后端 M3 符合契约 · 数据集与目标", () => {
  it("数据集：新建（选择中的 active 资源）、列表与状态、详情、修改与归档、成员增删、删除", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const events = recordEvents(db);
    const L = "/api/datasets";
    const verified = db.queryAssets({
      filter: { status: "active", review_states: ["verified"] },
      limit: 500,
    }).items;
    const ids = verified.slice(0, 5).map((a) => a.asset_id);
    // 一个在回收站中的资源不进入成员
    db.trash({ kind: "ids", ids: [ids[4] as string] });
    const d = (await call("POST", L, L, {
      body: { name: "A", selection: { kind: "ids", ids } },
      status: 201,
    })) as Dataset;
    expect(d.member_count).toBe(4);
    expect(d.trashed_member_count).toBe(0);
    await call("POST", L, L, { body: { name: "A" }, status: 409 });
    await call("POST", L, L, { body: { name: "" }, status: 400 });
    await call("POST", L, L, { body: { name: "B", selection: { kind: "nope" } }, status: 400 });
    const empty = (await call("POST", L, L, { body: { name: "B" }, status: 201 })) as Dataset;
    expect(empty.member_count).toBe(0);
    const page = (await call("GET", L, `${L}?limit=1`, { status: 200 })) as DatasetPage;
    expect(page.items.map((x) => x.name)).toEqual(["A"]);
    const p2 = (await call(
      "GET",
      L,
      `${L}?limit=1&cursor=${encodeURIComponent(page.next_cursor ?? "")}`,
      {
        status: 200,
      },
    )) as DatasetPage;
    expect(p2.items.map((x) => x.name)).toEqual(["B"]);
    await call("GET", L, `${L}?status=bogus`, { status: 400 });
    const D = "/api/datasets/{dataset_id}";
    await call("GET", D, `${L}/${d.dataset_id}`, { status: 200 });
    await call("GET", D, `${L}/${NO_ULID}`, { status: 404 });
    const archived = (await call("PATCH", D, `${L}/${empty.dataset_id}`, {
      body: { status: "archived", description: "旧" },
      status: 200,
    })) as Dataset;
    expect(archived.status).toBe("archived");
    const arch = (await call("GET", L, `${L}?status=archived`, { status: 200 })) as DatasetPage;
    expect(arch.items.map((x) => x.name)).toEqual(["B"]);
    await call("PATCH", D, `${L}/${d.dataset_id}`, { body: {}, status: 400 });
    await call("PATCH", D, `${L}/${d.dataset_id}`, { body: { name: "B" }, status: 409 });
    await call("PATCH", D, `${L}/${NO_ULID}`, { body: { name: "Z" }, status: 404 });
    // 成员
    const ADD = "/api/datasets/{dataset_id}/members/add";
    const REM = "/api/datasets/{dataset_id}/members/remove";
    const more = verified.slice(5, 8).map((a) => a.asset_id);
    const added = (await call("POST", ADD, `${L}/${d.dataset_id}/members/add`, {
      body: { selection: { kind: "ids", ids: [...more, ids[0]] } },
      status: 200,
    })) as { count: number };
    expect(added.count).toBe(3);
    await call("POST", ADD, `${L}/${d.dataset_id}/members/add`, { body: {}, status: 400 });
    await call("POST", ADD, `${L}/${NO_ULID}/members/add`, {
      body: { selection: { kind: "ids", ids: more } },
      status: 404,
    });
    // 按数据集筛选的资源查询与成员一致；移入回收站的成员计入 trashed_member_count
    db.trash({ kind: "ids", ids: [more[0] as string] });
    const after = db.getDataset(d.dataset_id);
    expect(after.member_count).toBe(6);
    expect(after.trashed_member_count).toBe(1);
    expect(db.queryAssets({ filter: { dataset_id: d.dataset_id }, limit: 1 }).total).toBe(6);
    expect(
      db.queryAssets({ filter: { dataset_id: d.dataset_id, status: "trashed" }, limit: 1 }).total,
    ).toBe(1);
    const removed = (await call("POST", REM, `${L}/${d.dataset_id}/members/remove`, {
      body: { selection: { kind: "filter", filter: { status: "trashed" } } },
      status: 200,
    })) as { count: number };
    expect(removed.count).toBe(1);
    await call("POST", REM, `${L}/${d.dataset_id}/members/remove`, {
      body: { selection: 1 },
      status: 400,
    });
    await call("POST", REM, `${L}/${NO_ULID}/members/remove`, {
      body: { selection: { kind: "ids", ids: more } },
      status: 404,
    });
    expect(db.queryAssets({ filter: { dataset_id: NO_ULID }, limit: 1 }).total).toBe(0);
    await call("DELETE", D, `${L}/${empty.dataset_id}`, { status: 204 });
    await call("DELETE", D, `${L}/${empty.dataset_id}`, { status: 404 });
    for (const e of events) expect(validateSchema("Event", e).errors).toBe("");
    expect(events.some((e) => e.type === "datasets.changed")).toBe(true);
  });

  it("目标：新建与修改（绑定的 400、名称 409、版本 404）、problems、漏斗与 AssetFilter 的结果一致、删除", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const { dataset } = await setup(db);
    const lora = db.profilePresets().items.find((p) => p.preset_id === "character_lora");
    if (!lora) throw new Error("preset");
    const lp = db.createProfile({ name: lora.name, config: lora.config });
    const T = "/api/datasets/{dataset_id}/targets";
    const path = `/api/datasets/${dataset.dataset_id}/targets`;
    const missing = (await call("POST", T, path, {
      body: { name: "lora", profile_id: lp.profile_id, bindings: { trigger: "" } },
      status: 201,
    })) as Target;
    expect(missing.problems).toEqual([
      { kind: "missing_param", param: "entity", entity_id: null, vocabulary_id: null },
    ]);
    expect(missing.export).toEqual({
      exporter: "builtin:folder",
      subdir: null,
      caption_extension: ".txt",
      include_images: true,
    });
    for (const [bindings, pointer] of [
      [{ nope: "x" }, "/bindings/nope"],
      [{ entity: "not-a-ulid" }, "/bindings/entity"],
    ] as const) {
      const err = (await call("POST", T, path, {
        body: { name: "x", profile_id: lp.profile_id, bindings },
        status: 400,
      })) as { error: { details: { pointer: string } } };
      expect(err.error.details.pointer).toBe(pointer);
    }
    await call("POST", T, path, { body: { name: "lora", profile_id: lp.profile_id }, status: 409 });
    await call("POST", T, path, {
      body: { name: "y", profile_id: lp.profile_id, profile_version: 7 },
      status: 404,
    });
    await call("POST", T, `/api/datasets/${NO_ULID}/targets`, {
      body: { name: "y", profile_id: lp.profile_id },
      status: 404,
    });
    const PT = "/api/targets/{target_id}";
    const gone = (await call("PATCH", PT, `/api/targets/${missing.target_id}`, {
      body: { bindings: { entity: NO_ULID }, export: { exporter: "builtin:jsonl" } },
      status: 200,
    })) as Target;
    expect(gone.problems).toEqual([
      { kind: "entity_not_found", param: "entity", entity_id: NO_ULID, vocabulary_id: null },
    ]);
    expect(gone.export).toEqual({ exporter: "builtin:jsonl", include_images: true });
    const entityId = db.terms.entityIdByName("Chara 8") ?? "";
    const ok = (await call("PATCH", PT, `/api/targets/${missing.target_id}`, {
      body: {
        bindings: { entity: entityId },
        export: { exporter: "builtin:folder", subdir: "10_a/b" },
      },
      status: 200,
    })) as Target;
    expect(ok.problems).toEqual([]);
    expect(ok.export).toMatchObject({ subdir: "10_a_b" });
    await call("PATCH", PT, `/api/targets/${missing.target_id}`, { body: {}, status: 400 });
    await call("PATCH", PT, `/api/targets/${missing.target_id}`, {
      body: { name: "booru" },
      status: 409,
    });
    await call("PATCH", PT, `/api/targets/${NO_ULID}`, { body: { name: "q" }, status: 404 });
    // 命名基准的参考词库不存在
    const vocab = db.createProfile({
      name: "vocab",
      config: {
        ...lora.config,
        params: {},
        delete: [],
        insert: [],
        render: { ...lora.config.render, target_vocabulary: NO_ULID },
      },
    });
    const vt = db.createTarget(dataset.dataset_id, { name: "v", profile_id: vocab.profile_id });
    expect(vt.problems).toEqual([
      { kind: "vocabulary_not_found", param: null, entity_id: null, vocabulary_id: NO_ULID },
    ]);
    // 漏斗：按目标的准入条件计数，与 AssetFilter 的结果一致
    const F = "/api/datasets/{dataset_id}/funnel";
    const funnel = (await call("GET", F, `/api/datasets/${dataset.dataset_id}/funnel`, {
      status: 200,
    })) as DatasetFunnel;
    expect(funnel.members).toBe(
      db.queryAssets({ filter: { dataset_id: dataset.dataset_id }, limit: 1 }).total,
    );
    const booruFunnel = funnel.targets.find(
      (x) =>
        x.target_id ===
        db.getDataset(dataset.dataset_id).targets.find((t) => t.name === "booru")?.target_id,
    );
    const states = ["sampled", "verified"] as const;
    expect(booruFunnel?.state_ok).toBe(
      db.queryAssets({
        filter: { dataset_id: dataset.dataset_id, review_states: [...states] },
        limit: 1,
      }).total,
    );
    expect(booruFunnel?.admitted).toBe(
      db.queryAssets({
        filter: { dataset_id: dataset.dataset_id, review_states: [...states], has_tags: true },
        limit: 1,
      }).total,
    );
    await call("GET", F, `/api/datasets/${NO_ULID}/funnel`, { status: 404 });
    await call("DELETE", PT, `/api/targets/${vt.target_id}`, { status: 204 });
    await call("DELETE", PT, `/api/targets/${vt.target_id}`, { status: 404 });
  });

  it("预览：确定样本、未保存的配置、跳过统计；400 / 404 / 409", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const { dataset, target, profile } = await setup(db);
    const PV = "/api/datasets/{dataset_id}/preview";
    const path = `/api/datasets/${dataset.dataset_id}/preview`;
    const a = (await call("POST", PV, path, {
      body: { target_id: target.target_id, sample_size: 5 },
      status: 200,
    })) as DatasetPreview;
    const b = (await call("POST", PV, path, {
      body: { target_id: target.target_id, sample_size: 5 },
      status: 200,
    })) as DatasetPreview;
    expect(a.samples.map((s) => s.asset_id)).toEqual(b.samples.map((s) => s.asset_id));
    expect(a.seed).toBe(dataset.dataset_id);
    expect(a.profile_version).toBe(1);
    const c = (await call("POST", PV, path, {
      body: { target_id: target.target_id, sample_size: 5, seed: "other" },
      status: 200,
    })) as DatasetPreview;
    expect(c.samples.map((s) => s.asset_id)).not.toEqual(a.samples.map((s) => s.asset_id));
    // 未保存的配置：准入只要 draft，全部跳过
    const unsaved: ProfileConfig = {
      ...profile.config,
      admission: { review_states: ["draft"], ratings: null, require: ["tags"] },
    };
    const d = (await call("POST", PV, path, {
      body: { profile: { config: unsaved }, sample_size: 5 },
      status: 200,
    })) as DatasetPreview;
    expect(d.profile_version).toBeNull();
    expect(d.skipped.review_state).toBe(5);
    await call("POST", PV, path, { body: {}, status: 400 });
    await call("POST", PV, path, {
      body: { target_id: target.target_id, profile: { config: unsaved } },
      status: 400,
    });
    const bad = (await call("POST", PV, path, {
      body: { profile: { config: { ...unsaved, schema: "x" } } },
      status: 400,
    })) as { error: { details: { pointer: string } } };
    // pointer 相对于 ProfileConfig；绑定为 /bindings/<param>
    expect(bad.error.details.pointer).toBe("/schema");
    const badBinding = (await call("POST", PV, path, {
      body: { profile: { config: unsaved, bindings: { nope: "x" } } },
      status: 400,
    })) as { error: { details: { pointer: string } } };
    expect(badBinding.error.details.pointer).toBe("/bindings/nope");
    await call("POST", PV, `/api/datasets/${NO_ULID}/preview`, {
      body: { target_id: target.target_id },
      status: 404,
    });
    const lora = db.profilePresets().items[1];
    if (!lora) throw new Error("preset");
    const conflict = (await call("POST", PV, path, {
      body: { profile: { config: lora.config } },
      status: 409,
    })) as { error: { details: { problems: unknown[] } } };
    expect(conflict.error.details.problems).toHaveLength(1);
  });
});

describe("mock 后端 M3 符合契约 · 构建、产物、修补与导出", () => {
  it("构建：新建（409 的各种情况）、历史、详情、修改、补编译、删除；缓存命中与强制重编译", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const events = recordEvents(db);
    const { dataset, target, profile } = await setup(db);
    const B = "/api/datasets/{dataset_id}/builds";
    const path = `/api/datasets/${dataset.dataset_id}/builds`;
    const first = await build(db, dataset.dataset_id, { label: "v1" });
    expect(first.seq).toBe(1);
    const run = first.runs[0] as CompileRun;
    expect(run.status).toBe("done");
    expect(run.stats.processed).toBe(first.member_count);
    expect(run.stats.cache_hits).toBe(0);
    const second = await build(db, dataset.dataset_id);
    expect(second.seq).toBe(2);
    expect(second.runs[0]?.stats.cache_hits).toBe(second.member_count);
    const forced = await build(db, dataset.dataset_id, { force: true });
    expect(forced.runs[0]?.stats.cache_hits).toBe(0);
    expect(forced.runs[0]?.force).toBe(true);
    // 历史：seq 倒序、游标
    const h = (await call("GET", B, `${path}?limit=2`, { status: 200 })) as {
      items: Build[];
      next_cursor: string | null;
    };
    expect(h.items.map((x) => x.seq)).toEqual([3, 2]);
    const h2 = (await call(
      "GET",
      B,
      `${path}?limit=2&cursor=${encodeURIComponent(h.next_cursor ?? "")}`,
      {
        status: 200,
      },
    )) as { items: Build[] };
    expect(h2.items.map((x) => x.seq)).toEqual([1]);
    await call("GET", B, `${path}?limit=0`, { status: 400 });
    await call("GET", B, `/api/datasets/${NO_ULID}/builds`, { status: 404 });
    // 400：不属于该数据集的目标；404：数据集不存在
    await call("POST", B, path, { body: { target_ids: [NO_ULID] }, status: 400 });
    await call("POST", B, `/api/datasets/${NO_ULID}/builds`, { body: {}, status: 404 });
    // 409：有 problems 的目标（details.target_id、details.problems）
    const lora = db.profilePresets().items[1];
    if (!lora) throw new Error("preset");
    const lp = db.createProfile({ name: lora.name, config: lora.config });
    const lt = db.createTarget(dataset.dataset_id, { name: "lora", profile_id: lp.profile_id });
    const pr = (await call("POST", B, path, { body: {}, status: 409 })) as {
      error: { details: { target_id: string; problems: unknown[] } };
    };
    expect(pr.error.details.target_id).toBe(lt.target_id);
    expect(pr.error.details.problems).toHaveLength(1);
    // 补编译：已有该目标的运行时 409；problems 409；不属于数据集 400
    const R = "/api/builds/{build_id}/runs";
    await call("POST", R, `/api/builds/${first.build_id}/runs`, {
      body: { target_id: target.target_id },
      status: 409,
    });
    await call("POST", R, `/api/builds/${first.build_id}/runs`, {
      body: { target_id: lt.target_id },
      status: 409,
    });
    const otherDs = db.createDataset({ name: "other" });
    const ot = db.createTarget(otherDs.dataset_id, { name: "t", profile_id: profile.profile_id });
    await call("POST", R, `/api/builds/${first.build_id}/runs`, {
      body: { target_id: ot.target_id },
      status: 400,
    });
    await call("POST", R, `/api/builds/${NO_ULID}/runs`, {
      body: { target_id: ot.target_id },
      status: 404,
    });
    db.patchTarget(lt.target_id, {
      bindings: { entity: db.terms.entityIdByName("Chara 8") ?? "" },
    });
    const late = (await call("POST", R, `/api/builds/${first.build_id}/runs`, {
      body: { target_id: lt.target_id },
      status: 201,
    })) as CompileRun;
    await waitForJob(db, late.job_id ?? "");
    const withLate = db.getBuild(first.build_id);
    expect(withLate.runs.map((r) => r.target_name)).toEqual(["booru", "lora"]);
    // 409：已归档、没有目标、没有 active 成员
    const noTargets = db.createDataset({
      name: "空目标",
      selection: {
        kind: "ids",
        ids: [db.queryAssets({ filter: {}, limit: 1 }).items[0]?.asset_id ?? ""],
      },
    });
    await call("POST", B, `/api/datasets/${noTargets.dataset_id}/builds`, {
      body: {},
      status: 409,
    });
    db.createTarget(otherDs.dataset_id, { name: "t2", profile_id: profile.profile_id });
    await call("POST", B, `/api/datasets/${otherDs.dataset_id}/builds`, { body: {}, status: 409 });
    db.patchDataset(dataset.dataset_id, { status: "archived" });
    await call("POST", B, path, { body: { target_ids: [target.target_id] }, status: 409 });
    db.patchDataset(dataset.dataset_id, { status: "active" });
    // 详情、修改、删除
    const D = "/api/builds/{build_id}";
    await call("GET", D, `/api/builds/${NO_ULID}`, { status: 404 });
    const patched = (await call("PATCH", D, `/api/builds/${second.build_id}`, {
      body: { label: "第二次", note: "n" },
      status: 200,
    })) as Build;
    expect(patched.label).toBe("第二次");
    await call("PATCH", D, `/api/builds/${second.build_id}`, { body: {}, status: 400 });
    await call("PATCH", D, `/api/builds/${NO_ULID}`, { body: { label: null }, status: 404 });
    await call("DELETE", D, `/api/builds/${forced.build_id}`, { status: 204 });
    await call("DELETE", D, `/api/builds/${forced.build_id}`, { status: 404 });
    // seq 不复用
    const next = await build(db, dataset.dataset_id, { target_ids: [target.target_id] });
    expect(next.seq).toBe(4);
    for (const e of events) expect(validateSchema("Event", e).errors).toBe("");
    expect(events.some((e) => e.type === "builds.changed")).toBe(true);
  });

  it("产物表与详情、对比（计数与列表一致）", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const { dataset } = await setup(db);
    const b1 = await build(db, dataset.dataset_id);
    const r1 = b1.runs[0] as CompileRun;
    const O = "/api/runs/{run_id}/outputs";
    const page = (await call("GET", O, `/api/runs/${r1.run_id}/outputs?limit=10`, {
      status: 200,
    })) as OutputPage;
    expect(page.total).toBe(b1.member_count);
    const ids = page.items.map((x) => x.asset_id);
    expect([...ids].sort()).toEqual(ids);
    const p2 = (await call(
      "GET",
      O,
      `/api/runs/${r1.run_id}/outputs?limit=10&cursor=${encodeURIComponent(page.next_cursor ?? "")}`,
      {
        status: 200,
      },
    )) as OutputPage;
    expect((p2.items[0]?.asset_id ?? "") > (ids[ids.length - 1] ?? "")).toBe(true);
    const ok = (await call("GET", O, `/api/runs/${r1.run_id}/outputs?status=ok&limit=500`, {
      status: 200,
    })) as OutputPage;
    expect(ok.total).toBe(r1.stats.ok);
    await call("GET", O, `/api/runs/${r1.run_id}/outputs?status=bogus`, { status: 400 });
    await call("GET", O, `/api/runs/${NO_ULID}/outputs`, { status: 404 });
    const OD = "/api/runs/{run_id}/outputs/{asset_id}";
    const first = ok.items[0];
    if (!first) throw new Error("no ok output");
    const detail = (await call("GET", OD, `/api/runs/${r1.run_id}/outputs/${first.asset_id}`, {
      status: 200,
    })) as OutputDetail;
    expect(detail.trace.text).toBe(detail.compiled_text);
    expect(detail.patch_record).toBeNull();
    await call("GET", OD, `/api/runs/${r1.run_id}/outputs/${NO_ASSET}`, { status: 404 });
    // 对比：没有更早的构建 409
    const C = "/api/builds/{build_id}/compare";
    await call("GET", C, `/api/builds/${b1.build_id}/compare`, { status: 409 });
    await call("GET", C, `/api/builds/${NO_ULID}/compare`, { status: 404 });
    // 成员增减与修订变化：移除一个、加入一个、改一个基准
    const members = db.queryAssets({ filter: { dataset_id: dataset.dataset_id }, limit: 10 }).items;
    const out = members[0]?.asset_id ?? "";
    const edited = members[1]?.asset_id ?? "";
    db.datasetMembers(dataset.dataset_id, { kind: "ids", ids: [out] }, "remove");
    const extra = db
      .queryAssets({ filter: { review_states: ["draft"] }, limit: 1 })
      .items.map((a) => a.asset_id);
    db.datasetMembers(dataset.dataset_id, { kind: "ids", ids: extra }, "add");
    verifyEdit(db, edited, ["1girl", "rain"]);
    const b2 = await build(db, dataset.dataset_id);
    const sum = (await call("GET", C, `/api/builds/${b2.build_id}/compare`, {
      status: 200,
    })) as CompareSummary;
    expect(sum.against.build_id).toBe(b1.build_id);
    expect(sum.members).toMatchObject({ added: 1, removed: 1, revised: 1 });
    await call("GET", C, `/api/builds/${b2.build_id}/compare?against=${b2.build_id}`, {
      status: 400,
    });
    const CM = "/api/builds/{build_id}/compare/members";
    const mlist = (await call("GET", CM, `/api/builds/${b2.build_id}/compare/members`, {
      status: 200,
    })) as MemberChangePage;
    expect(mlist.items).toHaveLength(3);
    const revised = (await call(
      "GET",
      CM,
      `/api/builds/${b2.build_id}/compare/members?change=revised`,
      {
        status: 200,
      },
    )) as MemberChangePage;
    expect(revised.items.map((x) => x.asset_id)).toEqual([edited]);
    await call("GET", CM, `/api/builds/${b2.build_id}/compare/members?change=bogus`, {
      status: 400,
    });
    await call("GET", CM, `/api/builds/${b1.build_id}/compare/members`, { status: 409 });
    await call("GET", CM, `/api/builds/${NO_ULID}/compare/members`, { status: 404 });
    const tc = sum.targets[0];
    if (!tc) throw new Error("target compare");
    const RC = "/api/runs/{run_id}/compare";
    const changes = (await call(
      "GET",
      RC,
      `/api/runs/${tc.run_id}/compare?against=${tc.against_run_id}`,
      {
        status: 200,
      },
    )) as OutputChangePage;
    expect(changes.items).toHaveLength(tc.added + tc.removed + tc.changed);
    // unchanged 只计两边都有文本且相同的；两边都没有文本（例如加入的 draft 被跳过、移除的成员）的不计入（9bb203d）
    const withText = (runId: string) =>
      new Set(
        db.listOutputs(runId, ["ok", "patched"], null, 500, null).items.map((x) => x.asset_id),
      );
    const either = new Set([...withText(tc.run_id), ...withText(tc.against_run_id)]);
    expect(tc.added + tc.removed + tc.changed + tc.unchanged).toBe(either.size);
    expect(either.size).toBeLessThan(
      sum.members.added + sum.members.removed + sum.members.revised + sum.members.unchanged,
    );
    const changed = changes.items.find((x) => x.change === "changed");
    expect(changed?.asset_id).toBe(edited);
    expect(changed?.text).not.toBe(changed?.against_text);
    await call("GET", RC, `/api/runs/${tc.run_id}/compare?against=${tc.run_id}`, { status: 400 });
    await call("GET", RC, `/api/runs/${tc.run_id}/compare?against=${NO_ULID}`, { status: 404 });
  });

  it("修补：写入、之后的运行中应用、基准修改后过期并打开 patch_stale、rebase 与丢弃后自动解决", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const events = recordEvents(db);
    const { dataset, target } = await setup(db);
    const b1 = await build(db, dataset.dataset_id);
    const r1 = b1.runs[0] as CompileRun;
    const outs = db.listOutputs(r1.run_id, ["ok"], null, 10, null).items;
    const [a, c] = outs;
    if (!a || !c) throw new Error("outputs");
    const P = "/api/targets/{target_id}/patches/{asset_id}";
    const put = (await call("PUT", P, `/api/targets/${target.target_id}/patches/${a.asset_id}`, {
      body: { run_id: r1.run_id, text: "patched, text", note: "手改" },
      status: 200,
    })) as Patch;
    expect(put.stale).toBe(false);
    expect(db.getOutput(r1.run_id, a.asset_id)).toMatchObject({
      status: "patched",
      patch: "applied",
    });
    expect(db.getBuild(b1.build_id).runs[0]?.stats.patched).toBe(1);
    await call("PUT", P, `/api/targets/${target.target_id}/patches/${c.asset_id}`, {
      body: { run_id: r1.run_id, text: "c patched" },
      status: 200,
    });
    // 400：运行不属于该目标；404：没有该资源的产物；409：产物为 skipped；文本过长 400
    await call("PUT", P, `/api/targets/${target.target_id}/patches/${a.asset_id}`, {
      body: { run_id: NO_ULID, text: "x" },
      status: 400,
    });
    await call("PUT", P, `/api/targets/${target.target_id}/patches/${NO_ASSET}`, {
      body: { run_id: r1.run_id, text: "x" },
      status: 404,
    });
    await call("PUT", P, `/api/targets/${target.target_id}/patches/${a.asset_id}`, {
      body: { run_id: r1.run_id, text: "é".repeat(40000) },
      status: 400,
    });
    // 之后的运行中指纹相同：应用修补
    const b2 = await build(db, dataset.dataset_id);
    const r2 = b2.runs[0] as CompileRun;
    expect(db.getOutput(r2.run_id, a.asset_id)).toMatchObject({
      status: "patched",
      text: "patched, text",
    });
    const issueCountBefore = db.getAsset(a.asset_id).issue_count;
    // 改基准：新运行中修补过期，打开 patch_stale
    verifyEdit(db, a.asset_id, ["1girl", "night"]);
    verifyEdit(db, c.asset_id, ["1girl", "rain"]);
    const b3 = await build(db, dataset.dataset_id);
    const r3 = b3.runs[0] as CompileRun;
    expect(r3.stats.patch_stale).toBe(2);
    expect(db.getOutput(r3.run_id, a.asset_id)).toMatchObject({ status: "ok", patch: "stale" });
    const issues = (await call("GET", "/api/issues", "/api/issues?kind=patch_stale", {
      status: 200,
    })) as IssuePage;
    expect(issues.items).toHaveLength(2);
    const issue = issues.items[0];
    expect(issue?.kind).toBe("patch_stale");
    if (issue?.kind === "patch_stale") {
      expect(issue.run.build_id).toBe(b3.build_id);
      expect(issue.dataset.dataset_id).toBe(dataset.dataset_id);
      expect(validateSchema("Issue", issue).errors).toBe("");
    }
    expect(db.issueStats().open_by_kind.patch_stale).toBe(2);
    expect(db.getDataset(dataset.dataset_id).open_patch_stale).toBe(2);
    // patch_stale 不计入资源的 issue_count
    expect(db.getAsset(a.asset_id).issue_count).toBe(issueCountBefore);
    const L = "/api/targets/{target_id}/patches";
    const stale = (await call("GET", L, `/api/targets/${target.target_id}/patches?stale=true`, {
      status: 200,
    })) as PatchPage;
    expect(stale.items).toHaveLength(2);
    await call("GET", L, `/api/targets/${target.target_id}/patches?stale=maybe`, { status: 400 });
    await call("GET", L, `/api/targets/${NO_ULID}/patches`, { status: 404 });
    // rebase 一个、丢弃一个：问题自动解决
    const RB = "/api/targets/{target_id}/patches/{asset_id}/rebase";
    const rebased = (await call(
      "POST",
      RB,
      `/api/targets/${target.target_id}/patches/${a.asset_id}/rebase`,
      {
        body: { run_id: r3.run_id },
        status: 200,
      },
    )) as Patch;
    expect(rebased.stale).toBe(false);
    expect(db.getOutput(r3.run_id, a.asset_id)).toMatchObject({ status: "patched" });
    await call("POST", RB, `/api/targets/${target.target_id}/patches/${a.asset_id}/rebase`, {
      body: { run_id: NO_ULID },
      status: 400,
    });
    await call("POST", RB, `/api/targets/${target.target_id}/patches/${NO_ASSET}/rebase`, {
      body: { run_id: r3.run_id },
      status: 404,
    });
    await call("DELETE", P, `/api/targets/${target.target_id}/patches/${c.asset_id}`, {
      status: 204,
    });
    // 丢弃后（5b6bcc6）：已经应用了它的产物仍为 patched / applied（历史），修补在其中过期的产物改为 none
    expect(db.getOutput(r1.run_id, c.asset_id)).toMatchObject({
      status: "patched",
      patch: "applied",
      text: "c patched",
      patch_record: null,
    });
    expect(db.getOutput(r3.run_id, c.asset_id)).toMatchObject({ status: "ok", patch: "none" });
    await call("DELETE", P, `/api/targets/${target.target_id}/patches/${c.asset_id}`, {
      status: 404,
    });
    expect(db.issueStats().open_by_kind.patch_stale).toBe(0);
    const resolved = db.listIssues(["patch_stale"], ["resolved"], 10, null).items;
    expect(resolved).toHaveLength(2);
    expect(resolved.every((i) => i.resolved_by === "system")).toBe(true);
    // 修补率
    const r3now = db.getBuild(b3.build_id).runs[0];
    expect(r3now?.stats.patch_rate).toBeCloseTo(1 / ((r3now?.stats.ok ?? 0) + 1));
    // 跳过的产物不能修补（409）
    const skipped = db.listOutputs(r3.run_id, ["skipped"], null, 1, null).items[0];
    if (skipped) {
      await call("PUT", P, `/api/targets/${target.target_id}/patches/${skipped.asset_id}`, {
        body: { run_id: r3.run_id, text: "x" },
        status: 409,
      });
      await call(
        "POST",
        RB,
        `/api/targets/${target.target_id}/patches/${skipped.asset_id}/rebase`,
        {
          body: { run_id: r3.run_id },
          status: 404,
        },
      );
    }
    for (const e of events) expect(validateSchema("Event", e).errors).toBe("");
    expect(events.some((e) => e.type === "issues.changed")).toBe(true);
    // 只能基于最近一次的运行（5b6bcc6）：较早的运行 409，details.run_id 为最近一次的运行；rebase 同样
    const older = await call("PUT", P, `/api/targets/${target.target_id}/patches/${c.asset_id}`, {
      body: { run_id: r1.run_id, text: "again" },
      status: 409,
    });
    expect((older as { error: { details: { run_id: string } } }).error.details.run_id).toBe(
      r3.run_id,
    );
    const olderRebase = await call(
      "POST",
      RB,
      `/api/targets/${target.target_id}/patches/${a.asset_id}/rebase`,
      { body: { run_id: r2.run_id }, status: 409 },
    );
    expect((olderRebase as { error: { details: { run_id: string } } }).error.details.run_id).toBe(
      r3.run_id,
    );
    // 再次过期后删除目标：问题自动解决，已解决的问题仍可列出（引用已删除的目标）
    await call("PUT", P, `/api/targets/${target.target_id}/patches/${c.asset_id}`, {
      body: { run_id: r3.run_id, text: "again" },
      status: 200,
    });
    verifyEdit(db, c.asset_id, ["1girl", "rain", "night"]);
    await build(db, dataset.dataset_id);
    expect(db.issueStats().open_by_kind.patch_stale).toBe(1);
    await call("DELETE", "/api/targets/{target_id}", `/api/targets/${target.target_id}`, {
      status: 204,
    });
    expect(db.issueStats().open_by_kind.patch_stale).toBe(0);
    const after = (await call(
      "GET",
      "/api/issues",
      "/api/issues?kind=patch_stale&status=resolved",
      {
        status: 200,
      },
    )) as IssuePage;
    expect(after.items).toHaveLength(3);
  });

  it("导出：根目录、服务器目录（403 / 409）、任务与记录、zip 下载；清除的资源跳过", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const { dataset, target } = await setup(db);
    const roots = (await call("GET", "/api/exports/roots", "/api/exports/roots", {
      status: 200,
    })) as ExportRoots;
    const root = roots.roots[0]?.path ?? "";
    expect(root).toBe("/srv/descrit/data/exports");
    const b1 = await build(db, dataset.dataset_id);
    const r1 = b1.runs[0] as CompileRun;
    // 构建之后移入回收站并清除一个成员：快照条目标为已清除
    const victim = db.listOutputs(r1.run_id, ["ok"], null, 1, null).items[0]?.asset_id ?? "";
    db.trash({ kind: "ids", ids: [victim] });
    const purge = db.emptyTrash();
    await waitForJob(db, purge.job_id);
    const purged = db.getOutput(r1.run_id, victim);
    expect(purged).toMatchObject({ purged: true, title: "" });
    expect(db.getBuild(b1.build_id).purged_count).toBe(1);
    expect(db.getDataset(dataset.dataset_id).member_count).toBe(b1.member_count - 1);
    const E = "/api/runs/{run_id}/exports";
    const rec = (await call("POST", E, `/api/runs/${r1.run_id}/exports`, {
      body: { path: `${root}/rain`, export: { exporter: "builtin:folder", subdir: "10_rain" } },
      status: 202,
    })) as ExportRecord;
    expect(rec.export).toMatchObject({ subdir: "10_rain", caption_extension: ".txt" });
    const job = await waitForJob(db, rec.job_id ?? "");
    expect(job.kind).toBe("export");
    expect(validateSchema("Job", job).errors).toBe("");
    const done = (await call("GET", "/api/exports/{export_id}", `/api/exports/${rec.export_id}`, {
      status: 200,
    })) as ExportRecord;
    expect(done.status).toBe("done");
    expect(done.skipped).toBe(1);
    expect(done.exported).toBe(r1.stats.ok - 1);
    await call("POST", E, `/api/runs/${r1.run_id}/exports`, {
      body: { path: `${root}/rain` },
      status: 409,
    });
    await call("POST", E, `/api/runs/${r1.run_id}/exports`, {
      body: { path: "/etc/x" },
      status: 403,
    });
    await call("POST", E, `/api/runs/${r1.run_id}/exports`, { body: {}, status: 400 });
    await call("POST", E, `/api/runs/${NO_ULID}/exports`, {
      body: { path: `${root}/q` },
      status: 404,
    });
    const list = (await call(
      "GET",
      "/api/exports",
      `/api/exports?dataset_id=${dataset.dataset_id}`,
      {
        status: 200,
      },
    )) as ExportPage;
    expect(list.items.map((x) => x.export_id)).toEqual([rec.export_id]);
    await call("GET", "/api/exports", "/api/exports?dataset_id=bogus", { status: 400 });
    await call("GET", "/api/exports/{export_id}", `/api/exports/${NO_ULID}`, { status: 404 });
    // zip
    const Z = "/api/runs/{run_id}/export.zip";
    const res = await fetch(
      `${BASE}/api/runs/${r1.run_id}/export.zip?exporter=builtin:jsonl&include_images=false`,
    );
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toBe("application/zip");
    expect(res.headers.get("content-disposition")).toContain("attachment");
    expect(res.headers.get("content-disposition")).toContain(
      encodeURIComponent("雨夜 #1 booru.zip"),
    );
    const bytes = new Uint8Array(await res.arrayBuffer());
    expect(bytes[0]).toBe(0x50);
    expect(new TextDecoder().decode(bytes)).toContain("metadata.jsonl");
    expect(validateResponse("GET", Z, 200, null).errors).toBe("");
    await call("GET", Z, `/api/runs/${r1.run_id}/export.zip?exporter=bogus`, { status: 400 });
    await call("GET", Z, `/api/runs/${NO_ULID}/export.zip`, { status: 404 });
    // 5b6bcc6：带 exporter 时参数全部由查询给出（不给 subdir 即没有子目录，与目标上的设置无关）；
    // 只给其它参数而不给 exporter：400
    db.patchTarget(target.target_id, {
      export: {
        exporter: "builtin:folder",
        subdir: "10_rain",
        caption_extension: ".txt",
        include_images: false,
      },
    });
    const zipNames = async (query: string) => {
      const r = await fetch(`${BASE}/api/runs/${r1.run_id}/export.zip${query}`);
      expect(r.status).toBe(200);
      return new TextDecoder().decode(new Uint8Array(await r.arrayBuffer()));
    };
    expect(await zipNames("")).toContain("10_rain/");
    expect(await zipNames("?exporter=builtin:folder&include_images=false")).not.toContain(
      "10_rain/",
    );
    await call("GET", Z, `/api/runs/${r1.run_id}/export.zip?subdir=x`, { status: 400 });
    expect(target.name).toBe("booru");
  });

  it("764ac14：导出进度不推送 datasets.changed（只在新建与状态改变时）；目标新建、改 profile、删除时推送涉及的 profiles.changed", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const { dataset, target, profile } = await setup(db);
    const b = await build(db, dataset.dataset_id);
    const run = b.runs[0] as CompileRun;
    const events = recordEvents(db);
    const rec = db.createExport(run.run_id, { path: "/srv/descrit/data/exports/events" });
    await waitForJob(db, rec.job_id ?? "");
    await new Promise((r) => setTimeout(r, 1200));
    const dsEvents = events.filter((e) => e.type === "datasets.changed");
    // 新建（queued）、running、done：至多三次，与产物数（几十个）无关
    expect(dsEvents.length).toBeGreaterThan(0);
    expect(dsEvents.length).toBeLessThanOrEqual(3);
    expect(db.getExport(rec.export_id).exported).toBeGreaterThan(3);
    // 目标
    events.length = 0;
    const other = db.createProfile({ name: "另一个", config: profile.config });
    events.length = 0;
    const t2 = db.createTarget(dataset.dataset_id, { name: "t2", profile_id: profile.profile_id });
    db.patchTarget(t2.target_id, { profile_id: other.profile_id });
    db.patchTarget(t2.target_id, { name: "t2b" });
    db.deleteTarget(t2.target_id);
    const pe = events.filter((e) => e.type === "profiles.changed");
    for (const e of pe) expect(validateSchema("Event", e).errors).toBe("");
    expect(pe.map((e) => (e.type === "profiles.changed" ? [...e.profile_ids].sort() : []))).toEqual(
      [[profile.profile_id], [profile.profile_id, other.profile_id].sort(), [other.profile_id]],
    );
    expect(target.name).toBe("booru");
  });

  it("0e865cf：最近一次的运行按构建顺序、修补只应用于不早于基线的构建、在最近一次的运行上丢弃回到编译结果、清除删除修补记录", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const { dataset, profile } = await setup(db);
    const b1 = await build(db, dataset.dataset_id);
    const b2 = await build(db, dataset.dataset_id);
    // 新目标：先编译到 #2、写入修补，再补编译到 #1（创建得更晚，但构建更早）
    const t2 = db.createTarget(dataset.dataset_id, { name: "t2", profile_id: profile.profile_id });
    const onB2 = db.createCompileRun(b2.build_id, { target_id: t2.target_id, force: false });
    await waitForJob(db, onB2.job_id ?? "");
    const a = db.listOutputs(onB2.run_id, ["ok"], null, 1, null).items[0]?.asset_id ?? "";
    const P = "/api/targets/{target_id}/patches/{asset_id}";
    const path = `/api/targets/${t2.target_id}/patches/${a}`;
    await call("PUT", P, path, { body: { run_id: onB2.run_id, text: "t2 patched" }, status: 200 });
    const onB1 = db.createCompileRun(b1.build_id, { target_id: t2.target_id, force: false });
    await waitForJob(db, onB1.job_id ?? "");
    const O = "/api/runs/{run_id}/outputs/{asset_id}";
    const backfill = (await call("GET", O, `/api/runs/${onB1.run_id}/outputs/${a}`, {
      status: 200,
    })) as OutputDetail;
    // 补编译的运行不是最近一次；指纹相同也不应用修补（更早的构建）
    expect(backfill.latest_run).toEqual({
      run_id: onB2.run_id,
      build_id: b2.build_id,
      build_seq: b2.seq,
    });
    expect(backfill).toMatchObject({ status: "ok", patch: "none" });
    expect(backfill.input_fingerprint).toBe(db.getOutput(onB2.run_id, a).input_fingerprint);
    const older = (await call("PUT", P, path, {
      body: { run_id: onB1.run_id, text: "x" },
      status: 409,
    })) as { error: { details: { run_id: string } } };
    expect(older.error.details.run_id).toBe(onB2.run_id);
    // 更新的构建应用修补；在最近一次的运行上丢弃：它的产物回到编译结果，其它运行中应用过的保留（历史）
    const b3 = await build(db, dataset.dataset_id);
    const r3 = b3.runs.find((r) => r.target_id === t2.target_id) as CompileRun;
    expect(db.getOutput(r3.run_id, a)).toMatchObject({ status: "patched", patch: "applied" });
    await call("DELETE", P, path, { status: 204 });
    const reverted = db.getOutput(r3.run_id, a);
    expect(reverted).toMatchObject({ status: "ok", patch: "none", patch_record: null });
    expect(reverted.text).toBe(reverted.compiled_text);
    expect(db.getOutput(onB2.run_id, a)).toMatchObject({
      status: "patched",
      patch: "applied",
      text: "t2 patched",
    });
    expect(db.getBuild(b3.build_id).runs.find((r) => r.run_id === r3.run_id)?.stats.patched).toBe(
      0,
    );
    // 清除：该资源的修补记录删除，patch_stale 问题解决，产物中已应用的修补文本保留
    const victim =
      db.listOutputs(r3.run_id, ["ok"], null, 2, null).items.find((o) => o.asset_id !== a)
        ?.asset_id ?? "";
    await call("PUT", P, `/api/targets/${t2.target_id}/patches/${victim}`, {
      body: { run_id: r3.run_id, text: "victim patched" },
      status: 200,
    });
    verifyEdit(db, victim, ["1girl"]);
    await build(db, dataset.dataset_id);
    expect(db.issueStats().open_by_kind.patch_stale).toBe(1);
    db.trash({ kind: "ids", ids: [victim] });
    await waitForJob(db, db.emptyTrash().job_id);
    expect(db.listPatches(t2.target_id, null, 10, null).items.map((x) => x.asset_id)).not.toContain(
      victim,
    );
    expect(db.issueStats().open_by_kind.patch_stale).toBe(0);
    expect(db.getOutput(r3.run_id, victim)).toMatchObject({
      purged: true,
      status: "patched",
      text: "victim patched",
      patch_record: null,
    });
  });

  it("8ceaadc：修补的基线构建被删除（最近一次的运行早于基线构建）时修补过期、开 patch_stale；沿用或丢弃后解决", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const { dataset, target } = await setup(db);
    const b1 = await build(db, dataset.dataset_id);
    const b2 = await build(db, dataset.dataset_id);
    const r1 = b1.runs[0] as CompileRun;
    const r2 = b2.runs[0] as CompileRun;
    const [a, c] = db.listOutputs(r2.run_id, ["ok"], null, 2, null).items.map((o) => o.asset_id);
    if (!a || !c) throw new Error("outputs");
    const P = "/api/targets/{target_id}/patches/{asset_id}";
    for (const id of [a, c]) {
      await call("PUT", P, `/api/targets/${target.target_id}/patches/${id}`, {
        body: { run_id: r2.run_id, text: `${id} patched` },
        status: 200,
      });
    }
    expect(db.issueStats().open_by_kind.patch_stale).toBe(0);
    await call("DELETE", "/api/builds/{build_id}", `/api/builds/${b2.build_id}`, { status: 204 });
    const L = "/api/targets/{target_id}/patches";
    const listed = (await call("GET", L, `/api/targets/${target.target_id}/patches`, {
      status: 200,
    })) as PatchPage;
    expect(listed.items.map((x) => x.stale)).toEqual([true, true]);
    expect(db.issueStats().open_by_kind.patch_stale).toBe(2);
    const issues = (await call("GET", "/api/issues", "/api/issues?kind=patch_stale", {
      status: 200,
    })) as IssuePage;
    for (const i of issues.items) {
      if (i.kind === "patch_stale")
        expect(i.run).toEqual({ run_id: r1.run_id, build_id: b1.build_id, build_seq: b1.seq });
    }
    // 最近一次的运行（#1）的产物不变：修补写入之前编译的，没有应用
    expect(db.getOutput(r1.run_id, a)).toMatchObject({ status: "ok", patch: "none" });
    expect(db.getOutput(r1.run_id, a).patch_record?.stale).toBe(true);
    // 沿用到 #1：解决
    const rebased = (await call(
      "POST",
      "/api/targets/{target_id}/patches/{asset_id}/rebase",
      `/api/targets/${target.target_id}/patches/${a}/rebase`,
      { body: { run_id: r1.run_id }, status: 200 },
    )) as Patch;
    expect(rebased.stale).toBe(false);
    expect(db.getOutput(r1.run_id, a)).toMatchObject({ status: "patched", patch: "applied" });
    expect(db.issueStats().open_by_kind.patch_stale).toBe(1);
    // 丢弃：解决
    await call("DELETE", P, `/api/targets/${target.target_id}/patches/${c}`, { status: 204 });
    expect(db.issueStats().open_by_kind.patch_stale).toBe(0);
  });

  it("0e865cf：shuffle 的种子为 null 时取 target_id；与进行中的导出路径冲突 409 details.export_id；重试运行已删除的任务 409", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const { dataset, profile } = await setup(db);
    const shuffled = db.createProfile({
      name: "shuffle",
      config: {
        ...profile.config,
        render: { ...profile.config.render, tag_order: "shuffle", shuffle_seed: null },
      },
    });
    const t3 = db.createTarget(dataset.dataset_id, {
      name: "shuffle",
      profile_id: shuffled.profile_id,
    });
    const b = await build(db, dataset.dataset_id, { target_ids: [t3.target_id] });
    expect(b.runs[0]?.resolved_seed).toBe(t3.target_id);
    // 并发导出：与 queued / running 的导出路径相同、互为上下级时 409，details.export_id 为那个导出
    const run = b.runs[0] as CompileRun;
    const root = "/srv/descrit/data/exports";
    const first = db.createExport(run.run_id, { path: `${root}/c1/inner` });
    expect(["queued", "running"]).toContain(first.status);
    for (const p of [`${root}/c1/inner`, `${root}/c1`, `${root}/c1/inner/deeper`]) {
      let err: unknown = null;
      try {
        db.createExport(run.run_id, { path: p });
      } catch (e) {
        err = e;
      }
      expect(err, p).toMatchObject({
        status: 409,
        code: "conflict",
        details: { export_id: first.export_id },
      });
    }
    // 互不为上下级的目录可以同时导出
    expect(["queued", "running"]).toContain(
      db.createExport(run.run_id, { path: `${root}/c1/other` }).status,
    );
    await waitForJob(db, first.job_id ?? "");
    // 重试：编译运行已被删除（删除了构建）时 409
    const b2 = db.createBuild(dataset.dataset_id, { force: false, target_ids: [t3.target_id] });
    const jobId = b2.runs[0]?.job_id ?? "";
    db.cancelJob(jobId);
    await waitForJob(db, jobId);
    db.deleteBuild(b2.build_id);
    await call("POST", "/api/jobs/{job_id}/retry", `/api/jobs/${jobId}/retry`, { status: 409 });
  });

  it("有进行中的编译任务时：删除构建、目标、数据集 409；运行未结束时导出与 zip 409", async () => {
    // 每项 60 ms（编译任务每 50 项等待一次）：请求在任务结束之前到达
    const db = installMockDb({ itemDelayMs: 60 });
    const { dataset, target } = await setup(db);
    const running = db.createBuild(dataset.dataset_id, { force: false });
    const run = running.runs[0]?.run_id ?? "";
    await call("DELETE", "/api/builds/{build_id}", `/api/builds/${running.build_id}`, {
      status: 409,
    });
    await call("DELETE", "/api/datasets/{dataset_id}", `/api/datasets/${dataset.dataset_id}`, {
      status: 409,
    });
    await call("DELETE", "/api/targets/{target_id}", `/api/targets/${target.target_id}`, {
      status: 409,
    });
    await call("POST", "/api/runs/{run_id}/exports", `/api/runs/${run}/exports`, {
      body: { path: "/srv/descrit/data/exports/early" },
      status: 409,
    });
    await call("GET", "/api/runs/{run_id}/export.zip", `/api/runs/${run}/export.zip`, {
      status: 409,
    });
    // 运行中的产物表只包含已处理的资源
    const partial = db.listOutputs(run, null, null, 500, null);
    expect(partial.total).toBeLessThan(running.member_count);
    await waitBuild(db, running);
    await call("DELETE", "/api/datasets/{dataset_id}", `/api/datasets/${dataset.dataset_id}`, {
      status: 204,
    });
  });

  it("取消的编译任务可以重试：剩余的项继续处理，运行回到 queued 后完成", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const { dataset } = await setup(db);
    const b = db.createBuild(dataset.dataset_id, { force: false });
    const jobId = b.runs[0]?.job_id ?? "";
    db.cancelJob(jobId);
    const cancelled = await waitForJob(db, jobId);
    expect(cancelled.status).toBe("cancelled");
    expect(cancelled.retryable).toBe(true);
    expect(db.getBuild(b.build_id).runs[0]?.status).toBe("cancelled");
    const processed = db.getBuild(b.build_id).runs[0]?.stats.processed ?? 0;
    expect(processed).toBeLessThan(b.member_count);
    const retried = (await call("POST", "/api/jobs/{job_id}/retry", `/api/jobs/${jobId}/retry`, {
      status: 200,
    })) as Job;
    expect(["queued", "running"]).toContain(retried.status);
    const done = await waitForJob(db, jobId);
    expect(done.status).toBe("done");
    expect(done.result).toMatchObject({ kind: "compile" });
    const run = db.getBuild(b.build_id).runs[0];
    expect(run?.status).toBe("done");
    expect(run?.stats.processed).toBe(b.member_count);
  });

  it("预置数据（seedDatasets）：两个 profile、两个数据集，第一个有已完成的构建与一个已应用的修补", async () => {
    installMockDb({ itemDelayMs: 0, seedDatasets: true });
    const list = (await call("GET", "/api/datasets", "/api/datasets", {
      status: 200,
    })) as DatasetPage;
    expect(list.items.map((d) => d.name)).toEqual(["Chara 8 · LoRA", "雨夜街景"]);
    const rain = list.items.find((d) => d.name === "雨夜街景");
    expect(rain?.latest_build?.runs[0]?.status).toBe("done");
    expect(rain?.latest_build?.runs[0]?.stats.patched).toBe(1);
    expect(rain?.latest_build?.runs[0]?.job_id).toBeNull();
    const lora = (await call(
      "GET",
      "/api/datasets/{dataset_id}",
      `/api/datasets/${list.items[0]?.dataset_id}`,
      {
        status: 200,
      },
    )) as Dataset;
    expect(lora.targets[0]?.problems).toEqual([]);
    expect(lora.targets[0]?.bindings.entity).toMatch(/^[0-9A-Z]{26}$/);
    const profiles = (await call("GET", "/api/profiles", "/api/profiles", {
      status: 200,
    })) as ProfileList;
    expect(profiles.items.map((p) => p.target_count)).toEqual([1, 1]);
  });

  it("未登录：M3 接口返回 401", async () => {
    installMockDb({ authenticated: false });
    const id = NO_ULID;
    const cases: [string, string, string][] = [
      ["GET", "/api/profiles", "/api/profiles"],
      ["POST", "/api/profiles", "/api/profiles"],
      ["GET", "/api/profiles/presets", "/api/profiles/presets"],
      ["GET", "/api/profiles/{profile_id}", `/api/profiles/${id}`],
      ["PATCH", "/api/profiles/{profile_id}", `/api/profiles/${id}`],
      ["DELETE", "/api/profiles/{profile_id}", `/api/profiles/${id}`],
      ["GET", "/api/profiles/{profile_id}/versions", `/api/profiles/${id}/versions`],
      ["POST", "/api/profiles/{profile_id}/versions", `/api/profiles/${id}/versions`],
      ["GET", "/api/profiles/{profile_id}/versions/{version}", `/api/profiles/${id}/versions/1`],
      ["GET", "/api/datasets", "/api/datasets"],
      ["POST", "/api/datasets", "/api/datasets"],
      ["GET", "/api/datasets/{dataset_id}", `/api/datasets/${id}`],
      ["PATCH", "/api/datasets/{dataset_id}", `/api/datasets/${id}`],
      ["DELETE", "/api/datasets/{dataset_id}", `/api/datasets/${id}`],
      ["POST", "/api/datasets/{dataset_id}/members/add", `/api/datasets/${id}/members/add`],
      ["POST", "/api/datasets/{dataset_id}/members/remove", `/api/datasets/${id}/members/remove`],
      ["GET", "/api/datasets/{dataset_id}/funnel", `/api/datasets/${id}/funnel`],
      ["POST", "/api/datasets/{dataset_id}/targets", `/api/datasets/${id}/targets`],
      ["PATCH", "/api/targets/{target_id}", `/api/targets/${id}`],
      ["DELETE", "/api/targets/{target_id}", `/api/targets/${id}`],
      ["POST", "/api/datasets/{dataset_id}/preview", `/api/datasets/${id}/preview`],
      ["GET", "/api/datasets/{dataset_id}/builds", `/api/datasets/${id}/builds`],
      ["POST", "/api/datasets/{dataset_id}/builds", `/api/datasets/${id}/builds`],
      ["GET", "/api/builds/{build_id}", `/api/builds/${id}`],
      ["PATCH", "/api/builds/{build_id}", `/api/builds/${id}`],
      ["DELETE", "/api/builds/{build_id}", `/api/builds/${id}`],
      ["POST", "/api/builds/{build_id}/runs", `/api/builds/${id}/runs`],
      ["GET", "/api/runs/{run_id}/outputs", `/api/runs/${id}/outputs`],
      ["GET", "/api/runs/{run_id}/outputs/{asset_id}", `/api/runs/${id}/outputs/${NO_ASSET}`],
      ["GET", "/api/builds/{build_id}/compare", `/api/builds/${id}/compare`],
      ["GET", "/api/builds/{build_id}/compare/members", `/api/builds/${id}/compare/members`],
      ["GET", "/api/runs/{run_id}/compare", `/api/runs/${id}/compare?against=${id}`],
      ["GET", "/api/targets/{target_id}/patches", `/api/targets/${id}/patches`],
      [
        "PUT",
        "/api/targets/{target_id}/patches/{asset_id}",
        `/api/targets/${id}/patches/${NO_ASSET}`,
      ],
      [
        "DELETE",
        "/api/targets/{target_id}/patches/{asset_id}",
        `/api/targets/${id}/patches/${NO_ASSET}`,
      ],
      [
        "POST",
        "/api/targets/{target_id}/patches/{asset_id}/rebase",
        `/api/targets/${id}/patches/${NO_ASSET}/rebase`,
      ],
      ["GET", "/api/exports/roots", "/api/exports/roots"],
      ["POST", "/api/runs/{run_id}/exports", `/api/runs/${id}/exports`],
      ["GET", "/api/runs/{run_id}/export.zip", `/api/runs/${id}/export.zip`],
      ["GET", "/api/exports", "/api/exports"],
      ["GET", "/api/exports/{export_id}", `/api/exports/${id}`],
    ];
    for (const [method, template, path] of cases) {
      await call(method, template, path, {
        body: method === "GET" || method === "DELETE" ? undefined : {},
        status: 401,
      });
    }
  });
});
