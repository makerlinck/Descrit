// 问题队列（M2b，plan §3.4.2）：每个主题至多一个 current 问题；自动问题随条件打开与解决，
// dismissed 的问题在条件消失后保持 dismissed（current 置 0），条件再次出现时开新问题。
// 这里只管存储与生命周期；条件由 MockDb 判断后调用 sync。
import type { IssueKind, IssueKindCounts, IssueSelection, IssueStatus } from "../api/types";
import { MockHttpError } from "./errors";

export interface IssueRow {
  id: string;
  kind: IssueKind;
  /** asset_id、term_id 或 batch_id 的文本 */
  subject: string;
  status: IssueStatus;
  /** open，或 dismissed 且条件仍成立 */
  current: boolean;
  resolvedBy: "system" | "human" | null;
  createdAt: number;
  updatedAt: number;
  closedAt: number | null;
}

const KINDS: readonly IssueKind[] = [
  "pending_proposals",
  "unknown_terms",
  "batch_failed",
  "batch_defects",
  "patch_stale",
];
const STATUSES: readonly IssueStatus[] = ["open", "resolved", "dismissed"];
/** 没有自动解决条件、只能手动解决的类型 */
const MANUAL: ReadonlySet<IssueKind> = new Set(["batch_failed"]);

function zero(): IssueKindCounts {
  return {
    pending_proposals: 0,
    unknown_terms: 0,
    batch_failed: 0,
    batch_defects: 0,
    patch_stale: 0,
  };
}

export class IssueStore {
  readonly rows = new Map<string, IssueRow>();
  private current = new Map<string, IssueRow>();
  private sorted: IssueRow[] | null = null;
  version = 0;

  constructor(private readonly newId: (time: number) => string) {}

  private key(kind: IssueKind, subject: string): string {
    return `${kind}\u0000${subject}`;
  }

  private touch() {
    this.version += 1;
    this.sorted = null;
  }

  currentOf(kind: IssueKind, subject: string): IssueRow | undefined {
    return this.current.get(this.key(kind, subject));
  }

  isOpen(kind: IssueKind, subject: string): boolean {
    return this.currentOf(kind, subject)?.status === "open";
  }

  private open(kind: IssueKind, subject: string, now: number): IssueRow {
    const row: IssueRow = {
      id: this.newId(now),
      kind,
      subject,
      status: "open",
      current: true,
      resolvedBy: null,
      createdAt: now,
      updatedAt: now,
      closedAt: null,
    };
    this.rows.set(row.id, row);
    this.current.set(this.key(kind, subject), row);
    this.touch();
    return row;
  }

  /** 自动问题的条件；返回 open 状态是否变化 */
  sync(kind: IssueKind, subject: string, condition: boolean, now: number): boolean {
    const cur = this.currentOf(kind, subject);
    if (condition) {
      if (cur) return false;
      this.open(kind, subject, now);
      return true;
    }
    if (!cur) return false;
    cur.current = false;
    this.current.delete(this.key(kind, subject));
    const wasOpen = cur.status === "open";
    if (wasOpen) {
      cur.status = "resolved";
      cur.resolvedBy = "system";
      cur.closedAt = now;
      cur.updatedAt = now;
    }
    // dismissed 的问题在条件消失时保持 dismissed，updated_at 不变（63e3fe3）；条件再次出现时另开新问题
    this.touch();
    return wasOpen;
  }

  /** 手动问题（batch_failed）：决定为失败时打开 */
  openManual(kind: IssueKind, subject: string, now: number): IssueRow {
    return this.currentOf(kind, subject) ?? this.open(kind, subject, now);
  }

  /** 主题被清除（资源从回收站清空）：删除它的问题 */
  deleteSubject(kind: IssueKind, subject: string) {
    let changed = false;
    for (const [id, row] of this.rows) {
      if (row.kind === kind && row.subject === subject) {
        this.rows.delete(id);
        changed = true;
      }
    }
    this.current.delete(this.key(kind, subject));
    if (changed) this.touch();
  }

  stats() {
    const open = zero();
    const dismissed = zero();
    for (const r of this.rows.values()) {
      if (r.status === "open") open[r.kind] += 1;
      else if (r.status === "dismissed") dismissed[r.kind] += 1;
    }
    return {
      open: KINDS.reduce((n, k) => n + open[k], 0),
      open_by_kind: open,
      dismissed_by_kind: dismissed,
    };
  }

  private ordered(): IssueRow[] {
    if (!this.sorted) {
      this.sorted = [...this.rows.values()].sort(
        (a, b) => b.createdAt - a.createdAt || (a.id < b.id ? 1 : a.id > b.id ? -1 : 0),
      );
    }
    return this.sorted;
  }

