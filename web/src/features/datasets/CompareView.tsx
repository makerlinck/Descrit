// 「与上一次对比」（plan §4.3）：摘要计数（成员增 / 减 / 修订变化，各目标产物增 / 减 / 变化、过期修补），
// 点击进入成员或产物的变化列表；产物变化并排显示前后文本。against 默认为上一个构建（契约 compareBuilds）。
import { useMemo } from "react";
import { ApiRequestError, thumbUrl } from "../../api/client";
import { useCompare, useMemberChanges, useOutputChanges } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import { usePaging } from "../../api/paging";
import type { MemberChangeKind, OutputChangeKind } from "../../api/types";
import p from "../../components/page.module.css";
import { cx } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { formatCount } from "../../lib/format";
import s from "./datasets.module.css";

/** 选中的变化列表：成员（按类型），或某次运行的产物（按类型） */
export type CompareSelection =
  | { kind: "members"; change: MemberChangeKind }
  | { kind: "outputs"; runId: string; change: OutputChangeKind };

export function parseCompareSelection(raw: string | null): CompareSelection | null {
  if (!raw) return null;
  const [a, b] = raw.split(":");
  if (a === "members" && (b === "added" || b === "removed" || b === "revised")) {
    return { kind: "members", change: b };
  }
  if (a && (b === "added" || b === "removed" || b === "changed")) {
    return { kind: "outputs", runId: a, change: b };
  }
  return null;
}

export function compareSelectionParam(sel: CompareSelection): string {
  return sel.kind === "members" ? `members:${sel.change}` : `${sel.runId}:${sel.change}`;
}

/** 可以点击的计数（进入变化列表）；为 0 时不可用 */
function CountButton({
  label,
  count,
  pressed,
  onClick,
}: {
  label: string;
  count: number;
  pressed: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className={s.countButton}
      aria-pressed={pressed}
      disabled={count === 0}
      onClick={onClick}
    >
      <span className={s.funnelCount}>{formatCount(count)}</span>
      <span className={s.funnelLabel}>{label}</span>
    </button>
  );
}

/** 只是统计（未变化）：不是按钮 */
function CountStat({ label, count }: { label: string; count: number }) {
  return (
    <div className={cx(s.countButton, s.countStatic)}>
      <span className={s.funnelCount}>{formatCount(count)}</span>
      <span className={s.funnelLabel}>{label}</span>
    </div>
  );
}

const ROW = 52;

function MemberList({
  buildId,
  against,
  change,
}: {
  buildId: string;
  against: string;
  change: MemberChangeKind;
}) {
  const q = useMemberChanges(buildId, against, change);
  const items = useMemo(() => q.data?.pages.flatMap((pg) => pg.items) ?? [], [q.data]);
  const paging = usePaging(q);
  return (
    <VirtualList
      items={items}
      rowHeight={ROW}
      getKey={(m) => m.asset_id}
      label={t.datasets.compare.listLabel}
      paging={paging}
      renderRow={(m) => (
        <>
          {m.purged ? (
            <span className={p.thumb} />
          ) : (
            <img className={p.thumb} src={thumbUrl(m.asset_id)} alt="" loading="lazy" />
          )}
          <span className={p.grow}>{m.purged ? t.datasets.outputs.purged : m.title}</span>
          <span style={{ width: 80 }}>{t.datasets.compare.change[m.change]}</span>
          <span className={p.mono} style={{ width: 120 }}>
            {t.datasets.compare.revisions(m.against_revision, m.revision)}
          </span>
        </>
      )}
    />
  );
}

function OutputChangeList({
  buildId,
  runId,
  against,
  change,
}: {
  buildId: string;
  runId: string;
  against: string;
  change: OutputChangeKind;
}) {
  const q = useOutputChanges(buildId, runId, against, change);
  const items = useMemo(() => q.data?.pages.flatMap((pg) => pg.items) ?? [], [q.data]);
  const paging = usePaging(q);
  return (
    <>
      <div className={p.toolbar}>
        <span className={s.changeRow}>
          <span />
          <span className={p.muted}>{t.datasets.outputs.columns.asset}</span>
          <span />
          <span className={p.muted}>{t.datasets.compare.before}</span>
          <span className={p.muted}>{t.datasets.compare.after}</span>
        </span>
      </div>
      <VirtualList
        items={items}
        rowHeight={ROW}
        getKey={(c) => c.asset_id}
        label={t.datasets.compare.listLabel}
        paging={paging}
        renderRow={(c) => (
          <span className={s.changeRow}>
            {c.purged ? (
              <span className={p.thumb} />
            ) : (
              <img className={p.thumb} src={thumbUrl(c.asset_id)} alt="" loading="lazy" />
            )}
            <span className={p.cell}>{c.purged ? t.datasets.outputs.purged : c.title}</span>
            <span>{t.datasets.compare.outputChange[c.change]}</span>
            <span className={cx(s.changeText, s.before)} title={c.against_text ?? undefined}>
              {c.against_text ?? t.common.none}
            </span>
            <span className={cx(s.changeText, s.after)} title={c.text ?? undefined}>
              {c.text ?? t.common.none}
            </span>
          </span>
        )}
      />
    </>
  );
}

