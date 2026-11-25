// mock 后端的 M2a 接口符合契约：词表、基准、修订、提议、标注、模型与设置，以及新增的事件。
// 每个响应（含错误响应）都用 contracts/openapi.yaml 的 schema 校验；同时覆盖 mock 实现的提交规则。
import { describe, expect, it } from "vitest";
import type {
  ApiEvent,
  AssetPage,
  Baseline,
  BaselineCommitResult,
  Job,
  Proposal,
  ProposalList,
  RevisionPage,
  Term,
  TermPage,
  TermResolution,
} from "../api/types";
import { validateResponse, validateSchema } from "../test/contract";
import type { MockDb } from "./db";
import { installMockDb } from "./node";

const BASE = "http://localhost:3000";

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

function firstAsset(db: MockDb, filter: Record<string, unknown>) {
  const page = db.queryAssets({ filter: { status: "active", ...filter }, limit: 1 });
  const a = page.items[0];
  if (!a) throw new Error(`no asset for ${JSON.stringify(filter)}`);
  return a;
}

describe("mock 后端 M2a 符合契约", () => {
  it("词表：自动补全、浏览、解析、新建、修改", async () => {
    installMockDb();
    const ac = (await call("GET", "/api/terms", "/api/terms?q=long", { status: 200 })) as TermPage;
    expect(ac.items[0]?.name).toBe("long_hair");
    expect(ac.next_cursor).toBeNull();
    // 别名命中：matched_alias
    const alias = (await call("GET", "/api/terms", "/api/terms?q=longh", {
      status: 200,
    })) as TermPage;
    expect(alias.items.some((t) => t.matched_alias === "longhair")).toBe(true);
    // _ 按字面匹配（近似键中空格与下划线相同）
    const lit = (await call("GET", "/api/terms", "/api/terms?q=school%20u", {
      status: 200,
    })) as TermPage;
    expect(lit.items.map((t) => t.name)).toEqual(
      expect.arrayContaining(["school_uniform", "school uniform"]),
    );
    await call("GET", "/api/terms", "/api/terms?q=a&limit=51", { status: 400 });
    await call("GET", "/api/terms", "/api/terms?category=bogus", { status: 400 });
    const page1 = (await call("GET", "/api/terms", "/api/terms?limit=100&category=general", {
      status: 200,
    })) as TermPage;
    expect(page1.next_cursor).not.toBeNull();
    const page2 = (await call(
      "GET",
      "/api/terms",
      `/api/terms?limit=100&category=general&cursor=${encodeURIComponent(page1.next_cursor ?? "")}`,
      { status: 200 },
    )) as TermPage;
    expect((page2.items[0]?.name ?? "") > (page1.items[99]?.name ?? "")).toBe(true);

    const res = (await call("POST", "/api/terms/resolve", "/api/terms/resolve", {
      body: { names: ["long_hair", "longhair", "Long Hair", "brand_new_term"] },
      status: 200,
    })) as TermResolution;
    expect(res.items[0]?.exact?.name).toBe("long_hair");
    expect(res.items[1]?.alias_of?.name).toBe("long_hair");
    expect(res.items[2]?.near.map((t) => t.name)).toContain("long_hair");
    expect(res.items[3]).toMatchObject({ exact: null, alias_of: null, near: [] });
    await call("POST", "/api/terms/resolve", "/api/terms/resolve", {
      body: { names: ["a,b"] },
      status: 400,
    });

    await call("POST", "/api/terms", "/api/terms", {
      body: { name: "long_hair", category: "general" },
      status: 409,
    });
    const near = await call("POST", "/api/terms", "/api/terms", {
      body: { name: "Long_Hair", category: "general" },
      status: 409,
    });
    expect(near.error.code).toBe("near_duplicate");
    expect(near.error.details.term_ids.length).toBeGreaterThan(0);
    const created = (await call("POST", "/api/terms", "/api/terms", {
      body: { name: "Long_Hair", category: "general", allow_near_duplicate: true },
      status: 201,
    })) as Term;
    await call("POST", "/api/terms", "/api/terms", {
      body: { name: "bad,name", category: "general" },
      status: 400,
    });

    await call("GET", "/api/terms/{term_id}", `/api/terms/${created.term_id}`, { status: 200 });
    await call("GET", "/api/terms/{term_id}", "/api/terms/999999", { status: 404 });
    await call("GET", "/api/terms/{term_id}", "/api/terms/abc", { status: 404 });
    const patched = (await call("PATCH", "/api/terms/{term_id}", `/api/terms/${created.term_id}`, {
      body: { category: "meta", traits: ["quality"], add_aliases: ["LH"] },
      status: 200,
    })) as Term;
    expect(patched).toMatchObject({ category: "meta", traits: ["quality"], aliases: ["LH"] });
    await call("PATCH", "/api/terms/{term_id}", `/api/terms/${created.term_id}`, {
      body: { add_aliases: ["longhair"] },
      status: 409,
    });
    await call("PATCH", "/api/terms/{term_id}", `/api/terms/${created.term_id}`, {
      body: {},
      status: 400,
    });
    // 蕴含成环
    const longHair = res.items[0]?.exact?.term_id ?? 0;
    const veryLong = (
      (await call("GET", "/api/terms", "/api/terms?q=very_long_hair", { status: 200 })) as TermPage
    ).items[0]?.term_id;
    await call("PATCH", "/api/terms/{term_id}", `/api/terms/${longHair}`, {
      body: { implies: [veryLong] },
      status: 409,
    });
    await call("PATCH", "/api/terms/{term_id}", "/api/terms/999999", {
      body: { category: "meta" },
      status: 404,
    });
  });

  it("基准：读取、确认、存草稿、冲突、空操作、回退、清空与修订历史", async () => {
    const db = installMockDb();
    const events: ApiEvent[] = [];
    db.subscribe((e) => events.push(e));
    const asset = firstAsset(db, { review_states: ["empty"] });
    const path = `/api/assets/${asset.asset_id}/baseline`;
    const T = "/api/assets/{asset_id}/baseline";
    const b0 = (await call("GET", T, path, { status: 200 })) as Baseline;
    expect(b0).toMatchObject({ revision: 0, review_state: "empty", nl_language: null });
    await call("GET", T, `/api/assets/${"0".repeat(64)}/baseline`, { status: 404 });

    const content = {
      tags: [" longhair ", "1girl", "long_hair", "brand_new_tag"],
      nl: "  A girl with long hair is standing in the rain.  ",
      rating: "general",
      items: [
        {
          id: "it_1",
          label: "object",
          text: "Girl.",
          bbox: [-10.123, -20.456, 30, 40],
          terms: ["1girl"],
        },
      ],
    };
    const r1 = (await call("POST", T, path, {
      body: { action: "verify", expected_revision: 0, content },
      status: 200,
    })) as BaselineCommitResult;
    expect(r1.changed).toBe(true);
    expect(r1.baseline).toMatchObject({ revision: 1, review_state: "verified", protected: false });
    // 规范化：别名解析、去重、首尾空白、bbox 两位小数
    expect(r1.baseline.content.tags).toEqual(["long_hair", "1girl", "brand_new_tag"]);
    expect(r1.baseline.content.nl).toBe("A girl with long hair is standing in the rain.");
    expect(r1.baseline.content.items[0]?.bbox).toEqual([-10.12, -20.46, 30, 40]);
    expect(r1.baseline.terms.find((t) => t.name === "brand_new_tag")?.category).toBe("unknown");
    expect(r1.baseline.nl_language).toBe("english");

    // 冲突：不做任何修改
    const conflict = await call("POST", T, path, {
      body: { action: "save_draft", expected_revision: 0, content },
      status: 409,
    });
    expect(conflict.error).toMatchObject({
      code: "revision_conflict",
      details: { current_revision: 1 },
    });
    // 空操作
    const same = (await call("POST", T, path, {
      body: { action: "verify", expected_revision: 1, content: r1.baseline.content },
      status: 200,
    })) as BaselineCommitResult;
    expect(same).toMatchObject({ changed: false, baseline: { revision: 1 } });
    // 存草稿：verified 降级为 protected draft
    const r2 = (await call("POST", T, path, {
      body: { action: "save_draft", expected_revision: 1, content: r1.baseline.content },
      status: 200,
    })) as BaselineCommitResult;
    expect(r2.baseline).toMatchObject({ revision: 2, review_state: "draft", protected: true });
    // 校验：items.terms 不在 tags 中、bbox 越界、border 不是整图、名称含逗号
    for (const bad of [
      { ...content, items: [{ ...content.items[0], terms: ["nope"] }] },
      { ...content, items: [{ ...content.items[0], bbox: [-99999, 0, 1, 1] }] },
      { ...content, items: [{ ...content.items[0], label: "border" }] },
      { ...content, tags: ["a,b"] },
      { ...content, items: [{ ...content.items[0], id: "item1" }] },
    ]) {
      const e = await call("POST", T, path, {
        body: { action: "verify", expected_revision: 2, content: bad },
        status: 400,
      });
      expect(e.error.details.path).toBeTruthy();
    }
    // 回退到 1：verified，revision 3
    const r3 = (await call("POST", T, path, {
      body: { action: "revert", expected_revision: 2, to_revision: 1 },
      status: 200,
    })) as BaselineCommitResult;
    expect(r3.baseline).toMatchObject({ revision: 3, review_state: "verified" });
    await call("POST", T, path, {
      body: { action: "revert", expected_revision: 3, to_revision: 3 },
      status: 400,
    });
    // 清空：empty，revision 4
    const r4 = (await call("POST", T, path, {
      body: { action: "clear", expected_revision: 3 },
      status: 200,
    })) as BaselineCommitResult;
    expect(r4.baseline).toMatchObject({ revision: 4, review_state: "empty" });
    // 规范化后为空的确认也是 empty
    await call("POST", T, path, {
      body: { action: "bogus", expected_revision: 4 },
      status: 400,
    });

    const RT = "/api/assets/{asset_id}/baseline/revisions";
    const revs = (await call("GET", RT, `${path}/revisions?limit=2`, {
      status: 200,
    })) as RevisionPage;
    expect(revs.items.map((r) => r.revision)).toEqual([4, 3]);
    const revs2 = (await call(
      "GET",
      RT,
      `${path}/revisions?limit=2&cursor=${encodeURIComponent(revs.next_cursor ?? "")}`,
      { status: 200 },
    )) as RevisionPage;
    expect(revs2.items.map((r) => r.action)).toEqual(["save_draft", "verify"]);
    await call("GET", RT, `${path}/revisions?limit=0`, { status: 400 });
    const DT = "/api/assets/{asset_id}/baseline/revisions/{revision}";
    await call("GET", DT, `${path}/revisions/1`, { status: 200 });
    await call("GET", DT, `${path}/revisions/9`, { status: 404 });
    await call("GET", DT, `${path}/revisions/0`, { status: 404 });

    // 回收站中的资源：409
    db.trash({ kind: "ids", ids: [asset.asset_id] });
    await call("POST", T, path, {
      body: { action: "clear", expected_revision: 4 },
      status: 409,
    });
    await call("GET", T, path, { status: 200 });

    for (const e of events) {
      const r = validateSchema("Event", JSON.parse(JSON.stringify(e)));
      expect(r.errors, e.type).toBe("");
    }
    const types = new Set(events.map((e) => e.type));
    for (const t of ["baseline.changed", "terms.changed", "assets.changed", "library.changed"]) {
      expect(types).toContain(t);
    }
  });

  it("NL 语言检测", async () => {
    installMockDb();
    const T = "/api/nl/language";
    const v = async (text: string) =>
      (await call("POST", T, T, { body: { text }, status: 200 })).verdict;
    expect(await v("A girl with long hair is standing in the rain.")).toBe("english");
    expect(await v("一个女孩站在雨中")).toBe("not_english");
    expect(await v("1girl, solo, long hair")).not.toBe("not_english");
    expect(await v("ok")).toBe("undetermined");
    await call("POST", T, T, { body: { text: 3 }, status: 400 });
  });

  it("提议：读取、随提交接受与拒绝、直接拒绝", async () => {
    const db = installMockDb();
    const candidates = db.queryAssets({
      filter: { status: "active", has_pending_proposals: true },
      limit: 100,
    }).items;
    const asset = candidates.find((a) =>
      db
        .listProposals(a.asset_id, null)
        .some((p) => p.kind === "tags" && p.provider === "builtin:wd14" && p.entries.length >= 3),
    );
    if (!asset) throw new Error("no asset with a WD14 tags proposal");
    const PT = "/api/assets/{asset_id}/proposals";
    const list = (await call("GET", PT, `/api/assets/${asset.asset_id}/proposals`, {
      status: 200,
    })) as ProposalList;
    expect(list.items.length).toBeGreaterThan(0);
    await call("GET", PT, `/api/assets/${asset.asset_id}/proposals?status=bogus`, { status: 400 });
    await call("GET", PT, `/api/assets/${asset.asset_id}/proposals?status=pending&status=applied`, {
      status: 200,
    });
    const tags = list.items.find((p) => p.kind === "tags" && p.provider === "builtin:wd14");
    if (tags?.kind !== "tags") throw new Error("no tags proposal");
    const [first, second, ...rest] = tags.entries;
    if (!first || !second) throw new Error("need two entries");
    const baseline = db.getBaseline(asset.asset_id);
    const T = "/api/assets/{asset_id}/baseline";
    const path = `/api/assets/${asset.asset_id}/baseline`;
    // 拒绝的条目被内容满足：400
    await call("POST", T, path, {
      body: {
        action: "verify",
        expected_revision: baseline.revision,
        content: { ...baseline.content, tags: [...baseline.content.tags, first.tag] },
        reject: [{ proposal_id: tags.proposal_id, keys: [first.key] }],
      },
      status: 400,
    });
    // 不存在的 key：400
    await call("POST", T, path, {
      body: {
        action: "verify",
        expected_revision: baseline.revision,
        content: baseline.content,
        reject: [{ proposal_id: tags.proposal_id, keys: ["add:no_such"] }],
      },
      status: 400,
    });
    // 接受第一条（写进内容），拒绝第二条
    const result = (await call("POST", T, path, {
      body: {
        action: "save_draft",
        expected_revision: baseline.revision,
        content: { ...baseline.content, tags: [...baseline.content.tags, first.tag] },
        reject: [{ proposal_id: tags.proposal_id, keys: [second.key] }],
      },
      status: 200,
    })) as BaselineCommitResult;
    expect(result.changed).toBe(true);
    const after = (
      (await call(
        "GET",
        PT,
        `/api/assets/${asset.asset_id}/proposals?status=pending&status=accepted`,
        {
          status: 200,
        },
      )) as ProposalList
    ).items.find((p) => p.proposal_id === tags.proposal_id) as Proposal;
    expect(after.kind).toBe("tags");
    const res = new Map(after.entries.map((e) => [e.key, e.resolution]));
    expect(res.get(first.key)).toBe("accepted");
    expect(res.get(second.key)).toBe("rejected");
    // 直接拒绝其余条目：没有 open 条目后变为 accepted（至少一条接受）
    const RJ = "/api/proposals/{proposal_id}/reject";
    await call("POST", RJ, `/api/proposals/${tags.proposal_id}/reject`, {
      body: { keys: ["add:no_such"] },
      status: rest.length > 0 ? 400 : 409,
    });
    const rejected = (await call("POST", RJ, `/api/proposals/${tags.proposal_id}/reject`, {
      body: {},
      status: rest.length > 0 ? 200 : 409,
    })) as Proposal;
    if (rest.length > 0) expect(rejected.status).toBe("accepted");
    await call("POST", RJ, `/api/proposals/${tags.proposal_id}/reject`, {
      body: {},
      status: 409,
    });
    await call("POST", RJ, "/api/proposals/01ARZ3NDEKTSV4RRFFQ69G5FAV/reject", {
      body: {},
      status: 404,
    });
    // 带 remove 条目的 fixture
    const fixture = db.removeFixtureAssetId;
    expect(fixture).not.toBeNull();
    const withRemove = (await call("GET", PT, `/api/assets/${fixture}/proposals?status=pending`, {
      status: 200,
    })) as ProposalList;
    expect(
      withRemove.items.some((p) => p.kind === "tags" && p.entries.some((e) => e.op === "remove")),
    ).toBe(true);
  });

  it("资源库：新字段、按词条（含蕴含展开）、分级、protected、待审提议筛选与统计", async () => {
    const db = installMockDb({ assetCount: 400 });
    const stats = await call("GET", "/api/library/stats", "/api/library/stats", { status: 200 });
    expect(stats.by_review_state.draft).toBeGreaterThan(0);
    expect(stats.by_review_state.verified).toBeGreaterThan(0);
    expect(stats.draft_protected).toBeGreaterThan(0);
    expect(stats.with_pending_proposals).toBeGreaterThan(0);
    const Q = "/api/assets/query";
    const q = async (filter: Record<string, unknown>) =>
      (await call("POST", Q, Q, { body: { filter, limit: 500 }, status: 200 })) as AssetPage;
    const longHair = await q({ tags_include: ["long_hair"] });
    const veryLong = await q({ tags_include: ["very_long_hair"] });
    // very_long_hair → long_hair：包含 long_hair 的结果也包含只有 very_long_hair 的资源
    for (const a of veryLong.items) {
      expect(longHair.items.some((x) => x.asset_id === a.asset_id)).toBe(true);
    }
    expect((await q({ tags_include: ["longhair"] })).total).toBe(longHair.total);
    expect((await q({ tags_include: ["no_such_term"] })).total).toBe(0);
    const all = (await q({})).total;
    expect((await q({ tags_exclude: ["no_such_term"] })).total).toBe(all);
    expect((await q({ tags_exclude: ["long_hair"] })).total).toBe(all - longHair.total);
    const prot = await q({ protected: true });
    expect(prot.total).toBe(stats.draft_protected);
    for (const a of prot.items) expect(a).toMatchObject({ review_state: "draft", protected: true });
    const pending = await q({ has_pending_proposals: true });
    expect(pending.total).toBe(stats.with_pending_proposals);
    for (const a of pending.items) expect(a.pending_proposals).toBeGreaterThan(0);
    const rated = await q({ ratings: ["explicit", "questionable"] });
    for (const a of rated.items) expect(["explicit", "questionable"]).toContain(a.rating);
    await call("POST", Q, Q, { body: { filter: { tags_include: ["a,b"] } }, status: 400 });
    await call("POST", Q, Q, { body: { filter: { ratings: ["nsfw"] } }, status: 400 });
    expect(db.stats().by_review_state.draft).toBe(stats.by_review_state.draft);
  });

  it("标注、模型与设置", async () => {
    const db = installMockDb({ assetCount: 120 });
    const events: ApiEvent[] = [];
    db.subscribe((e) => events.push(e));
    await call("GET", "/api/annotators", "/api/annotators", { status: 200 });
    const models = await call("GET", "/api/models", "/api/models", { status: 200 });
    expect(models.items.map((m: { model_id: string }) => m.model_id)).toEqual([
      "wd-eva02-large-tagger-v3",
      "wd-swinv2-tagger-v3",
      "wd-vit-tagger-v3",
    ]);
    await call("POST", "/api/models/rescan", "/api/models/rescan", { status: 200 });
    const TT = "/api/models/{model_id}/test";
    const test = await call("POST", TT, "/api/models/wd-vit-tagger-v3/test", {
      body: {},
      status: 200,
    });
    expect(test.load_ms).toBeGreaterThan(0);
    const again = await call("POST", TT, "/api/models/wd-vit-tagger-v3/test", {
      body: { asset_id: db.assetAt(0)?.asset_id },
      status: 200,
    });
    expect(again.load_ms).toBe(0);
    await call("POST", TT, "/api/models/wd-eva02-large-tagger-v3/test", { body: {}, status: 409 });
    await call("POST", TT, "/api/models/nope/test", { body: {}, status: 404 });
    await call("POST", TT, "/api/models/wd-vit-tagger-v3/test", {
      body: { asset_id: "f".repeat(64) },
      status: 404,
    });
    await call("POST", TT, "/api/models/wd-vit-tagger-v3/test", {
      body: { asset_id: "nope" },
      status: 400,
    });

    await call("GET", "/api/settings", "/api/settings", { status: 200 });
    await call("PATCH", "/api/settings", "/api/settings", {
      body: { autofill: { rating: null } },
      status: 200,
    });
    await call("PATCH", "/api/settings", "/api/settings", {
      body: { autofill: { nl: "builtin:wd14" } },
      status: 400,
    });

    const A = "/api/annotate";
    const selection = { kind: "filter", filter: { status: "active" } };
    await call("POST", A, A, {
      body: { selection, runs: [{ provider: "builtin:wd14", model_id: "nope" }] },
      status: 404,
    });
    const unavailable = await call("POST", A, A, {
      body: {
        selection,
        runs: [{ provider: "builtin:wd14", model_id: "wd-eva02-large-tagger-v3" }],
      },
      status: 409,
    });
    expect(unavailable.error).toMatchObject({
      code: "model_unavailable",
      details: { problem: "files_missing" },
    });
    await call("POST", A, A, {
      body: {
        selection,
        runs: [{ provider: "builtin:wd14", model_id: "wd-vit-tagger-v3", general_threshold: 1.2 }],
      },
      status: 400,
    });
    const before = db.stats();
    const job = (await call("POST", A, A, {
      body: { selection, runs: [{ provider: "builtin:wd14", model_id: "wd-vit-tagger-v3" }] },
      status: 202,
    })) as Job;
    expect(job.kind).toBe("annotate");
    expect(job.subject).toBe("wd-vit-tagger-v3");
    const done = await waitForJob(db, job.job_id);
    expect(done.status).toBe("done");
    expect(done.result?.kind).toBe("annotate");
    if (done.result?.kind !== "annotate") throw new Error("result");
    expect(done.result.imported_terms).toBeGreaterThan(0);
    expect(done.result.auto_filled).toBeGreaterThan(0);
    expect(done.result.proposed).toBeGreaterThan(0);
    // 自动填充只写 empty 与未保护的 draft：empty 全部变为 draft
    expect(db.stats().by_review_state.empty).toBe(0);
    expect(db.stats().by_review_state.verified).toBe(before.by_review_state.verified);
    const models2 = await call("GET", "/api/models", "/api/models", { status: 200 });
    expect(
      models2.items.find((m: { model_id: string }) => m.model_id === "wd-vit-tagger-v3")
        .vocabulary_imported,
    ).toBe(true);
    // 同样参数再跑一次：没有新提议，标签表不再导入
    const job2 = (await call("POST", A, A, {
      body: { selection, runs: [{ provider: "builtin:wd14", model_id: "wd-vit-tagger-v3" }] },
      status: 202,
    })) as Job;
    const done2 = await waitForJob(db, job2.job_id);
    if (done2.result?.kind !== "annotate") throw new Error("result");
    expect(done2.result).toMatchObject({ proposed: 0, auto_filled: 0, imported_terms: 0 });
    // 没有资源时任务立即 done
    const none = (await call("POST", A, A, {
      body: {
        selection: { kind: "filter", filter: { tags_include: ["no_such_term"] } },
        runs: [{ provider: "builtin:wd14", model_id: "wd-vit-tagger-v3" }],
      },
      status: 202,
    })) as Job;
    expect(none).toMatchObject({ status: "done", progress: { total: 0 } });

    for (const e of events) {
      const r = validateSchema("Event", JSON.parse(JSON.stringify(e)));
      expect(r.errors, e.type).toBe("");
    }
    const types = new Set(events.map((e) => e.type));
    for (const t of [
      "baseline.changed",
      "proposals.changed",
      "terms.changed",
      "settings.changed",
      "job.updated",
    ]) {
      expect(types).toContain(t);
    }
  });

  it("运行库缺失时模型不可用", async () => {
    installMockDb({ modelRuntime: "runtime_missing" });
    const models = await call("GET", "/api/models", "/api/models", { status: 200 });
    expect(models.runtime).toMatchObject({ status: "unavailable", problem: "runtime_missing" });
    const annotators = await call("GET", "/api/annotators", "/api/annotators", { status: 200 });
    expect(annotators.items[0].available).toBe(false);
  });
});
