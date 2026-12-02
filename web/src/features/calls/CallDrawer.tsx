// 调用记录抽屉：标注任务中远程步骤（区域定位、画面描述）发出的请求与收到的回复。
// 入口：任务页中任务的一项（listJobItemCalls：current / superseded / none）；审核面板中的提议卡片
// （listAssetCalls，按 proposal_ids 找到产生它的记录；已被之后的运行覆盖时说明，并可以查看最近一次的记录）。
// 内容：步骤标签页；结果、提供方、时间、params_hash；按时间顺序的尝试（首次、重试、修复轮）。
// 每次尝试的输入按消息显示（system 分开预设正文与输出约定，图像占位显示为重新生成的缩略图，References 格式化），
// 回复分开思考链与正文（正文中内联的 <think> 高亮）；两者都可以切换为原文，每一块都可以复制。

import { useQueryClient } from "@tanstack/react-query";
import {
  CircleAlert,
  CircleCheck,
  CircleSlash,
  ExternalLink,
  ImageOff,
  TriangleAlert,
  X,
} from "lucide-react";
import {
  type KeyboardEvent,
  type ReactNode,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { Link } from "react-router";
import {
  invalidateCallLists,
  useAssetCalls,
  useCallImage,
  useCallRecord,
  useJobItemCalls,
} from "../../api/calls";
import { ApiRequestError } from "../../api/client";
import { errorCodeText, errorText } from "../../api/errorText";
import type {
  CallAttempt,
  CallImage,
  CallPrompt,
  CallRecord,
  CallStep,
  CallSummary,
  JobItemCallStep,
} from "../../api/types";
import { CopyButton } from "../../components/CopyButton";
import { Dialog } from "../../components/Dialog";
import { cx, IconButton, Kbd, Segmented, uiStyles as u } from "../../components/ui";
import { useModal } from "../../components/useModal";
import { t } from "../../i18n/zh";
import {
  type MessagePart,
  parseLlmRequest,
  parseRegionRequest,
  prettyJson,
  type ReplySegment,
  type RequestView,
  type TextSegment,
  thinkSegments,
} from "../../lib/callView";
import { formatBytes, formatDateTime } from "../../lib/format";
import { shortSha } from "../../lib/prompts";
import { type CallsTarget, ui, useUi } from "../../shell/uiStore";
import cs from "./CallDrawer.module.css";

/** 超过这么多字符的文本先显示开头，展开后显示全部（长回复不阻塞渲染） */
const LONG_TEXT = 6000;

/** 查表的文案；后端比前端新、出现还不认识的值时显示原值 */
function labelOf(table: Readonly<Record<string, string>>, key: string): string {
  return Object.hasOwn(table, key) ? (table[key] ?? key) : key;
}

/** 截到前 limit 个 UTF-16 码元，不把代理对切成两半 */
function cut(text: string, limit: number): string {
  if (limit >= text.length) return text;
  const c = text.charCodeAt(limit - 1);
  return text.slice(0, c >= 0xd800 && c <= 0xdbff ? limit - 1 : limit);
}

/** 提示词的显示：预设名与版本；预设已被删除时以正文哈希的前 8 位代替名称 */
function promptText(p: CallPrompt): string {
  return t.nlProposal.promptLabel(p.name ?? shortSha(p.sha256), p.version);
}

export function CallDrawer() {
  const target = useUi((st) => st.calls);
  if (!target) return null;
  return <DrawerBody key={targetKey(target)} target={target} />;
}

function targetKey(target: CallsTarget): string {
  return target.kind === "job-item"
    ? `job:${target.jobId}:${target.itemKey}`
    : `proposal:${target.assetId}:${target.proposalId}`;
}

function DrawerBody({ target }: { target: CallsTarget }) {
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  useModal(ref, true, () => ui.closeCalls());
  return createPortal(
    <div
      className={cx(u.scrim, cs.scrim)}
      onPointerDown={(e) => {
        if (e.target === e.currentTarget) ui.closeCalls();
      }}
    >
      <div
        ref={ref}
        className={cs.drawer}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
      >
        <header className={cs.header}>
          <h2 id={titleId} className={cs.title}>
            {t.calls.title}
          </h2>
          {target.kind === "job-item" ? (
            <span className={cs.subtitle} title={target.label}>
              {target.label}
            </span>
          ) : null}
          <div className={cs.headerActions}>
            <Kbd>Esc</Kbd>
            <IconButton label={t.common.close} onClick={() => ui.closeCalls()} data-dialog-close>
              <X />
            </IconButton>
          </div>
        </header>
        <div className={cs.body}>
          {target.kind === "job-item" ? (
            <JobItemCalls jobId={target.jobId} itemKey={target.itemKey} />
          ) : (
            <ProposalCalls
              assetId={target.assetId}
              proposalId={target.proposalId}
              step={target.step}
            />
          )}
        </div>
      </div>
    </div>,
    document.body,
  );
}

// ---------- 入口：任务项 ----------

function JobItemCalls({ jobId, itemKey }: { jobId: string; itemKey: string }) {
  const q = useJobItemCalls(jobId, itemKey);
  const steps = q.data ?? [];
  const [chosen, setChosen] = useState<CallStep | null>(null);
  // 默认选中有本任务记录的第一步
  const active =
    steps.find((x) => x.step === chosen) ??
    steps.find((x) => x.state === "current") ??
    steps[0] ??
    null;
  // 缓存中的列表可能已过时（记录被之后的运行替换）：打开后重新读取完之前不显示
  if (q.isPending || (q.isFetching && !q.isFetchedAfterMount)) {
    return <div className={cs.loading} aria-busy="true" />;
  }
  if (q.isError) return <LoadError error={q.error} />;
  if (!active) return <p className={cs.empty}>{t.calls.noSteps}</p>;
  return (
    <StepTabs steps={steps.map((x) => x.step)} active={active.step} onChange={setChosen}>
      <JobItemStep step={active} />
    </StepTabs>
  );
}

function JobItemStep({ step }: { step: JobItemCallStep }) {
  if (step.state === "current" && step.call) {
    return <CallView key={step.call.call_id} callId={step.call.call_id} />;
  }
  if (step.state === "superseded" && step.superseded_by) {
    return (
      <div className={cs.notice} data-state="superseded">
        <CircleSlash aria-hidden="true" />
        <span>{t.calls.superseded}</span>
        <JobLink jobId={step.superseded_by} />
      </div>
    );
  }
  return (
    <div className={cs.notice} data-state="none">
      <CircleSlash aria-hidden="true" />
      <span>{t.calls.none}</span>
      <span className={cs.noticeDetail}>{t.calls.noneDetail}</span>
    </div>
  );
}

// ---------- 入口：提议 ----------

function ProposalCalls({
  assetId,
  proposalId,
  step,
}: {
  assetId: string;
  proposalId: string;
  step: CallStep;
}) {
  const q = useAssetCalls(assetId);
  const [chosen, setChosen] = useState<CallStep>(step);
  const [showLatest, setShowLatest] = useState(false);
  if (q.isPending || (q.isFetching && !q.isFetchedAfterMount)) {
    return <div className={cs.loading} aria-busy="true" />;
  }
  if (q.isError) return <LoadError error={q.error} />;
  const summaries = q.data;
  const steps = summaries.map((x) => x.step);
  if (!steps.includes(step)) steps.push(step);
  steps.sort((a, b) => (a === b ? 0 : a === "region" ? -1 : 1));
  const summary: CallSummary | undefined = summaries.find((x) => x.step === chosen);
  // 产生这条提议的记录已被之后的运行覆盖（资源这一步现在的记录中没有这条提议）
  const superseded =
    summary !== undefined && chosen === step && !summary.proposal_ids.includes(proposalId);
  return (
    <StepTabs steps={steps} active={chosen} onChange={setChosen}>
      {!summary ? (
        <div className={cs.notice} data-state="none">
          <CircleSlash aria-hidden="true" />
          <span>{t.calls.none}</span>
        </div>
      ) : superseded && !showLatest ? (
        <div className={cs.notice} data-state="superseded">
          <CircleSlash aria-hidden="true" />
          <span>{t.calls.supersededProposal}</span>
          <JobLink jobId={summary.job_id} />
          <button type="button" className={cs.linkButton} onClick={() => setShowLatest(true)}>
            {t.calls.viewLatest}
          </button>
        </div>
      ) : (
        <CallView key={summary.call_id} callId={summary.call_id} />
      )}
    </StepTabs>
  );
}

// ---------- 共用的部件 ----------

function LoadError({ error }: { error: unknown }) {
  return (
    <p className={cs.error} role="alert">
      <CircleAlert aria-hidden="true" />
      {`${t.calls.loadFailed}：${errorText(error)}`}
    </p>
  );
}

function JobLink({ jobId }: { jobId: string }) {
  return (
    <Link className={cs.jobLink} to={`/jobs?job=${jobId}`} onClick={() => ui.closeCalls()}>
      <ExternalLink aria-hidden="true" />
      {t.calls.openJob(jobId.slice(-8))}
    </Link>
  );
}

/** 步骤标签页（只有一步时也显示，标明这是哪一步） */
function StepTabs({
  steps,
  active,
  onChange,
  children,
}: {
  steps: readonly CallStep[];
  active: CallStep;
  onChange: (s: CallStep) => void;
  children: ReactNode;
}) {
  const ids = useId();
  const refs = useRef<Partial<Record<CallStep, HTMLButtonElement | null>>>({});
  const onKey = (e: KeyboardEvent<HTMLButtonElement>) => {
    const i = steps.indexOf(active);
    const to = e.key === "ArrowRight" ? (i + 1) % steps.length : e.key === "ArrowLeft" ? i - 1 : -2;
    if (to === -2) return;
    const next = steps[(to + steps.length) % steps.length];
    if (!next) return;
    e.preventDefault();
    onChange(next);
    refs.current[next]?.focus();
  };
  return (
    <>
      <div className={cs.tabs} role="tablist" aria-label={t.calls.stepsLabel}>
        {steps.map((st) => (
          <button
            key={st}
            ref={(el) => {
              refs.current[st] = el;
            }}
            type="button"
            role="tab"
            id={`${ids}-${st}`}
            aria-selected={st === active}
            aria-controls={`${ids}-panel`}
            tabIndex={st === active ? 0 : -1}
            className={cx(cs.tab, st === active && cs.tabActive)}
            onClick={() => onChange(st)}
            onKeyDown={onKey}
          >
            {labelOf(t.calls.steps, st)}
          </button>
        ))}
      </div>
      <div
        id={`${ids}-panel`}
        role="tabpanel"
        aria-labelledby={`${ids}-${active}`}
        className={cs.panel}
      >
        {children}
      </div>
    </>
  );
}

const OUTCOME_ICON: Readonly<Record<string, typeof CircleCheck>> = {
  ok: CircleCheck,
  failed: CircleAlert,
  cancelled: CircleSlash,
};

function latencyOf(from: string, to: string): number {
  return Math.max(0, Date.parse(to) - Date.parse(from));
}

/** 一条完整的记录 */
function CallView({ callId }: { callId: string }) {
  const qc = useQueryClient();
  const q = useCallRecord(callId);
  const [chosen, setChosen] = useState<number | null>(null);
  // 404：这条记录已被之后的运行替换（列表是之前读到的）；重新读取列表，由列表给出新的记录
  const gone = q.error instanceof ApiRequestError && q.error.status === 404;
  useEffect(() => {
    if (gone) invalidateCallLists(qc);
  }, [gone, qc]);
  if (gone) {
    return (
      <div className={cs.notice} data-state="superseded">
        <CircleSlash aria-hidden="true" />
        <span>{t.calls.superseded}</span>
      </div>
    );
  }
  if (q.isPending) return <div className={cs.loading} aria-busy="true" />;
  if (q.isError) return <LoadError error={q.error} />;
  const r = q.data;
  const Icon = OUTCOME_ICON[r.outcome] ?? CircleAlert;
  const index = chosen ?? r.attempts.length - 1;
  const attempt = r.attempts[index];
  return (
    <div className={cs.record} data-call={r.call_id}>
      <dl className={cs.summary}>
        <div>
          <dt>{t.calls.outcomeLabel}</dt>
          <dd className={cx(cs.outcome, cs[`outcome_${r.outcome}`])} data-outcome={r.outcome}>
            <Icon aria-hidden="true" />
            {labelOf(t.calls.outcome, r.outcome)}
          </dd>
        </div>
        <div>
          <dt>{t.calls.provider}</dt>
          <dd className={cs.mono}>
            {r.provider}
            <span className={cs.muted}>{` · ${r.provider_version}`}</span>
          </dd>
        </div>
        <div>
          <dt>{t.calls.time}</dt>
          <dd>
            {formatDateTime(r.started_at)}
            <span className={cs.muted}>
              {` · ${t.calls.latency(latencyOf(r.started_at, r.finished_at))}`}
            </span>
          </dd>
        </div>
        <div>
          <dt>{t.calls.paramsHash}</dt>
          <dd className={cs.mono} title={r.params_hash}>
            {shortSha(r.params_hash)}
          </dd>
        </div>
        {r.prompt ? (
          <div>
            <dt>{t.calls.prompt}</dt>
            <dd title={r.prompt.sha256}>
              {promptText(r.prompt)}
              <span className={cs.muted}>{` · ${r.prompt.prompt_version}`}</span>
            </dd>
          </div>
        ) : null}
        <div>
          <dt>{t.calls.job}</dt>
          <dd>
            <JobLink jobId={r.job_id} />
          </dd>
        </div>
      </dl>
      {r.error ? (
        <p className={cs.error} role="note">
          <CircleAlert aria-hidden="true" />
          <span>{errorCodeText(r.error.code)}</span>
          <span className={cs.errorMessage}>{r.error.message}</span>
        </p>
      ) : null}
      {r.truncated ? <p className={cs.warn}>{t.calls.truncated}</p> : null}
      {r.attempts.length === 0 ? (
        <p className={cs.empty}>{t.calls.noAttempts}</p>
      ) : (
        <>
          <ol className={cs.timeline} aria-label={t.calls.attempts}>
            {r.attempts.map((a, i) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: 尝试按时间顺序，开始时间可能相同
              <li key={`${i}-${a.started_at}`}>
                <button
                  type="button"
                  className={cx(cs.attempt, i === index && cs.attemptActive)}
                  aria-pressed={i === index}
                  data-kind={a.kind}
                  onClick={() => setChosen(i)}
                >
                  <span className={cs.attemptKind}>
                    {t.calls.attemptTab(i + 1, labelOf(t.calls.attemptKind, a.kind))}
                  </span>
                  <AttemptStatus attempt={a} />
                  <span className={cs.muted}>{t.calls.latency(a.response.latency_ms)}</span>
                </button>
              </li>
            ))}
          </ol>
          {attempt ? <AttemptView key={index} record={r} attempt={attempt} index={index} /> : null}
        </>
      )}
    </div>
  );
}

