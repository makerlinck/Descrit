// 抽检批次列表（S3，plan §4.3）：状态页签（进行中、已决定、全部）；列为标题、状态、成员数、抽中数、
// 结论进度条（pass / fixed / pending）、当前合格率与阈值、创建与决定时间。「新建」先选择一个集合。

import { useMemo, useState } from "react";
import { useNavigate, useSearchParams } from "react-router";
import { errorText } from "../../api/errorText";
import { usePaging } from "../../api/paging";
import { useReviewBatches } from "../../api/review";
import type { ReviewBatch, ReviewBatchStatus } from "../../api/types";
import s from "../../components/page.module.css";
import { Button, cx } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { formatCount, formatDateTime } from "../../lib/format";
import { CreateBatchDialog } from "./CreateBatchDialog";

type Tab = "open" | "decided" | "all";
const TABS: readonly Tab[] = ["open", "decided", "all"];
const STATUSES: Record<Tab, readonly ReviewBatchStatus[]> = {
  open: ["open"],
  decided: ["passed", "failed", "cancelled", "revoked"],
  all: [],
};
const ROW = 52;

export function VerdictBar({ batch }: { batch: ReviewBatch }) {
  const total = Math.max(1, batch.sampled_count);
  const { pass, fixed } = batch.verdicts;
  return (
    <span
      className={s.progress}
      role="img"
      aria-label={`${t.batch.verdict.pass} ${pass} · ${t.batch.verdict.fixed} ${fixed} · ${t.batch.verdict.pending} ${batch.verdicts.pending}`}
    >
      <span className={s.progressPass} style={{ width: `${(pass / total) * 100}%` }} />
      <span className={s.progressFixed} style={{ width: `${(fixed / total) * 100}%` }} />
    </span>
  );
}

export function ReviewPage() {
  const [params, setParams] = useSearchParams();
  const raw = params.get("tab");
  const tab: Tab = (TABS as readonly string[]).includes(raw ?? "") ? (raw as Tab) : "open";
  const statuses = STATUSES[tab];
  const list = useReviewBatches(statuses);
  const items = useMemo(() => list.data?.pages.flatMap((p) => p.items) ?? [], [list.data]);
  const navigate = useNavigate();
  const [creating, setCreating] = useState(false);
  const paging = usePaging(list);

  return (
    <div className={s.page}>
      <header className={s.header}>
        <h1 className={s.title}>{t.batch.title}</h1>
        <div className={s.tabs} role="tablist" aria-label={t.batch.title}>
          {TABS.map((k) => (
            <button
              key={k}
              type="button"
              role="tab"
              aria-selected={k === tab}
              className={cx(s.tab, k === tab && s.tabActive)}
              onClick={() => {
                const p = new URLSearchParams(params);
                if (k === "open") p.delete("tab");
                else p.set("tab", k);
                setParams(p, { replace: true });
              }}
            >
              {t.batch.tabs[k]}
            </button>
          ))}
        </div>
        <span className={s.spacer} />
        <Button size="sm" variant="primary" onClick={() => setCreating(true)}>
          {t.batch.createFrom}
        </Button>
      </header>
      <div className={s.toolbar}>
        <span className={cx(s.muted, s.grow)}>{t.batch.columns.title}</span>
        <span className={s.muted} style={{ width: 72 }}>
          {t.batch.columns.status}
        </span>
        <span className={s.muted} style={{ width: 64 }}>
          {t.batch.columns.members}
        </span>
        <span className={s.muted} style={{ width: 64 }}>
          {t.batch.columns.sampled}
        </span>
        <span className={s.muted} style={{ width: 120 }}>
          {t.batch.columns.verdicts}
        </span>
        <span className={s.muted} style={{ width: 120 }}>
          {t.batch.columns.passRate}
        </span>
        <span className={s.muted} style={{ width: 132 }}>
          {t.batch.columns.created}
        </span>
        <span className={s.muted} style={{ width: 132 }}>
          {t.batch.columns.decided}
        </span>
      </div>
      {list.isError ? <div className={s.empty}>{errorText(list.error)}</div> : null}
      <VirtualList
        items={items}
        rowHeight={ROW}
        getKey={(b) => b.batch_id}
        label={t.batch.title}
        paging={paging}
        renderRow={(b) => (
          <>
            <button
              type="button"
              className={cx(s.grow, s.sideItem)}
              style={{ height: ROW - 12, paddingLeft: 0 }}
              onClick={() => navigate(`/review/${b.batch_id}`)}
            >
              {b.title}
            </button>
            <span style={{ width: 72 }}>{t.batch.status[b.status]}</span>
            <span className={s.mono} style={{ width: 64 }}>
              {formatCount(b.member_count)}
            </span>
            <span className={s.mono} style={{ width: 64 }}>
              {formatCount(b.sampled_count)}
            </span>
            <span style={{ width: 120 }}>
              <VerdictBar batch={b} />
            </span>
            <span className={s.mono} style={{ width: 120 }}>
              {t.batch.rateVs(b.pass_rate, b.pass_threshold)}
            </span>
            <span className={s.mono} style={{ width: 132 }}>
              {formatDateTime(b.created_at)}
            </span>
            <span className={s.mono} style={{ width: 132 }}>
              {b.decided_at ? formatDateTime(b.decided_at) : "—"}
            </span>
          </>
        )}
      />
      <CreateBatchDialog
        open={creating}
        selection={null}
        chooseCollection
        onClose={() => setCreating(false)}
      />
    </div>
  );
}
