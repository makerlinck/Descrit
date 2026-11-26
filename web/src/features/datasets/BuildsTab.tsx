// 构建（plan §4.3）：历史（#seq、标签、时间、各目标运行的状态与统计）；「新建构建」：标签、备注、目标多选、
// 强制重编译。有 problems 的目标不能选（构建会被 409 拒绝）。已归档的数据集不能新建构建。
import { useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { useBuilds, useCreateBuild } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import { usePaging } from "../../api/paging";
import type { Dataset } from "../../api/types";
import { Dialog } from "../../components/Dialog";
import p from "../../components/page.module.css";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { formatDateTime } from "../../lib/format";
import s from "./datasets.module.css";
import { RunLine } from "./RunLine";
import { ProblemList } from "./TargetsTab";

const ROW = 64;

export function BuildDialog({ ds, onClose }: { ds: Dataset; onClose: () => void }) {
  const create = useCreateBuild();
  const navigate = useNavigate();
  const buildable = ds.targets.filter((tg) => tg.problems.length === 0);
  const [label, setLabel] = useState("");
  const [note, setNote] = useState("");
  const [selected, setSelected] = useState<ReadonlySet<string>>(
    () => new Set(buildable.map((tg) => tg.target_id)),
  );
  const [force, setForce] = useState(false);
  const canSubmit = selected.size > 0 && !create.isPending && ds.status === "active";
  const submit = () => {
    if (!canSubmit) return;
    create.mutate(
      {
        datasetId: ds.dataset_id,
        body: {
          label: label.trim() ? label.trim() : null,
          note: note.trim() ? note.trim() : null,
          target_ids: ds.targets.map((tg) => tg.target_id).filter((id) => selected.has(id)),
          force,
        },
      },
      {
        onSuccess: (b) => {
          showToast({ kind: "success", title: t.datasets.builds.created(b.seq) });
          onClose();
          navigate(`/datasets/${ds.dataset_id}/builds/${b.build_id}`);
        },
        onError: (e) => showToast({ kind: "error", title: errorText(e) }),
      },
    );
  };
  return (
    <Dialog
      open
      title={t.datasets.builds.create}
      onClose={onClose}
      style={{ width: 520 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" disabled={!canSubmit} onClick={submit}>
            {t.datasets.builds.createSubmit}
          </Button>
        </>
      }
    >
      <form
        className={s.form}
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <label className={s.row}>
          <span className={s.label}>{t.datasets.builds.label}</span>
          <input
            className={cx(u.input, s.control)}
            value={label}
            maxLength={120}
            onChange={(e) => setLabel(e.target.value)}
          />
        </label>
        <label className={s.row}>
          <span className={s.label}>{t.datasets.builds.note}</span>
          <input
            className={cx(u.input, s.control)}
            value={note}
            maxLength={2000}
            onChange={(e) => setNote(e.target.value)}
          />
        </label>
        <fieldset className={cx(s.row, s.rowTop)}>
          <legend className={s.label} style={{ float: "left" }}>
            {t.datasets.builds.targets}
          </legend>
          <span className={s.stack} style={{ gap: 8 }}>
            {ds.targets.map((tg) => (
              <span key={tg.target_id} className={s.stack} style={{ gap: 4 }}>
                <label className={s.check}>
                  <input
                    type="checkbox"
                    className={u.checkbox}
                    checked={selected.has(tg.target_id)}
                    disabled={tg.problems.length > 0}
                    onChange={(e) =>
                      setSelected((prev) => {
                        const next = new Set(prev);
                        if (e.target.checked) next.add(tg.target_id);
                        else next.delete(tg.target_id);
                        return next;
                      })
                    }
                  />
                  {tg.name}
                </label>
                <ProblemList problems={tg.problems} />
              </span>
            ))}
          </span>
        </fieldset>
        <label className={s.row}>
          <span className={s.label}>{t.datasets.builds.force}</span>
          <input
            type="checkbox"
            className={u.checkbox}
            checked={force}
            onChange={(e) => setForce(e.target.checked)}
          />
        </label>
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}

export function BuildsTab({ ds }: { ds: Dataset }) {
  const builds = useBuilds(ds.dataset_id);
  const items = useMemo(() => builds.data?.pages.flatMap((pg) => pg.items) ?? [], [builds.data]);
  const paging = usePaging(builds);
  const navigate = useNavigate();
  const [creating, setCreating] = useState(false);
  return (
    <div className={p.main}>
      <div className={p.toolbar}>
        <Button
          size="sm"
          variant="primary"
          disabled={ds.status !== "active" || ds.targets.length === 0 || ds.member_count === 0}
          onClick={() => setCreating(true)}
        >
          {t.datasets.builds.create}
        </Button>
        <span className={p.spacer} />
      </div>
      {builds.isError ? <div className={p.empty}>{errorText(builds.error)}</div> : null}
      {builds.isSuccess && items.length === 0 ? (
        <div className={p.empty}>{t.datasets.builds.empty}</div>
      ) : null}
      <VirtualList
        items={items}
        rowHeight={ROW}
        getKey={(b) => b.build_id}
        label={t.datasets.builds.listLabel}
        paging={paging}
        renderRow={(b) => (
          <>
            <button
              type="button"
              className={p.sideItem}
              style={{ width: 200, flex: "none", paddingLeft: 0 }}
              onClick={() => navigate(`/datasets/${ds.dataset_id}/builds/${b.build_id}`)}
            >
              <span className={p.cell}>{t.datasets.builds.title(b.seq, b.label)}</span>
            </button>
            <span className={p.mono} style={{ width: 132 }}>
              {formatDateTime(b.created_at)}
            </span>
            <span className={p.mono} style={{ width: 96 }}>
              {t.datasets.builds.members(b.member_count)}
            </span>
            <span className={cx(p.grow, s.stack)} style={{ gap: 2 }}>
              {b.runs.map((r) => (
                <RunLine key={r.run_id} run={r} compact />
              ))}
            </span>
          </>
        )}
      />
      {creating ? <BuildDialog ds={ds} onClose={() => setCreating(false)} /> : null}
    </div>
  );
}
