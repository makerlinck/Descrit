// mock 后端的调用记录：每个资源每一步（region、description）只保留最近一次。
// 请求体按协议（openai、anthropic、descrit.region.v1）合成，图像换成占位 {"$image": n}；回复体与提取结果按资源的种子
// 确定性地变化：思考链（reasoning_content / reasoning / thinking 块）、正文中内联的 <think>、传输重试与修复轮。
import type {
  CallAttempt,
  CallImage,
  CallOutcome,
  CallPrompt,
  CallRecord,
  CallStep,
  CallSummary,
  JobError,
  JobItemCallStep,
  LlmJsonMode,
  LlmProtocol,
  LlmReplyVerdict,
  RegionQueryKind,
} from "../api/types";
import { MockHttpError } from "./errors";
import { fakeSha256, hash32, isoSeconds, rng } from "./prng";

const STEPS: readonly CallStep[] = ["region", "description"];

/** 发送的图像：按长边上限只缩小 */
export function sentImage(
  assetId: string,
  size: { width: number; height: number },
  maxEdge: number,
): CallImage {
  const scale = Math.min(1, maxEdge / Math.max(size.width, size.height));
  const width = Math.max(1, Math.round(size.width * scale));
  const height = Math.max(1, Math.round(size.height * scale));
  return {
    index: 0,
    media_type: "image/jpeg",
    width,
    height,
    bytes: Math.max(1, Math.round(width * height * 0.32)),
    sha256: fakeSha256(hash32(`${assetId}|${width}x${height}`)),
    max_edge: maxEdge,
  };
}

interface Clock {
  at: number;
}

function attempt(
  clock: Clock,
  kind: CallAttempt["kind"],
  request: CallAttempt["request"],
  response: Omit<CallAttempt["response"], "body_bytes" | "truncated">,
  extracted: CallAttempt["extracted"],
): CallAttempt {
  const started = clock.at;
  clock.at += Math.ceil(response.latency_ms) + 40;
  return {
    kind,
    started_at: isoSeconds(started),
    request,
    response: {
      ...response,
      body_bytes: response.body === null ? 0 : new TextEncoder().encode(response.body).length,
      truncated: false,
    },
    extracted,
  };
}

// ---------- 画面描述 ----------

export interface DescriptionReply {
  nl: string;
  links: { text: string; terms: string[]; region: string | null }[];
  disagreements: { term: string; reason: string }[];
}

export interface DescriptionCallInput {
  callId: string;
  assetId: string;
  jobId: string;
  itemKey: string;
  provider: string;
  providerVersion: string;
  paramsHash: string;
  protocol: LlmProtocol;
  baseUrl: string;
  model: string;
  jsonMode: LlmJsonMode;
  maxTokens: number;
  image: CallImage;
  /** 带正文的提示词（正文 + 换行 + 输出约定为 system 消息） */
  prompt: CallPrompt & { body: string };
  outputContract: string;
  references: {
    terms: { name: string; wording: string }[];
    regions: { id: string; label: string; terms: string[]; box: number[] }[];
  };
  reply: DescriptionReply;
  started: number;
  seed: number;
  /** 这一步失败的方式；null 为成功 */
  failure: "llm_unavailable" | "provider_output_invalid" | "provider_refused" | null;
  error: JobError | null;
  proposalIds: string[];
}

const OUTPUT_SCHEMA = {
  type: "object",
  properties: {
    nl: { type: "string" },
    links: {
      type: "array",
      items: {
        type: "object",
        properties: {
          text: { type: "string" },
          terms: { type: "array", items: { type: "string" } },
          region: { type: ["string", "null"] },
        },
        required: ["text", "terms", "region"],
        additionalProperties: false,
      },
    },
    disagreements: {
      type: "array",
      items: {
        type: "object",
        properties: { term: { type: "string" }, reason: { type: "string" } },
        required: ["term", "reason"],
        additionalProperties: false,
      },
    },
  },
  required: ["nl", "links", "disagreements"],
  additionalProperties: false,
};

/** user 消息的文字：`References:` 加一行键按字典序的 JSON */
function referencesText(refs: DescriptionCallInput["references"]): string {
  const regions = refs.regions.map((r) => ({
    box: r.box,
    id: r.id,
    label: r.label,
    terms: r.terms,
  }));
  const terms = refs.terms.map((t) => ({ name: t.name, wording: t.wording }));
  return `References:\n${JSON.stringify({ regions, terms })}`;
}