  /** 按 created_at 倒序、issue_id 倒序；游标为上一页最后一项的 ID */
  list(
    kinds: readonly IssueKind[] | null,
    statuses: readonly IssueStatus[],
    limit: number,
    cursor: string | null,
    visible: (r: IssueRow) => boolean,
  ): { rows: IssueRow[]; next: string | null } {
    const all = this.ordered();
    let start = 0;
    if (cursor !== null) {
      const at = this.rows.get(cursor);
      if (!at) throw new MockHttpError(400, "invalid_request", "cursor");
      start = all.indexOf(at) + 1;
    }
    const out: IssueRow[] = [];
    let i = start;
    for (; i < all.length && out.length < limit; i++) {
      const r = all[i];
      if (!r) continue;
      if (kinds && !kinds.includes(r.kind)) continue;
      if (!statuses.includes(r.status)) continue;
      if (!visible(r)) continue;
      out.push(r);
    }
    // 还有没有更多：继续找下一个符合条件的
    let more = false;
    for (let k = i; k < all.length; k++) {
      const r = all[k];
      if (r && (!kinds || kinds.includes(r.kind)) && statuses.includes(r.status) && visible(r)) {
        more = true;
        break;
      }
    }
    const last = out[out.length - 1];
    return { rows: out, next: more && last ? last.id : null };
  }

  /** IssueSelection → 问题；不合法时 400 */
  select(raw: unknown): IssueRow[] {
    const sel = raw as IssueSelection | null;
    if (sel?.kind === "ids") {
      const ids = sel.ids;
      if (
        !Array.isArray(ids) ||
        ids.length === 0 ||
        ids.length > 1000 ||
        new Set(ids).size !== ids.length
      ) {
        throw new MockHttpError(400, "invalid_request", "ids");
      }
      return ids.map((id) => this.rows.get(id)).filter((r): r is IssueRow => !!r);
    }
    if (sel?.kind === "filter") {
      const f = sel.filter;
      if (!f || !STATUSES.includes(f.status))
        throw new MockHttpError(400, "invalid_request", "status");
      const kinds = f.kinds && f.kinds.length > 0 ? f.kinds : null;
      if (kinds?.some((k) => !KINDS.includes(k))) {
        throw new MockHttpError(400, "invalid_request", "kinds");
      }
      return [...this.rows.values()].filter(
        (r) => r.status === f.status && (!kinds || kinds.includes(r.kind)),
      );
    }
    throw new MockHttpError(400, "invalid_request", "selection");
  }

  dismiss(rows: readonly IssueRow[], now: number): IssueRow[] {
    const changed = rows.filter((r) => r.status === "open");
    for (const r of changed) {
      r.status = "dismissed";
      r.updatedAt = now;
    }
    if (changed.length > 0) this.touch();
    return changed;
  }

  resolve(rows: readonly IssueRow[], now: number): IssueRow[] {
    const changed = rows.filter(
      (r) => MANUAL.has(r.kind) && (r.status === "open" || r.status === "dismissed"),
    );
    for (const r of changed) {
      r.status = "resolved";
      r.resolvedBy = "human";
      r.closedAt = now;
      r.updatedAt = now;
      r.current = false;
      this.current.delete(this.key(r.kind, r.subject));
    }
    if (changed.length > 0) this.touch();
    return changed;
  }

  /** dismissed → open：自动问题只有条件仍成立（current）时；batch_failed 一律可以 */
  reopen(rows: readonly IssueRow[], now: number): IssueRow[] {
    const changed = rows.filter(
      (r) =>
        r.status === "dismissed" &&
        (r.current || (MANUAL.has(r.kind) && !this.currentOf(r.kind, r.subject))),
    );
    for (const r of changed) {
      r.status = "open";
      r.updatedAt = now;
      r.current = true;
      this.current.set(this.key(r.kind, r.subject), r);
    }
    if (changed.length > 0) this.touch();
    return changed;
  }

  /** 历史问题（已解决），用于分页的性能测量 */
  seedHistory(n: number, subjects: readonly string[], now: number) {
    for (let i = 0; i < n; i++) {
      const at = now - (n - i) * 60_000;
      const row: IssueRow = {
        id: this.newId(at),
        kind: "pending_proposals",
        subject: subjects[i % Math.max(1, subjects.length)] ?? "",
        status: "resolved",
        current: false,
        resolvedBy: "system",
        createdAt: at,
        updatedAt: at,
        closedAt: at,
      };
      this.rows.set(row.id, row);
    }
    this.touch();
  }
}
