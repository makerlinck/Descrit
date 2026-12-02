// 标注模式的本地草稿：每个打开的资源一份 { baseRevision, content, rejects, accepts, undo 栈 }。
// 接受条目 = 修改本地内容；拒绝条目 = 记入 rejects；提交时发送完整 content 与 rejects，接受由内容推出。
// 例外：接受 nl 提议之后又编辑了 NL，内容不再等于提议，所以接受时另记入 accepts，提交时作为 accept 发送。
// 这里只有纯函数与一个很小的外部存储（模式切换、组件重新挂载时草稿保留）。
import { useSyncExternalStore } from "react";
import type {
  Baseline,
  BaselineContent,
  BaselineItem,
  BaselineSaveDraft,
  BaselineVerify,
  ItemProposalEntry,
  NlProposalEntry,
  Proposal,
  ProposalAcceptance,
  ProposalRejection,
  Rating,
  TagProposalEntry,
} from "../api/types";
import { effectiveLinks, normalizedLinks, trimLinks } from "./nlLinks";

export const UNDO_LIMIT = 100;

type KeyMap = ReadonlyMap<string, ReadonlySet<string>>;

interface Snapshot {
  content: BaselineContent;
  rejects: KeyMap;
  accepts: KeyMap;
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
  rejects: KeyMap;
  /** proposal_id → 显式接受的 nl 条目 key（接受之后再编辑 NL 也算接受） */
  accepts: KeyMap;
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
    accepts: new Map(),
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

/** 有未保存修改：本地内容与服务端不同，或有拒绝、显式接受 */
export function isDirty(d: Draft): boolean {
  return d.rejects.size > 0 || d.accepts.size > 0 || !sameContent(d.content, d.base);
}

// ---------- 修改与撤销 ----------

function snapshot(d: Draft, coalesce?: string): Snapshot {
  return { content: d.content, rejects: d.rejects, accepts: d.accepts, coalesce, at: Date.now() };
}

/**
 * 修改草稿并记一步撤销。coalesce 相同且间隔小于 1 秒的连续修改合并为一步。
 */
export function edit(
  d: Draft,
  next: { content?: BaselineContent; rejects?: KeyMap; accepts?: KeyMap },
  coalesce?: string,
): Draft {
  const content = next.content ?? d.content;
  const rejects = next.rejects ?? d.rejects;
  const accepts = next.accepts ?? d.accepts;
  if (content === d.content && rejects === d.rejects && accepts === d.accepts) return d;
  const top = d.undo[d.undo.length - 1];
  const merge =
    coalesce !== undefined &&
    top?.coalesce === coalesce &&
    top.at !== undefined &&
    Date.now() - top.at < 1000;
  const undo = merge
    ? [...d.undo.slice(0, -1), { ...top, at: Date.now() }]
    : [...d.undo, snapshot(d, coalesce)].slice(-UNDO_LIMIT);
  return { ...d, content, rejects, accepts, undo, redo: [] };
}

/**
 * 不记撤销步的修改：输入法组合期间的中间文字（连同随之平移的链接，保持一致）。
 * 组合结束时用 editFrom 把整个组合记为一步。
 */
export function editQuiet(d: Draft, content: BaselineContent): Draft {
  return content === d.content ? d : { ...d, content };
}

/**
 * 从 before 到 content 记为一步撤销，中间经过的 editQuiet 不留痕迹：撤销回到 before。
 * coalesce 同 edit。
 */
export function editFrom(
  d: Draft,
  before: BaselineContent,
  content: BaselineContent,
  coalesce?: string,
): Draft {
  return edit({ ...d, content: before }, { content }, coalesce);
}

export function undo(d: Draft): Draft {
  const prev = d.undo[d.undo.length - 1];
  if (!prev) return d;
  return {
    ...d,
    content: prev.content,
    rejects: prev.rejects,
    accepts: prev.accepts,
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
    accepts: next.accepts,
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
    }
  | { proposalId: string; kind: "nl"; provider: string; entry: NlProposalEntry }
  | { proposalId: string; kind: "items"; provider: string; entry: ItemProposalEntry };

/** 条目被本地内容满足（与服务端的判断一致；nl 的显式接受另见 accepts） */
export function entrySatisfied(e: DraftEntry, c: BaselineContent): boolean {
  if (e.kind === "rating") return c.rating === e.entry.rating;
  if (e.kind === "nl") return text(c.nl) === text(e.entry.nl);
  if (e.kind === "items") return c.items.some((it) => it.id === e.entry.item.id);
  return e.entry.op === "add" ? c.tags.includes(e.entry.tag) : !c.tags.includes(e.entry.tag);
}

function has(map: KeyMap, e: DraftEntry): boolean {
  return map.get(e.proposalId)?.has(e.entry.key) ?? false;
}

function isRejected(d: Draft, e: DraftEntry): boolean {
  return has(d.rejects, e);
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
    } else if (p.kind === "nl") {
      for (const e of p.entries) {
        if (e.resolution === "open") {
          out.push({ proposalId: p.proposal_id, kind: "nl", provider: p.provider, entry: e });
        }
      }
    } else if (p.kind === "items") {
      for (const e of p.entries) {
        if (e.resolution === "open") {
          out.push({ proposalId: p.proposal_id, kind: "items", provider: p.provider, entry: e });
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
  return openEntries(proposals).filter(
    (e) => !entrySatisfied(e, d.content) && !isRejected(d, e) && !has(d.accepts, e),
  );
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
  if (e.kind === "nl") return { ...c, nl: e.entry.nl, nl_links: e.entry.nl_links };
  if (e.kind === "items") {
    if (c.items.some((it) => it.id === e.entry.item.id)) return c;
    return { ...c, items: [...c.items, e.entry.item] };
  }
  return e.entry.op === "add" ? addTags(c, [e.entry.tag]) : removeTag(c, e.entry.tag);
}

function withoutKey(map: KeyMap, e: DraftEntry): KeyMap {
  const set = map.get(e.proposalId);
  if (!set?.has(e.entry.key)) return map;
  const next = new Map(map);
  const keys = new Set(set);
  keys.delete(e.entry.key);
  if (keys.size === 0) next.delete(e.proposalId);
  else next.set(e.proposalId, keys);
  return next;
}

function withKey(map: KeyMap, e: DraftEntry): KeyMap {
  if (has(map, e)) return map;
  const next = new Map(map);
  next.set(e.proposalId, new Set([...(map.get(e.proposalId) ?? []), e.entry.key]));
  return next;
}

/**
 * 接受一条：add 追加到 tags 末尾，set 设置分级，remove 从 tags 与条目关联中移除；nl 用提议的 NL 与链接
 * 替换草稿中的，并记入 accepts（之后再编辑也算接受）；区域条目追加到 items。
 * accepts 只记 nl：草稿中的 NL 只能来自一条提议，接受新的一条时撤销先前的接受（那一条回到待审）。
 */
export function acceptEntry(d: Draft, e: DraftEntry): Draft {
  return edit(d, {
    content: applyEntry(d.content, e),
    rejects: withoutKey(d.rejects, e),
    accepts: e.kind === "nl" ? new Map([[e.proposalId, new Set([e.entry.key])]]) : d.accepts,
  });
}

export function rejectEntry(d: Draft, e: DraftEntry): Draft {
  return edit(d, { rejects: withKey(d.rejects, e), accepts: withoutKey(d.accepts, e) });
}

/** 「全部接受」与「全部拒绝」只作用于词条与分级（NL 与区域条目逐条处理） */
function bulkEntries(d: Draft, proposals: readonly Proposal[]): DraftEntry[] {
  return visibleEntries(d, proposals).filter((e) => e.kind === "tags" || e.kind === "rating");
}

/** 全部接受：全部待审提议中显示的词条与分级条目（加入按置信度降序追加），一步撤销 */
export function acceptAll(d: Draft, proposals: readonly Proposal[]): Draft {
  const entries = bulkEntries(d, proposals);
  if (entries.length === 0) return d;
  const conf = (e: DraftEntry) =>
    e.kind === "tags" || e.kind === "rating" ? (e.entry.confidence ?? 0) : 0;
  const sorted = [...entries].sort((a, b) => conf(b) - conf(a));
  let content = d.content;
  let rejects = d.rejects;
  for (const e of sorted) {
    content = applyEntry(content, e);
    rejects = withoutKey(rejects, e);
  }
  return edit(d, { content, rejects });
}

export function rejectAll(d: Draft, proposals: readonly Proposal[]): Draft {
  const entries = bulkEntries(d, proposals);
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
 * 否则服务端会以 400 拒绝）；rating 的拒绝同理。显式接受的 nl 条目只在 NL 不为空、仍是 open 时发送。
 * 片段链接与条目关联按草稿的 tags 与 items 过滤，草稿中保留完整的（之后加入词条时恢复）。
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
  const accept: ProposalAcceptance[] = [];
  if (nl !== null) {
    for (const [proposalId, keys] of d.accepts) {
      const list = [...keys].filter(
        (k) =>
          entries.get(`${proposalId}\u0000${k}`)?.kind === "nl" &&
          !d.rejects.get(proposalId)?.has(k),
      );
      if (list.length > 0) accept.push({ proposal_id: proposalId, keys: list });
    }
  }
  const links = effectiveLinks(
    c.nl_links,
    c.tags,
    c.items.map((it) => it.id),
  );
  // 条目关联的词条同样只保留 tags 中的（接受的区域条目可能带着还没加入的词条）
  const tagSet = new Set(c.tags);
  const items = c.items.map((it) =>
    it.terms.every((n) => tagSet.has(n))
      ? it
      : { ...it, terms: it.terms.filter((n) => tagSet.has(n)) },
  );
  const content: BaselineContent = { ...c, nl, nl_links: trimLinks(c.nl, links), items };
  return {
    action,
    expected_revision: expectedRevision,
    content,
    ...(reject.length > 0 ? { reject } : {}),
    ...(accept.length > 0 ? { accept } : {}),
  };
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
  if (
    !current ||
    (current.content === sent.content &&
      current.rejects === sent.rejects &&
      current.accepts === sent.accepts)
  ) {
    return { draft: createDraft(b), kept: false };
  }
  const left = (now: KeyMap, done: KeyMap): KeyMap => {
    const out = new Map<string, ReadonlySet<string>>();
    for (const [id, keys] of now) {
      const rest = [...keys].filter((k) => !done.get(id)?.has(k));
      if (rest.length > 0) out.set(id, new Set(rest));
    }
    return out;
  };
  return {
    draft: {
      ...current,
      baseRevision: b.revision,
      base: b.content,
      rejects: left(current.rejects, sent.rejects),
      accepts: left(current.accepts, sent.accepts),
      conflict: null,
    },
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