type Message = { role: string; content: unknown };

function userMessage(protocol: LlmProtocol, text: string): Message {
  return protocol === "openai"
    ? {
        role: "user",
        content: [
          { type: "image_url", image_url: { url: { $image: 0 } } },
          { type: "text", text },
        ],
      }
    : {
        role: "user",
        content: [
          {
            type: "image",
            source: { type: "base64", media_type: "image/jpeg", data: { $image: 0 } },
          },
          { type: "text", text },
        ],
      };
}

function requestBody(input: DescriptionCallInput, messages: Message[]): string {
  const system = `${input.prompt.body}\n${input.outputContract}`;
  if (input.protocol === "openai") {
    const body: Record<string, unknown> = {
      model: input.model,
      messages: [{ role: "system", content: system }, ...messages],
      max_tokens: input.maxTokens,
    };
    if (input.jsonMode === "json_schema") {
      body.response_format = {
        type: "json_schema",
        json_schema: { name: "image_description", strict: true, schema: OUTPUT_SCHEMA },
      };
    } else if (input.jsonMode === "json_object") {
      body.response_format = { type: "json_object" };
    }
    return JSON.stringify(body);
  }
  const body: Record<string, unknown> = {
    model: input.model,
    max_tokens: input.maxTokens,
    system,
    messages,
  };
  if (input.jsonMode === "json_schema") {
    body.output_format = { type: "json_schema", schema: OUTPUT_SCHEMA };
  }
  return JSON.stringify(body);
}

function reasoningFor(input: DescriptionCallInput): string {
  const names = input.references.terms.slice(0, 4).map((t) => t.wording);
  const lines = [
    "Let me look at the image first and compare it with the references.",
    names.length > 0
      ? `The references mention ${names.join(", ")}; I should keep their wording when I mention them.`
      : "There are no reference terms, so I only describe what is visible.",
    input.references.regions.length > 0
      ? `Region ${input.references.regions[0]?.id} is labelled ${input.references.regions[0]?.label}.`
      : "No regions were given.",
    "Now I write the description and the links as JSON.",
  ];
  return lines.join("\n");
}

type Style = "reasoning_content" | "reasoning" | "inline" | "plain";

interface Reply {
  status: number | null;
  error: string | null;
  body: string | null;
  latency: number;
  extracted: CallAttempt["extracted"];
  /** 修复轮中作为 assistant 消息带上的正文 */
  content: string | null;
}

function llmReply(
  input: DescriptionCallInput,
  r: () => number,
  style: Style,
  content: string,
  verdict: LlmReplyVerdict,
  finish: string,
  refusal: string | null = null,
): Reply {
  const reasoning = style === "plain" || style === "inline" ? null : reasoningFor(input);
  const text =
    style === "inline" ? `<think>\n${reasoningFor(input)}\n</think>\n${content}` : content;
  const inputTokens = 900 + Math.floor(r() * 900);
  const outputTokens =
    60 + Math.floor(text.length / 4) + (reasoning ? Math.floor(reasoning.length / 4) : 0);
  let body: string;
  if (input.protocol === "openai") {
    const message: Record<string, unknown> = { role: "assistant", content: refusal ? null : text };
    if (reasoning && style === "reasoning_content") message.reasoning_content = reasoning;
    if (reasoning && style === "reasoning") message.reasoning = reasoning;
    if (refusal) message.refusal = refusal;
    body = JSON.stringify({
      id: `chatcmpl-${hash32(`${input.callId}|${r()}`).toString(36)}`,
      object: "chat.completion",
      created: Math.floor(input.started / 1000),
      model: input.model,
      choices: [{ index: 0, message, finish_reason: finish }],
      usage: {
        prompt_tokens: inputTokens,
        completion_tokens: outputTokens,
        total_tokens: inputTokens + outputTokens,
      },
    });
  } else {
    const blocks: unknown[] = [];
    if (reasoning) {
      blocks.push({ type: "thinking", thinking: reasoning, signature: "EqQBCkgIARABGAIi" });
    }
    if (!refusal) blocks.push({ type: "text", text });
    body = JSON.stringify({
      id: `msg_${hash32(`${input.callId}|${r()}`).toString(36)}`,
      type: "message",
      role: "assistant",
      model: input.model,
      content: blocks,
      stop_reason: finish,
      stop_sequence: null,
      usage: { input_tokens: inputTokens, output_tokens: outputTokens },
    });
  }
  return {
    status: 200,
    error: null,
    body,
    latency: 900 + Math.floor(r() * 5200),
    content: refusal ? null : text,
    extracted: {
      content: refusal ? null : text,
      reasoning,
      finish,
      usage: { input_tokens: inputTokens, output_tokens: outputTokens },
      verdict,
      truncated: false,
    },
  };
}

