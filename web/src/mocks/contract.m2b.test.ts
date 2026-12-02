// mock 后端的 M2b 接口符合契约：资源库词表的浏览与补全、弃用与镜像、参考词库、等价与统一、实体，
// 以及抽检批次与问题队列。每个响应（含错误响应）都用 contracts/openapi.yaml 的 schema 校验。
import { describe, expect, it } from "vitest";
import type {
  ApiEvent,
  Entity,
  EntityPage,
  EquivalenceGroup,
  EquivalenceRemoveResult,
  Job,
  ReferenceTermPage,
  ReferenceVocabulary,
  ReferenceVocabularyList,
  Term,
  TermPage,
  TermResolution,
  TermUnifyPreview,
} from "../api/types";
import { downloadFileName } from "../lib/dragDrop";
import { validateResponse, validateSchema } from "../test/contract";
import type { MockDb } from "./db";
import { installMockDb } from "./node";

const BASE = "http://localhost:3000";

interface NamedPart {
  name: string;
  filename?: string;
  contentType?: string;
  data: Uint8Array;
}

/** 手工构造 multipart/form-data（jsdom 的 FormData 不能交给 Node 的 fetch 序列化） */
function multipart(parts: NamedPart[]): { body: Uint8Array; contentType: string } {
  const boundary = "----descrit-m2b-boundary";
  const enc = new TextEncoder();
  const chunks: Uint8Array[] = [];
  for (const p of parts) {
    const filename = p.filename === undefined ? "" : `; filename="${p.filename}"`;
    chunks.push(
      enc.encode(
        `--${boundary}\r\nContent-Disposition: form-data; name="${p.name}"${filename}\r\nContent-Type: ${p.contentType ?? "application/octet-stream"}\r\n\r\n`,
      ),
    );
    chunks.push(p.data);
    chunks.push(enc.encode("\r\n"));
  }
  chunks.push(enc.encode(`--${boundary}--\r\n`));
  const size = chunks.reduce((n, c) => n + c.length, 0);
  const body = new Uint8Array(size);
  let at = 0;
  for (const c of chunks) {
    body.set(c, at);
    at += c.length;
  }
  return { body, contentType: `multipart/form-data; boundary=${boundary}` };
}

async function call(
  method: string,
  template: string,
  path: string,
  init: { body?: unknown; form?: NamedPart[]; status: number },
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
  const type = res.headers.get("content-type") ?? "";
  const data = type.includes("application/json") ? await res.json() : null;
  expect(res.status, `${method} ${path} ${JSON.stringify(data)}`).toBe(init.status);
  const result = validateResponse(method, template, res.status, data);
  expect(result.errors, `${method} ${path} → ${res.status}`).toBe("");
  return data;
}

/** 等任务结束，结束后的任务经 GET /api/jobs/{job_id} 取得（按契约 schema 校验 kind 与 result） */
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

function recordEvents(db: MockDb): ApiEvent[] {
  const events: ApiEvent[] = [];
  db.subscribe((e) => events.push(e));
  return events;
}

const enc = (s: string) => new TextEncoder().encode(s);
const json = (v: unknown) => enc(JSON.stringify(v));