function AttemptStatus({ attempt }: { attempt: CallAttempt }) {
  const { status } = attempt.response;
  const ok = status !== null && status >= 200 && status < 300 && attempt.response.error === null;
  const verdict = attempt.extracted?.verdict;
  return (
    <span className={cx(cs.status, !ok && cs.statusBad)}>
      {status === null ? t.calls.transportError : `HTTP ${status}`}
      {verdict && verdict !== "ok" ? ` · ${labelOf(t.calls.verdicts, verdict)}` : ""}
    </span>
  );
}

type InputMode = "rendered" | "raw";

/** 一次尝试：输入与回复 */
function AttemptView({
  record,
  attempt,
  index,
}: {
  record: CallRecord;
  attempt: CallAttempt;
  index: number;
}) {
  const [inputMode, setInputMode] = useState<InputMode>("rendered");
  const [replyMode, setReplyMode] = useState<InputMode>("rendered");
  const view: RequestView | null = useMemo(
    () =>
      record.step === "region"
        ? parseRegionRequest(attempt.request.body)
        : parseLlmRequest(attempt.request.body, record.prompt?.body_length ?? null),
    [record, attempt],
  );
  const ex = attempt.extracted;
  const res = attempt.response;
  const rawRequest = useMemo(() => prettyJson(attempt.request.body), [attempt.request.body]);
  const rawReply = useMemo(() => (res.body === null ? null : prettyJson(res.body)), [res.body]);
  return (
    <div className={cs.attemptView} data-attempt={index}>
      <section className={cs.section} aria-label={t.calls.input}>
        <div className={cs.sectionHead}>
          <h3 className={cs.sectionTitle}>{t.calls.input}</h3>
          <span className={cx(cs.mono, cs.muted, cs.url)} title={attempt.request.url}>
            {`${attempt.request.method} ${attempt.request.url}`}
          </span>
          {view ? (
            <Segmented<InputMode>
              label={t.calls.viewModeLabel(t.calls.input)}
              value={inputMode}
              onChange={setInputMode}
              options={[
                { value: "rendered", label: t.calls.rendered },
                { value: "raw", label: t.calls.rawRequest },
              ]}
            />
          ) : null}
        </div>
        {view && inputMode === "rendered" ? (
          view.kind === "llm" ? (
            <>
              {view.messages.map((m, i) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: 消息按顺序，没有其它标识
                <Message key={i} role={m.role} parts={m.parts} record={record} />
              ))}
              {view.params ? (
                <Block label={t.calls.params} text={view.params} collapsible defaultOpen={false} />
              ) : null}
            </>
          ) : (
            <>
              {view.image !== null ? (
                <CallImageView
                  callId={record.call_id}
                  index={view.image}
                  image={record.images[view.image]}
                />
              ) : null}
              <div className={cs.block} data-block="queries">
                <div className={cs.blockHead}>
                  <span className={cs.blockLabel}>{t.calls.queries}</span>
                  <CopyButton
                    text={view.queries.map((q) => `${q.id}\t${q.kind}\t${q.text}`).join("\n")}
                    label={t.calls.copy(t.calls.queries)}
                  />
                </div>
                <table className={cs.queries}>
                  <thead>
                    <tr>
                      <th>{t.calls.queryColumns.id}</th>
                      <th>{t.calls.queryColumns.kind}</th>
                      <th>{t.calls.queryColumns.text}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {view.queries.map((q, i) => (
                      // biome-ignore lint/suspicious/noArrayIndexKey: 查询按顺序，id 可能缺失
                      <tr key={i}>
                        <td className={cs.mono}>{q.id}</td>
                        <td className={cs.mono}>{q.kind}</td>
                        <td>{q.text}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              {view.params ? (
                <Block label={t.calls.params} text={view.params} collapsible defaultOpen={false} />
              ) : null}
            </>
          )
        ) : (
          <Block
            label={t.calls.rawRequest}
            text={rawRequest}
            copyText={attempt.request.body}
            mono
            dataBlock="raw-request"
          />
        )}
      </section>

      <section className={cs.section} aria-label={t.calls.reply}>
        <div className={cs.sectionHead}>
          <h3 className={cs.sectionTitle}>{t.calls.reply}</h3>
          <AttemptStatus attempt={attempt} />
          <span className={cs.muted}>{t.calls.latency(res.latency_ms)}</span>
          {res.body_bytes > 0 ? (
            <span className={cs.muted}>{t.calls.bodyBytes(formatBytes(res.body_bytes))}</span>
          ) : null}
          {ex ? (
            <Segmented<InputMode>
              label={t.calls.viewModeLabel(t.calls.reply)}
              value={replyMode}
              onChange={setReplyMode}
              options={[
                { value: "rendered", label: t.calls.renderedReply },
                { value: "raw", label: t.calls.rawReply },
              ]}
            />
          ) : null}
        </div>
        {res.error ? (
          <p className={cs.error} role="note">
            <CircleAlert aria-hidden="true" />
            <span className={cs.errorMessage}>{res.error}</span>
          </p>
        ) : null}
        {ex && replyMode === "rendered" ? (
          <>
            <dl className={cs.replyMeta}>
              <div>
                <dt>{t.calls.verdict}</dt>
                <dd data-verdict={ex.verdict}>{labelOf(t.calls.verdicts, ex.verdict)}</dd>
              </div>
              <div>
                <dt>{t.calls.finish}</dt>
                <dd className={cs.mono}>{ex.finish ?? t.common.none}</dd>
              </div>
              <div>
                <dt>{t.calls.usage}</dt>
                <dd>
                  {ex.usage
                    ? t.calls.usageValue(ex.usage.input_tokens, ex.usage.output_tokens)
                    : t.common.none}
                </dd>
              </div>
            </dl>
            {res.truncated ? <p className={cs.warn}>{t.calls.replyTruncated}</p> : null}
            {ex.truncated ? <p className={cs.warn}>{t.calls.extractTruncated}</p> : null}
            {ex.reasoning !== null ? (
              <Block
                label={t.calls.reasoning}
                text={ex.reasoning}
                collapsible
                defaultOpen
                tone="think"
                dataBlock="reasoning"
              />
            ) : null}
            {ex.content !== null ? (
              <ContentBlock content={ex.content} />
            ) : (
              <p className={cs.empty}>{t.calls.noContent}</p>
            )}
          </>
        ) : res.body !== null ? (
          <>
            {res.truncated ? <p className={cs.warn}>{t.calls.replyTruncated}</p> : null}
            <Block
              label={t.calls.rawReply}
              text={rawReply ?? ""}
              copyText={res.body}
              mono
              dataBlock="raw-reply"
            />
          </>
        ) : (
          <p className={cs.empty}>{t.calls.noBody}</p>
        )}
      </section>
    </div>
  );
}

/** 一条消息：角色与各部件 */
function Message({
  role,
  parts,
  record,
}: {
  role: string;
  parts: MessagePart[];
  record: CallRecord;
}) {
  return (
    <div className={cs.message} data-role={role}>
      <div className={cs.role}>{role}</div>
      {parts.map((p, i) => {
        const key = `${i}-${p.kind}`;
        if (p.kind === "image") {
          return p.index === null ? (
            <p key={key} className={cs.empty}>
              {t.calls.imageUnavailable}
            </p>
          ) : (
            <CallImageView
              key={key}
              callId={record.call_id}
              index={p.index}
              image={record.images[p.index]}
            />
          );
        }
        if (p.kind === "other") return <Block key={key} label="" text={p.json} mono />;
        return p.segments.map((sg, j) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: 分段按顺序，没有其它标识
          <Segment key={`${key}-${j}`} segment={sg} prompt={record.prompt} />
        ));
      })}
    </div>
  );
}

function Segment({ segment, prompt }: { segment: TextSegment; prompt: CallPrompt | null }) {
  switch (segment.kind) {
    case "body":
      return (
        <Block
          label={prompt ? t.calls.presetBodyOf(promptText(prompt)) : t.calls.presetBody}
          text={segment.text}
          dataBlock="body"
        />
      );
    case "contract":
      return (
        <Block
          label={t.calls.outputContract}
          text={segment.text}
          tone="contract"
          dataBlock="contract"
        />
      );
    case "references":
      return <Block label={segment.label} text={segment.json} mono dataBlock="references" />;
    default:
      return <Block label="" text={segment.text} dataBlock="text" />;
  }
}

/** 回复的正文：内联的 <think>…</think> 高亮（保留标记本身） */
function ContentBlock({ content }: { content: string }) {
  const segments = useMemo(() => thinkSegments(content), [content]);
  return (
    <Block
      label={t.calls.content}
      text={content}
      dataBlock="content"
      render={(limit) => (
        <>
          {clip(segments, limit).map((sg, i) =>
            sg.kind === "think" ? (
              // biome-ignore lint/suspicious/noArrayIndexKey: 分段按顺序
              <mark key={i} className={cs.think} data-think>
                {sg.text}
              </mark>
            ) : (
              // biome-ignore lint/suspicious/noArrayIndexKey: 同上
              <span key={i}>{sg.text}</span>
            ),
          )}
        </>
      )}
    />
  );
}

/** 分段截到前 limit 个字符 */
function clip(segments: ReplySegment[], limit: number | null): ReplySegment[] {
  if (limit === null) return segments;
  const out: ReplySegment[] = [];
  let left = limit;
  for (const sg of segments) {
    if (left <= 0) break;
    out.push(sg.text.length <= left ? sg : { kind: sg.kind, text: cut(sg.text, left) });
    left -= sg.text.length;
  }
  return out;
}

/**
 * 一块文本：标签、复制按钮与内容。长文本先显示开头（展开全部）；collapsible 的块可以收起。
 * copyText 为复制的原文（显示的内容经过格式化时与显示的不同）
 */
function Block({
  label,
  text,
  copyText,
  mono,
  tone,
  collapsible,
  defaultOpen = true,
  dataBlock,
  render,
}: {
  label: string;
  text: string;
  copyText?: string;
  mono?: boolean;
  tone?: "contract" | "think";
  collapsible?: boolean;
  defaultOpen?: boolean;
  dataBlock?: string;
  /** 自定义内容（limit 为显示的字符数上限，null 为全部） */
  render?: (limit: number | null) => ReactNode;
}) {
  const [open, setOpen] = useState(defaultOpen);
  const [all, setAll] = useState(false);
  const long = text.length > LONG_TEXT;
  const limit = long && !all ? LONG_TEXT : null;
  const what = label || t.calls.content;
  return (
    <div
      className={cx(
        cs.block,
        tone === "contract" && cs.contract,
        tone === "think" && cs.thinkBlock,
      )}
      data-block={dataBlock}
    >
      <div className={cs.blockHead}>
        {collapsible ? (
          <button
            type="button"
            className={cs.blockToggle}
            aria-expanded={open}
            onClick={() => setOpen((v) => !v)}
          >
            <span className={cs.chevron} aria-hidden="true">
              {open ? "▾" : "▸"}
            </span>
            <span className={cs.blockLabel}>{label}</span>
          </button>
        ) : label ? (
          <span className={cs.blockLabel}>{label}</span>
        ) : null}
        <span className={cs.spacer} />
        <span className={cs.muted}>{t.calls.chars(text.length)}</span>
        <CopyButton text={copyText ?? text} label={t.calls.copy(what)} />
      </div>
      {open ? (
        <>
          <pre className={cx(cs.text, mono && cs.mono)} data-text>
            {render ? render(limit) : limit === null ? text : cut(text, limit)}
            {limit !== null ? "…" : null}
          </pre>
          {long ? (
            <button
              type="button"
              className={cs.linkButton}
              aria-expanded={all}
              onClick={() => setAll((v) => !v)}
            >
              {all ? t.calls.collapse : t.calls.expand(text.length)}
            </button>
          ) : null}
        </>
      ) : null}
    </div>
  );
}

/** Blob 的对象 URL：随组件释放 */
function useObjectUrl(blob: Blob | undefined): string | null {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    if (!blob) return;
    const u = URL.createObjectURL(blob);
    setUrl(u);
    return () => {
      URL.revokeObjectURL(u);
      setUrl(null);
    };
  }, [blob]);
  return url;
}

