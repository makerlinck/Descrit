// 新建 / 编辑目标（plan §4.3）：名称；profile（可以「从预设新建」）；版本（跟随最新或固定）；
// 按参数声明生成的绑定表单；导出器与默认参数。400 details.pointer 指向绑定时标出对应字段。
import { useEffect, useId, useMemo, useState } from "react";
import {
  errorPointer,
  useCreateProfile,
  useCreateTarget,
  usePatchTarget,
  useProfilePresets,
  useProfiles,
  useProfileVersion,
  useProfileVersions,
} from "../../api/datasets";
import { errorText } from "../../api/errorText";
import type { Bindings, Dataset, ExportSpec, ParamDecl, Target } from "../../api/types";
import { Dialog } from "../../components/Dialog";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { bindingForm, cleanBindings } from "../../lib/bindings";
import { BindingsForm } from "./BindingsForm";
import s from "./datasets.module.css";
import { defaultExportSpec, ExportSpecFields } from "./ExportSpecFields";

const EMPTY_PARAMS: Record<string, ParamDecl> = {};

/** 从预设新建 profile（对话框中的一行）：预设 + 名称 → createProfile，之后选中它 */
function PresetRow({ onCreated }: { onCreated: (profileId: string) => void }) {
  const presets = useProfilePresets();
  const create = useCreateProfile();
  const [presetId, setPresetId] = useState("");
  const [name, setName] = useState("");
  const preset = (presets.data ?? []).find((p) => p.preset_id === presetId);
  useEffect(() => {
    if (preset) setName(preset.name);
  }, [preset]);
  return (
    <div className={s.row}>
      <span className={s.label}>{t.datasets.targets.preset}</span>
      <span className={s.controls}>
        <select
          className={u.select}
          aria-label={t.datasets.targets.preset}
          value={presetId}
          onChange={(e) => setPresetId(e.target.value)}
        >
          <option value="" />
          {(presets.data ?? []).map((p) => (
            <option key={p.preset_id} value={p.preset_id}>
              {p.name}
            </option>
          ))}
        </select>
        <input
          className={cx(u.input, s.control)}
          aria-label={t.datasets.targets.newProfileName}
          value={name}
          maxLength={120}
          onChange={(e) => setName(e.target.value)}
        />
        <Button
          size="sm"
          disabled={!preset || !name.trim() || create.isPending}
          onClick={() => {
            if (!preset) return;
            create.mutate(
              { name: name.trim(), config: preset.config },
              {
                onSuccess: (p) => {
                  showToast({ kind: "success", title: t.profiles.created(p.name) });
                  onCreated(p.profile_id);
                },
                onError: (e) => showToast({ kind: "error", title: errorText(e) }),
              },
            );
          }}
        >
          {t.datasets.targets.createSubmit}
        </Button>
      </span>
    </div>
  );
}