describe("mock 后端 M2b 符合契约 · 词表", () => {
  it("资源库词表：补全（in_use、弃用、等价名称）、浏览（sort / contains / in_use / 游标 / include_deprecated）", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const T = "/api/terms";
    // 补全默认不返回已弃用的词条
    const ac = (await call("GET", T, "/api/terms?q=Hair_Orn", { status: 200 })) as TermPage;
    expect(ac.items.some((x) => x.name === "Hair_Ornament")).toBe(false);
    const withDep = (await call("GET", T, "/api/terms?q=Hair_Orn&include_deprecated=true", {
      status: 200,
    })) as TermPage;
    expect(withDep.items.find((x) => x.name === "Hair_Ornament")?.deprecated).toBe(true);
    // in_use：只返回 usage > 0 的
    const used = (await call("GET", T, "/api/terms?q=a&in_use=true&limit=50", {
      status: 200,
    })) as TermPage;
    expect(used.items.length).toBeGreaterThan(0);
    expect(used.items.every((x) => x.usage > 0)).toBe(true);
    // 通过等价的参考词条名称命中（school_uniform 组中有 danbooru 的 school_uniform；这里用资源库外的写法验证不了，
    // 改为验证组成员都能被找到、且 matched_equivalent 的取值合法）
    const eq = (await call("GET", T, "/api/terms?q=school", { status: 200 })) as TermPage;
    expect(eq.items.map((x) => x.name)).toEqual(
      expect.arrayContaining(["school_uniform", "school uniform"]),
    );
    await call("GET", T, "/api/terms?q=a&contains=b", { status: 400 });
    await call("GET", T, "/api/terms?sort=bogus", { status: 400 });
    // 浏览：按 usage 降序，游标翻页不重复
    const p1 = (await call("GET", T, "/api/terms?sort=usage&limit=50", {
      status: 200,
    })) as TermPage;
    const usages = p1.items.map((x) => x.usage);
    expect([...usages].sort((a, b) => b - a)).toEqual(usages);
    expect(p1.next_cursor).not.toBeNull();
    const p2 = (await call(
      "GET",
      T,
      `/api/terms?sort=usage&limit=50&cursor=${encodeURIComponent(p1.next_cursor ?? "")}`,
      { status: 200 },
    )) as TermPage;
    const ids = new Set(p1.items.map((x) => x.term_id));
    expect(p2.items.some((x) => ids.has(x.term_id))).toBe(false);
    expect(p2.items[0]?.usage ?? 0).toBeLessThanOrEqual(usages[usages.length - 1] ?? 0);
    // contains 匹配别名的近似键
    const c = (await call("GET", T, "/api/terms?contains=long%20hair", {
      status: 200,
    })) as TermPage;
    expect(c.items.map((x) => x.name)).toEqual(
      expect.arrayContaining(["long_hair", "very_long_hair"]),
    );
    const inUse = (await call("GET", T, "/api/terms?in_use=true&limit=500", {
      status: 200,
    })) as TermPage;
    expect(inUse.items.every((x) => x.usage > 0)).toBe(true);
    // 实体：Term.entity 与 TermMatch.entity
    const chara = db.terms.byNameRow("chara_8_(vale)");
    const term = (await call("GET", "/api/terms/{term_id}", `/api/terms/${chara?.id}`, {
      status: 200,
    })) as Term;
    expect(term.entity?.name).toBe("Chara 8");
  });

  it("弃用、替代与镜像：校验与对称维护", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const P = "/api/terms/{term_id}";
    const a = db.terms.byNameRow("facing_left");
    const b = db.terms.byNameRow("from_side");
    const c = db.terms.byNameRow("from_behind");
    if (!a || !b || !c) throw new Error("fixture");
    // replaced_by 只能在弃用时设置
    await call("PATCH", P, `/api/terms/${a.id}`, { body: { replaced_by: b.id }, status: 400 });
    const dep = (await call("PATCH", P, `/api/terms/${a.id}`, {
      body: { deprecated: true, replaced_by: b.id },
      status: 200,
    })) as Term;
    expect(dep).toMatchObject({ deprecated: true, replaced_by: { name: "from_side" } });
    // 不得替代为已弃用的词条或自身
    await call("PATCH", P, `/api/terms/${c.id}`, {
      body: { deprecated: true, replaced_by: a.id },
      status: 400,
    });
    // 取消弃用同时清除替代
    const undep = (await call("PATCH", P, `/api/terms/${a.id}`, {
      body: { deprecated: false },
      status: 200,
    })) as Term;
    expect(undep).toMatchObject({ deprecated: false, replaced_by: null });
    // 镜像对称
    const m = (await call("PATCH", P, `/api/terms/${a.id}`, {
      body: { mirror_of: b.id },
      status: 200,
    })) as Term;
    expect(m.mirror_of?.name).toBe("from_side");
    const other = (await call("GET", P, `/api/terms/${b.id}`, { status: 200 })) as Term;
    expect(other.mirror_of?.name).toBe("facing_left");
    // 已有其它镜像：409
    await call("PATCH", P, `/api/terms/${c.id}`, { body: { mirror_of: b.id }, status: 409 });
    // 清除双方
    await call("PATCH", P, `/api/terms/${b.id}`, { body: { mirror_of: null }, status: 200 });
    const cleared = (await call("GET", P, `/api/terms/${a.id}`, { status: 200 })) as Term;
    expect(cleared.mirror_of).toBeNull();
    // implied_by：very_long_hair 蕴含 long_hair
    const lh = db.terms.byNameRow("long_hair");
    const lt = (await call("GET", P, `/api/terms/${lh?.id}`, { status: 200 })) as Term;
    expect(lt.implied_by.map((x) => x.name)).toContain("very_long_hair");
    expect(lt.equivalence?.members.length).toBeGreaterThanOrEqual(2);
  });

  it("参考词库：列表、导入（CSV / JSON / 每行一个名称）、映射、排序、启用、删除；unknown 词条补全分类", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const events = recordEvents(db);
    const L = "/api/reference-vocabularies";
    const list = (await call("GET", L, L, { status: 200 })) as ReferenceVocabularyList;
    // 两个模型登记的（默认启用）与两个导入的
    expect(list.items.filter((v) => v.origin.kind === "model").every((v) => v.enabled)).toBe(true);
    expect(list.items.map((v) => v.priority)).toEqual(list.items.map((_, i) => i));
    const model = list.items.find((v) => v.origin.kind === "model");
    if (!model) throw new Error("no model vocabulary");
    // 模型登记的按 booru 预设映射 0 / 4，rating 行不登记
    expect(model.source_categories.map((x) => [x.value, x.maps_to])).toEqual(
      expect.arrayContaining([
        ["0", "general"],
        ["4", "character"],
      ]),
    );
    // CSV：表头、引号、分类与次数
    const csv = 'name,category,count\nlamp_halo,0,120\n"quoted, name",4,9\nrating_x,9,1\n';
    const imported = (await call("POST", L, L, {
      form: [
        { name: "file", filename: "tags.csv", data: enc(csv) },
        {
          name: "options",
          contentType: "application/json",
          data: json({ name: "my-csv", format: "csv", csv: { has_header: true } }),
        },
      ],
      status: 201,
    })) as ReferenceVocabulary;
    expect(imported).toMatchObject({ name: "my-csv", term_count: 3, enabled: true });
    expect(imported.priority).toBe(list.items.length);
    expect(imported.source_categories.find((x) => x.value === "9")?.maps_to).toBe("exclude");
    // 导入后 unknown 的 lamp_halo 改为 general（已启用的参考词库中同名、映射为具体分类）
    expect(db.terms.byNameRow("lamp_halo")?.category).toBe("general");
    expect(events.some((e) => e.type === "reference_vocabularies.changed")).toBe(true);
    expect(events.some((e) => e.type === "terms.changed")).toBe(true);
    // 同名 409；无法解析 400；JSON 与每行一个名称
    await call("POST", L, L, {
      form: [
        { name: "file", filename: "a.txt", data: enc("x\n") },
        { name: "options", data: json({ name: "my-csv", format: "lines" }) },
      ],
      status: 409,
    });
    await call("POST", L, L, {
      form: [
        { name: "file", filename: "bad.json", data: enc("{oops") },
        { name: "options", data: json({ name: "bad", format: "json" }) },
      ],
      status: 400,
    });
    const js = (await call("POST", L, L, {
      form: [
        {
          name: "file",
          filename: "t.json",
          data: json([{ name: "a_b", category: 0, count: 3 }, { name: "c" }]),
        },
        { name: "options", data: json({ name: "js", format: "json", category_preset: "none" }) },
      ],
      status: 201,
    })) as ReferenceVocabulary;
    expect(js.source_categories.every((x) => x.maps_to === "unknown")).toBe(true);
    // 映射、启用、名称冲突
    const V = "/api/reference-vocabularies/{vocabulary_id}";
    const patched = (await call("PATCH", V, `${L}/${js.vocabulary_id}`, {
      body: { category_map: { "0": "meta" }, enabled: false },
      status: 200,
    })) as ReferenceVocabulary;
    expect(patched.enabled).toBe(false);
    expect(patched.source_categories.find((x) => x.value === "0")?.maps_to).toBe("meta");
    expect(patched.source_categories.find((x) => x.value === "")?.maps_to).toBe("unknown");
    await call("PATCH", V, `${L}/${js.vocabulary_id}`, { body: { name: "my-csv" }, status: 409 });
    await call("PATCH", V, `${L}/${js.vocabulary_id}`, { body: {}, status: 400 });
    // 排序：必须正好是全部参考词库
    const all = (await call("GET", L, L, { status: 200 })) as ReferenceVocabularyList;
    const ids = all.items.map((v) => v.vocabulary_id);
    await call("POST", `${L}/order`, `${L}/order`, {
      body: { vocabulary_ids: ids.slice(1) },
      status: 400,
    });
    const reordered = (await call("POST", `${L}/order`, `${L}/order`, {
      body: { vocabulary_ids: [...ids].reverse() },
      status: 200,
    })) as ReferenceVocabularyList;
    expect(reordered.items.map((v) => v.vocabulary_id)).toEqual([...ids].reverse());
    // 删除：模型登记的 409；导入的 204，之后 404
    await call("DELETE", V, `${L}/${model.vocabulary_id}`, { status: 409 });
    await call("DELETE", V, `${L}/${js.vocabulary_id}`, { status: 204 });
    await call("GET", V, `${L}/${js.vocabulary_id}`, { status: 404 });
  });

  it("参考词条：补全建议（前缀先于包含、只在已启用的、exclude 不返回、library_term）与浏览（游标）", async () => {
    installMockDb({ itemDelayMs: 0 });
    const R = "/api/reference-terms";
    const s = (await call("GET", R, `${R}?q=holding`, { status: 200 })) as ReferenceTermPage;
    expect(s.next_cursor).toBeNull();
    expect(s.items[0]?.name.startsWith("holding")).toBe(true);
    // exclude：分级的 rating 行不返回
    const ex = (await call("GET", R, `${R}?q=questionable`, { status: 200 })) as ReferenceTermPage;
    expect(ex.items.some((x) => x.name === "questionable")).toBe(false);
    // 未启用的参考词库（my-tags）不参与建议
    const off = (await call("GET", R, `${R}?q=bokeh`, { status: 200 })) as ReferenceTermPage;
    expect(off.items).toEqual([]);
    await call("GET", R, `${R}?q=a&limit=51`, { status: 400 });
    // 浏览：必须且只能一个 vocabulary_id
    await call("GET", R, R, { status: 400 });
    const vocabs = (await call(
      "GET",
      "/api/reference-vocabularies",
      "/api/reference-vocabularies",
      { status: 200 },
    )) as ReferenceVocabularyList;
    const dan = vocabs.items.find((v) => v.name === "danbooru-2024");
    // library_term：同名的资源库词条（模型登记的 holding 没有 count，排在前缀匹配的最后，所以只查 danbooru-2024）
    const h = (await call("GET", R, `${R}?q=holding&vocabulary_id=${dan?.vocabulary_id}`, {
      status: 200,
    })) as ReferenceTermPage;
    expect(h.items.find((x) => x.name === "holding")?.library_term?.name).toBe("holding");
    const b1 = (await call("GET", R, `${R}?vocabulary_id=${dan?.vocabulary_id}&limit=100`, {
      status: 200,
    })) as ReferenceTermPage;
    expect(b1.items).toHaveLength(100);
    const b2 = (await call(
      "GET",
      R,
      `${R}?vocabulary_id=${dan?.vocabulary_id}&limit=100&cursor=${encodeURIComponent(b1.next_cursor ?? "")}`,
      { status: 200 },
    )) as ReferenceTermPage;
    expect((b2.items[0]?.name ?? "") > (b1.items[99]?.name ?? "")).toBe(true);
  });

  it("参考词条：先去掉 exclude、再按 priority 去重、最后按有效分类筛选（建议、浏览与解析）、不存在的参考词库 404、短查询的包含匹配范围", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const L = "/api/reference-vocabularies";
    const R = "/api/reference-terms";
    const importCsv = async (name: string, csv: string) =>
      (await call("POST", L, L, {
        form: [
          { name: "file", filename: `${name}.csv`, data: enc(csv) },
          { name: "options", data: json({ name, format: "csv", enabled: true }) },
        ],
        status: 201,
      })) as ReferenceVocabulary;
    // 来源分类去掉首尾空白；9 → exclude
    const a = await importCsv("pa", "dup_name, 0 ,5\nex_name,9,100\nzz_qx_hot,0,0\n");
    const b = await importCsv("pb", "dup_name,4,500\nex_name,0,50\n");
    expect(a.source_categories.map((x) => x.value)).toEqual(["0", "9"]);
    const q = (s: string) =>
      call(
        "GET",
        R,
        `${R}?q=${s}&vocabulary_id=${a.vocabulary_id}&vocabulary_id=${b.vocabulary_id}`,
        {
          status: 200,
        },
      ) as Promise<ReferenceTermPage>;
    // 同名一条：priority 在前的 pa，按它的 count
    const dup = await q("dup_name");
    expect(dup.items.map((x) => [x.vocabulary_name, x.category, x.count])).toEqual([
      ["pa", "general", 5],
    ]);
    // 分类筛选按去重后胜出那条（pa：general）的分类：pb 中是 character 也不返回
    expect((await q("dup_name&category=character")).items).toEqual([]);
    expect((await q("dup_name&category=general")).items.map((x) => x.vocabulary_name)).toEqual([
      "pa",
    ]);
    // pa 中映射为 exclude 的不返回；取下一个参考词库中的同名词条（与解析的 references 一致）
    const ex = await q("ex_name");
    expect(ex.items.map((x) => [x.vocabulary_name, x.category])).toEqual([["pb", "general"]]);
    const res = (await call("POST", "/api/terms/resolve", "/api/terms/resolve", {
      body: { names: ["ex_name"] },
      status: 200,
    })) as TermResolution;
    expect(res.items[0]?.references.map((r) => r.vocabulary_name)).toEqual(["pb"]);
    // 浏览也不返回 exclude
    const browse = (await call("GET", R, `${R}?vocabulary_id=${a.vocabulary_id}`, {
      status: 200,
    })) as ReferenceTermPage;
    expect(browse.items.map((x) => x.name)).toEqual(["dup_name", "zz_qx_hot"]);
    // 不存在的参考词库：建议与浏览都 404
    const missing = "01J0000000000000000000ZZZZ";
    await call("GET", R, `${R}?q=dup&vocabulary_id=${missing}`, { status: 404 });
    await call("GET", R, `${R}?vocabulary_id=${missing}`, { status: 404 });
    // 不足 3 个字符的包含匹配只在 count 最高的 5 000 个中查找；前缀匹配不受此限
    const fill = Array.from({ length: 5000 }, (_, i) => `fill_${i},0,${1000 + i}`).join("\n");
    const c = await importCsv("pc", `${fill}\nzz_qx_tail,0,0\nqx_low,0,0\nzz_qx_hot,0,999999\n`);
    const inC = (s: string) =>
      call("GET", R, `${R}?q=${s}&vocabulary_id=${c.vocabulary_id}`, {
        status: 200,
      }) as Promise<ReferenceTermPage>;
    expect((await inC("qx")).items.map((x) => x.name)).toEqual(["qx_low", "zz_qx_hot"]);
    expect((await inC("qx_")).items.map((x) => x.name)).toEqual([
      "qx_low",
      "zz_qx_hot",
      "zz_qx_tail",
    ]);
    // 范围只决定哪些名称参与：zz_qx_hot 因 pc 中的次数进入范围，返回的仍是 priority 在前的 pa 中的那条
    const both = (await call(
      "GET",
      R,
      `${R}?q=qx&vocabulary_id=${a.vocabulary_id}&vocabulary_id=${c.vocabulary_id}`,
      { status: 200 },
    )) as ReferenceTermPage;
    expect(both.items.map((x) => [x.vocabulary_name, x.name, x.count])).toEqual([
      ["pc", "qx_low", 0],
      ["pa", "zz_qx_hot", 0],
    ]);
    // 提议的分类：提供方参考词库把名称映射为 exclude 时为 unknown
    const model = db.terms.refs.ordered().find((v) => v.origin.kind === "model");
    const name = model?.terms.find((r) => r.source === "0" && !db.terms.byNameRow(r.name))?.name;
    if (!model || !name) throw new Error("no model reference term outside the library");
    expect(db.terms.proposalCategory(name, model.id)).toBe("general");
    await call("PATCH", "/api/reference-vocabularies/{vocabulary_id}", `${L}/${model.id}`, {
      body: { category_map: { "0": "exclude" } },
      status: 200,
    });
    expect(db.terms.proposalCategory(name, model.id)).toBe("unknown");
  });

  it("等价：记录（对称、传递、一个参考词库至多一个成员、成环）、移除与解散、解析与筛选按等价类展开", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const E = "/api/equivalences";
    const lib = (n: string) => ({ kind: "library", term_id: db.terms.byNameRow(n)?.id ?? 0 });
    const dan = [...db.terms.refs.vocabs.values()].find((v) => v.name === "danbooru-2024");
    const ref = (n: string) => ({
      kind: "reference",
      reference_term_id: dan?.byName.get(n)?.id ?? 0,
    });
    const before = db.queryAssets({
      filter: { status: "active", tags_include: ["rain"] },
      limit: 1,
    }).total;
    const night = db.queryAssets({
      filter: { status: "active", tags_include: ["night"] },
      limit: 1,
    }).total;
    const g = (await call("POST", E, E, {
      body: { a: lib("rain"), b: lib("night") },
      status: 200,
    })) as EquivalenceGroup;
    expect(g.members.map((m) => (m.kind === "library" ? m.term.name : ""))).toEqual([
      "night",
      "rain",
    ]);
    // 传递：再加 danbooru 的 rain 参考词条
    const g2 = (await call("POST", E, E, {
      body: { a: ref("rain"), b: lib("night") },
      status: 200,
    })) as EquivalenceGroup;
    expect(g2.group_id).toBe(g.group_id);
    expect(g2.members).toHaveLength(3);
    // 同一参考词库的第二个成员：409
    await call("POST", E, E, { body: { a: ref("night"), b: lib("rain") }, status: 409 });
    await call("POST", E, E, { body: { a: lib("rain"), b: lib("rain") }, status: 400 });
    await call("POST", E, E, {
      body: { a: lib("rain"), b: { kind: "library", term_id: 999999 } },
      status: 404,
    });
    // 成环：very_long_hair 蕴含 long_hair，二者等价会成环
    await call("POST", E, E, {
      body: { a: lib("very_long_hair"), b: lib("long_hair") },
      status: 409,
    });
    // 筛选按等价类展开：rain 也命中只有 night 的资源
    const after = db.queryAssets({
      filter: { status: "active", tags_include: ["rain"] },
      limit: 1,
    }).total;
    expect(after).toBeGreaterThan(Math.max(before, night) - 1);
    expect(after).toBeGreaterThanOrEqual(night);
    // 解析：equivalent_of 与 references
    const res = (await call("POST", "/api/terms/resolve", "/api/terms/resolve", {
      body: { names: ["rain"] },
      status: 200,
    })) as TermResolution;
    expect(res.items[0]?.references.map((r) => r.vocabulary_name)).toContain("danbooru-2024");
    // 组
    await call("GET", `${E}/{group_id}`, `${E}/${g.group_id}`, { status: 200 });
    // 移除：剩两个；再移除一个时解散
    const r1 = (await call("POST", `${E}/remove`, `${E}/remove`, {
      body: { member: ref("rain") },
      status: 200,
    })) as EquivalenceRemoveResult;
    expect(r1.group?.members).toHaveLength(2);
    const r2 = (await call("POST", `${E}/remove`, `${E}/remove`, {
      body: { member: lib("rain") },
      status: 200,
    })) as EquivalenceRemoveResult;
    expect(r2.group).toBeNull();
    await call("POST", `${E}/remove`, `${E}/remove`, {
      body: { member: lib("rain") },
      status: 409,
    });
    await call("GET", `${E}/{group_id}`, `${E}/${g.group_id}`, { status: 404 });
    expect(
      db.queryAssets({ filter: { status: "active", tags_include: ["rain"] }, limit: 1 }).total,
    ).toBe(before);
  });

  it("统一资源库中的词条记录：预览（按审核状态）、任务改写基准（状态不变、term_unify 修订）、同时弃用", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const a = db.terms.byNameRow("school_uniform");
    const b = db.terms.byNameRow("school uniform");
    if (!a || !b) throw new Error("fixture");
    const gid = db.terms.groupIdOfTerm(a.id) ?? "";
    const U = "/api/equivalences/{group_id}/unify";
    await call("POST", `${U}/preview`, `/api/equivalences/${gid}/unify/preview`, {
      body: { representative: 999999 },
      status: 400,
    });
    const preview = (await call("POST", `${U}/preview`, `/api/equivalences/${gid}/unify/preview`, {
      body: { representative: a.id },
      status: 200,
    })) as TermUnifyPreview;
    expect(preview.rewrites.map((r) => r.term.name)).toEqual(["school uniform"]);
    const touched = db
      .queryAssets({ filter: { status: "active", tags_include: ["school uniform"] }, limit: 500 })
      .items.filter((x) => db.getBaseline(x.asset_id).content.tags.includes("school uniform"));
    const states = new Map(touched.map((x) => [x.asset_id, db.getBaseline(x.asset_id)]));
    const job = (await call("POST", U, `/api/equivalences/${gid}/unify`, {
      body: { representative: a.id, deprecate_others: true },
      status: 202,
    })) as Job;
    expect(job.kind).toBe("term_unify");
    expect(job.subject).toBe("school_uniform");
    const done = await waitForJob(db, job.job_id);
    expect(done.result).toMatchObject({ kind: "term_unify", rewritten: preview.total });
    for (const [id, before] of states) {
      const now = db.getBaseline(id);
      expect(now.content.tags).not.toContain("school uniform");
      expect(now.content.tags).toContain("school_uniform");
      expect(now.review_state).toBe(before.review_state);
      expect(now.protected).toBe(before.protected);
      expect(now.revision).toBe(before.revision + 1);
    }
    expect(db.terms.byNameRow("school uniform")).toMatchObject({ deprecated: true, usage: 0 });
    // 没有其它资源库成员时 409 不会发生（school uniform 仍在组中）；代表必须是资源库成员
    await call("POST", U, `/api/equivalences/${gid}/unify`, {
      body: { representative: 999999 },
      status: 400,
    });
  });

  it("实体：列表、新建（分类对应、已关联 409、固有属性不得含身份词条）、修改、删除；改已关联词条的分类 409", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const L = "/api/entities";
    const list = (await call("GET", L, `${L}?kind=character`, { status: 200 })) as EntityPage;
    expect(list.items.map((e) => e.name)).toEqual(["Chara 8"]);
    expect(list.items[0]?.asset_count).toBeGreaterThanOrEqual(0);
    await call("GET", L, `${L}?kind=bogus`, { status: 400 });
    const id = (n: string) => db.terms.byNameRow(n)?.id ?? 0;
    // 分类不对应：400；已关联到其它实体：409
    await call("POST", L, L, {
      body: { kind: "character", name: "X", terms: [id("rain")] },
      status: 400,
    });
    await call("POST", L, L, {
      body: { kind: "character", name: "X", terms: [id("chara_8_(vale)")] },
      status: 409,
    });
    await call("POST", L, L, {
      body: {
        kind: "character",
        name: "Chara 9",
        terms: [id("chara_9_(vale)")],
        intrinsics: [id("chara_9_(vale)")],
      },
      status: 400,
    });
    const e = (await call("POST", L, L, {
      body: {
        kind: "character",
        name: "Chara 9",
        terms: [id("chara_9_(vale)")],
        intrinsics: [id("blue_eyes")],
      },
      status: 201,
    })) as Entity;
    await call("POST", L, L, { body: { kind: "character", name: "Chara 9" }, status: 409 });
    const E = "/api/entities/{entity_id}";
    const patched = (await call("PATCH", E, `${L}/${e.entity_id}`, {
      body: { note: "n", intrinsics: [id("blue_eyes"), id("smile")] },
      status: 200,
    })) as Entity;
    expect(patched.intrinsics.map((t) => t.name)).toEqual(["blue_eyes", "smile"]);
    // 改已关联词条的分类：409
    await call("PATCH", "/api/terms/{term_id}", `/api/terms/${id("chara_9_(vale)")}`, {
      body: { category: "general" },
      status: 409,
    });
    await call("DELETE", E, `${L}/${e.entity_id}`, { status: 204 });
    await call("GET", E, `${L}/${e.entity_id}`, { status: 404 });
    expect(db.terms.byNameRow("chara_9_(vale)")?.entityId).toBeNull();
  });

  it("新事件按 Event 校验", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const events = recordEvents(db);
    db.createEntity({ kind: "object", name: "Lamp", terms: [db.terms.byNameRow("lamp")?.id ?? 0] });
    expect(events.map((e) => e.type)).toEqual(
      expect.arrayContaining(["entities.changed", "terms.changed"]),
    );
    for (const e of events) expect(validateSchema("Event", e).errors).toBe("");
  });
});

