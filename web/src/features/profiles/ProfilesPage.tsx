// 编译配置库（S4，plan §4.3，数据集页的二级入口）：profile 列表（名称、当前版本、参数、被多少目标引用）；
// 「新建」：名称 + 起点（空白或某个预设）。预设只是新建时的模板（§8 第 3 条），不出现在列表中。
import { ArrowLeft } from "lucide-react";
import { useState } from "react";
import { Link, useNavigate } from "react-router";
import { useCreateProfile, useProfilePresets, useProfiles } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import type { ProfileListItem } from "../../api/types";
import { Dialog } from "../../components/Dialog";
import p from "../../components/page.module.css";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { formatCount, formatDateTime } from "../../lib/format";
import { blankConfig } from "../../lib/profileEdit";
import s from "../datasets/datasets.module.css";

const ROW = 48;

function CreateProfileDialog({ onClose }: { onClose: () => void }) {
  const presets = useProfilePresets();
  const create = useCreateProfile();
  const navigate = useNavigate();
  const [name, setName] = useState("");
  const [start, setStart] = useState("");
  const preset = (presets.data ?? []).find((x) => x.preset_id === start);
  const canSubmit = name.trim().length > 0 && !create.isPending;
  const submit = () => {
    if (!canSubmit) return;
    create.mutate(
      { name: name.trim(), config: preset ? preset.config : blankConfig() },
      {
        onSuccess: (prof) => {
          showToast({ kind: "success", title: t.profiles.created(prof.name) });
          onClose();
          navigate(`/profiles/${prof.profile_id}`);
        },
        onError: (e) => showToast({ kind: "error", title: errorText(e) }),
      },
    );
  };
  return (
    <Dialog
      open
      title={t.profiles.create}
      onClose={onClose}
      style={{ width: 480 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" disabled={!canSubmit} onClick={submit}>
            {t.profiles.createSubmit}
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
          <span className={s.label}>{t.profiles.start}</span>
          <select
            className={cx(u.select, s.control)}
            value={start}
            onChange={(e) => {
              setStart(e.target.value);
              const pr = (presets.data ?? []).find((x) => x.preset_id === e.target.value);
              if (pr && !name.trim()) setName(pr.name);
            }}
          >
            <option value="">{t.profiles.blank}</option>
            {(presets.data ?? []).map((pr) => (
              <option key={pr.preset_id} value={pr.preset_id}>
                {pr.name}
              </option>
            ))}
          </select>
        </label>
        <label className={s.row}>
          <span className={s.label}>{t.profiles.name}</span>
          <input
            className={cx(u.input, s.control)}
            value={name}
            maxLength={120}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}

function Params({ item }: { item: ProfileListItem }) {
  const names = Object.keys(item.params).sort();
  if (names.length === 0) return <span className={p.muted}>{t.common.none}</span>;
  return (
    <span className={s.inlineRow}>
      {names.map((n) => (
        <span key={n} className={cx(s.badge, s.mono)} data-param={n}>
          {t.profiles.param.summary(n, t.profiles.param.types[item.params[n]?.type ?? "string"])}
          {item.params[n]?.required ? (
            <>
              {/* 必填：视觉上为星号（不朗读），读屏读「必填」 */}
              <span aria-hidden="true">{t.profiles.param.requiredMark}</span>
              <span className="visually-hidden">{t.profiles.param.required}</span>
            </>
          ) : null}
        </span>
      ))}
    </span>
  );
}

export function ProfilesPage() {
  const list = useProfiles();
  const items = list.data ?? [];
  const navigate = useNavigate();
  const [creating, setCreating] = useState(false);
  return (
    <div className={p.page}>
      <header className={p.header}>
        <Link to="/datasets" aria-label={t.datasets.title}>
          <ArrowLeft aria-hidden="true" width={16} height={16} />
        </Link>
        <h1 className={p.title}>{t.profiles.title}</h1>
        <span className={p.spacer} />
        <Button size="sm" variant="primary" onClick={() => setCreating(true)}>
          {t.profiles.create}
        </Button>
      </header>
      <div className={p.toolbar}>
        <span className={p.muted} style={{ width: 240 }}>
          {t.profiles.columns.name}
        </span>
        <span className={p.muted} style={{ width: 64 }}>
          {t.profiles.columns.version}
        </span>
        <span className={cx(p.muted, p.grow)}>{t.profiles.columns.params}</span>
        <span className={p.muted} style={{ width: 64 }}>
          {t.profiles.columns.targets}
        </span>
        <span className={p.muted} style={{ width: 132 }}>
          {t.profiles.columns.updated}
        </span>
      </div>
      {list.isError ? <div className={p.empty}>{errorText(list.error)}</div> : null}
      {list.isSuccess && items.length === 0 ? (
        <div className={p.empty}>{t.profiles.empty}</div>
      ) : null}
      <VirtualList
        items={items}
        rowHeight={ROW}
        getKey={(x) => x.profile_id}
        label={t.profiles.listLabel}
        renderRow={(x) => (
          <>
            <button
              type="button"
              className={p.sideItem}
              style={{ width: 240, flex: "none", paddingLeft: 0 }}
              onClick={() => navigate(`/profiles/${x.profile_id}`)}
            >
              <span className={p.cell}>{x.name}</span>
            </button>
            <span className={p.mono} style={{ width: 64 }}>
              {t.profiles.version(x.current_version)}
            </span>
            <span className={p.grow}>
              <Params item={x} />
            </span>
            <span className={p.mono} style={{ width: 64 }}>
              {formatCount(x.target_count)}
            </span>
            <span className={p.mono} style={{ width: 132 }}>
              {formatDateTime(x.updated_at)}
            </span>
          </>
        )}
      />
      {creating ? <CreateProfileDialog onClose={() => setCreating(false)} /> : null}
    </div>
  );
}