function transportFailure(r: () => number, timeout: boolean): Reply {
  if (timeout) {
    return {
      status: null,
      error: "timed out after 120 s",
      body: null,
      latency: 120_000,
      extracted: null,
      content: null,
    };
  }
  return {
    status: 503,
    error: null,
    body: JSON.stringify({ error: { message: "model is loading", type: "server_error" } }),
    latency: 30 + Math.floor(r() * 200),
    extracted: null,
    content: null,
  };
}

const REPAIR =
  "Your reply could not be used: the reply is not a JSON object. Reply again with only the JSON object.";
const REPAIR_SHORTER =
  "Your reply could not be used: the reply was cut off. Keep it shorter and reply again with only the JSON object.";

export function descriptionCall(input: DescriptionCallInput): CallRecord {
  const r = rng(hash32(`${input.seed}|${input.provider}|calls`));
  const styles: Style[] =
    input.protocol === "openai"
      ? ["reasoning_content", "inline", "plain", "reasoning"]
      : ["reasoning_content", "plain"];
  const style = styles[Math.floor(r() * styles.length)] ?? "plain";
  const url =
    input.protocol === "openai"
      ? `${input.baseUrl}/chat/completions`
      : `${input.baseUrl.replace(/\/v1$/, "")}/v1/messages`;
  const user = userMessage(input.protocol, referencesText(input.references));
  const json = JSON.stringify(input.reply);
  const clock: Clock = { at: input.started };
  const attempts: CallAttempt[] = [];
  const send = (kind: CallAttempt["kind"], messages: Message[], reply: Reply) => {
    attempts.push(
      attempt(
        clock,
        kind,
        { method: "POST", url, body: requestBody(input, messages) },
        { status: reply.status, error: reply.error, latency_ms: reply.latency, body: reply.body },
        reply.extracted,
      ),
    );
  };
  const notJson = (s: Style) =>
    llmReply(
      input,
      r,
      s,
      `Here is a description of the image: ${input.reply.nl}`,
      "not_json",
      input.protocol === "openai" ? "stop" : "end_turn",
    );
  const ok = (s: Style) =>
    llmReply(input, r, s, json, "ok", input.protocol === "openai" ? "stop" : "end_turn");

  let outcome: CallOutcome = "ok";
  if (input.failure === "llm_unavailable") {
    send("initial", [user], transportFailure(r, false));
    send("retry", [user], transportFailure(r, false));
    send("retry", [user], transportFailure(r, true));
    outcome = "failed";
  } else if (input.failure === "provider_refused") {
    send(
      "initial",
      [user],
      llmReply(
        input,
        r,
        "plain",
        "",
        "refused",
        input.protocol === "openai" ? "stop" : "refusal",
        input.protocol === "openai" ? "I can't help with describing this image." : null,
      ),
    );
    outcome = "failed";
  } else if (input.failure === "provider_output_invalid") {
    const first = notJson(style);
    send("initial", [user], first);
    const cut = llmReply(
      input,
      r,
      style,
      json.slice(0, Math.max(12, Math.floor(json.length / 3))),
      "truncated",
      input.protocol === "openai" ? "length" : "max_tokens",
    );
    send(
      "repair",
      [
        user,
        { role: "assistant", content: first.content ?? "" },
        { role: "user", content: REPAIR },
      ],
      cut,
    );
    outcome = "failed";
  } else {
    const roll = r();
    if (roll < 0.18) send("initial", [user], transportFailure(r, r() < 0.3));
    if (roll >= 0.18 && roll < 0.36) {
      const first = notJson(style);
      send("initial", [user], first);
      const follow = r() < 0.5 ? REPAIR : REPAIR_SHORTER;
      send(
        "repair",
        [
          user,
          { role: "assistant", content: first.content ?? "" },
          { role: "user", content: follow },
        ],
        ok(style),
      );
    } else {
      send(attempts.length === 0 ? "initial" : "retry", [user], ok(style));
    }
  }
  return {
    call_id: input.callId,
    asset_id: input.assetId,
    step: "description",
    job_id: input.jobId,
    item_key: input.itemKey,
    provider: input.provider,
    provider_version: input.providerVersion,
    params_hash: input.paramsHash,
    started_at: isoSeconds(input.started),
    finished_at: isoSeconds(clock.at),
    outcome,
    error: outcome === "failed" ? input.error : null,
    attempt_count: attempts.length,
    proposal_ids: outcome === "ok" ? input.proposalIds : [],
    prompt: {
      preset: input.prompt.preset,
      name: input.prompt.name,
      version: input.prompt.version,
      sha256: input.prompt.sha256,
      prompt_version: input.prompt.prompt_version,
      body_length: input.prompt.body_length,
    },
    attempts,
    images: [input.image],
    truncated: false,
  };
}

