// mock 后端的远程提供方与凭据：LLM 提供方（端点 + 已启用的模型）、区域提供方、只写的凭据。
// 凭据的明文不保存（mock 只记名称与时间），任何接口都不返回。
// 端点的行为按 base_url 确定（联调与测试用，固定规则）：
// - 主机名含 unreachable：connect；含 slow：timeout；含 selfsigned：tls；
// - 引用的凭据不存在：credential_missing；
// - hub.example.net、lab.example.org：需要凭据（没有凭据时 auth 401）；凭据名含 revoked 时 auth 401；
// - 127.0.0.1:8080：不支持列出模型（not_supported）；
// - 模型 id 含 chat、embed、llama3：vision_unsupported；含 nojson：json_unsupported；
//   含 refuse：refused；端点能列出模型而 id 不在其中：not_found 404。
// 区域提供方：主机名规则同上；127.0.0.1:8100 报告 LocateAnything-3B；含 legacy 的报告其它协议（protocol_unsupported）。
import type {
  Annotator,
  CredentialInfo,
  LlmEndpointInput,
  LlmError,
  LlmModel,
  LlmModelInput,
  LlmModelListing,
  LlmProvider,
  LlmProviderInput,
  LlmTestRequest,
  LlmTestResult,
  ProposalKind,
  ProviderRef,
  RegionError,
  RegionInfo,
  RegionProvider,
  RegionProviderInput,
  RegionTestResult,
} from "../api/types";
import { MockHttpError } from "./errors";
import { hash32, isoSeconds } from "./prng";

const NAME = /^[a-z0-9][a-z0-9._-]{0,63}$/;
const RESERVED = new Set(["models", "test"]);

interface LlmModelRow {
  key: string;
  model: string;
  json_mode: LlmModel["json_mode"];
  max_output_tokens: number;
  max_image_edge: number;
  revision: string | null;
}

interface LlmProviderRow {
  name: string;
  protocol: LlmProvider["protocol"];
  baseUrl: string;
  credential: string | null;
  concurrency: number;
  timeoutSeconds: number;
  models: LlmModelRow[];
  createdAt: number;
  updatedAt: number;
}

interface RegionProviderRow {
  name: string;
  baseUrl: string;
  credential: string | null;
  concurrency: number;
  timeoutSeconds: number;
  maxImageEdge: number;
  createdAt: number;
  updatedAt: number;
}

export type RemoteEvent =
  | "llm_providers.changed"
  | "region_providers.changed"
  | "credentials.changed";

/** 自动填充主来源（由 MockDb 提供；used_by 与删除检查用） */
export interface AutofillRefs {
  nl: string | null;
  items: string | null;
}

function bad(path: string, message = `invalid ${path}`): MockHttpError {
  return new MockHttpError(400, "invalid_request", message, { path });
}

function intIn(v: unknown, min: number, max: number, path: string, fallback: number): number {
  if (v === undefined) return fallback;
  if (typeof v !== "number" || !Number.isInteger(v) || v < min || v > max) throw bad(path);
  return v;
}

