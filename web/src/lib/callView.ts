// 调用记录的查看：把请求体解析成按消息的视图（openai 与 anthropic 两种形状、区域提供方的请求），
// system 消息按提示词正文的长度分开正文与输出约定，user 消息中的 References 取出并格式化，
// 回复正文中内联的 <think>…</think> 分段。都是纯函数；解析不了时返回 null，由界面只显示原文。

/** 消息中的一部分 */
export type MessagePart =
  | { kind: "text"; segments: TextSegment[] }
  /** 图像：index 为请求体中的占位 {"$image": index}；不是占位（例如截短的原文）时为 null */
  | { kind: "image"; index: number | null }
  /** 认不出的部件：格式化的 JSON */
  | { kind: "other"; json: string };

export type TextSegment =
  | { kind: "plain"; text: string }
  /** 提示词预设的正文 */
  | { kind: "body"; text: string }
  /** 由 Descrit 附加的输出约定 */
  | { kind: "contract"; text: string }
  /** References：标签行与格式化之后的 JSON */
  | { kind: "references"; label: string; json: string };

export interface MessageView {
  role: string;
  parts: MessagePart[];
}

export interface LlmRequestView {
  kind: "llm";
  messages: MessageView[];
  /** 除消息之外的参数（模型、max_tokens、结构化输出等），格式化的 JSON；没有时为 null */
  params: string | null;
}

export interface RegionQueryView {
  id: string;
  kind: string;
  text: string;
}

export interface RegionRequestView {
  kind: "region";
  image: number | null;
  queries: RegionQueryView[];
  params: string | null;
}

export type RequestView = LlmRequestView | RegionRequestView;

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** JSON 文本的格式化（两格缩进）；不是 JSON 时原样返回 */
export function prettyJson(text: string): string {
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}

function parseJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

/** 图像占位 {"$image": n} 的下标 */
function placeholder(v: unknown): number | null {
  if (!isObj(v)) return null;
  const n = v.$image;
  return typeof n === "number" && Number.isInteger(n) && n >= 0 ? n : null;
}

function rest(obj: Record<string, unknown>, omit: readonly string[]): string | null {
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(obj)) if (!omit.includes(k)) out[k] = v;
  return Object.keys(out).length > 0 ? JSON.stringify(out, null, 2) : null;
}

/**
 * 消息内容的部件：字符串为一段文本；数组中 openai 的 text / image_url 与 anthropic 的 text / image，
 * 其它类型（例如 anthropic 的 thinking 块、tool_use）原样以 JSON 显示
 */
function partsOf(content: unknown): MessagePart[] {
  if (typeof content === "string") return [{ kind: "text", segments: textSegments(content) }];
  if (!Array.isArray(content)) {
    return content === undefined || content === null
      ? []
      : [{ kind: "other", json: JSON.stringify(content, null, 2) }];
  }
  return content.map((p): MessagePart => {
    if (isObj(p) && p.type === "text" && typeof p.text === "string") {
      return { kind: "text", segments: textSegments(p.text) };
    }
    if (isObj(p) && p.type === "image_url") {
      const url = isObj(p.image_url) ? p.image_url.url : undefined;
      return { kind: "image", index: placeholder(url) };
    }
    if (isObj(p) && p.type === "image") {
      const data = isObj(p.source) ? p.source.data : undefined;
      return { kind: "image", index: placeholder(data) };
    }
    return { kind: "other", json: JSON.stringify(p, null, 2) };
  });
}

const REFERENCES = /^References:[ \t]*\n/m;

/** user 消息的文本：`References:` 行之后的 JSON 取出格式化；其余为普通文本 */
export function textSegments(text: string): TextSegment[] {
  const m = REFERENCES.exec(text);
  if (!m) return [{ kind: "plain", text }];
  const before = text.slice(0, m.index);
  const after = text.slice(m.index + m[0].length);
  const json = parseJson(after);
  if (json === undefined) return [{ kind: "plain", text }];
  const out: TextSegment[] = [];
  if (before.trim() !== "") out.push({ kind: "plain", text: before.replace(/\n$/, "") });
  out.push({
    kind: "references",
    label: m[0].trimEnd(),
    json: JSON.stringify(json, null, 2),
  });
  return out;
}

/**
 * system 消息按正文的长度分开：前 bodyLength 个 UTF-16 码元为正文，之后的一个换行是分隔，其余为输出约定。
 * bodyLength 不在范围内（记录与请求体不一致）时不分开
 */
