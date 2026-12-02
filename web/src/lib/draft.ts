// 标注模式的本地草稿：每个打开的资源一份 { baseRevision, content, rejects, undo 栈 }。
// 接受条目 = 修改本地内容；拒绝条目 = 记入 rejects；提交时发送完整 content 与 rejects，接受由内容推出。
// 这里只有纯函数与一个很小的外部存储（模式切换、组件重新挂载时草稿保留）。
import { useSyncExternalStore } from "react";
import type {
  Baseline,
  BaselineContent,
  BaselineItem,
  BaselineSaveDraft,
  BaselineVerify,
  Proposal,
  ProposalRejection,
  Rating,
  TagProposalEntry,
} from "../api/types";
import { effectiveLinks, normalizedLinks, trimLinks } from "./nlLinks";

export const UNDO_LIMIT = 100;

interface Snapshot {
  content: BaselineContent;
  rejects: ReadonlyMap<string, ReadonlySet<string>>;
  /** 合并连续的同类修改（例如 NL 的逐字输入）为一步撤销 */
  coalesce?: string;
  at?: number;
}

export interface Draft {
  assetId: string;
  /** 草稿所基于的服务端修订（提交时的 expected_revision） */
  baseRevision: number;
  /** 该修订的服务端内容（判断是否有修改） */
  base: BaselineContent;
  content: BaselineContent;
  /** proposal_id → 拒绝的条目 key */
  rejects: ReadonlyMap<string, ReadonlySet<string>>;
  undo: Snapshot[];
  redo: Snapshot[];
  /** 服务端已有更新的修订：409 revision_conflict，或收到 baseline.changed 时有未保存修改 */
  conflict: { serverRevision: number; action: "verify" | "save_draft" | null } | null;
}

export function createDraft(b: Baseline): Draft {
  return {
    assetId: b.asset_id,
    baseRevision: b.revision,
    base: b.content,
    content: b.content,
    rejects: new Map(),
    undo: [],
    redo: [],
    conflict: null,
  };
}

// ---------- 内容比较 ----------

function sameItems(a: readonly BaselineItem[], b: readonly BaselineItem[]): boolean {
  if (a.length !== b.length) return false;
  return a.every((x, i) => {
    const y = b[i];
    return (
      !!y &&
      x.id === y.id &&
      x.label === y.label &&
      x.text === y.text &&
      text(x.content) === text(y.content) &&
      x.bbox.length === y.bbox.length &&
      x.bbox.every((v, j) => v === y.bbox[j]) &&
      x.terms.length === y.terms.length &&
      x.terms.every((t, j) => t === y.terms[j])
    );
  });
}

/** 两端空白去掉、空串归为 null（与服务端对 nl 与条目原文的规范化一致） */
function text(v: string | null): string | null {
  return v === null ? null : v.trim() || null;
}

/** 两份内容在提交意义上是否相同（与服务端的规范化一致） */
export function sameContent(a: BaselineContent, b: BaselineContent): boolean {
  if (
    a.rating !== b.rating ||
    text(a.nl) !== text(b.nl) ||
    a.tags.length !== b.tags.length ||
    !a.tags.every((t, i) => t === b.tags[i]) ||
    !sameItems(a.items, b.items)
  ) {
    return false;
  }
  if (a.nl_links === b.nl_links) return true;
  return (
    JSON.stringify(normalizedLinks(a.nl, a.nl_links)) ===
    JSON.stringify(normalizedLinks(b.nl, b.nl_links))
  );
}

/** 有未保存修改：本地内容与服务端不同，或有拒绝 */
export function isDirty(d: Draft): boolean {
  return d.rejects.size > 0 || !sameContent(d.content, d.base);
}

// ---------- 修改与撤销 ----------

function snapshot(d: Draft, coalesce?: string): Snapshot {
  return { content: d.content, rejects: d.rejects, coalesce, at: Date.now() };
}

/**
 * 修改草稿并记一步撤销。coalesce 相同且间隔小于 1 秒的连续修改合并为一步。
 */