/** 规范化 base_url；不合法时 400（details.path 为 base_url，或请求体中的相对路径） */
export function normalizeBaseUrl(raw: unknown, path = "base_url"): string {
  if (typeof raw !== "string") throw bad(path);
  const v = raw.trim().replace(/\/+$/, "");
  if (v.length === 0 || v.length > 2000) throw bad(path);
  let url: URL;
  try {
    url = new URL(v);
  } catch {
    throw bad(path);
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") throw bad(path);
  if (
    url.username ||
    url.password ||
    url.search ||
    url.hash ||
    v.includes("?") ||
    v.includes("#")
  ) {
    throw bad(path);
  }
  const host = url.hostname;
  // 链路本地（含云元数据地址）、组播、未指定
  if (/^169\.254\./.test(host) || /^22[4-9]\.|^23\d\./.test(host) || host === "0.0.0.0") {
    throw bad(path);
  }
  if (host.startsWith("[fe80") || host === "[::]") throw bad(path);
  return v;
}

/** 模型键的推导：转小写，其它字符换成 -，去掉开头不是字母或数字的字符，至多 64 个字符，空时为 model */
export function deriveModelKey(model: string, taken: ReadonlySet<string>): string {
  let base = model
    .toLowerCase()
    .replace(/[^a-z0-9._-]/g, "-")
    .replace(/^[^a-z0-9]+/, "")
    .slice(0, 64);
  if (base === "") base = "model";
  if (!taken.has(base)) return base;
  for (let n = 2; ; n++) {
    const suffix = `-${n}`;
    const k = `${base.slice(0, 64 - suffix.length)}${suffix}`;
    if (!taken.has(k)) return k;
  }
}

/** 测试与列表的模拟耗时（毫秒） */
function latency(seed: string): number {
  return 120 + (hash32(seed) % 800);
}

/** 端点的固定模型列表；null 为不支持列出模型 */
function endpointModels(baseUrl: string): string[] | null {
  const url = new URL(baseUrl);
  if (url.host === "127.0.0.1:8080") return null;
  if (url.hostname === "hub.example.net") {
    const fixed = ["aster/vision-l", "aster/vision-s", "aster/chat-70b", "aster/chat-8b"];
    const more: string[] = [];
    for (let i = 1; more.length < 114; i++) {
      more.push(`aster/embed-${i}`, `lumen/m-${String(i).padStart(3, "0")}`);
    }
    return [...fixed, ...more.slice(0, 114)].sort();
  }
  if (url.hostname === "lab.example.org") return ["lab-chat", "lab-vision", "lab-vision-nojson"];
  if (url.host === "127.0.0.1:11434") {
    return ["llama3:8b", "qwen2.5vl:7b", "vision-7b", "vision-7b-q4", "nomic-embed"].sort();
  }
  return ["default-model"];
}

function requiresCredential(baseUrl: string): boolean {
  const h = new URL(baseUrl).hostname;
  return h === "hub.example.net" || h === "lab.example.org";
}

export class RemoteStore {
  private llm = new Map<string, LlmProviderRow>();
  private region = new Map<string, RegionProviderRow>();
  /** 凭据：名称 → 更新时间（明文不保存） */
  private credentials = new Map<string, number>();

  constructor(
    private readonly emit: (type: RemoteEvent) => void,
    private readonly autofill: () => AutofillRefs,
  ) {}

  /** 联调与演示用的预置：几个 LLM 提供方、一个区域提供方与两份凭据；lab-remote 引用的凭据不存在 */
  seed(now = Date.now()) {
    this.credentials.set("llm-remote", now - 86_400_000);
    this.credentials.set("region-key", now - 3_600_000);
    const model = (m: string, key?: string): LlmModelRow => ({
      key: key ?? deriveModelKey(m, new Set()),
      model: m,
      json_mode: "json_schema",
      max_output_tokens: 4096,
      max_image_edge: 1568,
      revision: null,
    });
    const add = (row: Omit<LlmProviderRow, "createdAt" | "updatedAt">) =>
      this.llm.set(row.name, { ...row, createdAt: now - 172_800_000, updatedAt: now - 7_200_000 });
    add({
      name: "hub-remote",
      protocol: "openai",
      baseUrl: "https://hub.example.net/v1",
      credential: "llm-remote",
      concurrency: 4,
      timeoutSeconds: 120,
      models: [model("aster/chat-70b"), model("aster/vision-l"), model("aster/vision-s")],
    });
    add({
      name: "lab-remote",
      protocol: "openai",
      baseUrl: "https://lab.example.org/v1",
      credential: "lab-key",
      concurrency: 2,
      timeoutSeconds: 120,
      models: [model("lab-vision")],
    });
    add({
      name: "local-small",
      protocol: "openai",
      baseUrl: "http://127.0.0.1:8080/v1",
      credential: null,
      concurrency: 1,
      timeoutSeconds: 120,
      models: [model("small-3b")],
    });
    add({
      name: "vlm-local",
      protocol: "openai",
      baseUrl: "http://127.0.0.1:11434/v1",
      credential: null,
      concurrency: 2,
      timeoutSeconds: 120,
      models: [model("qwen2.5vl:7b"), model("vision-7b")],
    });
    this.region.set("locate-local", {
      name: "locate-local",
      baseUrl: "http://127.0.0.1:8100",
      credential: null,
      concurrency: 2,
      timeoutSeconds: 60,
      maxImageEdge: 1280,
      createdAt: now - 172_800_000,
      updatedAt: now - 172_800_000,
    });
  }

  // ---------- 视图 ----------

  private credentialProblem(name: string | null): "credential_missing" | null {
    return name !== null && !this.credentials.has(name) ? "credential_missing" : null;
  }

  private llmView(p: LlmProviderRow): LlmProvider {
    const af = this.autofill();
    return {
      name: p.name,
      protocol: p.protocol,
      base_url: p.baseUrl,
      credential: p.credential,
      concurrency: p.concurrency,
      timeout_seconds: p.timeoutSeconds,
      models: [...p.models]
        .sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0))
        .map((m) => {
          const provider = `llm:${p.name}/${m.key}`;
          return {
            key: m.key,
            model: m.model,
            provider,
            json_mode: m.json_mode,
            max_output_tokens: m.max_output_tokens,
            max_image_edge: m.max_image_edge,
            revision: m.revision,
            used_by: af.nl === provider ? (["nl"] as ProposalKind[]) : [],
          };
        }),
      problem: this.credentialProblem(p.credential),
      created_at: isoSeconds(p.createdAt),
      updated_at: isoSeconds(p.updatedAt),
    };
  }

  private regionView(p: RegionProviderRow): RegionProvider {
    const provider = `region:${p.name}`;
    return {
      name: p.name,
      provider,
      base_url: p.baseUrl,
      credential: p.credential,
      concurrency: p.concurrency,
      timeout_seconds: p.timeoutSeconds,
      max_image_edge: p.maxImageEdge,
      problem: this.credentialProblem(p.credential),
      used_by: this.autofill().items === provider ? ["items"] : [],
      created_at: isoSeconds(p.createdAt),
      updated_at: isoSeconds(p.updatedAt),
    };
  }

  private sortedLlm(): LlmProviderRow[] {
    return [...this.llm.values()].sort((a, b) => (a.name < b.name ? -1 : 1));
  }

  private sortedRegion(): RegionProviderRow[] {
    return [...this.region.values()].sort((a, b) => (a.name < b.name ? -1 : 1));
  }

  listLlm(): LlmProvider[] {
    return this.sortedLlm().map((p) => this.llmView(p));
  }

  listRegion(): RegionProvider[] {
    return this.sortedRegion().map((p) => this.regionView(p));
  }

  /** 标注提供方中的远程部分：LLM 的每个已启用模型，按 id 升序；区域提供方，按 id 升序 */
  annotators(): Annotator[] {
    const llm: Annotator[] = this.sortedLlm().flatMap((p) => {
      const problem = this.credentialProblem(p.credential);
      return p.models.map((m) => ({
        provider: `llm:${p.name}/${m.key}`,
        kinds: ["nl"] as ProposalKind[],
        available: problem === null,
        problem,
        model: m.model,
      }));
    });
    llm.sort((a, b) => (a.provider < b.provider ? -1 : 1));
    const region: Annotator[] = this.sortedRegion().map((p) => {
      const problem = this.credentialProblem(p.credential);
      return {
        provider: `region:${p.name}`,
        kinds: ["items"] as ProposalKind[],
        available: problem === null,
        problem,
        model: null,
      };
    });
    return [...llm, ...region];
  }

  /** 运行标注时查找 LLM 模型（provider 为 llm:<name>/<key>） */
  llmModel(provider: string): { provider: LlmProviderRow; model: LlmModelRow } | null {
    const m = /^llm:([^/]+)\/(.+)$/.exec(provider);
    const p = m ? this.llm.get(m[1] ?? "") : undefined;
    const model = p?.models.find((x) => x.key === m?.[2]);
    return p && model ? { provider: p, model } : null;
  }

  regionProvider(provider: string): RegionProviderRow | null {
    const m = /^region:(.+)$/.exec(provider);
    return (m && this.region.get(m[1] ?? "")) || null;
  }

  hasCredential(name: string | null): boolean {
    return name === null || this.credentials.has(name);
  }

  // ---------- LLM 提供方 ----------

  private checkName(name: string) {
    if (!NAME.test(name) || RESERVED.has(name)) throw bad("name");
  }

  private checkCredential(v: unknown, path = "credential"): string | null {
    if (v === undefined || v === null) return null;
    if (typeof v !== "string" || !NAME.test(v)) throw bad(path);
    if (!this.credentials.has(v)) throw bad(path, "credential not found");
    return v;
  }

  private endpoint(
    input: LlmEndpointInput,
    prefix = "",
  ): {
    protocol: LlmProvider["protocol"];
    baseUrl: string;
    credential: string | null;
    timeoutSeconds: number;
  } {
    if (!input || typeof input !== "object") throw bad(prefix || "body");
    const p = (k: string) => `${prefix}${k}`;
    if (input.protocol !== "openai" && input.protocol !== "anthropic") throw bad(p("protocol"));
    const credential = input.credential ?? null;
    if (credential !== null && (typeof credential !== "string" || !NAME.test(credential))) {
      throw bad(p("credential"));
    }
    return {
      protocol: input.protocol,
      baseUrl: normalizeBaseUrl(input.base_url, p("base_url")),
      credential,
      timeoutSeconds: intIn(input.timeout_seconds, 10, 600, p("timeout_seconds"), 120),
    };
  }

  private modelInput(
    raw: LlmModelInput,
    protocol: LlmProvider["protocol"],
    path: string,
  ): Omit<LlmModelRow, "key"> & { key: string | null } {
    if (!raw || typeof raw !== "object") throw bad(path);
    if (raw.key !== undefined && (typeof raw.key !== "string" || !NAME.test(raw.key))) {
      throw bad(`${path}.key`);
    }
    if (typeof raw.model !== "string" || raw.model.length > 200 || raw.model.trim() === "") {
      throw bad(`${path}.model`);
    }
    const json = raw.json_mode ?? "json_schema";
    if (json !== "json_schema" && json !== "json_object" && json !== "none") {
      throw bad(`${path}.json_mode`);
    }
    if (protocol === "anthropic" && json === "json_object") {
      throw bad(`${path}.json_mode`, "json_object is not supported by anthropic");
    }
    const revision = raw.revision ?? null;
    if (revision !== null && (typeof revision !== "string" || revision.length > 100)) {
      throw bad(`${path}.revision`);
    }
    return {
      key: raw.key ?? null,
      model: raw.model,
      json_mode: json,
      max_output_tokens: intIn(
        raw.max_output_tokens,
        256,
        32768,
        `${path}.max_output_tokens`,
        4096,
      ),
      max_image_edge: intIn(raw.max_image_edge, 256, 4096, `${path}.max_image_edge`, 1568),
      revision,
    };
  }

  putLlm(name: string, body: LlmProviderInput): { provider: LlmProvider; created: boolean } {
    this.checkName(name);
    if (!body || typeof body !== "object") throw bad("body");
    const ep = this.endpoint({
      protocol: body.protocol,
      base_url: body.base_url,
      credential: body.credential,
      timeout_seconds: body.timeout_seconds,
    });
    const credential = this.checkCredential(body.credential);
    const concurrency = intIn(body.concurrency, 1, 32, "concurrency", 2);
    const rawModels = body.models ?? [];
    if (!Array.isArray(rawModels) || rawModels.length > 64) throw bad("models");
    const inputs = rawModels.map((m, i) => this.modelInput(m, ep.protocol, `models[${i}]`));
    const explicit = new Set<string>();
    for (const [i, m] of inputs.entries()) {
      if (m.key === null) continue;
      if (explicit.has(m.key)) throw bad(`models[${i}].key`, "duplicate key");
      explicit.add(m.key);
    }
    const taken = new Set(explicit);
    const models: LlmModelRow[] = inputs.map((m) => {
      if (m.key !== null) return { ...m, key: m.key };
      const key = deriveModelKey(m.model, taken);
      taken.add(key);
      return { ...m, key };
    });
    const old = this.llm.get(name);
    // 被移除的模型是自动填充主来源：409
    const nl = this.autofill().nl;
    if (old && nl?.startsWith(`llm:${name}/`)) {
      const key = nl.slice(`llm:${name}/`.length);
      if (old.models.some((m) => m.key === key) && !models.some((m) => m.key === key)) {
        throw new MockHttpError(409, "conflict", "model is used by autofill", { used_by: ["nl"] });
      }
    }
    const now = Date.now();
    const row: LlmProviderRow = {
      name,
      protocol: ep.protocol,
      baseUrl: ep.baseUrl,
      credential,
      concurrency,
      timeoutSeconds: ep.timeoutSeconds,
      models,
      createdAt: old?.createdAt ?? now,
      updatedAt: now,
    };
    this.llm.set(name, row);
    this.emit("llm_providers.changed");
    if ((old?.credential ?? null) !== credential) this.emit("credentials.changed");
    return { provider: this.llmView(row), created: !old };
  }

  deleteLlm(name: string) {
    const p = this.llm.get(name);
    if (!p) throw new MockHttpError(404, "not_found", "provider not found");
    if (this.autofill().nl?.startsWith(`llm:${name}/`)) {
      throw new MockHttpError(409, "conflict", "provider is used by autofill", { used_by: ["nl"] });
    }
    this.llm.delete(name);
    this.emit("llm_providers.changed");
    if (p.credential !== null) this.emit("credentials.changed");
  }

  /** 端点一侧的失败（列出模型与测试共用） */
  private endpointError(ep: { baseUrl: string; credential: string | null }): LlmError | null {
    const host = new URL(ep.baseUrl).hostname;
    if (host.includes("unreachable")) {
      return { kind: "connect", status: null, message: "connection refused" };
    }
    if (host.includes("slow")) return { kind: "timeout", status: null, message: "timed out" };
    if (host.includes("selfsigned")) {
      return { kind: "tls", status: null, message: "invalid peer certificate" };
    }
    if (ep.credential !== null && !this.credentials.has(ep.credential)) {
      return { kind: "credential_missing", status: null, message: "credential not found" };
    }
    if (
      (requiresCredential(ep.baseUrl) && ep.credential === null) ||
      ep.credential?.includes("revoked")
    ) {
      return { kind: "auth", status: 401, message: "unauthorized" };
    }
    return null;
  }

  listModels(input: LlmEndpointInput): LlmModelListing {
    const ep = this.endpoint(input);
    const error = this.endpointError(ep);
    if (error) return { ok: false, models: null, error };
    const ids = endpointModels(ep.baseUrl);
    if (ids === null) {
      return {
        ok: false,
        models: null,
        error: { kind: "not_supported", status: 404, message: "GET /models returned 404" },
      };
    }
    return {
      ok: true,
      models: ids.map((id) => ({
        id,
        owned_by: id.includes("/") ? (id.split("/")[0] ?? null) : null,
      })),
      error: null,
    };
  }

  testLlm(body: LlmTestRequest): LlmTestResult {
    if (!body || typeof body !== "object") throw bad("body");
    const ep = this.endpoint(body.endpoint, "endpoint.");
    const m = this.modelInput(body.model, ep.protocol, "model");
    const ms = latency(`${ep.baseUrl}|${m.model}`);
    const fail = (error: LlmError, vision: boolean | null = null, json: boolean | null = null) => ({
      ok: false,
      latency_ms: ms,
      vision,
      json,
      error,
    });
    const error = this.endpointError(ep);
    if (error) return fail(error);
    const known = endpointModels(ep.baseUrl);
    if (known !== null && !known.includes(m.model)) {
      return fail({ kind: "not_found", status: 404, message: "model not found" });
    }
    if (/chat|embed|llama3/.test(m.model)) {
      return fail(
        { kind: "vision_unsupported", status: 400, message: "image input is not supported" },
        false,
      );
    }
    if (m.model.includes("refuse")) {
      return fail({ kind: "refused", status: null, message: "the model refused" }, true);
    }
    if (m.model.includes("nojson") && m.json_mode !== "none") {
      return fail(
        { kind: "json_unsupported", status: 400, message: "response_format unsupported" },
        true,
        false,
      );
    }
    return { ok: true, latency_ms: ms, vision: true, json: true, error: null };
  }

  // ---------- 区域提供方 ----------

  putRegion(
    name: string,
    body: RegionProviderInput,
  ): { provider: RegionProvider; created: boolean } {
    this.checkName(name);
    if (!body || typeof body !== "object") throw bad("body");
    const baseUrl = normalizeBaseUrl(body.base_url);
    const credential = this.checkCredential(body.credential);
    const old = this.region.get(name);
    const now = Date.now();
    const row: RegionProviderRow = {
      name,
      baseUrl,
      credential,
      concurrency: intIn(body.concurrency, 1, 16, "concurrency", 2),
      timeoutSeconds: intIn(body.timeout_seconds, 5, 600, "timeout_seconds", 60),
      maxImageEdge: intIn(body.max_image_edge, 256, 4096, "max_image_edge", 1280),
      createdAt: old?.createdAt ?? now,
      updatedAt: now,
    };
    this.region.set(name, row);
    this.emit("region_providers.changed");
    if ((old?.credential ?? null) !== credential) this.emit("credentials.changed");
    return { provider: this.regionView(row), created: !old };
  }

  deleteRegion(name: string) {
    const p = this.region.get(name);
    if (!p) throw new MockHttpError(404, "not_found", "provider not found");
    if (this.autofill().items === `region:${name}`) {
      throw new MockHttpError(409, "conflict", "provider is used by autofill", {
        used_by: ["items"],
      });
    }
    this.region.delete(name);
    this.emit("region_providers.changed");
    if (p.credential !== null) this.emit("credentials.changed");
  }

  /** 区域服务 /info 的内容；null 为不是 descrit.region.v1 */
  regionInfo(baseUrl: string): RegionInfo | null {
    const url = new URL(baseUrl);
    if (url.hostname.includes("legacy")) return null;
    if (url.host === "127.0.0.1:8100") {
      return {
        protocol: "descrit.region.v1",
        model: "LocateAnything-3B",
        revision: null,
        adapter: "locate-anything-ref 0.1",
        max_queries: 32,
      };
    }
    return {
      protocol: "descrit.region.v1",
      model: "region-model",
      revision: "2026-11",
      adapter: null,
      max_queries: 16,
    };
  }

  testRegion(body: RegionProviderInput): RegionTestResult {
    if (!body || typeof body !== "object") throw bad("body");
    const baseUrl = normalizeBaseUrl(body.base_url);
    const credential = body.credential ?? null;
    if (credential !== null && (typeof credential !== "string" || !NAME.test(credential))) {
      throw bad("credential");
    }
    intIn(body.concurrency, 1, 16, "concurrency", 2);
    intIn(body.timeout_seconds, 5, 600, "timeout_seconds", 60);
    intIn(body.max_image_edge, 256, 4096, "max_image_edge", 1280);
    const ms = latency(baseUrl);
    const err = this.endpointError({ baseUrl, credential });
    if (err) {
      return { ok: false, latency_ms: ms, info: null, error: err as RegionError };
    }
    const info = this.regionInfo(baseUrl);
    if (!info) {
      return {
        ok: false,
        latency_ms: ms,
        info: null,
        error: { kind: "protocol_unsupported", status: 200, message: "unknown protocol" },
      };
    }
    return { ok: true, latency_ms: ms, info, error: null };
  }

  // ---------- 凭据 ----------

  private usedBy(name: string): ProviderRef[] {
    const out: ProviderRef[] = [];
    for (const p of this.sortedLlm())
      if (p.credential === name) out.push({ type: "llm", name: p.name });
    for (const p of this.sortedRegion()) {
      if (p.credential === name) out.push({ type: "region", name: p.name });
    }
    return out;
  }

  private credentialView(name: string): CredentialInfo {
    return {
      name,
      used_by: this.usedBy(name),
      updated_at: isoSeconds(this.credentials.get(name) ?? Date.now()),
    };
  }

  listCredentials(): CredentialInfo[] {
    return [...this.credentials.keys()].sort().map((n) => this.credentialView(n));
  }

  putCredential(
    name: string,
    body: { secret?: unknown },
  ): { info: CredentialInfo; created: boolean } {
    if (!NAME.test(name)) throw bad("name");
    if (!body || typeof body !== "object" || typeof body.secret !== "string") throw bad("secret");
    const secret = body.secret.trim();
    // 凭据作为 HTTP 头的值发送，不得含控制字符
    const control = [...secret].some((ch) => {
      const c = ch.charCodeAt(0);
      return c < 0x20 || c === 0x7f;
    });
    if (secret === "" || new TextEncoder().encode(secret).length > 4096 || control) {
      throw bad("secret");
    }
    const created = !this.credentials.has(name);
    // 原先缺少这份凭据的提供方因此恢复
    const llmRecovered = this.sortedLlm().some((p) => p.credential === name);
    const regionRecovered = this.sortedRegion().some((p) => p.credential === name);
    this.credentials.set(name, Date.now());
    this.emit("credentials.changed");
    if (created && llmRecovered) this.emit("llm_providers.changed");
    if (created && regionRecovered) this.emit("region_providers.changed");
    return { info: this.credentialView(name), created };
  }

  deleteCredential(name: string) {
    if (!this.credentials.has(name))
      throw new MockHttpError(404, "not_found", "credential not found");
    const used = this.usedBy(name);
    if (used.length > 0) {
      throw new MockHttpError(409, "conflict", "credential is in use", { used_by: used });
    }
    this.credentials.delete(name);
    this.emit("credentials.changed");
  }
}
