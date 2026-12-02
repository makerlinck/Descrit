// 调用记录的请求体解析：system 按正文长度（UTF-16 码元）分开正文与输出约定、openai 与 anthropic 两种形状、
// 图像占位、References 的格式化、区域请求，以及回复正文中内联的 <think> 分段。
import { describe, expect, it } from "vitest";
import {
  parseLlmRequest,
  parseRegionRequest,
  splitSystem,
  textSegments,
  thinkSegments,
} from "./callView";

// 正文含非 BMP 字符（各占两个 UTF-16 码元）：按码点计数会少算，分界落在错误的位置
const BODY = "Describe the picture 🙂 in plain English.\n第二行：𠀀 罕用字。";
const CONTRACT = 'Reply with one JSON object:\n{"nl": "..."}';
const SYSTEM = `${BODY}\n${CONTRACT}`;
const REFS = { regions: [], terms: [{ name: "1girl", wording: "1girl" }] };

describe("system 的分界", () => {
  it("前 body_length 个 UTF-16 码元为正文，之后跳过一个换行为输出约定", () => {
    expect(Array.from(BODY).length).toBeLessThan(BODY.length);
    expect(splitSystem(SYSTEM, BODY.length)).toEqual([
      { kind: "body", text: BODY },
      { kind: "contract", text: CONTRACT },
    ]);
  });

  it("长度不在范围内或没有提示词时不分开", () => {
    expect(splitSystem(SYSTEM, null)).toEqual([{ kind: "plain", text: SYSTEM }]);
    expect(splitSystem(SYSTEM, SYSTEM.length + 1)).toEqual([{ kind: "plain", text: SYSTEM }]);
    expect(splitSystem(BODY, BODY.length)).toEqual([{ kind: "body", text: BODY }]);
  });
});

describe("请求体", () => {
  it("openai：system 消息分开；user 的图像占位与 References；其余参数", () => {
    const body = JSON.stringify({
      model: "vision-7b",
      messages: [
        { role: "system", content: SYSTEM },
        {
          role: "user",
          content: [
            { type: "image_url", image_url: { url: { $image: 0 } } },
            { type: "text", text: `References:\n${JSON.stringify(REFS)}` },
          ],
        },
        { role: "assistant", content: "not json" },
        { role: "user", content: "Reply again." },
      ],
      max_tokens: 4096,
    });
    const view = parseLlmRequest(body, BODY.length);
    expect(view?.messages.map((m) => m.role)).toEqual(["system", "user", "assistant", "user"]);
    expect(view?.messages[0]?.parts).toEqual([
      {
        kind: "text",
        segments: [
          { kind: "body", text: BODY },
          { kind: "contract", text: CONTRACT },
        ],
      },
    ]);
    expect(view?.messages[1]?.parts).toEqual([
      { kind: "image", index: 0 },
      {
        kind: "text",
        segments: [
          { kind: "references", label: "References:", json: JSON.stringify(REFS, null, 2) },
        ],
      },
    ]);
    expect(JSON.parse(view?.params ?? "{}")).toEqual({ model: "vision-7b", max_tokens: 4096 });
  });

  it("anthropic：顶层的 system（分成几个文本块时按拼接之后的下标）与 source.data 的图像占位", () => {
    const body = JSON.stringify({
      model: "vision-sonnet",
      system: [
        { type: "text", text: SYSTEM.slice(0, 10) },
        { type: "text", text: SYSTEM.slice(10) },
      ],
      messages: [
        {
          role: "user",
          content: [
            {
              type: "image",
              source: { type: "base64", media_type: "image/jpeg", data: { $image: 1 } },
            },
            { type: "text", text: "References:\n{}" },
          ],
        },
      ],
      max_tokens: 2048,
    });
    const view = parseLlmRequest(body, BODY.length);
    expect(view?.messages[0]).toEqual({
      role: "system",
      parts: [
        {
          kind: "text",
          segments: [
            { kind: "body", text: BODY },
            { kind: "contract", text: CONTRACT },
          ],
        },
      ],
    });
    expect(view?.messages[1]?.parts[0]).toEqual({ kind: "image", index: 1 });
  });

  it("不是 JSON 或形状不对：null（界面只显示原文）", () => {
    expect(parseLlmRequest("{not json", 3)).toBeNull();
    expect(parseLlmRequest(JSON.stringify({ prompt: "x" }), 3)).toBeNull();
    expect(parseRegionRequest("[]")).toBeNull();
  });

  it("References 之后不是 JSON 时按普通文本", () => {
    expect(textSegments("References:\n{broken")).toEqual([
      { kind: "plain", text: "References:\n{broken" },
    ]);
  });

  it("区域请求：图像占位、查询列表；参数中不含图像数据", () => {
    const view = parseRegionRequest(
      JSON.stringify({
        protocol: "descrit.region.v1",
        image: { media_type: "image/jpeg", data: { $image: 0 }, width: 1024, height: 768 },
        queries: [
          { id: "q1", text: "watermark", kind: "watermark" },
          { id: "q2", text: "neon sign", kind: "custom" },
        ],
        max_boxes_per_query: 4,
      }),
    );
    expect(view?.image).toBe(0);
    expect(view?.queries).toEqual([
      { id: "q1", kind: "watermark", text: "watermark" },
      { id: "q2", kind: "custom", text: "neon sign" },
    ]);
    expect(JSON.parse(view?.params ?? "{}")).toEqual({
      protocol: "descrit.region.v1",
      image: { media_type: "image/jpeg", width: 1024, height: 768 },
      max_boxes_per_query: 4,
    });
  });
});

describe("回复正文中内联的 <think>", () => {
  it("闭合、未闭合与只有结束标记（模板已放了开始标记）", () => {
    expect(thinkSegments('<think>step 1</think>\n{"nl": "x"}')).toEqual([
      { kind: "think", text: "<think>step 1</think>" },
      { kind: "text", text: '\n{"nl": "x"}' },
    ]);
    expect(thinkSegments("a<think>b")).toEqual([
      { kind: "text", text: "a" },
      { kind: "think", text: "<think>b" },
    ]);
    expect(thinkSegments("reasoning</think>{}")).toEqual([
      { kind: "think", text: "reasoning</think>" },
      { kind: "text", text: "{}" },
    ]);
    expect(thinkSegments("{}")).toEqual([{ kind: "text", text: "{}" }]);
  });
});
