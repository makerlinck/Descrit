// 设置 · LLM 提示词：左侧按用途分组列出预设（内置在前，带锁），右侧为所选预设的正文编辑、只读的输出约定、操作与版本历史。
// - 正文是本地的草稿：只在用户编辑（或「以此版为基础编辑」）时产生，prompts.changed 刷新列表与详情时不被覆盖；
// - 「保存为新版本」只在草稿与最新版本不同时可用；服务端认为相同（200）时提示没有产生新版本；
// - 内置预设只读，只能另存为新预设（「从内置预设开始」即以它的正文新建）；
// - 有未保存的修改时，切换预设、离开分区或关闭设置先确认（uiStore 的 setSettingsGuard）。
import { useQueryClient } from "@tanstack/react-query";
import { Copy, FilePlus2, Lock, Pencil, Save, Trash2 } from "lucide-react";
import { type ReactNode, useEffect, useId, useMemo, useRef, useState } from "react";
import { ApiRequestError } from "../../api/client";
import { errorText } from "../../api/errorText";
import {
  createPromptPreset,
  deletePromptPreset,
  renamePromptPreset,
  savePromptVersion,
  usePromptPreset,
  usePromptPresets,
  usePromptPurposes,
} from "../../api/prompts";
import type { PromptPreset, PromptPresetSummary, PromptVersion } from "../../api/types";
import { CopyButton } from "../../components/CopyButton";
import { ConfirmDialog, Dialog } from "../../components/Dialog";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatDateTime } from "../../lib/format";
import {
  codePointLength,
  DESCRIPTION_BUILTIN,
  normalizePresetName,
  normalizePromptBody,
  PROMPT_BODY_MAX,
  promptBodyProblem,
  shortSha,
} from "../../lib/prompts";
import { ui, useUi } from "../../shell/uiStore";
import ps from "./Prompts.module.css";
import { SettingsHeader } from "./SettingsHeader";

/** 编辑中的正文与它所基于的版本 */
interface Draft {
  presetId: string;
  body: string;
  base: number;
}

