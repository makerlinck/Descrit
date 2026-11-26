// 问题队列（S8，plan §4.3）：左侧为四个类型的分组与 open 计数，顶部为状态页签；虚拟列表、游标分页。
// 勾选多行后批量忽略 / 重新打开 / 标为已解决（只对 batch_failed 生效，按返回的数量提示）；
// 分组标题上的「忽略全部」用 IssueSelection.filter，需要确认。

import { useCallback, useMemo, useState } from "react";
import { useNavigate, useSearchParams } from "react-router";
import { thumbUrl } from "../../api/client";
import { errorText } from "../../api/errorText";
import { usePaging } from "../../api/paging";
import { useIssueAction, useIssueStats, useIssues } from "../../api/review";
import {
  ISSUE_KINDS,
  ISSUE_STATUSES,
  type Issue,
  type IssueKind,
  type IssueSelection,
  type IssueStatus,
} from "../../api/types";
import { ConfirmDialog } from "../../components/Dialog";
import s from "../../components/page.module.css";
import { TermChip } from "../../components/TermChip";
import { showToast } from "../../components/toast";
import { Button, cx, StateDot } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { useDisplayName } from "../../lib/displayName";
import { formatCount } from "../../lib/format";
import { rememberViewerMode } from "../../lib/reviewPrefs";

const ROW = 56;

function isKind(v: string | null): v is IssueKind {
  return (ISSUE_KINDS as readonly string[]).includes(v ?? "");
}

function isStatus(v: string | null): v is IssueStatus {
  return (ISSUE_STATUSES as readonly string[]).includes(v ?? "");
}

