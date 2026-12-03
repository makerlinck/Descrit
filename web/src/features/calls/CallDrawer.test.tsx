// 调用记录抽屉：system 按 body_length（UTF-16 码元）分开预设正文与输出约定、图像占位显示为重新生成的缩略图
// （与当时发送的不一致时说明，点开看大图）、思考链与正文中内联的 <think>、原文的切换、anthropic 形状、
// 区域请求的查询；入口：提议（已被覆盖时说明并可以查看最近一次）与任务项（superseded 按写入顺序、none）；
// 记录被之后的运行替换后再次打开（或读取记录得到 404）显示新的记录；切换步骤时尝试的选择不带过去；
// 立即熔断时等待的项也有记录。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import type { AnnotateRequest, AnnotatorRun, CallAttempt, CallRecord } from "../../api/types";
import { t } from "../../i18n/zh";
import type { MockDb } from "../../mocks/db";
import { server } from "../../mocks/node";
import { DESCRIPTION_OUTPUT_CONTRACT } from "../../mocks/prompts";
import { ui } from "../../shell/uiStore";
import { validateSchema } from "../../test/contract";
import { recordRequests, renderApp } from "../../test/renderApp";

const CALL = "01JCA770000000000000000000";
const REGION_CALL = "01JCA770000000000000000001";
const JOB = "01JJ0B0000000000000000000A";
const PID = "01JPR0P0SA10000000000000AA";
const OTHER_PID = "01JPR0P0SA10000000000000BB";
// 正文含非 BMP 字符（各占两个 UTF-16 码元）
const BODY = "Describe the picture 🙂 in plain English.\n第二行：𠀀 罕用字。";
const REFS = { regions: [], terms: [{ name: "1girl", wording: "1girl" }] };
const AT = "2026-12-01T10:00:00Z";

function attempt(
  kind: CallAttempt["kind"],
  request: object,
  response: Partial<CallAttempt["response"]>,
  extracted: CallAttempt["extracted"],
): CallAttempt {
  const body = response.body ?? null;
  return {
    kind,
    started_at: AT,
    request: {
      method: "POST",
      url: "http://127.0.0.1:11434/v1/chat/completions",
      body: JSON.stringify(request),
    },
    response: {
      status: 200,
      error: null,
      latency_ms: 1234,
      body,
      body_bytes: body?.length ?? 0,
      truncated: false,
      ...response,
    },
    extracted,
  };
}

const OPENAI_REQUEST = {
  model: "vision-7b",
  messages: [
    { role: "system", content: `${BODY}\n${DESCRIPTION_OUTPUT_CONTRACT}` },
    {
      role: "user",
      content: [
        { type: "image_url", image_url: { url: { $image: 0 } } },
        { type: "text", text: `References:\n${JSON.stringify(REFS)}` },
      ],
    },
  ],
  max_tokens: 4096,
};
const CONTENT = '<think>check the refs</think>{"nl":"A girl stands in the rain."}';
const REPLY = JSON.stringify({
  choices: [
    {
      message: { role: "assistant", content: CONTENT, reasoning_content: "Let me look closely." },
      finish_reason: "stop",
    },
  ],
  usage: { prompt_tokens: 900, completion_tokens: 120 },
});

function record(assetId: string, patch: Partial<CallRecord> = {}): CallRecord {
  const r: CallRecord = {
    call_id: CALL,
    asset_id: assetId,
    step: "description",
    job_id: JOB,
    item_key: assetId,
    provider: "llm:vlm-local/vision-7b",
    provider_version: "vision-7b@-",
    params_hash: "ab12cd34".repeat(8),
    started_at: AT,
    finished_at: "2026-12-01T10:00:05Z",
    outcome: "ok",
    error: null,
    attempt_count: 2,
    proposal_ids: [PID],
    prompt: {
      preset: "builtin:acquire.description",
      name: "默认",
      version: 1,
      sha256: "f".repeat(64),
      prompt_version: "desc.v2",
      body_length: BODY.length,
    },
    attempts: [
      attempt(
        "initial",
        OPENAI_REQUEST,
        { status: 503, latency_ms: 80, body: '{"error":"loading"}' },
        null,
      ),
      attempt(
        "retry",
        OPENAI_REQUEST,
        { body: REPLY },
        {
          content: CONTENT,
          reasoning: "Let me look closely.",
          finish: "stop",
          usage: { input_tokens: 900, output_tokens: 120 },
          verdict: "ok",
          truncated: false,
        },
      ),
    ],
    images: [
      {
        index: 0,
        media_type: "image/jpeg",
        width: 1024,
        height: 768,
        bytes: 123_456,
        sha256: "0".repeat(64),
        max_edge: 1568,
      },
    ],
    truncated: false,
    ...patch,
  };
  expect(validateSchema("CallRecord", r).errors).toBe("");
  return r;
}