function drafts(db: MockDb, n: number): string[] {
  return db
    .queryAssets({ filter: { status: "active", review_states: ["draft"] }, limit: 500 })
    .items.slice(0, n)
    .map((a) => a.asset_id);
}

async function verify(db: MockDb, id: string, edit: boolean) {
  const b = db.getBaseline(id);
  const content = edit ? { ...b.content, nl: `edited ${b.revision}`, nl_links: [] } : b.content;
  return call("POST", "/api/assets/{asset_id}/baseline", `/api/assets/${id}/baseline`, {
    body: { action: "verify", expected_revision: b.revision, content },
    status: 200,
  });
}

describe("mock 后端 M2b 符合契约 · 词条与等价的边界（e69439d）", () => {
  const T = "/api/terms";
  const P = "/api/terms/{term_id}";
  const E = "/api/equivalences";
  const create = async (name: string) =>
    (
      (await call("POST", T, T, {
        body: { name, category: "general", allow_near_duplicate: true },
        status: 201,
      })) as Term
    ).term_id;
  const lib = (term_id: number) => ({ kind: "library", term_id });

  it("修改词条：弃用仍是替代的词条 409；replaced_by 按修改后的 deprecated；指向不存在的词条 400（details.path）；蕴含等价词条是环", async () => {
    installMockDb({ itemDelayMs: 0 });
    const a = await create("zz_dep_a");
    const b = await create("zz_dep_b");
    const c = await create("zz_dep_c");
    const d = await create("zz_dep_d");
    await call("PATCH", P, `${T}/${a}`, {
      body: { deprecated: true, replaced_by: b },
      status: 200,
    });
    // b 仍是 a 的替代：不能弃用
    const conflict = await call("PATCH", P, `${T}/${b}`, {
      body: { deprecated: true },
      status: 409,
    });
    expect(conflict.error.code).toBe("conflict");
    // 未弃用的词条只给 replaced_by：400；同一次修改中弃用并设替代：200
    await call("PATCH", P, `${T}/${c}`, { body: { replaced_by: d }, status: 400 });
    await call("PATCH", P, `${T}/${c}`, {
      body: { deprecated: true, replaced_by: d },
      status: 200,
    });
    // 已弃用的词条可以只改 replaced_by；不能指向已弃用的词条
    await call("PATCH", P, `${T}/${a}`, { body: { replaced_by: d }, status: 200 });
    await call("PATCH", P, `${T}/${a}`, { body: { replaced_by: c }, status: 400 });
    // 不存在的词条：400，details.path
    for (const [field, body] of [
      ["replaced_by", { replaced_by: 9_999_999 }],
      ["mirror_of", { mirror_of: 9_999_999 }],
      ["implies", { implies: [9_999_999] }],
    ] as const) {
      const r = await call("PATCH", P, `${T}/${field === "replaced_by" ? a : d}`, {
        body,
        status: 400,
      });
      expect(r.error.details?.path).toBe(field);
    }
    // 蕴含按等价类计算：蕴含与自己等价的词条也是环
    const x = await create("zz_cls_x");
    const y = await create("zz_cls_y");
    await call("POST", E, E, { body: { a: lib(x), b: lib(y) }, status: 200 });
    await call("PATCH", P, `${T}/${x}`, { body: { implies: [y] }, status: 409 });
  });

  it("词条列表：matched_equivalent 只看已启用、未映射为 exclude 的参考词条；有 q 时 sort 被忽略；游标与 sort 不一致 400", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const L = "/api/reference-vocabularies";
    const vocab = (await call("GET", L, L, { status: 200 })) as ReferenceVocabularyList;
    const myTags = vocab.items.find((v) => v.name === "my-tags");
    if (!myTags) throw new Error("my-tags");
    const refs = (await call(
      "GET",
      "/api/reference-terms",
      `/api/reference-terms?vocabulary_id=${myTags.vocabulary_id}&limit=50`,
      { status: 200 },
    )) as ReferenceTermPage;
    const grain = refs.items.find((r) => r.name === "film_grain");
    if (!grain) throw new Error("film_grain");
    const t = await create("zz_eq_holder");
    await call("POST", E, E, {
      body: { a: lib(t), b: { kind: "reference", reference_term_id: grain.reference_term_id } },
      status: 200,
    });
    const viaEquivalent = async () =>
      ((await call("GET", T, `${T}?q=film_gr`, { status: 200 })) as TermPage).items.find(
        (m) => m.term_id === t,
      );
    // my-tags 未启用：不经由它的参考词条命中
    expect(await viaEquivalent()).toBeUndefined();
    await call(
      "PATCH",
      "/api/reference-vocabularies/{vocabulary_id}",
      `${L}/${myTags.vocabulary_id}`,
      {
        body: { enabled: true },
        status: 200,
      },
    );
    expect((await viaEquivalent())?.matched_equivalent).toBe("film_grain");
    // 映射为 exclude（来源分类为空串）后同样不命中
    await call(
      "PATCH",
      "/api/reference-vocabularies/{vocabulary_id}",
      `${L}/${myTags.vocabulary_id}`,
      {
        body: { category_map: { "": "exclude" } },
        status: 200,
      },
    );
    expect(await viaEquivalent()).toBeUndefined();
    // 有 q 时 sort 被忽略
    const byName = await call("GET", T, `${T}?q=rai&sort=name`, { status: 200 });
    const byUsage = await call("GET", T, `${T}?q=rai&sort=usage`, { status: 200 });
    expect(byUsage).toEqual(byName);
    // 浏览的游标属于某个 sort
    const page = (await call("GET", T, `${T}?sort=name&limit=5`, { status: 200 })) as TermPage;
    const cur = encodeURIComponent(page.next_cursor ?? "");
    await call("GET", T, `${T}?sort=name&limit=5&cursor=${cur}`, { status: 200 });
    await call("GET", T, `${T}?sort=usage&limit=5&cursor=${cur}`, { status: 400 });
    void db;
  });

  it("等价：合并保留 a 所在组的 group_id，否则 b 的；组对应的资源库词条取未弃用的中名称最小的", async () => {
    installMockDb({ itemDelayMs: 0 });
    const [a1, a2, b1, b2, c1] = [
      await create("zz_m_a1"),
      await create("zz_m_a2"),
      await create("zz_m_b1"),
      await create("zz_m_b2"),
      await create("zz_m_c1"),
    ];
    const ga = (await call("POST", E, E, {
      body: { a: lib(a1), b: lib(a2) },
      status: 200,
    })) as EquivalenceGroup;
    const gb = (await call("POST", E, E, {
      body: { a: lib(b1), b: lib(b2) },
      status: 200,
    })) as EquivalenceGroup;
    const merged = (await call("POST", E, E, {
      body: { a: lib(a1), b: lib(b1) },
      status: 200,
    })) as EquivalenceGroup;
    expect(merged.group_id).toBe(ga.group_id);
    expect(merged.group_id).not.toBe(gb.group_id);
    // a 不在组中：保留 b 所在组的
    const joined = (await call("POST", E, E, {
      body: { a: lib(c1), b: lib(a2) },
      status: 200,
    })) as EquivalenceGroup;
    expect(joined.group_id).toBe(ga.group_id);
    // 代表词条：参考词条 zz_m_ref 与这一组等价
    const L = "/api/reference-vocabularies";
    const v = (await call("POST", L, L, {
      form: [
        { name: "file", filename: "m.csv", data: enc("zz_m_ref,0,1\n") },
        { name: "options", data: json({ name: "pm", format: "csv", enabled: true }) },
      ],
      status: 201,
    })) as ReferenceVocabulary;
    const R = "/api/reference-terms";
    const refOf = async () =>
      (
        (await call("GET", R, `${R}?q=zz_m_ref&vocabulary_id=${v.vocabulary_id}`, {
          status: 200,
        })) as ReferenceTermPage
      ).items[0];
    const ref = await refOf();
    await call("POST", E, E, {
      body: { a: lib(a1), b: { kind: "reference", reference_term_id: ref?.reference_term_id } },
      status: 200,
    });
    expect((await refOf())?.library_term?.name).toBe("zz_m_a1");
    // 名称最小的弃用后取下一个未弃用的；名称解析同样
    await call("PATCH", P, `${T}/${a1}`, { body: { deprecated: true }, status: 200 });
    expect((await refOf())?.library_term?.name).toBe("zz_m_a2");
    const res = (await call("POST", "/api/terms/resolve", "/api/terms/resolve", {
      body: { names: ["zz_m_ref"] },
      status: 200,
    })) as TermResolution;
    expect(res.items[0]?.equivalent_of?.name).toBe("zz_m_a2");
    // 全部弃用：取名称最小的
    for (const id of [a2, b1, b2, c1]) {
      await call("PATCH", P, `${T}/${id}`, { body: { deprecated: true }, status: 200 });
    }
    expect((await refOf())?.library_term?.name).toBe("zz_m_a1");
  });
});