export function edit(
  d: Draft,
  next: { content?: BaselineContent; rejects?: ReadonlyMap<string, ReadonlySet<string>> },
  coalesce?: string,
): Draft {
  const content = next.content ?? d.content;
  const rejects = next.rejects ?? d.rejects;
  if (content === d.content && rejects === d.rejects) return d;
  const top = d.undo[d.undo.length - 1];
  const merge =
    coalesce !== undefined &&
    top?.coalesce === coalesce &&
    top.at !== undefined &&
    Date.now() - top.at < 1000;
  const undo = merge
    ? [...d.undo.slice(0, -1), { ...top, at: Date.now() }]
    : [...d.undo, snapshot(d, coalesce)].slice(-UNDO_LIMIT);
  return { ...d, content, rejects, undo, redo: [] };
}

export function undo(d: Draft): Draft {
  const prev = d.undo[d.undo.length - 1];
  if (!prev) return d;
  return {
    ...d,
    content: prev.content,
    rejects: prev.rejects,
    undo: d.undo.slice(0, -1),
    redo: [...d.redo, snapshot(d)],
  };
}

export function redo(d: Draft): Draft {
  const next = d.redo[d.redo.length - 1];
  if (!next) return d;
  return {
    ...d,
    content: next.content,
    rejects: next.rejects,
    redo: d.redo.slice(0, -1),
    undo: [...d.undo, snapshot(d)],
  };
}

// ---------- 词条 ----------

/** 加入词条（去掉首尾空白、去重，追加到末尾） */
export function addTags(c: BaselineContent, names: readonly string[]): BaselineContent {
  const tags = [...c.tags];
  for (const raw of names) {
    const n = raw.trim();
    if (n && !tags.includes(n)) tags.push(n);
  }
  return tags.length === c.tags.length ? c : { ...c, tags };
}

/** 从基准与各条目的关联中移除词条 */
export function removeTag(c: BaselineContent, name: string): BaselineContent {
  if (!c.tags.includes(name)) return c;
  return {
    ...c,
    tags: c.tags.filter((t) => t !== name),
    items: c.items.map((it) =>
      it.terms.includes(name) ? { ...it, terms: it.terms.filter((t) => t !== name) } : it,
    ),
  };
}

/** 切换词条与条目的关联（Grounding）；词条必须在基准中 */
export function toggleGrounding(c: BaselineContent, itemId: string, name: string): BaselineContent {
  if (!c.tags.includes(name)) return c;
  return {
    ...c,
    items: c.items.map((it) =>
      it.id !== itemId
        ? it
        : {
            ...it,
            terms: it.terms.includes(name)
              ? it.terms.filter((t) => t !== name)
              : [...it.terms, name],
          },
    ),
  };
}

// ---------- 提议 ----------

export type DraftEntry =
  | { proposalId: string; kind: "tags"; entry: TagProposalEntry }
  | {
      proposalId: string;
      kind: "rating";
      entry: { key: string; rating: Rating; confidence: number };
    };

export function entrySatisfied(e: DraftEntry, c: BaselineContent): boolean {
  if (e.kind === "rating") return c.rating === e.entry.rating;
  return e.entry.op === "add" ? c.tags.includes(e.entry.tag) : !c.tags.includes(e.entry.tag);
}

function isRejected(d: Draft, e: DraftEntry): boolean {
  return d.rejects.get(e.proposalId)?.has(e.entry.key) ?? false;
}

/** 待审提议中的 open 条目 */
export function openEntries(proposals: readonly Proposal[]): DraftEntry[] {
  const out: DraftEntry[] = [];
  for (const p of proposals) {
    if (p.status !== "pending") continue;
    if (p.kind === "tags") {
      for (const e of p.entries) {
        if (e.resolution === "open")
          out.push({ proposalId: p.proposal_id, kind: "tags", entry: e });
      }
    } else if (p.kind === "rating") {
      for (const e of p.entries) {
        if (e.resolution === "open") {
          out.push({
            proposalId: p.proposal_id,
            kind: "rating",
            entry: { key: e.key, rating: e.rating, confidence: e.confidence },
          });
        }
      }
    }
  }
  return out;
}