export function IssuesPage() {
  const [params, setParams] = useSearchParams();
  const kindParam = params.get("kind");
  const statusParam = params.get("status");
  const kind: IssueKind | null = isKind(kindParam) ? kindParam : null;
  const status: IssueStatus = isStatus(statusParam) ? statusParam : "open";
  const kinds = useMemo(() => (kind ? [kind] : []), [kind]);
  const stats = useIssueStats();
  const list = useIssues(kinds, status);
  // 换了类型或状态、新结果还没到时不显示上一个筛选的行（placeholderData）：否则可以勾选旧行并对它们批量操作
  const items = useMemo(
    () => (list.isPlaceholderData ? [] : (list.data?.pages.flatMap((p) => p.items) ?? [])),
    [list.data, list.isPlaceholderData],
  );
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  // 批量操作只作用于当前列表中显示的勾选行：换筛选的那一刻勾的旧行、已被别处解决而离开列表的行都不算
  const shown = useMemo(() => {
    const out = new Set<string>();
    for (const i of items) if (selected.has(i.issue_id)) out.add(i.issue_id);
    return out;
  }, [items, selected]);
  const [confirmAll, setConfirmAll] = useState(false);
  const dismiss = useIssueAction("dismiss");
  const reopen = useIssueAction("reopen");
  const resolve = useIssueAction("resolve");
  const navigate = useNavigate();
  const display = useDisplayName();

  const setFilter = (next: { kind?: IssueKind | null; status?: IssueStatus }) => {
    const p = new URLSearchParams(params);
    const k = next.kind === undefined ? kind : next.kind;
    const st = next.status ?? status;
    if (k) p.set("kind", k);
    else p.delete("kind");
    if (st !== "open") p.set("status", st);
    else p.delete("status");
    setParams(p, { replace: true });
    setSelected(new Set());
  };

  const run = (
    action: ReturnType<typeof useIssueAction>,
    op: keyof typeof t.issues.done,
    selection: IssueSelection,
  ) => {
    action.mutate(selection, {
      onSuccess: (r) => {
        showToast({ kind: "success", title: t.issues.done[op](r.count) });
        setSelected(new Set());
      },
      onError: (e) => showToast({ kind: "error", title: errorText(e) }),
    });
  };
  const selection = (): IssueSelection => ({ kind: "ids", ids: [...shown] });

  const toggle = useCallback((id: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const openAsset = (assetId: string) => {
    rememberViewerMode("annotate");
    const p = new URLSearchParams({ issues: "1", pending: "1", asset: assetId });
    navigate(`/library?${p.toString()}`);
  };

  const counts = stats.data?.[status === "dismissed" ? "dismissed_by_kind" : "open_by_kind"];
  const total = counts ? ISSUE_KINDS.reduce((n, k) => n + counts[k], 0) : null;
  const paging = usePaging(list);

  const renderIssue = (issue: Issue) => {
    const checked = selected.has(issue.issue_id);
    const label =
      issue.kind === "pending_proposals"
        ? issue.asset.title
        : issue.kind === "unknown_terms"
          ? issue.term.name
          : issue.kind === "patch_stale"
            ? issue.asset.title
            : issue.batch.title;
    return (
      <>
        <input
          type="checkbox"
          checked={checked}
          aria-label={t.issues.select(label)}
          onChange={() => toggle(issue.issue_id)}
        />
        <span className={s.muted} style={{ width: 96 }}>
          {t.issues.kind[issue.kind]}
        </span>
        {issue.kind === "pending_proposals" ? (
          <>
            <img className={s.thumb} src={thumbUrl(issue.asset.asset_id)} alt="" loading="lazy" />
            <StateDot state={issue.asset.review_state} />
            <span className={s.grow}>{issue.asset.title}</span>
            <span className={s.mono}>{t.issues.pendingCount(issue.asset.pending_proposals)}</span>
            {issue.status === "open" ? (
              <Button size="sm" onClick={() => openAsset(issue.asset.asset_id)}>
                {t.issues.open}
              </Button>
            ) : null}
          </>
        ) : issue.kind === "unknown_terms" ? (
          <>
            <TermChip
              name={display(issue.term)}
              category={issue.term.category}
              traits={issue.term.traits}
            />
            <span className={s.grow} />
            <span className={s.mono}>{t.issues.usage(issue.usage)}</span>
            <Button size="sm" onClick={() => navigate(`/vocab?term=${issue.term.term_id}`)}>
              {t.issues.openInVocab}
            </Button>
            <Button
              size="sm"
              onClick={() =>
                navigate(`/library?${new URLSearchParams({ tag: issue.term.name }).toString()}`)
              }
            >
              {t.issues.viewInLibrary}
            </Button>
          </>
        ) : issue.kind === "patch_stale" ? (
          <>
            {issue.asset.purged ? (
              <span className={s.thumb} />
            ) : (
              <img className={s.thumb} src={thumbUrl(issue.asset.asset_id)} alt="" loading="lazy" />
            )}
            <span className={s.grow}>
              {issue.asset.purged ? t.datasets.outputs.purged : issue.asset.title}
            </span>
            <span className={s.mono}>
              {t.issues.patchStaleSubject(
                issue.dataset.name,
                issue.target.name,
                issue.run.build_seq,
              )}
            </span>
            {/* 已解决的问题可能指向已删除的目标或构建（3ba7598），只对 open / 已忽略的提供「打开」 */}
            {issue.status !== "resolved" ? (
              <Button
                size="sm"
                onClick={() =>
                  navigate(
                    `/datasets/${issue.dataset.dataset_id}/builds/${issue.run.build_id}?${new URLSearchParams(
                      { target: issue.target.target_id, asset: issue.asset.asset_id },
                    ).toString()}`,
                  )
                }
              >
                {t.issues.open}
              </Button>
            ) : null}
          </>
        ) : (
          <>
            <span className={s.grow}>{issue.batch.title}</span>
            <span className={s.mono}>
              {issue.kind === "batch_failed"
                ? t.issues.passRate(issue.pass_rate, issue.pass_threshold)
                : t.issues.defects(issue.defects, issue.defect_rate, issue.defect_threshold)}
            </span>
            <Button size="sm" onClick={() => navigate(`/review/${issue.batch.batch_id}`)}>
              {t.issues.openBatch}
            </Button>
            {issue.kind === "batch_failed" && issue.status !== "resolved" ? (
              <Button
                size="sm"
                onClick={() => run(resolve, "resolve", { kind: "ids", ids: [issue.issue_id] })}
              >
                {t.issues.resolve}
              </Button>
            ) : null}
          </>
        )}
        {issue.resolved_by ? (
          <span className={s.muted}>{t.issues.resolvedBy[issue.resolved_by]}</span>
        ) : null}
      </>
    );
  };

  return (
    <div className={s.page}>
      <header className={s.header}>
        <h1 className={s.title}>{t.issues.title}</h1>
        <div className={s.tabs} role="tablist" aria-label={t.issues.title}>
          {ISSUE_STATUSES.map((st) => (
            <button
              key={st}
              type="button"
              role="tab"
              aria-selected={st === status}
              className={cx(s.tab, st === status && s.tabActive)}
              onClick={() => setFilter({ status: st })}
            >
              {t.issues.status[st]}
            </button>
          ))}
        </div>
      </header>
      <div className={s.body}>
        <nav className={s.side} aria-label={t.issues.title}>
          <button
            type="button"
            className={cx(s.sideItem, kind === null && s.sideActive)}
            aria-current={kind === null ? "true" : undefined}
            onClick={() => setFilter({ kind: null })}
          >
            {t.issues.all}
            {status !== "resolved" && total !== null ? (
              <span className={s.sideCount}>{formatCount(total)}</span>
            ) : null}
          </button>
          {ISSUE_KINDS.map((k) => (
            <button
              key={k}
              type="button"
              className={cx(s.sideItem, kind === k && s.sideActive)}
              aria-current={kind === k ? "true" : undefined}
              onClick={() => setFilter({ kind: k })}
            >
              {t.issues.kind[k]}
              {status !== "resolved" && counts ? (
                <span className={s.sideCount}>{formatCount(counts[k])}</span>
              ) : null}
            </button>
          ))}
        </nav>
        <div className={s.main}>
          <div className={s.toolbar}>
            <span className={s.muted}>
              {shown.size > 0
                ? t.issues.selected(shown.size)
                : kind
                  ? t.issues.kind[kind]
                  : t.issues.all}
            </span>
            <span className={s.spacer} />
            {shown.size > 0 ? (
              <>
                {status === "open" ? (
                  <Button size="sm" onClick={() => run(dismiss, "dismiss", selection())}>
                    {t.issues.dismiss}
                  </Button>
                ) : null}
                {status === "dismissed" ? (
                  <Button size="sm" onClick={() => run(reopen, "reopen", selection())}>
                    {t.issues.reopen}
                  </Button>
                ) : null}
                {status !== "resolved" ? (
                  <Button size="sm" onClick={() => run(resolve, "resolve", selection())}>
                    {t.issues.resolve}
                  </Button>
                ) : null}
              </>
            ) : kind && status === "open" && (counts?.[kind] ?? 0) > 0 ? (
              <Button size="sm" variant="ghost" onClick={() => setConfirmAll(true)}>
                {t.issues.dismissAll}
              </Button>
            ) : null}
          </div>
          {list.isError ? <div className={s.empty}>{errorText(list.error)}</div> : null}
          <VirtualList
            items={items}
            rowHeight={ROW}
            getKey={(i) => i.issue_id}
            renderRow={renderIssue}
            rowClassName={(i) => selected.has(i.issue_id) && s.rowSelected}
            paging={paging}
            label={t.issues.listLabel}
          />
        </div>
      </div>
      <ConfirmDialog
        open={confirmAll}
        title={t.issues.dismissAllTitle(kind ? t.issues.kind[kind] : t.issues.all)}
        message={kind && counts ? t.issues.selected(counts[kind]) : null}
        confirmLabel={t.issues.dismissAll}
        busy={dismiss.isPending}
        onClose={() => setConfirmAll(false)}
        onConfirm={() => {
          setConfirmAll(false);
          if (kind) {
            run(dismiss, "dismiss", { kind: "filter", filter: { kinds: [kind], status: "open" } });
          }
        }}
      />
    </div>
  );
}