export function PromptsSection({ titleId }: { titleId: string }) {
  const qc = useQueryClient();
  const purposes = usePromptPurposes();
  const presets = usePromptPresets();
  const [selected, setSelected] = useState<string>(
    () => ui.get().settingsFocus ?? DESCRIPTION_BUILTIN,
  );
  const [draft, setDraft] = useState<Draft | null>(null);
  /** 确认放弃修改之后要做的事 */
  const [pending, setPending] = useState<(() => void) | null>(null);
  const [dialog, setDialog] = useState<"saveAs" | "rename" | "delete" | null>(null);
  const [busy, setBusy] = useState(false);
  const [bodyError, setBodyError] = useState<string | null>(null);
  const [viewing, setViewing] = useState<number | null>(null);
  const area = useRef<HTMLTextAreaElement>(null);
  const ids = useId();

  const list = presets.data;
  // 定位的预设不在列表中（已被删除）：回到内置预设
  useEffect(() => {
    if (list && !list.some((p) => p.preset_id === selected) && draft?.presetId !== selected) {
      setSelected(DESCRIPTION_BUILTIN);
    }
  }, [list, selected, draft]);

  const detail = usePromptPreset(selected);
  const preset = detail.data?.preset_id === selected ? detail.data : undefined;
  const summary = list?.find((p) => p.preset_id === selected);
  /** 预设在别处被删除（列表中已没有，或详情 404）：只能另存为新预设 */
  const gone =
    (list !== undefined && summary === undefined && preset !== undefined) ||
    (detail.error instanceof ApiRequestError && detail.error.status === 404);
  const latest: PromptVersion | undefined = preset?.versions[0];
  const mine = draft !== null && draft.presetId === selected ? draft : null;
  const text = mine?.body ?? latest?.body ?? "";
  const dirty =
    mine !== null && latest !== undefined && normalizePromptBody(mine.body) !== latest.body;
  const problem = mine ? promptBodyProblem(mine.body) : null;
  const count = codePointLength(normalizePromptBody(text));
  const purposeInfo = purposes.data?.find(
    (x) => x.purpose === (preset?.purpose ?? summary?.purpose),
  );

  /** 有未保存的修改时先确认，再执行 */
  const guarded = (action: () => void) => {
    if (dirty) setPending(() => action);
    else action();
  };

  // 离开分区或关闭设置之前：有未保存的修改时拦下并确认
  useEffect(() => {
    if (!dirty) return;
    return ui.setSettingsGuard((proceed) => {
      setPending(() => proceed);
      return true;
    });
  }, [dirty]);
  useEffect(() => {
    if (!dirty) return;
    const onUnload = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      // 旧的浏览器只认 returnValue
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", onUnload);
    return () => window.removeEventListener("beforeunload", onUnload);
  }, [dirty]);

  const select = (id: string) => {
    if (id === selected) return;
    guarded(() => {
      setDraft(null);
      setBodyError(null);
      setViewing(null);
      setSelected(id);
    });
  };

  // 设置已打开时再次定位到某个预设（例如从标注弹窗的「管理」进入）
  const focus = useUi((st) => st.settingsFocus);
  const [seenFocus, setSeenFocus] = useState(focus);
  if (focus !== seenFocus) {
    setSeenFocus(focus);
    if (focus) select(focus);
  }

  const editFrom = (v: PromptVersion) => {
    guarded(() => {
      setDraft({ presetId: selected, body: v.body, base: v.version });
      setBodyError(null);
      setViewing(null);
      area.current?.focus();
    });
  };

  const saveVersion = async () => {
    if (!preset || !mine || !dirty || problem || busy) return;
    const sent = mine.body;
    setBusy(true);
    try {
      const r = await savePromptVersion(qc, preset.preset_id, sent);
      const v = r.preset.versions[0]?.version ?? 1;
      // 保存期间又输入了的话保留，之后的修改基于刚保存的版本
      setDraft((d) =>
        d && d.presetId === preset.preset_id && d.body !== sent ? { ...d, base: v } : null,
      );
      setBodyError(null);
      showToast(
        r.created
          ? { kind: "success", title: t.prompts.savedVersion(v) }
          : { kind: "info", title: t.prompts.unchanged },
      );
    } catch (e) {
      const why = bodyRejectedText(e, sent);
      if (why) setBodyError(why);
      else showToast({ kind: "error", title: errorText(e) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <SettingsHeader titleId={titleId} title={t.settings.sections.prompts} />
      <div className={ps.layout}>
        <nav className={ps.list} aria-label={t.prompts.listLabel}>
          {(purposes.data ?? []).map((pu) => {
            const items = (list ?? []).filter((p) => p.purpose === pu.purpose);
            return (
              <div key={pu.purpose} className={ps.group}>
                <h4 className={ps.groupTitle} id={`${ids}-${pu.purpose}`}>
                  {t.prompts.purpose[pu.purpose]}
                </h4>
                <ul className={ps.items} aria-labelledby={`${ids}-${pu.purpose}`}>
                  {items.map((p) => (
                    <li key={p.preset_id}>
                      <PresetItem
                        preset={p}
                        current={p.preset_id === selected}
                        dirty={dirty && p.preset_id === selected}
                        onSelect={() => select(p.preset_id)}
                      />
                    </li>
                  ))}
                </ul>
              </div>
            );
          })}
        </nav>
        <div className={ps.editor}>
          {preset && latest ? (
            <>
              <div className={ps.head}>
                <h4 className={ps.name}>
                  {preset.builtin ? (
                    <Lock className={ps.lock} role="img" aria-label={t.prompts.builtinReadonly} />
                  ) : null}
                  {preset.name}
                </h4>
                <span className={ps.meta}>
                  {t.prompts.version(latest.version)}
                  {latest.created_at ? ` · ${formatDateTime(latest.created_at)}` : ""}
                  {` · ${shortSha(latest.sha256)}`}
                </span>
                {dirty ? <span className={ps.badgeWarn}>{t.prompts.dirty}</span> : null}
                {mine && mine.base !== latest.version ? (
                  <span className={ps.meta}>{t.prompts.basedOn(mine.base)}</span>
                ) : null}
                {mine && mine.base < latest.version && dirty ? (
                  <span className={ps.badgeWarn}>{t.prompts.newer(latest.version)}</span>
                ) : null}
              </div>
              {gone ? (
                <div className={ps.alert} role="alert">
                  {t.prompts.gone}
                </div>
              ) : null}
              <div className={ps.field}>
                <div className={ps.fieldHead}>
                  <label className={ps.label} htmlFor={`${ids}-body`}>
                    {t.prompts.body}
                  </label>
                  <span
                    id={`${ids}-count`}
                    className={cx(ps.count, count > PROMPT_BODY_MAX && ps.countOver)}
                  >
                    {t.prompts.count(count, PROMPT_BODY_MAX)}
                  </span>
                </div>
                <textarea
                  ref={area}
                  id={`${ids}-body`}
                  className={cx(u.input, ps.body)}
                  value={text}
                  readOnly={preset.builtin}
                  spellCheck={false}
                  aria-describedby={`${ids}-count${bodyError || problem ? ` ${ids}-error` : ""}`}
                  aria-invalid={bodyError || problem ? true : undefined}
                  onChange={(e) => {
                    setBodyError(null);
                    setDraft({
                      presetId: preset.preset_id,
                      body: e.target.value,
                      base: mine?.base ?? latest.version,
                    });
                  }}
                />
                {bodyError || (dirty && problem) ? (
                  <span id={`${ids}-error`} className={ps.error} role="alert">
                    {bodyError ?? (problem ? t.prompts.bodyProblem[problem] : "")}
                  </span>
                ) : null}
              </div>
              <fieldset className={ps.contract}>
                <legend className={ps.label}>{t.prompts.outputContract}</legend>
                <pre className={ps.contractText} data-contract>
                  {purposeInfo?.output_contract ?? ""}
                </pre>
              </fieldset>
              <div className={ps.actions}>
                <Button
                  variant="primary"
                  icon={<Save />}
                  disabled={preset.builtin || gone || !dirty || problem !== null || busy}
                  onClick={() => void saveVersion()}
                >
                  {t.prompts.saveVersion}
                </Button>
                <Button
                  icon={<FilePlus2 />}
                  disabled={promptBodyProblem(text) !== null || busy}
                  onClick={() => setDialog("saveAs")}
                >
                  {t.prompts.saveAs}
                </Button>
                <span className={ps.spacer} />
                <Button
                  icon={<Pencil />}
                  disabled={preset.builtin || gone || busy}
                  onClick={() => setDialog("rename")}
                >
                  {t.prompts.rename}
                </Button>
                <Button
                  variant="ghost"
                  danger
                  icon={<Trash2 />}
                  disabled={preset.builtin || gone || busy}
                  onClick={() => setDialog("delete")}
                >
                  {t.prompts.delete}
                </Button>
              </div>
              <Versions
                preset={preset}
                viewing={viewing}
                onView={setViewing}
                onEditFrom={editFrom}
              />
            </>
          ) : detail.isPending ? (
            <div className={ps.loading} aria-busy="true" />
          ) : null}
        </div>
      </div>
      {preset && dialog === "saveAs" ? (
        <NameDialog
          title={t.prompts.saveAs}
          confirmLabel={t.prompts.create}
          initial={t.prompts.copyName(preset.name)}
          body={text}
          onClose={() => setDialog(null)}
          onSubmit={async (name) => {
            const created = await createPromptPreset(qc, {
              purpose: preset.purpose,
              name,
              body: text,
            });
            setDialog(null);
            setDraft(null);
            setBodyError(null);
            setViewing(null);
            setSelected(created.preset_id);
            showToast({ kind: "success", title: t.prompts.created(created.name) });
          }}
        />
      ) : null}
      {preset && dialog === "rename" ? (
        <NameDialog
          title={t.prompts.rename}
          confirmLabel={t.prompts.rename}
          initial={preset.name}
          onClose={() => setDialog(null)}
          onSubmit={async (name) => {
            const p = await renamePromptPreset(qc, preset.preset_id, name);
            setDialog(null);
            showToast({ kind: "success", title: t.prompts.renamed(p.name) });
          }}
        />
      ) : null}
      {preset ? (
        <ConfirmDialog
          open={dialog === "delete"}
          title={t.prompts.deleteTitle}
          message={t.prompts.deleteMessage(preset.name, preset.versions.length)}
          confirmLabel={t.prompts.delete}
          danger
          busy={busy}
          onClose={() => setDialog(null)}
          onConfirm={() => {
            setBusy(true);
            deletePromptPreset(qc, preset.preset_id)
              .then(() => {
                setDialog(null);
                setDraft(null);
                setViewing(null);
                setSelected(DESCRIPTION_BUILTIN);
                showToast({ kind: "success", title: t.prompts.deletedToast(preset.name) });
              })
              .catch((e: unknown) => showToast({ kind: "error", title: errorText(e) }))
              .finally(() => setBusy(false));
          }}
        />
      ) : null}
      <ConfirmDialog
        open={pending !== null}
        title={t.prompts.discardTitle}
        message={preset ? `${preset.name} · ${t.prompts.dirty}` : t.prompts.dirty}
        confirmLabel={t.prompts.discard}
        danger
        onClose={() => setPending(null)}
        onConfirm={() => {
          const next = pending;
          setPending(null);
          setDraft(null);
          setBodyError(null);
          next?.();
        }}
      />
    </>
  );
}

function PresetItem({
  preset,
  current,
  dirty,
  onSelect,
}: {
  preset: PromptPresetSummary;
  current: boolean;
  dirty: boolean;
  onSelect: () => void;
}) {
  return (
    <button
      type="button"
      className={cx(ps.item, current && ps.itemActive)}
      aria-current={current ? "true" : undefined}
      data-preset={preset.preset_id}
      onClick={onSelect}
    >
      {preset.builtin ? (
        <Lock className={ps.itemLock} role="img" aria-label={t.prompts.builtinReadonly} />
      ) : null}
      <span className={ps.itemName}>{preset.name}</span>
      {dirty ? <span className={ps.itemDirty} title={t.prompts.dirty} aria-hidden="true" /> : null}
      <span className={ps.itemMeta}>{t.prompts.version(preset.latest.version)}</span>
    </button>
  );
}

/** 版本历史：版本号、时间、哈希前 8 位；点开查看正文，可以以它为基础编辑 */
function Versions({
  preset,
  viewing,
  onView,
  onEditFrom,
}: {
  preset: PromptPreset;
  viewing: number | null;
  onView: (v: number | null) => void;
  onEditFrom: (v: PromptVersion) => void;
}) {
  const ids = useId();
  return (
    <section className={ps.versions} aria-labelledby={`${ids}-title`}>
      <h5 id={`${ids}-title`} className={ps.versionsTitle}>
        {t.prompts.versions}
      </h5>
      <ul className={ps.versionList}>
        {preset.versions.map((v, i) => {
          const open = viewing === v.version;
          return (
            <li key={v.version} className={ps.version} data-version={v.version}>
              <button
                type="button"
                className={cx(ps.versionRow, open && ps.versionRowOpen)}
                aria-expanded={open}
                aria-label={t.prompts.viewVersion(v.version)}
                onClick={() => onView(open ? null : v.version)}
              >
                <span className={ps.versionNum}>{t.prompts.version(v.version)}</span>
                {i === 0 ? <span className={ps.badge}>{t.prompts.latest}</span> : null}
                <span className={ps.versionTime}>
                  {v.created_at ? formatDateTime(v.created_at) : t.common.none}
                </span>
                <span className={ps.versionSha}>{shortSha(v.sha256)}</span>
              </button>
              {open ? (
                <div className={ps.versionBody}>
                  <pre className={ps.versionText}>{v.body}</pre>
                  <div className={ps.versionActions}>
                    <CopyButton text={v.body} />
                    {preset.builtin ? null : (
                      <Button size="sm" icon={<Copy />} onClick={() => onEditFrom(v)}>
                        {t.prompts.editFrom}
                      </Button>
                    )}
                  </div>
                </div>
              ) : null}
            </li>
          );
        })}
      </ul>
    </section>
  );
}

/** 新预设的名称或改名：409 为名称已存在，400 为名称无效；其它错误显示错误码的文案 */
function NameDialog({
  title,
  confirmLabel,
  initial,
  body,
  onClose,
  onSubmit,
}: {
  title: string;
  confirmLabel: string;
  initial: string;
  /** 另存为新预设时一起提交的正文（用于说明正文被拒绝的原因） */
  body?: string;
  onClose: () => void;
  onSubmit: (name: string) => Promise<void>;
}) {
  const id = useId();
  const [value, setValue] = useState(initial);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const name = useMemo(() => normalizePresetName(value), [value]);
  const submit = async () => {
    if (busy) return;
    if (name === null) {
      setError(t.prompts.nameInvalid);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onSubmit(name);
    } catch (e) {
      setError(nameErrorText(e, body));
      setBusy(false);
    }
  };
  const footer: ReactNode = (
    <>
      <Button onClick={onClose}>{t.common.cancel}</Button>
      <Button variant="primary" disabled={busy || name === null} onClick={() => void submit()}>
        {confirmLabel}
      </Button>
    </>
  );
  return (
    <Dialog open onClose={onClose} title={title} style={{ width: 420 }} footer={footer}>
      <div className={ps.nameField}>
        <label className={ps.label} htmlFor={id}>
          {t.prompts.name}
        </label>
        <input
          id={id}
          className={u.input}
          value={value}
          maxLength={200}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? `${id}-error` : undefined}
          onChange={(e) => {
            setValue(e.target.value);
            setError(null);
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.nativeEvent.isComposing) {
              e.preventDefault();
              void submit();
            }
          }}
        />
        {error ? (
          <span id={`${id}-error`} className={ps.error} role="alert">
            {error}
          </span>
        ) : null}
      </div>
    </Dialog>
  );
}

/**
 * 正文被服务端拒绝（400，details.path 为 body）的说明：本地能判断出原因时用它的文案，
 * 否则显示服务端的消息；不是正文的问题时为 null
 */
function bodyRejectedText(e: unknown, body: string): string | null {
  if (!(e instanceof ApiRequestError && e.status === 400 && e.details?.path === "body")) {
    return null;
  }
  const p = promptBodyProblem(body);
  return p ? t.prompts.bodyProblem[p] : t.prompts.bodyRejected(e.message);
}

function nameErrorText(e: unknown, body: string | undefined): string {
  if (e instanceof ApiRequestError) {
    if (e.code === "conflict") return t.prompts.nameTaken;
    if (e.status === 400 && e.details?.path === "name") return t.prompts.nameInvalid;
  }
  return (body === undefined ? null : bodyRejectedText(e, body)) ?? errorText(e);
}