const DESCRIPTION_RUN: AnnotatorRun = {
  type: "description",
  provider: "llm:vlm-local/vision-7b",
  references: { character: true, localizable: true, other_general: false, regions: true },
  max_reference_terms: 48,
};

const REGION_REQUEST = {
  protocol: "descrit.region.v1",
  image: { media_type: "image/jpeg", data: { $image: 0 }, width: 1024, height: 768 },
  queries: [
    { id: "q1", text: "watermark", kind: "watermark" },
    { id: "q2", text: "neon sign", kind: "custom" },
  ],
  max_boxes_per_query: 4,
};

/** 区域定位的记录：一次尝试 */
function regionRecord(assetId: string, patch: Partial<CallRecord> = {}): CallRecord {
  return record(assetId, {
    step: "region",
    provider: "region:locate-local",
    prompt: null,
    attempt_count: 1,
    attempts: [
      {
        ...attempt("initial", REGION_REQUEST, { body: '{"results":[]}' }, null),
        request: {
          method: "POST",
          url: "http://127.0.0.1:8100/locate",
          body: JSON.stringify(REGION_REQUEST),
        },
      },
    ],
    ...patch,
  });
}

function firstAsset(db: MockDb): string {
  return db.queryAssets({ filter: { status: "active" }, limit: 1 }).items[0]?.asset_id as string;
}

/** 写入一条记录，从提议打开抽屉 */
async function openProposal(patch: (assetId: string) => Partial<CallRecord> = () => ({})) {
  const r = renderApp("/library", { seedJobs: false, seedRemote: true });
  const assetId = firstAsset(r.db);
  r.db.calls.put(record(assetId, patch(assetId)));
  act(() => ui.openCalls({ kind: "proposal", assetId, proposalId: PID, step: "description" }));
  const drawer = await screen.findByRole("dialog", { name: t.calls.title });
  return { ...r, assetId, drawer, user: userEvent.setup() };
}

const block = (root: HTMLElement, name: string) =>
  root.querySelector<HTMLElement>(`[data-block="${name}"]`);
const blockText = (root: HTMLElement, name: string) =>
  block(root, name)?.querySelector("[data-text]")?.textContent;