/**
 * 显示为提议的条目：open、未被本地内容满足、未被拒绝。已被满足的（接受了，或用户自己加上了同一个词条）
 * 按基准词条显示，不计入 diff 摘要与待审条目数。
 */
export function visibleEntries(d: Draft, proposals: readonly Proposal[]): DraftEntry[] {
  return openEntries(proposals).filter((e) => !entrySatisfied(e, d.content) && !isRejected(d, e));
}

export function diffSummary(entries: readonly DraftEntry[]): { add: number; remove: number } {
  let add = 0;
  let remove = 0;
  for (const e of entries) {
    if (e.kind !== "tags") continue;
    if (e.entry.op === "add") add += 1;
    else remove += 1;
  }
  return { add, remove };
}

function applyEntry(c: BaselineContent, e: DraftEntry): BaselineContent {
  if (e.kind === "rating")
    return c.rating === e.entry.rating ? c : { ...c, rating: e.entry.rating };
  return e.entry.op === "add" ? addTags(c, [e.entry.tag]) : removeTag(c, e.entry.tag);
}

function withoutReject(
  rejects: ReadonlyMap<string, ReadonlySet<string>>,
  e: DraftEntry,
): ReadonlyMap<string, ReadonlySet<string>> {
  const set = rejects.get(e.proposalId);
  if (!set?.has(e.entry.key)) return rejects;
  const next = new Map(rejects);
  const keys = new Set(set);
  keys.delete(e.entry.key);
  if (keys.size === 0) next.delete(e.proposalId);
  else next.set(e.proposalId, keys);
  return next;
}

/** 接受一条：add 追加到 tags 末尾，set 设置分级，remove 从 tags 与条目关联中移除 */
export function acceptEntry(d: Draft, e: DraftEntry): Draft {
  return edit(d, { content: applyEntry(d.content, e), rejects: withoutReject(d.rejects, e) });
}

export function rejectEntry(d: Draft, e: DraftEntry): Draft {
  const rejects = new Map(d.rejects);
  const keys = new Set(rejects.get(e.proposalId) ?? []);
  keys.add(e.entry.key);
  rejects.set(e.proposalId, keys);
  return edit(d, { rejects });
}

/** 全部接受：全部待审提议中显示的条目（加入按置信度降序追加），一步撤销 */
export function acceptAll(d: Draft, proposals: readonly Proposal[]): Draft {
  const entries = visibleEntries(d, proposals);
  if (entries.length === 0) return d;
  const sorted = [...entries].sort((a, b) => (b.entry.confidence ?? 0) - (a.entry.confidence ?? 0));
  let content = d.content;
  let rejects = d.rejects;
  for (const e of sorted) {
    content = applyEntry(content, e);
    rejects = withoutReject(rejects, e);
  }
  return edit(d, { content, rejects });
}

export function rejectAll(d: Draft, proposals: readonly Proposal[]): Draft {
  const entries = visibleEntries(d, proposals);
  if (entries.length === 0) return d;
  const rejects = new Map(d.rejects);
  for (const e of entries) {
    const keys = new Set(rejects.get(e.proposalId) ?? []);
    keys.add(e.entry.key);
    rejects.set(e.proposalId, keys);
  }
  return edit(d, { rejects });
}

/**
 * 提交请求体。拒绝中已被本地内容满足的条目不发送（用户之后又自己加上了同一个词条：按接受处理，
 * 否则服务端会以 400 拒绝）；rating 的拒绝同理。
 */