/** 发送的图像：重新生成的缩略图、发送时的尺寸，与当时发送的不一致时说明；点开看大图 */
function CallImageView({
  callId,
  index,
  image,
}: {
  callId: string;
  index: number;
  image: CallImage | undefined;
}) {
  const q = useCallImage(callId, index);
  const url = useObjectUrl(q.data?.blob);
  const [open, setOpen] = useState(false);
  const size = image ? t.calls.imageSize(image.width, image.height) : "";
  const mismatch = q.data?.match === "mismatch";
  return (
    <figure className={cs.figure} data-image={index}>
      <button
        type="button"
        className={cs.thumb}
        aria-label={t.calls.openImage(index)}
        disabled={!url}
        onClick={() => setOpen(true)}
      >
        {url ? (
          <img src={url} alt={t.calls.image(index)} />
        ) : q.isError ? (
          <ImageOff aria-hidden="true" />
        ) : null}
      </button>
      <figcaption className={cs.caption}>
        <span>{t.calls.image(index)}</span>
        <span className={cs.mono}>{size}</span>
        {image ? <span className={cs.muted}>{formatBytes(image.bytes)}</span> : null}
        {q.isError ? <span className={cs.warnInline}>{t.calls.imageUnavailable}</span> : null}
        {mismatch ? (
          <span className={cs.warnInline} data-mismatch>
            <TriangleAlert aria-hidden="true" />
            {t.calls.imageMismatch}
          </span>
        ) : null}
      </figcaption>
      {url ? (
        <Dialog
          open={open}
          onClose={() => setOpen(false)}
          title={`${t.calls.image(index)} · ${size}`}
          className={cs.lightbox}
          bodyClassName={cs.lightboxBody}
        >
          <img src={url} alt={t.calls.image(index)} />
          {mismatch ? (
            <p className={cs.warnInline}>
              <TriangleAlert aria-hidden="true" />
              {t.calls.imageMismatch}
            </p>
          ) : null}
        </Dialog>
      ) : null}
    </figure>
  );
}