describe("mock 后端 M2b 符合契约 · 实体约束、问题选择与快照（7a00ee5）", () => {
  const T = "/api/terms";
  const N = "/api/entities";
  const E = "/api/equivalences";
  const lib = (term_id: number) => ({ kind: "library", term_id });

  it("实体：身份词条的等价组中有关联到其它实体的资源库词条时 409（details.entity_id）；实体关联的冲突都带 entity_id；身份词条按名称升序", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const list = (await call("GET", N, `${N}?kind=character`, { status: 200 })) as EntityPage;
    const chara = list.items.find((x) => x.name === "Chara 8");
    const linked = chara?.terms[0];
    if (!chara || !linked) throw new Error("fixture");
    const create = async (name: string, category = "character") =>
      (
        (await call("POST", T, T, {
          body: { name, category, allow_near_duplicate: true },
          status: 201,
        })) as Term
      ).term_id;
    // x 与 Chara 8 的身份词条等价
    const x = await create("zz_ent_x");
    await call("POST", E, E, { body: { a: lib(x), b: lib(linked.term_id) }, status: 200 });
    const c1 = await call("POST", N, N, {
      body: { kind: "character", name: "Other", terms: [x], intrinsics: [] },
      status: 409,
    });
    expect(c1.error.details?.entity_id).toBe(chara.entity_id);
    // 修改另一个实体同样
    const y = await create("zz_ent_y");
    const other = (await call("POST", N, N, {
      body: { kind: "character", name: "Other", terms: [y], intrinsics: [] },
      status: 201,
    })) as Entity;
    const p1 = await call("PATCH", "/api/entities/{entity_id}", `${N}/${other.entity_id}`, {
      body: { terms: [y, x] },
      status: 409,
    });
    expect(p1.error.details?.entity_id).toBe(chara.entity_id);
    // addEquivalence：两侧关联到不同实体，entity_id 为 a 一侧之外的那个
    const eq = await call("POST", E, E, { body: { a: lib(y), b: lib(x) }, status: 409 });
    expect(eq.error.details?.entity_id).toBe(chara.entity_id);
    // patchTerm：分类与已关联实体的 kind 不再对应
    const pt = await call("PATCH", "/api/terms/{term_id}", `${T}/${y}`, {
      body: { category: "general" },
      status: 409,
    });
    expect(pt.error.details?.entity_id).toBe(other.entity_id);
    // 身份词条按名称升序
    const z = await create("zz_ent_a");
    const sorted = (await call("PATCH", "/api/entities/{entity_id}", `${N}/${other.entity_id}`, {
      body: { terms: [y, z] },
      status: 200,
    })) as Entity;
    expect(sorted.terms.map((t) => t.name)).toEqual(["zz_ent_a", "zz_ent_y"]);
    void db;
  });

  it("问题：选择中不存在的 id 忽略、不计数；决定后批次与 batch_failed 的合格率都冻结；随资源清除而删除的问题推 issues.changed", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const I = "/api/issues";
    const open = await call("GET", I, `${I}?kind=pending_proposals&limit=1`, { status: 200 });
    const first = open.items[0];
    const r = await call("POST", `${I}/dismiss`, `${I}/dismiss`, {
      body: { selection: { kind: "ids", ids: [first.issue_id, "01ARZ3NDEKTSV4RRFFQ69G5FAV"] } },
      status: 200,
    });
    expect(r).toEqual({ count: 1 });
    // 失败的批次：决定后把一个尚无结论的抽中成员移入回收站，批次的合格率变了，问题中的不变
    const B = "/api/review-batches";
    const batch = await call("POST", B, B, {
      body: {
        title: "f",
        selection: { kind: "ids", ids: drafts(db, 40) },
        sample_rate: 0.1,
        pass_threshold: 0.9,
      },
      status: 201,
    });
    const sampled = (
      await call("GET", `${B}/{batch_id}/members`, `${B}/${batch.batch_id}/members?sampled=true`, {
        status: 200,
      })
    ).items as { asset_id: string }[];
    await verify(db, sampled[0]?.asset_id ?? "", true);
    await verify(db, sampled[1]?.asset_id ?? "", false);
    await call("POST", `${B}/{batch_id}/decide`, `${B}/${batch.batch_id}/decide`, { status: 200 });
    const issueOf = async () =>
      (await call("GET", I, `${I}?kind=batch_failed`, { status: 200 })).items.find(
        (x: { batch: { batch_id: string } }) => x.batch.batch_id === batch.batch_id,
      );
    const before = await issueOf();
    const decided = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, {
      status: 200,
    });
    await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "ids", ids: [sampled[2]?.asset_id] } },
      status: 200,
    });
    // 决定后冻结（cfe5ae7）：批次的 verdicts、excluded、pass_rate 与问题中的合格率都不变
    const view = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, { status: 200 });
    expect(view.verdicts).toEqual(decided.verdicts);
    expect(view.excluded).toBe(decided.excluded);
    expect(view.pass_rate).toBe(decided.pass_rate);
    expect((await issueOf()).pass_rate).toBe(before.pass_rate);
    // 清空回收站：有待审提议的资源连同它的问题一起删除，推 issues.changed
    const withIssue = await call("GET", I, `${I}?kind=pending_proposals&limit=1`, {
      status: 200,
    });
    const victim = withIssue.items[0];
    await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "ids", ids: [victim.asset.asset_id] } },
      status: 200,
    });
    const events = recordEvents(db);
    const job = (await call("POST", "/api/trash/empty", "/api/trash/empty", {
      status: 202,
    })) as Job;
    await waitForJob(db, job.job_id);
    expect(events.some((e) => e.type === "issues.changed")).toBe(true);
    const after = await call("GET", I, `${I}?kind=pending_proposals&limit=500`, { status: 200 });
    expect(after.items.some((x: { issue_id: string }) => x.issue_id === victim.issue_id)).toBe(
      false,
    );
  });
});