export function commitBody(
  d: Draft,
  action: "verify" | "save_draft",
  proposals: readonly Proposal[],
  expectedRevision: number = d.baseRevision,
): BaselineVerify | BaselineSaveDraft {
  const entries = new Map(
    openEntries(proposals).map((e) => [`${e.proposalId}\u0000${e.entry.key}`, e]),
  );
  const reject: ProposalRejection[] = [];
  for (const [proposalId, keys] of d.rejects) {
    const list = [...keys].filter((k) => {
      const e = entries.get(`${proposalId}\u0000${k}`);
      return !e || !entrySatisfied(e, d.content);
    });
    if (list.length > 0) reject.push({ proposal_id: proposalId, keys: list });
  }
  const c = d.content;
  const nl = c.nl === null ? null : c.nl.trim() || null;
  const links = effectiveLinks(
    c.nl_links,
    c.tags,
    c.items.map((it) => it.id),
  );
  const content: BaselineContent = { ...c, nl, nl_links: trimLinks(c.nl, links) };
  const body = { action, expected_revision: expectedRevision, content };
  return reject.length > 0 ? { ...body, reject } : body;
}

// ---------- 与服务端同步 ----------

/**
 * 服务端基准变化（读取到更新的修订）：没有未保存修改就静默载入；有修改就保留草稿并标记冲突。
 * 提交进行中不处理，由提交结果决定。
 */
export function syncWithServer(d: Draft, b: Baseline): Draft {
  if (b.revision <= d.baseRevision) return d;
  if (!isDirty(d)) return createDraft(b);
  if (d.conflict && d.conflict.serverRevision >= b.revision) return d;
  return { ...d, conflict: { serverRevision: b.revision, action: d.conflict?.action ?? null } };
}

/**
 * 提交成功后的草稿。提交期间没有新的修改时，按响应重新建立；有新的修改时保留它们（不被响应覆盖），
 * 基于响应的修订继续，已随这次提交发送的拒绝去掉。kept 表示保留了新的修改。
 */
export function afterCommit(
  current: Draft | undefined,
  sent: Draft,
  b: Baseline,
): { draft: Draft; kept: boolean } {
  if (!current || (current.content === sent.content && current.rejects === sent.rejects)) {
    return { draft: createDraft(b), kept: false };
  }
  const rejects = new Map<string, ReadonlySet<string>>();
  for (const [id, keys] of current.rejects) {
    const sentKeys = sent.rejects.get(id);
    const left = [...keys].filter((k) => !sentKeys?.has(k));
    if (left.length > 0) rejects.set(id, new Set(left));
  }
  return {
    draft: { ...current, baseRevision: b.revision, base: b.content, rejects, conflict: null },
    kept: true,
  };
}

/** 基于最新修订继续：保留本地内容，expected_revision 改为最新 */
export function rebase(d: Draft, b: Baseline): Draft {
  return { ...d, baseRevision: b.revision, base: b.content, conflict: null };
}

// ---------- 存储 ----------

const drafts = new Map<string, Draft>();
const listeners = new Set<() => void>();

export const draftStore = {
  get(assetId: string): Draft | undefined {
    return drafts.get(assetId);
  },
  set(d: Draft) {
    drafts.set(d.assetId, d);
    for (const l of listeners) l();
  },
  update(assetId: string, fn: (d: Draft) => Draft) {
    const d = drafts.get(assetId);
    if (!d) return;
    const next = fn(d);
    if (next !== d) this.set(next);
  },
  delete(assetId: string) {
    if (drafts.delete(assetId)) for (const l of listeners) l();
  },
  isDirty(assetId: string): boolean {
    const d = drafts.get(assetId);
    return d ? isDirty(d) : false;
  },
  /** 是否有任何资源的草稿有未保存修改（关闭页面时询问） */
  anyDirty(): boolean {
    for (const d of drafts.values()) if (isDirty(d)) return true;
    return false;
  },
  subscribe(cb: () => void) {
    listeners.add(cb);
    return () => listeners.delete(cb);
  },
  /** 测试用 */
  reset() {
    drafts.clear();
  },
};

export function useDraft(assetId: string): Draft | undefined {
  return useSyncExternalStore(
    draftStore.subscribe,
    () => drafts.get(assetId),
    () => drafts.get(assetId),
  );
}