// ---------- 区域定位 ----------

export interface RegionCallInput {
  callId: string;
  assetId: string;
  jobId: string;
  itemKey: string;
  provider: string;
  providerVersion: string;
  paramsHash: string;
  baseUrl: string;
  model: string;
  revision: string | null;
  image: CallImage;
  maxBoxes: number;
  queries: {
    kind: RegionQueryKind;
    text: string;
    status: "ok" | "empty" | "error";
    /** 归一化的 [x_min, y_min, x_max, y_max] */
    boxes: number[][];
    content: (string | null)[];
  }[];
  started: number;
  seed: number;
  failure: "region_unavailable" | null;
  error: JobError | null;
  proposalIds: string[];
}

export function regionCall(input: RegionCallInput): CallRecord {
  const r = rng(hash32(`${input.seed}|${input.provider}|calls`));
  const body = JSON.stringify({
    protocol: "descrit.region.v1",
    image: {
      media_type: "image/jpeg",
      data: { $image: 0 },
      width: input.image.width,
      height: input.image.height,
    },
    queries: input.queries.map((q, i) => ({ id: `q${i + 1}`, text: q.text, kind: q.kind })),
    max_boxes_per_query: input.maxBoxes,
  });
  const request = { method: "POST", url: `${input.baseUrl}/locate`, body };
  const clock: Clock = { at: input.started };
  const attempts: CallAttempt[] = [];
  if (input.failure) {
    for (const kind of ["initial", "retry", "retry"] as const) {
      attempts.push(
        attempt(
          clock,
          kind,
          request,
          {
            status: null,
            error: "connection refused",
            latency_ms: 2 + Math.floor(r() * 10),
            body: null,
          },
          null,
        ),
      );
    }
  } else {
    const results = input.queries.map((q, i) => {
      const out: Record<string, unknown> = { id: `q${i + 1}`, status: q.status };
      if (q.status === "ok") {
        out.boxes = q.boxes.map((box, k) => {
          const b: Record<string, unknown> = { box };
          const text = q.content[k];
          if (text) b.text = text;
          return b;
        });
      }
      if (q.status === "error") out.message = "model output could not be parsed";
      return out;
    });
    attempts.push(
      attempt(
        clock,
        "initial",
        request,
        {
          status: 200,
          error: null,
          latency_ms: 300 + Math.floor(r() * 2400),
          body: JSON.stringify({ model: input.model, revision: input.revision, results }),
        },
        null,
      ),
    );
  }
  const outcome: CallOutcome = input.failure ? "failed" : "ok";
  return {
    call_id: input.callId,
    asset_id: input.assetId,
    step: "region",
    job_id: input.jobId,
    item_key: input.itemKey,
    provider: input.provider,
    provider_version: input.providerVersion,
    params_hash: input.paramsHash,
    started_at: isoSeconds(input.started),
    finished_at: isoSeconds(clock.at),
    outcome,
    error: outcome === "failed" ? input.error : null,
    attempt_count: attempts.length,
    proposal_ids: outcome === "ok" ? input.proposalIds : [],
    prompt: null,
    attempts,
    images: [input.image],
    truncated: false,
  };
}