export function TargetDialog({
  ds,
  target,
  onClose,
}: {
  ds: Dataset;
  /** 编辑的目标；新建时为 null */
  target: Target | null;
  onClose: () => void;
}) {
  const id = useId();
  const profiles = useProfiles();
  const [name, setName] = useState(target?.name ?? "");
  const [profileId, setProfileId] = useState(target?.profile.profile_id ?? "");
  const [version, setVersion] = useState<number | null>(target?.profile_version ?? null);
  const [bindings, setBindings] = useState<Bindings>(target?.bindings ?? {});
  const [spec, setSpec] = useState<ExportSpec>(target?.export ?? defaultExportSpec());
  const [fromPreset, setFromPreset] = useState(false);
  const [errorParam, setErrorParam] = useState<string | null>(null);
  const create = useCreateTarget();
  const patch = usePatchTarget();
  const versions = useProfileVersions(profileId || null);
  const versionList = useMemo(
    () => versions.data?.pages.flatMap((p) => p.items) ?? [],
    [versions.data],
  );
  const listItem = (profiles.data ?? []).find((p) => p.profile_id === profileId);
  // 参数声明：跟随最新取当前版本（列表项中的 params），固定版本取该版本的配置
  const pinned = useProfileVersion(profileId || null, version);
  // 参数声明还不知道时（列表或固定版本的配置在加载中或失败、刚从预设新建而列表还没刷新）为 null：
  // 不能提交，也从不按空声明清理绑定（评审 #1：否则会把已有的绑定全部去掉）
  const params: Record<string, ParamDecl> | null =
    profileId === ""
      ? EMPTY_PARAMS
      : version === null
        ? (listItem?.params ?? null)
        : pinned.isSuccess
          ? pinned.data.config.params
          : null;
  const form = bindingForm(params ?? EMPTY_PARAMS, bindings);
  // 参数声明的来源加载失败：显示错误与重试（不只是不能保存）
  const paramsError =
    params !== null || profileId === ""
      ? null
      : version === null
        ? profiles.isError
          ? { error: profiles.error, retry: () => void profiles.refetch() }
          : null
        : pinned.isError
          ? { error: pinned.error, retry: () => void pinned.refetch() }
          : null;

  // 新建目标时默认选第一个 profile
  useEffect(() => {
    if (!target && !profileId && profiles.data && profiles.data.length > 0) {
      setProfileId(profiles.data[0]?.profile_id ?? "");
    }
  }, [target, profileId, profiles.data]);

  const busy = create.isPending || patch.isPending;
  const canSubmit =
    name.trim().length > 0 &&
    profileId !== "" &&
    params !== null &&
    form.invalid.length === 0 &&
    !busy;

  const submit = () => {
    if (!canSubmit || params === null) return;
    setErrorParam(null);
    const body = {
      name: name.trim(),
      profile_id: profileId,
      profile_version: version,
      bindings: cleanBindings(params, bindings),
      export: spec,
    };
    const onError = (e: unknown) => {
      const pointer = errorPointer(e);
      const m = pointer ? /^\/bindings\/([^/]+)/.exec(pointer) : null;
      if (m?.[1]) setErrorParam(m[1]);
      showToast({ kind: "error", title: errorText(e) });
    };
    const onSuccess = (tg: Target) => {
      showToast({ kind: "success", title: t.datasets.targets.saved(tg.name) });
      onClose();
    };
    if (target) patch.mutate({ id: target.target_id, patch: body }, { onSuccess, onError });
    else create.mutate({ datasetId: ds.dataset_id, body }, { onSuccess, onError });
  };

  return (
    <Dialog
      open
      title={target ? t.datasets.targets.editTitle : t.datasets.targets.create}
      onClose={onClose}
      style={{ width: 600 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" disabled={!canSubmit} onClick={submit}>
            {target ? t.datasets.targets.save : t.datasets.targets.createSubmit}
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
          <span className={s.label}>{t.datasets.targets.name}</span>
          <input
            className={cx(u.input, s.control)}
            value={name}
            maxLength={120}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <div className={s.row}>
          <label className={s.label} htmlFor={`${id}-profile`}>
            {t.datasets.targets.profile}
          </label>
          <span className={s.controls}>
            <select
              id={`${id}-profile`}
              className={cx(u.select, s.control)}
              value={profileId}
              onChange={(e) => {
                setProfileId(e.target.value);
                setVersion(null);
              }}
            >
              <option value="" />
              {(profiles.data ?? []).map((p) => (
                <option key={p.profile_id} value={p.profile_id}>
                  {p.name}
                </option>
              ))}
            </select>
            <Button
              size="sm"
              variant="ghost"
              aria-expanded={fromPreset}
              onClick={() => setFromPreset((v) => !v)}
            >
              {t.datasets.targets.fromPreset}
            </Button>
          </span>
        </div>
        {fromPreset ? (
          <PresetRow
            onCreated={(pid) => {
              setFromPreset(false);
              setProfileId(pid);
              setVersion(null);
            }}
          />
        ) : null}
        <div className={s.row}>
          <label className={s.label} htmlFor={`${id}-version`}>
            {t.datasets.targets.version}
          </label>
          <select
            id={`${id}-version`}
            className={cx(u.select, s.control)}
            value={version === null ? "" : String(version)}
            disabled={!profileId}
            onChange={(e) => setVersion(e.target.value ? Number(e.target.value) : null)}
          >
            <option value="">
              {listItem
                ? t.datasets.targets.followResolved(listItem.current_version)
                : t.datasets.targets.follow}
            </option>
            {versionList.map((v) => (
              <option key={v.version} value={v.version}>
                {t.datasets.targets.pinned(v.version)}
              </option>
            ))}
          </select>
        </div>
        {paramsError ? (
          <div className={s.row} data-params-error="">
            <span className={s.fieldError}>{errorText(paramsError.error)}</span>
            <Button size="sm" variant="ghost" onClick={paramsError.retry}>
              {t.common.retry}
            </Button>
          </div>
        ) : null}
        <BindingsForm
          params={params ?? EMPTY_PARAMS}
          bindings={bindings}
          onChange={(b) => {
            setBindings(b);
            setErrorParam(null);
          }}
          errorParam={errorParam}
        />
        <ExportSpecFields spec={spec} onChange={setSpec} idPrefix={id} />
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}