describe("调用记录抽屉 · 内容", () => {
  it("摘要与尝试；system 按 body_length 分开正文与输出约定（含非 BMP 字符）；References 格式化", async () => {
    const { drawer } = await openProposal();
    const view = await within(drawer).findByRole("list", { name: t.calls.attempts });
    expect(within(drawer).getByRole("tab", { name: t.calls.steps.description })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(drawer.querySelector("[data-outcome]")).toHaveTextContent(t.calls.outcome.ok);
    expect(drawer).toHaveTextContent("ab12cd34");
    expect(drawer).not.toHaveTextContent("ab12cd34ab12cd34");
    expect(drawer).toHaveTextContent(t.nlProposal.promptLabel("默认", 1));
    // 尝试的时间线：首次 503、重试 200；默认显示最后一次
    const attempts = within(view).getAllByRole("button");
    expect(attempts.map((b) => b.dataset.kind)).toEqual(["initial", "retry"]);
    expect(attempts[0]).toHaveTextContent("HTTP 503");
    expect(attempts[1]).toHaveAttribute("aria-pressed", "true");

    expect(blockText(drawer, "body")).toBe(BODY);
    expect(block(drawer, "body")).toHaveTextContent(
      t.calls.presetBodyOf(t.nlProposal.promptLabel("默认", 1)),
    );
    expect(blockText(drawer, "contract")).toBe(DESCRIPTION_OUTPUT_CONTRACT);
    expect(block(drawer, "contract")).toHaveTextContent(t.calls.outputContract);
    expect(blockText(drawer, "references")).toBe(JSON.stringify(REFS, null, 2));
  });

  it("切换步骤：尝试的选择属于那一条记录，不带到另一步", async () => {
    const r = renderApp("/library", { seedJobs: false, seedRemote: true });
    const assetId = firstAsset(r.db);
    r.db.calls.put(record(assetId));
    r.db.calls.put(regionRecord(assetId, { call_id: REGION_CALL }));
    act(() => ui.openCalls({ kind: "proposal", assetId, proposalId: PID, step: "description" }));
    const drawer = await screen.findByRole("dialog", { name: t.calls.title });
    const user = userEvent.setup();
    const shown = () => drawer.querySelector("[data-attempt]")?.getAttribute("data-attempt");
    const attempts = await within(drawer).findByRole("list", { name: t.calls.attempts });
    await user.click(within(attempts).getAllByRole("button")[0] as HTMLElement);
    expect(shown()).toBe("0");
    await user.click(within(attempts).getAllByRole("button")[1] as HTMLElement);
    expect(shown()).toBe("1");

    // 区域只有一次尝试：显示它
    await user.click(within(drawer).getByRole("tab", { name: t.calls.steps.region }));
    await waitFor(() =>
      expect(drawer.querySelector("[data-call]")).toHaveAttribute("data-call", REGION_CALL),
    );
    expect(shown()).toBe("0");
    expect(blockText(drawer, "raw-reply")).toBe(JSON.stringify({ results: [] }, null, 2));

    // 回到描述：默认显示最后一次
    await user.click(within(drawer).getByRole("tab", { name: t.calls.steps.description }));
    await waitFor(() =>
      expect(drawer.querySelector("[data-call]")).toHaveAttribute("data-call", CALL),
    );
    expect(shown()).toBe("1");
    expect(blockText(drawer, "content")).toBe(CONTENT);
  });

  it("回复体被截断：提取的显示与原文都标出", async () => {
    const { drawer, user } = await openProposal((assetId) => ({
      attempts: record(assetId).attempts.map((a) => ({
        ...a,
        response: { ...a.response, truncated: true },
      })),
    }));
    await within(drawer).findByRole("list", { name: t.calls.attempts });
    expect(block(drawer, "content")).not.toBeNull();
    expect(drawer).toHaveTextContent(t.calls.replyTruncated);
    expect(drawer).not.toHaveTextContent(t.calls.extractTruncated);
    const replyModes = within(drawer).getByRole("group", {
      name: t.calls.viewModeLabel(t.calls.reply),
    });
    await user.click(within(replyModes).getByRole("button", { name: t.calls.rawReply }));
    expect(drawer).toHaveTextContent(t.calls.replyTruncated);
  });

  it("图像占位：重新生成的缩略图与发送的尺寸；不一致时说明；点开看大图", async () => {
    const r = renderApp("/library", { seedJobs: false, seedRemote: true });
    const assetId = firstAsset(r.db);
    r.db.calls.put(record(assetId));
    r.db.calls.setImageMatch("mismatch");
    act(() => ui.openCalls({ kind: "proposal", assetId, proposalId: PID, step: "description" }));
    const drawer = await screen.findByRole("dialog", { name: t.calls.title });
    const figure = await waitFor(() => {
      const f = drawer.querySelector<HTMLElement>('[data-image="0"]');
      expect(f?.querySelector("img")).toBeInstanceOf(HTMLImageElement);
      return f as HTMLElement;
    });
    expect(figure).toHaveTextContent(t.calls.imageSize(1024, 768));
    expect(within(figure).getByText(t.calls.imageMismatch)).toBeInTheDocument();
    await userEvent
      .setup()
      .click(within(figure).getByRole("button", { name: t.calls.openImage(0) }));
    const big = await screen.findByRole("dialog", {
      name: `${t.calls.image(0)} · ${t.calls.imageSize(1024, 768)}`,
    });
    expect(within(big).getByRole("img", { name: t.calls.image(0) })).toBeInTheDocument();
  });

  it("回复：思考链单独显示（默认展开，可收起）；正文中内联的 <think> 高亮；切换为原文", async () => {
    const { drawer, user } = await openProposal();
    await within(drawer).findByRole("list", { name: t.calls.attempts });
    const reasoning = block(drawer, "reasoning") as HTMLElement;
    const toggle = within(reasoning).getByRole("button", { name: t.calls.reasoning });
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(blockText(drawer, "reasoning")).toBe("Let me look closely.");
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(blockText(drawer, "reasoning")).toBeUndefined();

    const content = block(drawer, "content") as HTMLElement;
    expect(content.querySelector("[data-text]")?.textContent).toBe(CONTENT);
    expect([...content.querySelectorAll("[data-think]")].map((m) => m.textContent)).toEqual([
      "<think>check the refs</think>",
    ]);
    expect(drawer).toHaveTextContent(t.calls.usageValue(900, 120));
    expect(drawer).toHaveTextContent(t.calls.verdicts.ok);

    // 原文：回复体与请求体（格式化显示）
    const replyModes = within(drawer).getByRole("group", {
      name: t.calls.viewModeLabel(t.calls.reply),
    });
    await user.click(within(replyModes).getByRole("button", { name: t.calls.rawReply }));
    expect(blockText(drawer, "raw-reply")).toBe(JSON.stringify(JSON.parse(REPLY), null, 2));
    expect(block(drawer, "content")).toBeNull();
    const inputModes = within(drawer).getByRole("group", {
      name: t.calls.viewModeLabel(t.calls.input),
    });
    await user.click(within(inputModes).getByRole("button", { name: t.calls.rawRequest }));
    expect(blockText(drawer, "raw-request")).toBe(JSON.stringify(OPENAI_REQUEST, null, 2));
    expect(block(drawer, "body")).toBeNull();

    // 另一次尝试：没有提取的内容时只有原文
    await user.click(within(drawer).getAllByRole("button", { pressed: false })[0] as HTMLElement);
    expect(blockText(drawer, "raw-reply")).toBe(JSON.stringify({ error: "loading" }, null, 2));
  });

  it("anthropic 形状：顶层的 system 分开正文与输出约定，source.data 的图像占位", async () => {
    const request = {
      model: "vision-sonnet",
      system: `${BODY}\n${DESCRIPTION_OUTPUT_CONTRACT}`,
      messages: [
        {
          role: "user",
          content: [
            {
              type: "image",
              source: { type: "base64", media_type: "image/jpeg", data: { $image: 0 } },
            },
            { type: "text", text: `References:\n${JSON.stringify(REFS)}` },
          ],
        },
      ],
      max_tokens: 4096,
    };
    const reply = JSON.stringify({
      content: [
        { type: "thinking", thinking: "Looking." },
        { type: "text", text: '{"nl":"A girl."}' },
      ],
      stop_reason: "end_turn",
      usage: { input_tokens: 10, output_tokens: 5 },
    });
    const { drawer } = await openProposal(() => ({
      provider: "llm:claude-local/vision-sonnet",
      attempt_count: 1,
      attempts: [
        {
          ...attempt(
            "initial",
            request,
            { body: reply },
            {
              content: '{"nl":"A girl."}',
              reasoning: "Looking.",
              finish: "end_turn",
              usage: { input_tokens: 10, output_tokens: 5 },
              verdict: "ok",
              truncated: false,
            },
          ),
          request: {
            method: "POST",
            url: "http://127.0.0.1:8300/v1/messages",
            body: JSON.stringify(request),
          },
        },
      ],
    }));
    await within(drawer).findByRole("list", { name: t.calls.attempts });
    expect(drawer.querySelector('[data-role="system"]')).not.toBeNull();
    expect(blockText(drawer, "body")).toBe(BODY);
    expect(blockText(drawer, "contract")).toBe(DESCRIPTION_OUTPUT_CONTRACT);
    expect(drawer.querySelector('[data-role="user"] [data-image="0"]')).not.toBeNull();
    expect(blockText(drawer, "reasoning")).toBe("Looking.");
    expect(drawer).toHaveTextContent("end_turn");
  });

  it("区域：请求显示图像与查询列表", async () => {
    const r = renderApp("/library", { seedJobs: false, seedRemote: true });
    const assetId = firstAsset(r.db);
    r.db.calls.put(regionRecord(assetId));
    act(() => ui.openCalls({ kind: "proposal", assetId, proposalId: PID, step: "region" }));
    const drawer = await screen.findByRole("dialog", { name: t.calls.title });
    const queries = await waitFor(() => {
      const b = block(drawer, "queries");
      expect(b).toBeInstanceOf(HTMLElement);
      return b as HTMLElement;
    });
    expect(
      within(queries)
        .getAllByRole("row")
        .slice(1)
        .map((tr) => tr.textContent),
    ).toEqual(["q1watermarkwatermark", "q2customneon sign"]);
    expect(drawer.querySelector('[data-image="0"]')).not.toBeNull();
    expect(blockText(drawer, "raw-reply")).toBe(JSON.stringify({ results: [] }, null, 2));
  });
});

describe("调用记录抽屉 · 入口", () => {
  it("提议：资源这一步现在的记录不是产生它的那次时说明，并可以查看最近一次的记录", async () => {
    const { drawer, user } = await openProposal(() => ({ proposal_ids: [OTHER_PID] }));
    await within(drawer).findByText(t.calls.supersededProposal);
    expect(
      within(drawer).getByRole("link", { name: t.calls.openJob(JOB.slice(-8)) }),
    ).toHaveAttribute("href", `/jobs?job=${JOB}`);
    expect(block(drawer, "body")).toBeNull();
    await user.click(within(drawer).getByRole("button", { name: t.calls.viewLatest }));
    await waitFor(() => expect(blockText(drawer, "body")).toBe(BODY));
  });

  it("任务项：被之后的运行覆盖的步骤链接到替换它的任务；前一步失败时后一步没有记录", async () => {
    const r = renderApp("/library", { seedJobs: false, seedRemote: true, itemDelayMs: 1 });
    const db = r.db;
    const asset = firstAsset(db);
    const selection = { kind: "ids", ids: [asset] } as AnnotateRequest["selection"];
    const region: AnnotatorRun = {
      type: "region",
      provider: "region:locate-local",
      queries: { localizable_terms: true, custom: [], fixed: ["watermark"] },
      max_boxes_per_query: 4,
      merge_related: true,
      overlap_iou: 0.8,
    };
    const description: AnnotatorRun = {
      type: "description",
      provider: "llm:vlm-local/vision-7b",
      references: { character: true, localizable: true, other_general: false, regions: true },
      max_reference_terms: 48,
    };
    const finished = (id: string) =>
      waitFor(() => expect(["done", "failed"]).toContain(db.getJob(id).status));
    const first = db.annotate({ selection, runs: [region, description] });
    await finished(first.job_id);
    const later = db.annotate({ selection, runs: [description] });
    await finished(later.job_id);
    db.setAnnotateFailure({ code: "region_unavailable", scope: "items" });
    const failing = db.annotate({ selection, runs: [region, description] });
    await finished(failing.job_id);
    db.setAnnotateFailure(null);

    const user = userEvent.setup();
    act(() =>
      ui.openCalls({ kind: "job-item", jobId: first.job_id, itemKey: asset, label: "first" }),
    );
    let drawer = await screen.findByRole("dialog", { name: t.calls.title });
    // 区域定位被第三个任务覆盖，描述被第二个任务覆盖
    await within(drawer).findByRole("tab", { name: t.calls.steps.region });
    await user.click(within(drawer).getByRole("tab", { name: t.calls.steps.description }));
    await within(drawer).findByText(t.calls.superseded);
    expect(
      within(drawer).getByRole("link", { name: t.calls.openJob(later.job_id.slice(-8)) }),
    ).toBeInTheDocument();
    act(() => ui.closeCalls());

    act(() =>
      ui.openCalls({ kind: "job-item", jobId: failing.job_id, itemKey: asset, label: "failing" }),
    );
    drawer = await screen.findByRole("dialog", { name: t.calls.title });
    // 区域定位失败的记录；描述没有执行，没有记录
    await within(drawer).findByRole("list", { name: t.calls.attempts });
    expect(drawer.querySelector("[data-outcome]")).toHaveTextContent(t.calls.outcome.failed);
    expect(drawer).toHaveTextContent(t.errors.byCode.region_unavailable);
    await user.click(within(drawer).getByRole("tab", { name: t.calls.steps.description }));
    await within(drawer).findByText(t.calls.none);
    expect(drawer).toHaveTextContent(t.calls.noneDetail);
  });
});

describe("调用记录抽屉 · 记录被替换", () => {
  it("重试之后再次打开显示新的记录；抽屉开着时之后的运行覆盖了它，随之更新", async () => {
    const r = renderApp("/library", { seedJobs: false, seedRemote: true, itemDelayMs: 1 });
    const db = r.db;
    const asset = firstAsset(db);
    const selection = { kind: "ids", ids: [asset] } as AnnotateRequest["selection"];
    const description: AnnotatorRun = {
      type: "description",
      provider: "llm:vlm-local/vision-7b",
      references: { character: true, localizable: true, other_general: false, regions: true },
      max_reference_terms: 48,
    };
    db.setAnnotateFailure({ code: "llm_unavailable", scope: "items" });
    const job = db.annotate({ selection, runs: [description] });
    await waitFor(() => expect(["done", "failed"]).toContain(db.getJob(job.job_id).status));
    db.setAnnotateFailure(null);

    const open = () =>
      act(() => ui.openCalls({ kind: "job-item", jobId: job.job_id, itemKey: asset, label: "x" }));
    const outcome = (drawer: HTMLElement) => drawer.querySelector("[data-outcome]");
    open();
    let drawer = await screen.findByRole("dialog", { name: t.calls.title });
    await waitFor(() => expect(outcome(drawer)).toHaveTextContent(t.calls.outcome.failed));
    const failed = drawer.querySelector("[data-call]")?.getAttribute("data-call");
    act(() => ui.closeCalls());

    db.retryJob(job.job_id);
    await waitFor(() =>
      expect(db.getJob(job.job_id)).toMatchObject({ status: "done", progress: { failed: 0 } }),
    );
    open();
    drawer = await screen.findByRole("dialog", { name: t.calls.title });
    await waitFor(() => expect(outcome(drawer)).toHaveTextContent(t.calls.outcome.ok));
    expect(drawer.querySelector("[data-call]")?.getAttribute("data-call")).not.toBe(failed);
    expect(drawer).not.toHaveTextContent(t.calls.loadFailed);

    // 抽屉开着：之后的任务替换了这一步的记录
    const later = db.annotate({ selection, runs: [description] });
    await waitFor(() => expect(db.getJob(later.job_id).status).toBe("done"));
    await within(drawer).findByText(t.calls.superseded);
    expect(
      within(drawer).getByRole("link", { name: t.calls.openJob(later.job_id.slice(-8)) }),
    ).toBeInTheDocument();
  });

  it("较早的任务重试后替换了较新任务的记录：较新任务的这一项显示已被覆盖，链接到较早的任务", async () => {
    const r = renderApp("/library", { seedJobs: false, seedRemote: true, itemDelayMs: 1 });
    const db = r.db;
    const asset = firstAsset(db);
    const selection = { kind: "ids", ids: [asset] } as AnnotateRequest["selection"];
    db.setAnnotateFailure({ code: "llm_unavailable", scope: "items" });
    const older = db.annotate({ selection, runs: [DESCRIPTION_RUN] });
    await waitFor(() => expect(["done", "failed"]).toContain(db.getJob(older.job_id).status));
    db.setAnnotateFailure(null);
    const newer = db.annotate({ selection, runs: [DESCRIPTION_RUN] });
    await waitFor(() => expect(db.getJob(newer.job_id).status).toBe("done"));
    db.retryJob(older.job_id);
    await waitFor(() =>
      expect(db.getJob(older.job_id)).toMatchObject({ status: "done", progress: { failed: 0 } }),
    );

    act(() =>
      ui.openCalls({ kind: "job-item", jobId: newer.job_id, itemKey: asset, label: "newer" }),
    );
    let drawer = await screen.findByRole("dialog", { name: t.calls.title });
    await within(drawer).findByText(t.calls.superseded);
    expect(
      within(drawer).getByRole("link", { name: t.calls.openJob(older.job_id.slice(-8)) }),
    ).toHaveAttribute("href", `/jobs?job=${older.job_id}`);
    act(() => ui.closeCalls());

    // 较早的任务：现在的记录属于它
    act(() =>
      ui.openCalls({ kind: "job-item", jobId: older.job_id, itemKey: asset, label: "older" }),
    );
    drawer = await screen.findByRole("dialog", { name: t.calls.title });
    await waitFor(() =>
      expect(drawer.querySelector("[data-outcome]")).toHaveTextContent(t.calls.outcome.ok),
    );
  });

  it("读取记录得到 404：说明已被之后的运行覆盖（不是读取失败），并重新读取列表", async () => {
    const r = renderApp("/library", { seedJobs: false, seedRemote: true });
    const assetId = firstAsset(r.db);
    r.db.calls.put(record(assetId));
    server.use(
      http.get("*/api/calls/:callId", () =>
        HttpResponse.json({ error: { code: "not_found", message: "call" } }, { status: 404 }),
      ),
    );
    const rec = recordRequests();
    act(() => ui.openCalls({ kind: "proposal", assetId, proposalId: PID, step: "description" }));
    const drawer = await screen.findByRole("dialog", { name: t.calls.title });
    await within(drawer).findByText(t.calls.superseded);
    expect(drawer).not.toHaveTextContent(t.calls.loadFailed);
    await waitFor(() =>
      expect(rec.requests.filter((q) => q.path === `/api/assets/${assetId}/calls`)).toHaveLength(2),
    );
    rec.stop();
  });
});

describe("调用记录抽屉 · 任务页", () => {
  it("立即熔断：任务失败、项保持等待；等待的项也有「调用记录」，记录带这一步的错误", async () => {
    const r = renderApp("/jobs", { seedJobs: false, seedRemote: true, itemDelayMs: 1 });
    const db = r.db;
    const asset = firstAsset(db);
    db.setAnnotateFailure({ code: "llm_unavailable", scope: "job" });
    const job = db.annotate({
      selection: { kind: "ids", ids: [asset] } as AnnotateRequest["selection"],
      runs: [DESCRIPTION_RUN],
    });
    await waitFor(() => expect(db.getJob(job.job_id).status).toBe("failed"));
    db.setAnnotateFailure(null);
    await act(() => r.router.navigate(`/jobs?job=${job.job_id}`));

    const user = userEvent.setup();
    const open = await screen.findByRole("button", {
      name: new RegExp(`^${t.jobs.openCallsLabel("")}`),
    });
    expect(open.closest("tr")).toHaveTextContent(t.jobs.itemStatus.pending);
    await user.click(open);
    const drawer = await screen.findByRole("dialog", { name: t.calls.title });
    await within(drawer).findByRole("list", { name: t.calls.attempts });
    expect(drawer.querySelector("[data-outcome]")).toHaveTextContent(t.calls.outcome.failed);
    expect(drawer).toHaveTextContent(t.errors.byCode.llm_unavailable);
  });

  it("含远程步骤的 annotate 任务的项有「调用记录」；被覆盖的步骤链接到替换它的任务，打开时关闭抽屉", async () => {
    const r = renderApp("/jobs", { seedJobs: false, seedRemote: true, itemDelayMs: 1 });
    const db = r.db;
    const asset = firstAsset(db);
    const description: AnnotatorRun = {
      type: "description",
      provider: "llm:vlm-local/vision-7b",
      references: { character: true, localizable: true, other_general: false, regions: true },
      max_reference_terms: 48,
    };
    const selection = { kind: "ids", ids: [asset] } as AnnotateRequest["selection"];
    const first = db.annotate({ selection, runs: [description] });
    await waitFor(() => expect(db.getJob(first.job_id).status).toBe("done"));
    const later = db.annotate({ selection, runs: [description] });
    await waitFor(() => expect(db.getJob(later.job_id).status).toBe("done"));
    await act(() => r.router.navigate(`/jobs?job=${first.job_id}`));

    const user = userEvent.setup();
    const open = await screen.findByRole("button", {
      name: new RegExp(`^${t.jobs.openCallsLabel("")}`),
    });
    await user.click(open);
    const drawer = await screen.findByRole("dialog", { name: t.calls.title });
    await within(drawer).findByText(t.calls.superseded);
    await user.click(
      within(drawer).getByRole("link", { name: t.calls.openJob(later.job_id.slice(-8)) }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog", { name: t.calls.title })).toBeNull());
    expect(r.router.state.location.search).toBe(`?job=${later.job_id}`);

    // 之后的任务：本任务的记录
    await user.click(
      await screen.findByRole("button", { name: new RegExp(`^${t.jobs.openCallsLabel("")}`) }),
    );
    const again = await screen.findByRole("dialog", { name: t.calls.title });
    await within(again).findByRole("list", { name: t.calls.attempts });
    expect(blockText(again, "body")).toBeTruthy();
  });
});