describe("mock 后端 M2b 符合契约 · 清除后的成员、次数上限与 q 的控制字符（19ec86a）", () => {
  /** 最小的 PNG 头（尺寸可读），salt 让内容不同 */
  function png(salt: number): Uint8Array<ArrayBuffer> {
    const b = new Uint8Array(40);
    b.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
    const dv = new DataView(b.buffer);
    dv.setUint32(16, 640);
    dv.setUint32(20, 480);
    b[39] = salt;
    return b;
  }
  async function upload(db: MockDb, name: string, bytes: Uint8Array<ArrayBuffer>) {
    const session = db.createUploadSession(null, 1);
    db.uploadFiles(
      session.session_id,
      [new File([bytes], name, { type: "image/png" })],
      bytes.length,
    );
    await waitForJob(db, db.finishUpload(session.session_id).job_id);
  }

  it("清除的成员：purged、标题为空串，计数按清除时的状态；同一文件再导入不继承成员关系", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const bytes = png(211);
    await upload(db, "zz_purge_me.png", bytes);
    const id = db.queryAssets({ filter: { status: "active", text: "zz_purge_me" }, limit: 5 })
      .items[0]?.asset_id;
    if (!id) throw new Error("uploaded asset");
    const base = db.getBaseline(id);
    db.commitBaseline(id, {
      action: "save_draft",
      expected_revision: base.revision,
      content: { ...base.content, tags: ["rain"], nl_links: [] },
    });
    const B = "/api/review-batches";
    const batch = await call("POST", B, B, {
      body: {
        title: "p",
        selection: { kind: "ids", ids: [id, ...drafts(db, 9)] },
        sample_rate: 1,
        pass_threshold: 0.5,
      },
      status: 201,
    });
    // 移入回收站并清空
    await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "ids", ids: [id] } },
      status: 200,
    });
    const events = recordEvents(db);
    const purge = (await call("POST", "/api/trash/empty", "/api/trash/empty", {
      status: 202,
    })) as Job;
    await waitForJob(db, purge.job_id);
    expect(events).toContainEqual({ type: "review_batches.changed", batch_ids: [batch.batch_id] });
    const memberOf = async () =>
      (
        await call("GET", `${B}/{batch_id}/members`, `${B}/${batch.batch_id}/members?limit=50`, {
          status: 200,
        })
      ).items.find((m: { asset_id: string }) => m.asset_id === id);
    expect(await memberOf()).toMatchObject({
      purged: true,
      title: "",
      sampled: true,
      verdict: "pending",
    });
    const afterPurge = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, {
      status: 200,
    });
    expect(afterPurge.excluded).toBe(1);
    // 同一文件再导入：asset_id 相同，但不是本批次的成员
    await upload(db, "zz_purge_me.png", bytes);
    expect(db.getAsset(id).status).toBe("active");
    expect(await memberOf()).toMatchObject({ purged: true, title: "" });
    const baseline = await call(
      "GET",
      "/api/assets/{asset_id}/baseline",
      `/api/assets/${id}/baseline`,
      {
        status: 200,
      },
    );
    expect(baseline.review_batch).toBeNull();
    const inBatch = await call("POST", "/api/assets/query", "/api/assets/query", {
      body: { filter: { status: "active", review_batch: { batch_id: batch.batch_id } }, limit: 50 },
      status: 200,
    });
    expect(inBatch.items.some((a: { asset_id: string }) => a.asset_id === id)).toBe(false);
    const after = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, { status: 200 });
    expect(after.excluded).toBe(1);
  });

  it("参考词库导入的使用次数：0 到 i64::MAX 的整数，否则 400（details.line）", async () => {
    installMockDb({ itemDelayMs: 0 });
    const L = "/api/reference-vocabularies";
    const importCsv = (name: string, csv: string, status: number) =>
      call("POST", L, L, {
        form: [
          { name: "file", filename: `${name}.csv`, data: enc(csv) },
          { name: "options", data: json({ name, format: "csv", enabled: true }) },
        ],
        status,
      });
    const ok = (await importCsv(
      "max",
      "a1,0,9223372036854775807\na2,0,\n",
      201,
    )) as ReferenceVocabulary;
    expect(ok.term_count).toBe(2);
    for (const bad of ["9223372036854775808", "-1", "1.5", "x"]) {
      const r = await importCsv(`bad_${bad}`, `a1,0,1\na2,0,${bad}\n`, 400);
      expect(r.error.details?.line).toBe(2);
    }
    const j = await call("POST", L, L, {
      form: [
        {
          name: "file",
          filename: "j.json",
          data: json([
            { name: "a", count: 1 },
            { name: "b", count: 1e19 },
          ]),
        },
        { name: "options", data: json({ name: "j", format: "json", enabled: true }) },
      ],
      status: 400,
    });
    expect(j.error.details?.line).toBe(2);
  });

  it("参考词条建议：q 中的控制字符按空格处理", async () => {
    installMockDb({ itemDelayMs: 0 });
    const R = "/api/reference-terms";
    const spaced = (await call("GET", R, `${R}?q=${encodeURIComponent("long hair")}`, {
      status: 200,
    })) as ReferenceTermPage;
    const control = (await call("GET", R, `${R}?q=${encodeURIComponent("long\u0007hair")}`, {
      status: 200,
    })) as ReferenceTermPage;
    expect(control.items.length).toBeGreaterThan(0);
    expect(control).toEqual(spaced);
  });
});

describe("mock 后端 M2b 符合契约 · 评审的决定（63e3fe3）", () => {
  it("同名都映射为 unknown 时取 priority 最前的那条", async () => {
    installMockDb({ itemDelayMs: 0 });
    const L = "/api/reference-vocabularies";
    for (const name of ["pu1", "pu2"]) {
      await call("POST", L, L, {
        form: [
          { name: "file", filename: `${name}.csv`, data: enc("zz_all_unknown,7,1\n") },
          { name: "options", data: json({ name, format: "csv", enabled: true }) },
        ],
        status: 201,
      });
    }
    const R = "/api/reference-terms";
    const r = (await call("GET", R, `${R}?q=zz_all_unknown`, { status: 200 })) as ReferenceTermPage;
    expect(r.items.map((x) => [x.vocabulary_name, x.category])).toEqual([["pu1", "unknown"]]);
  });

  it("dismissed 的问题在条件消失时保持 dismissed，updated_at 不变", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const I = "/api/issues";
    const open = await call("GET", I, `${I}?kind=pending_proposals&limit=1`, { status: 200 });
    const issue = open.items[0];
    await call("POST", `${I}/dismiss`, `${I}/dismiss`, {
      body: { selection: { kind: "ids", ids: [issue.issue_id] } },
      status: 200,
    });
    const find = async () =>
      (
        await call("GET", I, `${I}?kind=pending_proposals&status=dismissed&limit=500`, {
          status: 200,
        })
      ).items.find((x: { issue_id: string }) => x.issue_id === issue.issue_id);
    const before = await find();
    await new Promise((r) => setTimeout(r, 1100));
    // 条件消失：拒绝全部待审提议
    for (const p of db.listProposals(issue.asset.asset_id, ["pending"])) {
      db.rejectProposal(p.proposal_id, p.kind === "rating" ? ["set"] : p.entries.map((e) => e.key));
    }
    const after = await find();
    expect(after).toMatchObject({ status: "dismissed", updated_at: before.updated_at });
  });
});

describe("mock 后端 M2b 符合契约 · 统一与下载（1cc23da）", () => {
  const T = "/api/terms";
  const E = "/api/equivalences";
  const lib = (term_id: number) => ({ kind: "library", term_id });
  const create = async (name: string) =>
    (
      (await call("POST", T, T, {
        body: { name, category: "general", allow_near_duplicate: true },
        status: 201,
      })) as Term
    ).term_id;

  it("统一：预览中 trashed 与四个审核状态互斥、合计为 total；代表词条不存在或不在组中 400；代表词条已弃用时 deprecate_others 409；组外以被改写词条为替代的改为代表词条", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const school = db.terms.byNameRow("school_uniform");
    const spaced = db.terms.byNameRow("school uniform");
    const gid = school ? db.terms.groupIdOfTerm(school.id) : undefined;
    if (!school || !spaced || !gid) throw new Error("fixture");
    // 一个使用 school uniform 的资源移入回收站
    const user = db.queryAssets({
      filter: { status: "active", tags_include: ["school uniform"] },
      limit: 1,
    }).items[0]?.asset_id;
    await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "ids", ids: [user] } },
      status: 200,
    });
    const P = "/api/equivalences/{group_id}/unify/preview";
    const preview = (await call("POST", P, `${E}/${gid}/unify/preview`, {
      body: { representative: school.id, deprecate_others: false },
      status: 200,
    })) as TermUnifyPreview;
    for (const r of preview.rewrites) {
      expect(r.trashed + r.draft + r.derived + r.sampled + r.verified).toBe(r.total);
    }
    expect(preview.rewrites.some((r) => r.trashed > 0)).toBe(true);
    // 代表词条不存在或不在组中：400
    const outside = await create("zz_outside");
    for (const representative of [9_999_999, outside]) {
      await call("POST", P, `${E}/${gid}/unify/preview`, {
        body: { representative, deprecate_others: false },
        status: 400,
      });
      await call("POST", "/api/equivalences/{group_id}/unify", `${E}/${gid}/unify`, {
        body: { representative, deprecate_others: false },
        status: 400,
      });
    }
    // 组外的词条以 school uniform 为替代
    await call("PATCH", "/api/terms/{term_id}", `${T}/${outside}`, {
      body: { deprecated: true, replaced_by: spaced.id },
      status: 200,
    });
    // 代表词条已弃用时，deprecate_others 409
    await call("PATCH", "/api/terms/{term_id}", `${T}/${school.id}`, {
      body: { deprecated: true },
      status: 200,
    });
    await call("POST", "/api/equivalences/{group_id}/unify", `${E}/${gid}/unify`, {
      body: { representative: school.id, deprecate_others: true },
      status: 409,
    });
    await call("PATCH", "/api/terms/{term_id}", `${T}/${school.id}`, {
      body: { deprecated: false },
      status: 200,
    });
    const job = (await call("POST", "/api/equivalences/{group_id}/unify", `${E}/${gid}/unify`, {
      body: { representative: school.id, deprecate_others: true },
      status: 202,
    })) as Job;
    await waitForJob(db, job.job_id);
    const t = (await call("GET", "/api/terms/{term_id}", `${T}/${outside}`, {
      status: 200,
    })) as Term;
    expect(t.replaced_by?.term_id).toBe(school.id);
    const sp = (await call("GET", "/api/terms/{term_id}", `${T}/${spaced.id}`, {
      status: 200,
    })) as Term;
    expect(sp).toMatchObject({ deprecated: true, replaced_by: { term_id: school.id } });
  });

  it("统一：deprecate_others 为 false 时不改组外词条的替代（被改写的词条不弃用，仍是有效的替代）", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const school = db.terms.byNameRow("school_uniform");
    const spaced = db.terms.byNameRow("school uniform");
    const gid = school ? db.terms.groupIdOfTerm(school.id) : undefined;
    if (!school || !spaced || !gid) throw new Error("fixture");
    const outside = await create("zz_outside_keep");
    await call("PATCH", "/api/terms/{term_id}", `${T}/${outside}`, {
      body: { deprecated: true, replaced_by: spaced.id },
      status: 200,
    });
    const job = (await call("POST", "/api/equivalences/{group_id}/unify", `${E}/${gid}/unify`, {
      body: { representative: school.id, deprecate_others: false },
      status: 202,
    })) as Job;
    await waitForJob(db, job.job_id);
    const t = (await call("GET", "/api/terms/{term_id}", `${T}/${outside}`, {
      status: 200,
    })) as Term;
    expect(t.replaced_by?.term_id).toBe(spaced.id);
    const sp = (await call("GET", "/api/terms/{term_id}", `${T}/${spaced.id}`, {
      status: 200,
    })) as Term;
    expect(sp.deprecated).toBe(false);
  });

  it("统一：处理时内容不合法的基准计入 progress.failed，已被清除的资源计入 skipped", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const a = await create("zz_u_rep");
    const b = await create("zz_u_other");
    const grp = (await call("POST", E, E, {
      body: { a: lib(a), b: lib(b) },
      status: 200,
    })) as EquivalenceGroup;
    const ids = drafts(db, 3);
    for (const id of ids) {
      const base = db.getBaseline(id);
      db.commitBaseline(id, {
        action: "save_draft",
        expected_revision: base.revision,
        content: { ...base.content, tags: [...base.content.tags, "zz_u_other"] },
      });
    }
    // 构造：一个基准的条目越出图像（改写后的内容不合法）
    type Row = {
      deleted: boolean;
      baseline: { content: { items: unknown[] } };
    };
    const rows = (db as unknown as { byId: Map<string, Row> }).byId;
    const bad = rows.get(ids[0] ?? "");
    if (!bad) throw new Error("row");
    bad.baseline.content.items = [
      {
        id: "it_1",
        label: "object",
        text: "x",
        content: null,
        bbox: [-1e6, -1e6, 1e6, 1e6],
        terms: [],
      },
    ];
    // 同步发起，任务处理之前清除另一个资源（结束后的任务仍经 HTTP 取得并按 schema 校验）
    const job = db.unifyTerms(grp.group_id, { representative: a, deprecate_others: false });
    const purged = rows.get(ids[1] ?? "");
    if (purged) purged.deleted = true;
    const done = await waitForJob(db, job.job_id);
    expect(done.progress).toMatchObject({ failed: 1, skipped: 1, done: 1 });
  });

  it("下载：只有 download=true 带 Content-Disposition，文件名与前端同一规则", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const asset = db.queryAssets({ filter: { status: "active" }, limit: 1 }).items[0];
    if (!asset) throw new Error("asset");
    const res = await fetch(`${BASE}/media/originals/${asset.asset_id}?download=true`);
    expect(res.status).toBe(200);
    const name = downloadFileName(asset.title, asset.mime, asset.asset_id);
    expect(res.headers.get("content-disposition")).toBe(
      `attachment; filename="${name}"; filename*=UTF-8''${encodeURIComponent(name)}`,
    );
    for (const v of ["1", "yes", "TRUE"]) {
      const other = await fetch(`${BASE}/media/originals/${asset.asset_id}?download=${v}`);
      expect(other.headers.get("content-disposition")).toBeNull();
    }
  });
});