// ---------- 存储 ----------

export function callSummary(c: CallRecord): CallSummary {
  return {
    call_id: c.call_id,
    asset_id: c.asset_id,
    step: c.step,
    job_id: c.job_id,
    item_key: c.item_key,
    provider: c.provider,
    provider_version: c.provider_version,
    params_hash: c.params_hash,
    started_at: c.started_at,
    finished_at: c.finished_at,
    outcome: c.outcome,
    error: c.error ? structuredClone(c.error) : null,
    attempt_count: c.attempt_count,
    proposal_ids: [...c.proposal_ids],
  };
}

export class CallStore {
  private rows = new Map<string, CallRecord>();
  /**
   * 被替换的记录：(任务, 任务项, 步骤) → 资源与替换它的记录所属的任务。按写入顺序记下，
   * 不比较任务的创建时间；同一个键之后再被替换时改为最新的
   */
  private replaced = new Map<string, { assetId: string; by: string }>();
  private forcedMatch: "match" | "mismatch" | null = null;

  /**
   * 写入（整条替换这个资源这一步的记录），并记下被替换的是哪个任务的哪一项。
   * 一个请求都没有发出（没有尝试）的不写入，也不替换已有的记录
   */
  put(record: CallRecord) {
    if (record.attempts.length === 0) return;
    const key = `${record.asset_id}|${record.step}`;
    const old = this.rows.get(key);
    if (old && (old.job_id !== record.job_id || old.item_key !== record.item_key)) {
      this.replaced.set(`${old.job_id}|${old.item_key}|${old.step}`, {
        assetId: old.asset_id,
        by: record.job_id,
      });
    }
    this.rows.set(key, structuredClone(record));
  }

  forAsset(assetId: string): CallSummary[] {
    const out: CallSummary[] = [];
    for (const step of STEPS) {
      const row = this.rows.get(`${assetId}|${step}`);
      if (row) out.push(callSummary(row));
    }
    return out;
  }

  private find(callId: string): CallRecord {
    for (const row of this.rows.values()) if (row.call_id === callId) return row;
    throw new MockHttpError(404, "not_found", "call not found");
  }

  get(callId: string): CallRecord {
    return structuredClone(this.find(callId));
  }

  /**
   * 任务项的各步：current（资源这一步现在的记录属于本任务的这一项）；superseded（本任务这一项这一步写过记录，
   * 之后被另一次运行替换，可以是任何任务，包括较早创建、之后重试的任务）；其它情况为 none
   */
  forJobItem(
    jobId: string,
    itemKey: string,
    assetId: string | null,
    steps: readonly CallStep[],
  ): JobItemCallStep[] {
    return STEPS.filter((s) => steps.includes(s)).map((step) => {
      const row = assetId ? this.rows.get(`${assetId}|${step}`) : undefined;
      if (row && row.job_id === jobId && row.item_key === itemKey) {
        return { step, state: "current", call: callSummary(row), superseded_by: null };
      }
      const by = assetId ? this.replaced.get(`${jobId}|${itemKey}|${step}`) : undefined;
      if (by) return { step, state: "superseded", call: null, superseded_by: by.by };
      return { step, state: "none", call: null, superseded_by: null };
    });
  }

  deleteAsset(assetId: string) {
    for (const step of STEPS) this.rows.delete(`${assetId}|${step}`);
    for (const [k, v] of this.replaced) if (v.assetId === assetId) this.replaced.delete(k);
  }

  /** 测试用：固定重新生成的图像是否与记录一致 */
  setImageMatch(v: "match" | "mismatch" | null) {
    this.forcedMatch = v;
  }

  /** 重新生成的图像：尺寸与比对结果（mock 中一部分资源报告不一致） */
  image(
    callId: string,
    index: number,
  ): { image: CallImage; assetId: string; match: "match" | "mismatch" } {
    const row = this.find(callId);
    const image = row.images[index];
    if (!image) throw new MockHttpError(404, "not_found", "image index out of range");
    const match = this.forcedMatch ?? (hash32(row.asset_id) % 5 === 0 ? "mismatch" : "match");
    return { image, assetId: row.asset_id, match };
  }
}