export function CompareView({
  buildId,
  against,
  selection,
  onSelect,
  onStale,
}: {
  buildId: string;
  /** 显式的对比对象；null 为上一个构建 */
  against: string | null;
  selection: CompareSelection | null;
  onSelect: (sel: CompareSelection) => void;
  /** 某个目标的过期修补：回到产物表并筛选「修补过期」 */
  onStale: (runId: string) => void;
}) {
  const summary = useCompare(buildId, against);
  const c = summary.data;
  if (summary.isError) {
    const none = summary.error instanceof ApiRequestError && summary.error.code === "conflict";
    return (
      <div className={p.empty}>
        {none ? t.datasets.compare.noEarlier : errorText(summary.error)}
      </div>
    );
  }
  if (!c) return null;
  const againstId = c.against.build_id;
  const memberChanges: MemberChangeKind[] = ["added", "removed", "revised"];
  const outputChanges: OutputChangeKind[] = ["added", "removed", "changed"];
  const isSel = (sel: CompareSelection) =>
    selection !== null && compareSelectionParam(selection) === compareSelectionParam(sel);
  return (
    <div className={p.main}>
      <section className={p.section} aria-label={t.datasets.compare.title}>
        <h3 className={p.sectionHead}>
          {t.datasets.compare.against(c.against.seq)}
          {c.against.label ? <span className={p.muted}>{c.against.label}</span> : null}
        </h3>
        <div className={s.stack}>
          <div className={s.stack} style={{ gap: 6 }}>
            <span className={s.colLabel}>{t.datasets.compare.members}</span>
            <div className={s.compareGrid}>
              {memberChanges.map((k) => (
                <CountButton
                  key={k}
                  label={t.datasets.compare.change[k]}
                  count={c.members[k]}
                  pressed={isSel({ kind: "members", change: k })}
                  onClick={() => onSelect({ kind: "members", change: k })}
                />
              ))}
              <CountStat label={t.datasets.compare.unchanged} count={c.members.unchanged} />
            </div>
          </div>
          {c.targets.map((tc) => (
            <div
              key={tc.target_id}
              className={s.stack}
              style={{ gap: 6 }}
              data-compare-target={tc.target_id}
            >
              <span className={s.colLabel}>
                {t.datasets.compare.outputs} · {tc.target_name}
              </span>
              <div className={s.compareGrid}>
                {outputChanges.map((k) => (
                  <CountButton
                    key={k}
                    label={t.datasets.compare.outputChange[k]}
                    count={tc[k]}
                    pressed={isSel({ kind: "outputs", runId: tc.run_id, change: k })}
                    onClick={() => onSelect({ kind: "outputs", runId: tc.run_id, change: k })}
                  />
                ))}
                <CountStat label={t.datasets.compare.unchanged} count={tc.unchanged} />
                <CountButton
                  label={t.datasets.compare.patchStale}
                  count={tc.patch_stale}
                  pressed={false}
                  onClick={() => onStale(tc.run_id)}
                />
              </div>
            </div>
          ))}
        </div>
      </section>
      {selection?.kind === "members" ? (
        <MemberList buildId={buildId} against={againstId} change={selection.change} />
      ) : selection?.kind === "outputs" ? (
        // 选中的运行不在这次对比中（例如地址栏中旧的 change）：不请求（评审：不发 against="" 的 400）
        (() => {
          const tc = c.targets.find((x) => x.run_id === selection.runId);
          return tc ? (
            <OutputChangeList
              buildId={buildId}
              runId={selection.runId}
              against={tc.against_run_id}
              change={selection.change}
            />
          ) : null;
        })()
      ) : null}
    </div>
  );
}