describe("mock 后端 M2b 符合契约 · 抽检批次的计数与冻结（cfe5ae7）", () => {
  const B = "/api/review-batches";
  const NOWHERE = "f".repeat(64);
  const members = async (id: string, query = "sampled=true") =>
    (
      await call("GET", `${B}/{batch_id}/members`, `${B}/${id}/members?${query}&limit=500`, {
        status: 200,
      })
    ).items as { asset_id: string; verdict: string | null; verdict_revision: number | null }[];

  it("发起：跳过的资源各计一类（inactive → in_open_batch → state），不存在的 ID 计入 inactive；pending 含 excluded；十进制的 ceil 与默认缺陷阈值", async () => {
    const db = installMockDb({ itemDelayMs: 0, assetCount: 1000 });
    const ds = drafts(db, 111);
    expect(ds).toHaveLength(111);
    // 批次 A 中一个抽中成员确认（verified，仍在 A 中）
    const a = await call("POST", B, B, {
      body: {
        title: "a",
        selection: { kind: "ids", ids: ds.slice(0, 10) },
        sample_rate: 0.1,
        pass_threshold: 0.5,
      },
      status: 201,
    });
    const inA = (await members(a.batch_id))[0]?.asset_id ?? "";
    await verify(db, inA, false);
    const verified = db
      .queryAssets({ filter: { status: "active", review_states: ["verified"] }, limit: 50 })
      .items.map((x) => x.asset_id)
      .find((id) => id !== inA);
    const trashed = ds[10] ?? "";
    await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "ids", ids: [trashed] } },
      status: 200,
    });
    const preview = await call("POST", `${B}/preview`, `${B}/preview`, {
      body: {
        selection: { kind: "ids", ids: [inA, verified, trashed, NOWHERE, ...ds.slice(11, 111)] },
        sample_rate: 0.07,
      },
      status: 200,
    });
    // inA 既在 open 批次中又是 verified：只计入 in_open_batch；100 × 0.07 = 7
    expect(preview).toEqual({
      eligible: 100,
      skipped: { inactive: 2, in_open_batch: 1, state: 1 },
      sample_count: 7,
    });
    const b = await call("POST", B, B, {
      body: {
        title: "b",
        selection: { kind: "ids", ids: ds.slice(11, 111) },
        sample_rate: 0.07,
        pass_threshold: 0.7,
      },
      status: 201,
    });
    expect(b.sampled_count).toBe(7);
    expect(b.defect_threshold).toBe(0.3);
    // 抽中的一个移入回收站：pending 含 excluded，pending + pass + fixed = sampled_count
    const first = (await members(b.batch_id))[0]?.asset_id ?? "";
    await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "ids", ids: [first] } },
      status: 200,
    });
    const view = await call("GET", `${B}/{batch_id}`, `${B}/${b.batch_id}`, { status: 200 });
    expect(view.excluded).toBe(1);
    expect(view.verdicts.pending + view.verdicts.pass + view.verdicts.fixed).toBe(
      view.sampled_count,
    );
  });

  it("升级：处理到时已在其它 open 批次中的成员跳过；升级进行中撤销 409；取消的任务中没有处理的项不计入 skipped；清空回收站改变 still_sampled 时推事件", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const ids = drafts(db, 40);
    const a = db.createBatch({
      title: "a",
      selection: { kind: "ids", ids },
      sample_rate: 0.05,
      pass_threshold: 0.5,
    });
    for (const m of db.batchMembers(a.batch_id, true, null, 10, null).items)
      await verify(db, m.asset_id, false);
    // 决定之后、升级任务处理之前，两个未抽中的成员进入另一个 open 批次
    const unsampled = db
      .batchMembers(a.batch_id, false, null, 100, null)
      .items.map((m) => m.asset_id);
    const decided = db.decideBatch(a.batch_id);
    db.createBatch({
      title: "other",
      selection: { kind: "ids", ids: unsampled.slice(0, 2) },
      sample_rate: 1,
      pass_threshold: 0.5,
    });
    const job = await waitForJob(db, decided.job_id ?? "");
    expect(job.result).toEqual({
      kind: "review_promote",
      changed: unsampled.length - 2,
      skipped: 2,
    });
    const view = await call("GET", `${B}/{batch_id}`, `${B}/${a.batch_id}`, { status: 200 });
    expect(view.promotion).toMatchObject({ promoted: unsampled.length - 2, skipped: 2 });
    // 清空回收站：清除一个 sampled 资源，still_sampled 变化，推 review_batches.changed
    const promotedId = unsampled[5] ?? "";
    await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "ids", ids: [promotedId] } },
      status: 200,
    });
    const events = recordEvents(db);
    const purge = (await call("POST", "/api/trash/empty", "/api/trash/empty", {
      status: 202,
    })) as Job;
    await waitForJob(db, purge.job_id);
    expect(events).toContainEqual({ type: "review_batches.changed", batch_ids: [a.batch_id] });
    const after = await call("GET", `${B}/{batch_id}`, `${B}/${a.batch_id}`, { status: 200 });
    expect(after.promotion.still_sampled).toBe(view.promotion.still_sampled - 1);
  });

  it("升级任务排队或执行中撤销 409；抽检任务不能取消（63e3fe3）", async () => {
    const db = installMockDb({ itemDelayMs: 20 });
    const ids = drafts(db, 60);
    const a = await call("POST", B, B, {
      body: {
        title: "slow",
        selection: { kind: "ids", ids },
        sample_rate: 0.05,
        pass_threshold: 0.5,
      },
      status: 201,
    });
    for (const m of await members(a.batch_id)) await verify(db, m.asset_id, false);
    const decided = await call("POST", `${B}/{batch_id}/decide`, `${B}/${a.batch_id}/decide`, {
      status: 200,
    });
    await call("POST", `${B}/{batch_id}/revoke`, `${B}/${a.batch_id}/revoke`, { status: 409 });
    const refused = await call(
      "POST",
      "/api/jobs/{job_id}/cancel",
      `/api/jobs/${decided.job_id}/cancel`,
      { status: 409 },
    );
    expect(refused.error.code).toBe("conflict");
    const job = await waitForJob(db, decided.job_id);
    expect(job.status).toBe("done");
    expect(job.result).toMatchObject({ kind: "review_promote", skipped: 0 });
    // 撤销任务同样不能取消
    const revoked = await call("POST", `${B}/{batch_id}/revoke`, `${B}/${a.batch_id}/revoke`, {
      status: 200,
    });
    await call("POST", "/api/jobs/{job_id}/cancel", `/api/jobs/${revoked.job_id}/cancel`, {
      status: 409,
    });
    await waitForJob(db, revoked.job_id);
  });

  it("结论按动作记录：提交没有产生新修订时 verdict_revision 为当时的修订", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const a = await call("POST", B, B, {
      body: {
        title: "n",
        selection: { kind: "ids", ids: drafts(db, 20) },
        sample_rate: 0.1,
        pass_threshold: 0.5,
      },
      status: 201,
    });
    const id = (await members(a.batch_id))[0]?.asset_id ?? "";
    // 构造：抽中成员的基准已是 verified（结论尚未记录），同样内容的确认是一次空操作
    const row = (db as unknown as { byId: Map<string, { baseline: { state: string } }> }).byId.get(
      id,
    );
    if (!row) throw new Error("row");
    row.baseline.state = "verified";
    const base = db.getBaseline(id);
    const r = await call("POST", "/api/assets/{asset_id}/baseline", `/api/assets/${id}/baseline`, {
      body: { action: "verify", expected_revision: base.revision, content: base.content },
      status: 200,
    });
    expect(r.changed).toBe(false);
    expect(r.batch_verdict).toBe("pass");
    const m = (await members(a.batch_id)).find((x) => x.asset_id === id);
    expect(m).toMatchObject({ verdict: "pass", verdict_revision: base.revision });
  });
});

describe("mock 后端 M2b 符合契约 · 评审 · 可选", () => {
  it("发起与预览批次校验 Selection：kind 不对、ids 不合法、缺少 filter 时 400", async () => {
    installMockDb({ itemDelayMs: 0 });
    const B = "/api/review-batches";
    for (const selection of [
      { kind: "bogus" },
      { kind: "ids", ids: ["not-an-id"] },
      { kind: "filter" },
      null,
    ]) {
      await call("POST", `${B}/preview`, `${B}/preview`, {
        body: { selection, sample_rate: 0.1 },
        status: 400,
      });
      await call("POST", B, B, {
        body: { title: "x", selection, sample_rate: 0.1, pass_threshold: 0.5 },
        status: 400,
      });
    }
  });

  it("升级任务的事件按批合并：同一任务至多每秒一条，超过 1 000 项时 items 为空数组", async () => {
    const db = installMockDb({ itemDelayMs: 0, assetCount: 4000 });
    const B = "/api/review-batches";
    const ids: string[] = [];
    let cursor: string | undefined;
    while (ids.length < 1050) {
      const page = db.queryAssets({
        filter: { status: "active", review_states: ["draft"] },
        limit: 500,
        ...(cursor ? { cursor } : {}),
      });
      ids.push(...page.items.map((a) => a.asset_id));
      if (!page.next_cursor) break;
      cursor = page.next_cursor;
    }
    ids.splice(1050);
    expect(ids.length).toBe(1050);
    const batch = await call("POST", B, B, {
      body: {
        title: "big",
        selection: { kind: "ids", ids },
        sample_rate: 0.001,
        pass_threshold: 0.5,
      },
      status: 201,
    });
    const sampled = await call(
      "GET",
      `${B}/{batch_id}/members`,
      `${B}/${batch.batch_id}/members?sampled=true`,
      { status: 200 },
    );
    for (const m of sampled.items as { asset_id: string }[]) await verify(db, m.asset_id, false);
    const events = recordEvents(db);
    const t0 = Date.now();
    const decided = await call("POST", `${B}/{batch_id}/decide`, `${B}/${batch.batch_id}/decide`, {
      status: 200,
    });
    const job = (await waitForJob(db, decided.job_id)) as Job;
    const seconds = (Date.now() - t0) / 1000;
    expect(job.result).toMatchObject({ kind: "review_promote" });
    const baseline = events.filter((e) => e.type === "baseline.changed");
    // 每秒至多一条（加上结束时的一条）；不是每项一条
    expect(baseline.length).toBeLessThanOrEqual(Math.ceil(seconds) + 1);
    // 这一任务改写了一千多个基准：合并后的一条 items 为空数组（客户端整体刷新）
    expect(baseline.some((e) => e.type === "baseline.changed" && e.items.length === 0)).toBe(true);
    for (const e of events) expect(validateSchema("Event", e).errors).toBe("");
  });
});