export function splitSystem(text: string, bodyLength: number | null): TextSegment[] {
  if (bodyLength === null || bodyLength <= 0 || bodyLength > text.length) {
    return [{ kind: "plain", text }];
  }
  const body = text.slice(0, bodyLength);
  let contract = text.slice(bodyLength);
  if (contract.startsWith("\n")) contract = contract.slice(1);
  const out: TextSegment[] = [{ kind: "body", text: body }];
  if (contract !== "") out.push({ kind: "contract", text: contract });
  return out;
}

/** 内容全部是文本时的各段原文（字符串或只有 text 部件的数组）；否则为 null */
function rawTexts(content: unknown): string[] | null {
  if (typeof content === "string") return [content];
  if (!Array.isArray(content)) return null;
  const out: string[] = [];
  for (const p of content) {
    if (!isObj(p) || p.type !== "text" || typeof p.text !== "string") return null;
    out.push(p.text);
  }
  return out;
}

/** system 的全部文本部件按顺序拼成一段（正文的长度按拼接之后的下标计） */
function systemMessage(content: unknown, bodyLength: number | null): MessageView {
  const texts = rawTexts(content);
  if (texts === null || texts.length === 0) return { role: "system", parts: partsOf(content) };
  const text = texts.join("");
  return { role: "system", parts: [{ kind: "text", segments: splitSystem(text, bodyLength) }] };
}

/**
 * LLM 的请求体：openai（messages 中 role 为 system 的消息）与 anthropic（顶层的 system）；
 * bodyLength 为提示词正文的长度（CallPrompt.body_length），没有时为 null
 */
export function parseLlmRequest(body: string, bodyLength: number | null): LlmRequestView | null {
  const json = parseJson(body);
  if (!isObj(json) || !Array.isArray(json.messages)) return null;
  const messages: MessageView[] = [];
  if (json.system !== undefined) messages.push(systemMessage(json.system, bodyLength));
  for (const m of json.messages) {
    if (!isObj(m) || typeof m.role !== "string") return null;
    if (m.role === "system") messages.push(systemMessage(m.content, bodyLength));
    else messages.push({ role: m.role, parts: partsOf(m.content) });
  }
  return { kind: "llm", messages, params: rest(json, ["messages", "system"]) };
}

/** 区域提供方的请求体（descrit.region.v1）：图像与查询列表 */
export function parseRegionRequest(body: string): RegionRequestView | null {
  const json = parseJson(body);
  if (!isObj(json) || !Array.isArray(json.queries)) return null;
  const image = isObj(json.image) ? placeholder(json.image.data) : null;
  const queries: RegionQueryView[] = json.queries.map((q) => ({
    id: isObj(q) && typeof q.id === "string" ? q.id : "",
    kind: isObj(q) && typeof q.kind === "string" ? q.kind : "",
    text: isObj(q) && typeof q.text === "string" ? q.text : JSON.stringify(q),
  }));
  const params: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(json)) {
    if (k === "queries") continue;
    if (k === "image" && isObj(v)) {
      const { data: _data, ...meta } = v;
      params.image = meta;
    } else {
      params[k] = v;
    }
  }
  return { kind: "region", image, queries, params: JSON.stringify(params, null, 2) };
}

/** 回复正文的分段：think 为 <think>…</think>（含标记本身，界面高亮）；其余为 text */
export type ReplySegment = { kind: "text" | "think"; text: string };

const OPEN = "<think>";
const CLOSE = "</think>";

/**
 * 内联的思考：`<think>…</think>` 为一段 think（未闭合时到末尾）；正文开头没有 `<think>` 却有 `</think>` 时
 * （模板已经在提示中放了 `<think>`），开头到 `</think>` 为 think
 */
export function thinkSegments(content: string): ReplySegment[] {
  const out: ReplySegment[] = [];
  const push = (kind: ReplySegment["kind"], text: string) => {
    if (text !== "") out.push({ kind, text });
  };
  let i = 0;
  const firstOpen = content.indexOf(OPEN);
  const firstClose = content.indexOf(CLOSE);
  if (firstClose >= 0 && (firstOpen < 0 || firstClose < firstOpen)) {
    push("think", content.slice(0, firstClose + CLOSE.length));
    i = firstClose + CLOSE.length;
  }
  while (i < content.length) {
    const open = content.indexOf(OPEN, i);
    if (open < 0) {
      push("text", content.slice(i));
      break;
    }
    push("text", content.slice(i, open));
    const close = content.indexOf(CLOSE, open + OPEN.length);
    const end = close < 0 ? content.length : close + CLOSE.length;
    push("think", content.slice(open, end));
    i = end;
  }
  return out;
}
