// 目标（plan §4.3）：目标卡片（名称、profile 与版本或「跟随最新」、参数绑定、导出器、problems）；
// 「预览」「编辑 profile」「编辑」「删除」；「新建目标」。
import { useState } from "react";
import { Link, useNavigate } from "react-router";
import { useDeleteTarget, useProfileVersion } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import type { Dataset, Target, TargetProblem } from "../../api/types";
import { ConfirmDialog } from "../../components/Dialog";
import p from "../../components/page.module.css";
import { showToast } from "../../components/toast";
import { Button, cx } from "../../components/ui";
import { t } from "../../i18n/zh";
import s from "./datasets.module.css";
import { EntityName } from "./EntityPicker";
import { exportSpecSummary } from "./ExportSpecFields";
import { TargetDialog } from "./TargetDialog";

export function problemText(pr: TargetProblem): string {
  return t.datasets.problem[pr.kind](pr.param);
}

export function ProblemList({ problems }: { problems: readonly TargetProblem[] }) {
  if (problems.length === 0) return null;
  return (
    <ul className={s.problems} aria-label={t.datasets.targets.problems}>
      {problems.map((pr, i) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: 问题没有 ID
        <li key={i} className={s.problem}>
          {problemText(pr)}
        </li>
      ))}
    </ul>
  );
}

function TargetCard({
  ds,
  target,
  onEdit,
  onDelete,
}: {
  ds: Dataset;
  target: Target;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const navigate = useNavigate();
  const bindings = Object.entries(target.bindings).sort(([a], [b]) => (a < b ? -1 : 1));
  // 按参数声明的类型决定是否显示为实体名（评审：不按值是否像 ULID 判断），声明取解析到的版本
  const version = useProfileVersion(target.profile.profile_id, target.resolved_version);
  const params = version.data?.config.params;
  return (
    <section className={s.card} aria-label={target.name} data-target={target.target_id}>
      <div className={s.cardHead}>
        <h3 className={s.cardTitle}>{target.name}</h3>
        <span className={p.spacer} />
        <Button
          size="sm"
          disabled={target.problems.length > 0}
          onClick={() => navigate(`/datasets/${ds.dataset_id}/preview?target=${target.target_id}`)}
        >
          {t.datasets.targets.preview}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          onClick={() => navigate(`/profiles/${target.profile.profile_id}`)}
        >
          {t.datasets.targets.editProfile}
        </Button>
        <Button size="sm" variant="ghost" onClick={onEdit}>
          {t.datasets.edit}
        </Button>
        <Button size="sm" variant="ghost" danger onClick={onDelete}>
          {t.datasets.targets.delete}
        </Button>
      </div>
      <div className={s.meta}>
        <span className={s.metaItem}>
          <span className={s.metaLabel}>{t.datasets.targets.profile}</span>
          <Link className={s.link} to={`/profiles/${target.profile.profile_id}`}>
            {target.profile.name}
          </Link>
          <span className={s.mono}>
            {target.profile_version === null
              ? t.datasets.targets.followResolved(target.resolved_version)
              : t.datasets.targets.pinned(target.profile_version)}
          </span>
        </span>
        <span className={s.metaItem}>
          <span className={s.metaLabel}>{t.datasets.targets.exporter}</span>
          <span className={s.mono}>{exportSpecSummary(target.export)}</span>
        </span>
      </div>
      {bindings.length > 0 ? (
        <div className={s.meta}>
          <span className={s.metaLabel}>{t.datasets.targets.bindings}</span>
          {bindings.map(([k, v]) => (
            <span key={k} className={s.metaItem}>
              <span className={s.mono}>{k}</span>
              {params?.[k]?.type === "entity" ? (
                <EntityName id={v} />
              ) : (
                <span className={s.mono}>{v}</span>
              )}
            </span>
          ))}
        </div>
      ) : null}
      <ProblemList problems={target.problems} />
    </section>
  );
}

export function TargetsTab({ ds }: { ds: Dataset }) {
  const [editing, setEditing] = useState<Target | "new" | null>(null);
  const [deleting, setDeleting] = useState<Target | null>(null);
  const remove = useDeleteTarget();
  return (
    <div className={s.cards}>
      <div className={s.actions}>
        <Button size="sm" variant="primary" onClick={() => setEditing("new")}>
          {t.datasets.targets.create}
        </Button>
      </div>
      {ds.targets.length === 0 ? (
        <div className={cx(p.muted)}>{t.datasets.targets.empty}</div>
      ) : null}
      {ds.targets.map((target) => (
        <TargetCard
          key={target.target_id}
          ds={ds}
          target={target}
          onEdit={() => setEditing(target)}
          onDelete={() => setDeleting(target)}
        />
      ))}
      {editing ? (
        <TargetDialog
          ds={ds}
          target={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
        />
      ) : null}
      <ConfirmDialog
        open={deleting !== null}
        title={t.datasets.targets.delete}
        message={deleting ? t.datasets.targets.deleteConfirm(deleting.name) : null}
        confirmLabel={t.datasets.targets.delete}
        danger
        busy={remove.isPending}
        onClose={() => {
          if (!remove.isPending) setDeleting(null);
        }}
        onConfirm={() => {
          // 对话框保留到请求结束（不能重复删除）
          const tg = deleting;
          if (!tg || remove.isPending) return;
          remove.mutate(
            { id: tg.target_id, datasetId: ds.dataset_id },
            {
              onSettled: () => setDeleting(null),
              onError: (e) => showToast({ kind: "error", title: errorText(e) }),
            },
          );
        }}
      />
    </div>
  );
}