describe("mock 后端 M2b 符合契约 · 评审修正（M2–M5）", () => {
  it("预置数据遵守 unknown 的补全规则；清空回收站后 unknown_terms 随 usage 解决（M2、M3）", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    // M3：unknown 的资源库词条在已启用的参考词库中没有映射为具体分类的同名词条
    for (const row of db.terms.all()) {
      if (row.category !== "unknown") continue;
      const refs = db.terms.refs.sameName(row.name);
      expect(
        refs.every((r) => db.terms.refs.category(r) === "unknown"),
        row.name,
      ).toBe(true);
    }
    // M2：只被回收站中的资源使用的 unknown 词条，清空回收站后问题自动解决
    const I = "/api/issues";
    const unknown = await call("GET", I, `${I}?kind=unknown_terms`, { status: 200 });
    const issue = unknown.items[0];
    expect(issue?.term.category).toBe("unknown");
    const users = db
      .queryAssets({ filter: { status: "active", tags_include: [issue.term.name] }, limit: 500 })
      .items.map((a) => a.asset_id);
    expect(users.length).toBeGreaterThan(0);
    await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "ids", ids: users } },
      status: 200,
    });
    const events = recordEvents(db);
    const job = (await call("POST", "/api/trash/empty", "/api/trash/empty", {
      status: 202,
    })) as Job;
    await waitForJob(db, job.job_id);
    const resolved = await call("GET", I, `${I}?kind=unknown_terms&status=resolved`, {
      status: 200,
    });
    expect(resolved.items.some((x: { issue_id: string }) => x.issue_id === issue.issue_id)).toBe(
      true,
    );
    expect(events.some((e) => e.type === "issues.changed")).toBe(true);
  });

  it("批次与成员的游标为排序键：上一页的最后一项离开筛选后仍能接着翻（M4）", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const B = "/api/review-batches";
    const ids = drafts(db, 120);
    const batches: string[] = [];
    for (let i = 0; i < 3; i++) {
      const b = await call("POST", B, B, {
        body: {
          title: `k${i}`,
          selection: { kind: "ids", ids: ids.slice(i * 40, i * 40 + 40) },
          sample_rate: 0.2,
          pass_threshold: 0.5,
        },
        status: 201,
      });
      batches.push(b.batch_id);
    }
    // 成员：尚无结论的抽中成员，每页 2 个；第一页最后一个有了结论（离开筛选）
    const M = `${B}/{batch_id}/members`;
    const base = `${B}/${batches[0]}/members?sampled=true&verdict=pending&limit=2`;
    const p1 = await call("GET", M, base, { status: 200 });
    const lastId = p1.items[1].asset_id as string;
    await verify(db, lastId, false);
    const p2 = await call("GET", M, `${base}&cursor=${encodeURIComponent(p1.next_cursor)}`, {
      status: 200,
    });
    expect(p2.items.length).toBeGreaterThan(0);
    expect((p2.items[0].asset_id as string) > lastId).toBe(true);
    await call("GET", M, `${base}&cursor=bogus`, { status: 400 });
    // 批次列表：open 的每页 1 个；第一页的那个批次取消后，下一页接着第二个，不从头开始
    const L = `${B}?status=open&limit=1`;
    const l1 = await call("GET", B, L, { status: 200 });
    const firstId = l1.items[0].batch_id as string;
    await call("POST", `${B}/{batch_id}/cancel`, `${B}/${firstId}/cancel`, { status: 200 });
    const l2 = await call("GET", B, `${L}&cursor=${encodeURIComponent(l1.next_cursor)}`, {
      status: 200,
    });
    const order = [...batches].reverse();
    expect(l2.items[0].batch_id).toBe(order[order.indexOf(firstId) + 1]);
    await call("GET", B, `${L}&cursor=bogus`, { status: 400 });
  });

  it("提交时新建的词条取有效分类：priority 在前的映射为 unknown、在后的为 general 时是 general（63e3fe3，取代 M5）", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const L = "/api/reference-vocabularies";
    const importCsv = (name: string, csv: string) =>
      call("POST", L, L, {
        form: [
          { name: "file", filename: `${name}.csv`, data: enc(csv) },
          { name: "options", data: json({ name, format: "csv", enabled: true }) },
        ],
        status: 201,
      });
    // 来源分类 7 在 booru 预设中映射为 unknown；排在后面的参考词库中同名词条为 general
    await importCsv("pu", "zz_fresh_name,7,1\n");
    await importCsv("pg", "zz_fresh_name,0,1\n");
    const id = drafts(db, 1)[0] ?? "";
    const b = db.getBaseline(id);
    await call("POST", "/api/assets/{asset_id}/baseline", `/api/assets/${id}/baseline`, {
      body: {
        action: "save_draft",
        expected_revision: b.revision,
        content: { ...b.content, tags: [...b.content.tags, "zz_fresh_name"] },
      },
      status: 200,
    });
    expect(db.terms.byNameRow("zz_fresh_name")?.category).toBe("general");
    // 补全建议的去重同样取有效分类（pg 的那条），按它筛选分类
    const R = "/api/reference-terms";
    const s1 = (await call("GET", R, `${R}?q=zz_fresh`, { status: 200 })) as ReferenceTermPage;
    expect(s1.items.map((x) => [x.vocabulary_name, x.category])).toEqual([["pg", "general"]]);
    const s2 = (await call("GET", R, `${R}?q=zz_fresh&category=unknown`, {
      status: 200,
    })) as ReferenceTermPage;
    expect(s2.items).toEqual([]);
  });
});

describe("mock 后端 M2b 符合契约 · 抽检与问题", () => {
  /** draft 资源的 ID（入批的候选） */
  it("批次：预览、发起（确定性抽样、409）、成员、结论（pass / fixed）、决定（通过 → 升级任务）、事后缺陷、撤销", async () => {
    const B = "/api/review-batches";
    // 同一种子与成员得到同一组抽中项
    const probe = installMockDb({ itemDelayMs: 0 });
    const probeIds = drafts(probe, 30);
    const p1 = probe.createBatch({
      title: "p",
      selection: { kind: "ids", ids: probeIds },
      sample_rate: 0.1,
      pass_threshold: 0.6,
      sample_seed: "s1",
    });
    const probeSampled = probe
      .batchMembers(p1.batch_id, true, null, 10, null)
      .items.map((m) => m.asset_id);

    const db = installMockDb({ itemDelayMs: 0 });
    const events = recordEvents(db);
    const ids = drafts(db, 30);
    expect(ids).toEqual(probeIds);
    const verified = db
      .queryAssets({ filter: { status: "active", review_states: ["verified"] }, limit: 1 })
      .items.map((a) => a.asset_id);
    const selection = { kind: "ids", ids: [...ids, ...verified] };
    const preview = await call("POST", `${B}/preview`, `${B}/preview`, {
      body: { selection, sample_rate: 0.1 },
      status: 200,
    });
    expect(preview).toEqual({
      eligible: 30,
      skipped: { state: 1, in_open_batch: 0, inactive: 0 },
      sample_count: 3,
    });
    await call("POST", `${B}/preview`, `${B}/preview`, {
      body: { selection, sample_rate: 0 },
      status: 400,
    });
    const body = {
      title: "t",
      selection,
      sample_rate: 0.1,
      pass_threshold: 0.6,
      sample_seed: "s1",
    };
    const batch = await call("POST", B, B, { body, status: 201 });
    expect(batch).toMatchObject({
      status: "open",
      member_count: 30,
      sampled_count: 3,
      verdicts: { pending: 3, pass: 0, fixed: 0 },
      decidable: false,
      outcome_if_decided: null,
      defect_threshold: 0.4,
    });
    // 已在 open 批次中：再次入批 409
    await call("POST", B, B, { body, status: 409 });
    const members = await call("GET", `${B}/{batch_id}/members`, `${B}/${batch.batch_id}/members`, {
      status: 200,
    });
    const sampled = (members.items as { sampled: boolean; asset_id: string }[]).filter(
      (m) => m.sampled,
    );
    expect(sampled.map((m) => m.asset_id)).toEqual(probeSampled);
    expect(members.items.slice(0, 3).every((m: { sampled: boolean }) => m.sampled)).toBe(true);
    // 结论：一张不修改确认（pass）、一张修改后确认（fixed）
    const r1 = await verify(db, sampled[0]?.asset_id ?? "", false);
    expect(r1.batch_verdict).toBe("pass");
    expect(r1.baseline.review_batch).toMatchObject({ sampled: true, verdict: "pass" });
    const r2 = await verify(db, sampled[1]?.asset_id ?? "", true);
    expect(r2.batch_verdict).toBe("fixed");
    // 1 pass、1 fixed、1 pending，阈值 0.6：(1 + 1) / 3 ≥ 0.6，还不能决定
    let view = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, { status: 200 });
    expect(view).toMatchObject({ decidable: false, verdicts: { pending: 1, pass: 1, fixed: 1 } });
    await call("POST", `${B}/{batch_id}/decide`, `${B}/${batch.batch_id}/decide`, { status: 409 });
    const r3 = await verify(db, sampled[2]?.asset_id ?? "", false);
    expect(r3.batch_verdict).toBe("pass");
    view = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, { status: 200 });
    expect(view).toMatchObject({ decidable: true, outcome_if_decided: "passed" });
    expect(view.pass_rate).toBeCloseTo(2 / 3);
    // 入批后被修改的未抽中成员不升级
    const unsampled = (
      await call("GET", `${B}/{batch_id}/members`, `${B}/${batch.batch_id}/members?sampled=false`, {
        status: 200,
      })
    ).items as { asset_id: string }[];
    const touched = unsampled[0]?.asset_id ?? "";
    const tb = db.getBaseline(touched);
    db.commitBaseline(touched, {
      action: "save_draft",
      expected_revision: tb.revision,
      content: { ...tb.content, nl: "edited", nl_links: [] },
    });
    const decided = await call("POST", `${B}/{batch_id}/decide`, `${B}/${batch.batch_id}/decide`, {
      status: 200,
    });
    expect(decided.status).toBe("passed");
    const job = await waitForJob(db, decided.job_id);
    expect(job).toMatchObject({ kind: "review_promote", subject: "t" });
    expect(job.result).toEqual({ kind: "review_promote", changed: 26, skipped: 1 });
    expect(db.getBaseline(unsampled[1]?.asset_id ?? "")).toMatchObject({
      review_state: "sampled",
      review_batch: { batch_id: batch.batch_id, sampled: false },
    });
    expect(db.getBaseline(touched).review_state).toBe("draft");
    expect(db.stats().by_review_state.sampled).toBe(26);
    // 事后缺陷：修改 3 个 sampled 资源（缺陷率 3/26 < 0.4，不开问题）
    for (const m of unsampled.slice(1, 4)) await verify(db, m.asset_id, true);
    view = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, { status: 200 });
    expect(view).toMatchObject({ defects: 3, promotion: { promoted: 26, still_sampled: 23 } });
    // 再修改 8 个：缺陷率 11/26 超过阈值 0.4，开 batch_defects 问题（经 HTTP，按 schema 校验）
    for (const m of unsampled.slice(4, 12)) await verify(db, m.asset_id, true);
    view = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, { status: 200 });
    expect(view).toMatchObject({ defects: 11, promotion: { still_sampled: 15 } });
    expect(view.defect_rate).toBeGreaterThan(view.defect_threshold);
    const defects = await call("GET", "/api/issues", "/api/issues?kind=batch_defects", {
      status: 200,
    });
    expect(
      defects.items.find(
        (x: { kind: string; batch: { batch_id: string } }) =>
          x.kind === "batch_defects" && x.batch.batch_id === batch.batch_id,
      ),
    ).toMatchObject({ status: "open" });
    // 撤销：回到 draft
    await call("POST", `${B}/{batch_id}/cancel`, `${B}/${batch.batch_id}/cancel`, { status: 409 });
    const revoked = await call("POST", `${B}/{batch_id}/revoke`, `${B}/${batch.batch_id}/revoke`, {
      status: 200,
    });
    expect(revoked.status).toBe("revoked");
    const rj = await waitForJob(db, revoked.job_id);
    expect(rj).toMatchObject({ kind: "review_revoke", subject: "t" });
    expect(rj.result).toEqual({ kind: "review_revoke", changed: 15, skipped: 0 });
    expect(db.stats().by_review_state.sampled).toBe(0);
    await call("POST", `${B}/{batch_id}/revoke`, `${B}/${batch.batch_id}/revoke`, { status: 409 });
    // 列表与筛选
    const list = await call("GET", B, `${B}?status=revoked`, { status: 200 });
    expect(list.items.map((x: { batch_id: string }) => x.batch_id)).toEqual([batch.batch_id]);
    await call("GET", B, `${B}?status=bogus`, { status: 400 });
    await call("GET", `${B}/{batch_id}`, `${B}/01ARZ3NDEKTSV4RRFFQ69G5FAV`, { status: 404 });
    // 资源的批次筛选
    const inBatch = db.queryAssets({
      filter: {
        status: "active",
        review_batch: { batch_id: batch.batch_id, sampled: true, verdicts: ["pass"] },
      },
      limit: 10,
    });
    expect(inBatch.total).toBe(2);
    // 整个流程中的事件都按契约的 Event schema 校验
    expect(events.some((e) => e.type === "review_batches.changed")).toBe(true);
    expect(events.some((e) => e.type === "baseline.changed")).toBe(true);
    expect(events.some((e) => e.type === "issues.changed")).toBe(true);
    for (const e of events) expect(validateSchema("Event", e).errors).toBe("");
  });

  it("批次：结论按动作记录（内容清空的 verify 记 fixed）；抽中成员进出回收站推 review_batches.changed（748c4a8）", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const B = "/api/review-batches";
    const batch = await call("POST", B, B, {
      body: {
        title: "a",
        selection: { kind: "ids", ids: drafts(db, 40) },
        sample_rate: 0.1,
        pass_threshold: 0.5,
      },
      status: 201,
    });
    const members = await call(
      "GET",
      `${B}/{batch_id}/members`,
      `${B}/${batch.batch_id}/members?sampled=true`,
      { status: 200 },
    );
    const [a, b] = (members.items as { asset_id: string }[]).map((m) => m.asset_id);
    if (!a || !b) throw new Error("sampled");
    // 内容清空后 verify：结果为 empty，同样记录结论 fixed
    const base = db.getBaseline(a);
    const r = await call("POST", "/api/assets/{asset_id}/baseline", `/api/assets/${a}/baseline`, {
      body: {
        action: "verify",
        expected_revision: base.revision,
        content: { tags: [], nl: null, nl_links: [], rating: null, items: [] },
      },
      status: 200,
    });
    expect(r.baseline.review_state).toBe("empty");
    expect(r.batch_verdict).toBe("fixed");
    // 抽中且尚无结论的成员移入回收站：excluded + 1，推 review_batches.changed；移出时同样
    const events = recordEvents(db);
    await call("POST", "/api/assets/trash", "/api/assets/trash", {
      body: { selection: { kind: "ids", ids: [b] } },
      status: 200,
    });
    expect(events).toContainEqual({ type: "review_batches.changed", batch_ids: [batch.batch_id] });
    let view = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, { status: 200 });
    expect(view.excluded).toBe(1);
    events.length = 0;
    await call("POST", "/api/assets/restore", "/api/assets/restore", {
      body: { selection: { kind: "ids", ids: [b] } },
      status: 200,
    });
    expect(events).toContainEqual({ type: "review_batches.changed", batch_ids: [batch.batch_id] });
    view = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, { status: 200 });
    expect(view.excluded).toBe(0);
    for (const e of events) expect(validateSchema("Event", e).errors).toBe("");
  });

  it("批次：提前判定失败 → batch_failed 问题（手动解决）；取消", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const B = "/api/review-batches";
    const batch = await call("POST", B, B, {
      body: {
        title: "f",
        selection: { kind: "ids", ids: drafts(db, 40) },
        sample_rate: 0.1,
        pass_threshold: 0.9,
      },
      status: 201,
    });
    const s = db.batchMembers(batch.batch_id, true, null, 10, null).items;
    await verify(db, s[0]?.asset_id ?? "", true);
    // 1 fixed、3 pending：(0 + 3) / 4 < 0.9，可以提前判定失败
    const view = await call("GET", `${B}/{batch_id}`, `${B}/${batch.batch_id}`, { status: 200 });
    expect(view).toMatchObject({ decidable: true, outcome_if_decided: "failed" });
    const decided = await call("POST", `${B}/{batch_id}/decide`, `${B}/${batch.batch_id}/decide`, {
      status: 200,
    });
    expect(decided.status).toBe("failed");
    expect(decided.issue_id).not.toBeNull();
    const I = "/api/issues";
    const issues = await call("GET", I, `${I}?kind=batch_failed`, { status: 200 });
    expect(issues.items).toHaveLength(1);
    expect(issues.items[0]).toMatchObject({ kind: "batch_failed", pass_threshold: 0.9 });
    const sel = { selection: { kind: "ids", ids: [issues.items[0].issue_id] } };
    expect(await call("POST", `${I}/resolve`, `${I}/resolve`, { body: sel, status: 200 })).toEqual({
      count: 1,
    });
    // 失败后成员可以再次入批；取消 open 的批次
    const b2 = await call("POST", B, B, {
      body: {
        title: "c",
        selection: { kind: "ids", ids: drafts(db, 40) },
        sample_rate: 0.5,
        pass_threshold: 0.9,
      },
      status: 201,
    });
    const cancelled = await call("POST", `${B}/{batch_id}/cancel`, `${B}/${b2.batch_id}/cancel`, {
      status: 200,
    });
    expect(cancelled.status).toBe("cancelled");
  });

  it("问题：pending_proposals 与 unknown_terms 随条件打开与解决；忽略、重新打开、标为已解决；计数", async () => {
    const db = installMockDb({ itemDelayMs: 0 });
    const events = recordEvents(db);
    const I = "/api/issues";
    const stats = await call("GET", `${I}/stats`, `${I}/stats`, { status: 200 });
    // 预置：verified 且有待审提议的资源各一个问题；unknown 且被使用的词条各一个
    expect(stats.open_by_kind.pending_proposals).toBeGreaterThan(0);
    expect(db.stats().with_issues).toBe(stats.open_by_kind.pending_proposals);
    const page = await call("GET", I, `${I}?kind=pending_proposals&limit=2`, { status: 200 });
    expect(page.items).toHaveLength(2);
    const p2 = await call(
      "GET",
      I,
      `${I}?kind=pending_proposals&limit=2&cursor=${page.next_cursor}`,
      { status: 200 },
    );
    expect(p2.items[0]?.issue_id).not.toBe(page.items[1]?.issue_id);
    await call("GET", I, `${I}?status=bogus`, { status: 400 });
    const first = page.items[0];
    const assetId = first.asset.asset_id as string;
    expect(db.queryAssets({ filter: { status: "active", has_issues: true }, limit: 1 }).total).toBe(
      stats.open_by_kind.pending_proposals,
    );
    // 忽略 → 条件仍成立时可以重新打开
    const sel = { selection: { kind: "ids", ids: [first.issue_id] } };
    expect(await call("POST", `${I}/dismiss`, `${I}/dismiss`, { body: sel, status: 200 })).toEqual({
      count: 1,
    });
    expect(await call("POST", `${I}/dismiss`, `${I}/dismiss`, { body: sel, status: 200 })).toEqual({
      count: 0,
    });
    // 只能手动解决 batch_failed
    expect(await call("POST", `${I}/resolve`, `${I}/resolve`, { body: sel, status: 200 })).toEqual({
      count: 0,
    });
    expect(await call("POST", `${I}/reopen`, `${I}/reopen`, { body: sel, status: 200 })).toEqual({
      count: 1,
    });
    // 处理提议后条件消失，问题自动解决
    for (const p of db.listProposals(assetId, ["pending"])) {
      db.rejectProposal(p.proposal_id, p.kind === "rating" ? ["set"] : p.entries.map((e) => e.key));
    }
    const resolved = await call("GET", I, `${I}?status=resolved&kind=pending_proposals`, {
      status: 200,
    });
    expect(
      resolved.items.find((x: { asset: { asset_id: string } }) => x.asset.asset_id === assetId),
    ).toMatchObject({ resolved_by: "system" });
    // unknown_terms：给 unknown 词条改分类后自动解决
    const unknown = await call("GET", I, `${I}?kind=unknown_terms`, { status: 200 });
    const issue = unknown.items[0];
    expect(issue?.term.category).toBe("unknown");
    await call("PATCH", "/api/terms/{term_id}", `/api/terms/${issue.term.term_id}`, {
      body: { category: "general" },
      status: 200,
    });
    const after = await call("GET", `${I}/stats`, `${I}/stats`, { status: 200 });
    expect(after.open_by_kind.unknown_terms).toBe(stats.open_by_kind.unknown_terms - 1);
    // 按筛选批量忽略
    const all = await call("POST", `${I}/dismiss`, `${I}/dismiss`, {
      body: { selection: { kind: "filter", filter: { kinds: ["unknown_terms"], status: "open" } } },
      status: 200,
    });
    expect(all.count).toBe(after.open_by_kind.unknown_terms);
    await call("POST", `${I}/dismiss`, `${I}/dismiss`, {
      body: { selection: { kind: "ids", ids: [] } },
      status: 400,
    });
    expect(events.some((e) => e.type === "issues.changed")).toBe(true);
    for (const e of events) expect(validateSchema("Event", e).errors).toBe("");
  });

  it("历史问题很多时只按需分页", async () => {
    installMockDb({ itemDelayMs: 0, historicalIssues: 2000 });
    const page = await call("GET", "/api/issues", "/api/issues?status=resolved&limit=500", {
      status: 200,
    });
    expect(page.items).toHaveLength(500);
    expect(page.next_cursor).not.toBeNull();
  });
});
