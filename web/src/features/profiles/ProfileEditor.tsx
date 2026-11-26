// profile 编辑器（S4，plan §4.3 / §4.4）：分区表单（参数、准入、删除规则、插入规则、渲染、版本历史，沿用设置弹窗）。
// 本地状态是一份完整的配置，保存时整体提交为新版本（expected_version 为编辑所基于的版本）：
// - 409 revision_conflict：保留本地修改，提示「载入最新」或「基于最新保存」；
// - 400 details.pointer：定位到出错的分区与字段；
// - profiles.changed：没有本地修改时直接换成新版本，有本地修改时只提示有新版本（编辑中的配置不被覆盖）。
// 右侧可以打开预览（选择一个数据集），用编辑中尚未保存的配置。
import { ArrowLeft } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  type BlockerFunction,
  Link,
  useBlocker,
  useNavigate,
  useParams,
  useSearchParams,
} from "react-router";
import { ApiRequestError } from "../../api/client";
import {
  conflictVersion,
  errorPointer,
  useDataset,
  useDatasets,
  useDeleteProfile,
  useProfile,
  useProfileVersion,
  useProfileVersions,
  useRenameProfile,
  useSaveProfileVersion,
} from "../../api/datasets";
import { errorText } from "../../api/errorText";
import type { Bindings, ProfileConfig } from "../../api/types";
import { ConfirmDialog, Dialog } from "../../components/Dialog";
import p from "../../components/page.module.css";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { cleanBindings } from "../../lib/bindings";
import { formatDateTime } from "../../lib/format";
import {
  type ConfigProblemKind,
  configProblems,
  type EditorSection,
  pointerSection,
  sameConfig,
} from "../../lib/profileEdit";
import { BindingsForm } from "../datasets/BindingsForm";
import s from "../datasets/datasets.module.css";
import { PreviewView } from "../datasets/PreviewView";
import {
  AdmissionSection,
  EditorContext,
  hasProblemWithin,
  ParamsSection,
  RenderSection,
  RulesSection,
} from "./sections";

type Section = EditorSection | "versions";
const SECTIONS: readonly Section[] = [
  "params",
  "admission",
  "delete",
  "insert",
  "render",
  "versions",
];

function SectionBody({
  section,
  config,
  onChange,
}: {
  section: EditorSection;
  config: ProfileConfig;
  onChange: (c: ProfileConfig) => void;
}) {
  switch (section) {
    case "params":
      return <ParamsSection config={config} onChange={onChange} />;
    case "admission":
      return <AdmissionSection config={config} onChange={onChange} />;
    case "delete":
      return <RulesSection config={config} onChange={onChange} section="delete" />;
    case "insert":
      return <RulesSection config={config} onChange={onChange} section="insert" />;
    case "render":
      return <RenderSection config={config} onChange={onChange} />;
  }
}

/** 版本历史（只读查看） */
function Versions({ profileId, current }: { profileId: string; current: number }) {
  const versions = useProfileVersions(profileId);
  const items = useMemo(
    () => versions.data?.pages.flatMap((pg) => pg.items) ?? [],
    [versions.data],
  );
  const [viewing, setViewing] = useState<number | null>(null);
  const version = useProfileVersion(profileId, viewing);
  const noop = () => {};
  return (
    <div className={s.stack}>
      <ul className={s.rules} aria-label={t.profiles.versions.title}>
        {items.map((v) => (
          <li key={v.version} className={cx(s.ruleHead)} data-version={v.version}>
            <span className={s.mono}>{t.profiles.version(v.version)}</span>
            {v.version === current ? (
              <span className={cx(s.badge, s.badgeGood)}>{t.profiles.versions.current}</span>
            ) : null}
            <span className={p.muted}>{formatDateTime(v.created_at)}</span>
            <span className={cx(s.mono, p.muted)}>{v.config_hash.slice(0, 12)}</span>
            <span className={p.spacer} />
            <Button
              size="sm"
              variant={viewing === v.version ? "primary" : "ghost"}
              onClick={() => setViewing(viewing === v.version ? null : v.version)}
            >
              {t.profiles.versions.view(v.version)}
            </Button>
          </li>
        ))}
      </ul>
      {viewing !== null && version.data ? (
        <EditorContext.Provider value={{ problems: new Map(), readOnly: true }}>
          <div className={s.stack} data-version-view={viewing}>
            {(["params", "admission", "delete", "insert", "render"] as const).map((sec) => (
              <section key={sec} className={s.card} aria-label={t.profiles.sections[sec]}>
                <h3 className={s.cardTitle}>{t.profiles.sections[sec]}</h3>
                <SectionBody section={sec} config={version.data.config} onChange={noop} />
              </section>
            ))}
          </div>
        </EditorContext.Provider>
      ) : null}
    </div>
  );
}

function RenameDialog({ id, name, onClose }: { id: string; name: string; onClose: () => void }) {
  const rename = useRenameProfile();
  const [value, setValue] = useState(name);
  const save = () => {
    if (!value.trim() || rename.isPending) return;
    rename.mutate(
      { id, name: value.trim() },
      { onSuccess: onClose, onError: (e) => showToast({ kind: "error", title: errorText(e) }) },
    );
  };
  return (
    <Dialog
      open
      title={t.profiles.rename}
      onClose={onClose}
      style={{ width: 420 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" disabled={!value.trim() || rename.isPending} onClick={save}>
            {t.datasets.save}
          </Button>
        </>
      }
    >
      <form
        className={s.form}
        onSubmit={(e) => {
          e.preventDefault();
          save();
        }}
      >
        <label className={s.row}>
          <span className={s.label}>{t.profiles.name}</span>
          <input
            className={cx(u.input, s.control)}
            value={value}
            maxLength={120}
            onChange={(e) => setValue(e.target.value)}
          />
        </label>
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}

/** 预览侧栏：选择数据集，绑定编辑中配置的参数 */
function PreviewPanel({ config, profileId }: { config: ProfileConfig; profileId: string }) {
  const datasets = useDatasets(["active"]);
  const list = useMemo(() => datasets.data?.pages.flatMap((pg) => pg.items) ?? [], [datasets.data]);
  const [datasetId, setDatasetId] = useState("");
  const [bindings, setBindings] = useState<Bindings>({});
  const ds = list.find((d) => d.dataset_id === datasetId) ?? list[0];
  // 换数据集时，绑定预填为该数据集中使用这个 profile 的第一个目标的绑定（没有时清空）
  const detail = useDataset(ds?.dataset_id ?? null);
  const prefillFrom = useRef<string | null>(null);
  useEffect(() => {
    const d = detail.data;
    if (!d || prefillFrom.current === d.dataset_id) return;
    prefillFrom.current = d.dataset_id;
    const target = d.targets.find((tg) => tg.profile.profile_id === profileId);
    setBindings(target ? target.bindings : {});
  }, [detail.data, profileId]);
  const source = useMemo(
    () => ({ kind: "profile" as const, config, bindings: cleanBindings(config.params, bindings) }),
    [config, bindings],
  );
  return (
    <aside className={s.editorPreview} aria-label={t.datasetPreview.title}>
      <div className={p.section}>
        <div className={s.form}>
          <label className={s.row}>
            <span className={s.label}>{t.datasetPreview.dataset}</span>
            <select
              className={cx(u.select, s.control)}
              value={ds?.dataset_id ?? ""}
              onChange={(e) => setDatasetId(e.target.value)}
            >
              {list.map((d) => (
                <option key={d.dataset_id} value={d.dataset_id}>
                  {d.name}
                </option>
              ))}
            </select>
            {datasets.hasNextPage ? (
              <Button
                size="sm"
                variant="ghost"
                disabled={datasets.isFetchingNextPage}
                onClick={() => void datasets.fetchNextPage()}
              >
                {t.common.loadMore}
              </Button>
            ) : null}
          </label>
          <BindingsForm params={config.params} bindings={bindings} onChange={setBindings} />
        </div>
      </div>
      {ds ? (
        <PreviewView datasetId={ds.dataset_id} source={source} compact />
      ) : datasets.isSuccess ? (
        <div className={p.empty}>{t.datasetPreview.noDataset}</div>
      ) : null}
    </aside>
  );
}

export function ProfileEditor() {
  const { profileId = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const raw = params.get("section");
  const section: Section = (SECTIONS as readonly string[]).includes(raw ?? "")
    ? (raw as Section)
    : "params";
  const profile = useProfile(profileId);
  const save = useSaveProfileVersion();
  const remove = useDeleteProfile();
  const navigate = useNavigate();
  const [base, setBase] = useState<{ version: number; config: ProfileConfig } | null>(null);
  const [draft, setDraft] = useState<ProfileConfig | null>(null);
  const [conflict, setConflict] = useState<number | null>(null);
  const [serverPointer, setServerPointer] = useState<string | null>(null);
  const [previewOpen, setPreviewOpen] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const pr = profile.data;
  const dirty = draft !== null && base !== null && !sameConfig(draft, base.config);

  // 第一次载入；之后服务端有更新的版本时，没有本地修改就直接换成新版本，有修改时只提示。
  // 本地修改状态变化时也重新判断（评审 #8：409 之后「放弃修改」应当换成服务端的当前版本，而不是停在旧版本）
  // biome-ignore lint/correctness/useExhaustiveDependencies: 只在服务端的 profile 或本地修改状态变化时判断
  useEffect(() => {
    if (!pr) return;
    if (!base || !draft) {
      setBase({ version: pr.current_version, config: pr.config });
      setDraft(pr.config);
      return;
    }
    if (pr.current_version > base.version && !dirty) {
      setBase({ version: pr.current_version, config: pr.config });
      setDraft(pr.config);
      setConflict(null);
      setServerPointer(null);
    }
  }, [pr, dirty]);

  // 有未保存的修改时离开编辑器（应用内的跳转与关闭 / 刷新页面）先询问（与标注草稿相同，评审 E）
  const leaving = useRef(false);
  const shouldBlock = useCallback<BlockerFunction>(
    ({ currentLocation, nextLocation }) =>
      dirty && !leaving.current && nextLocation.pathname !== currentLocation.pathname,
    [dirty],
  );
  const blocker = useBlocker(shouldBlock);
  // 保存成功之后才离开：读当前的 blocker（保存期间若已取消，旧的 proceed 不能再用，评审 N4）
  const blockerRef = useRef(blocker);
  useEffect(() => {
    blockerRef.current = blocker;
  }, [blocker]);
  useEffect(() => {
    if (!dirty) return;
    const onUnload = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", onUnload);
    return () => window.removeEventListener("beforeunload", onUnload);
  }, [dirty]);

  const newer = pr && base && pr.current_version > base.version ? pr.current_version : conflict;

  const problems = useMemo(() => {
    const m = new Map<string, ConfigProblemKind | "server">();
    if (draft)
      for (const pb of configProblems(draft)) if (!m.has(pb.pointer)) m.set(pb.pointer, pb.kind);
    if (serverPointer && !m.has(serverPointer)) m.set(serverPointer, "server");
    return m;
  }, [draft, serverPointer]);

  const setSection = (sec: Section) => {
    const next = new URLSearchParams(params);
    if (sec === "params") next.delete("section");
    else next.set("section", sec);
    setParams(next, { replace: true });
  };

  const change = (c: ProfileConfig) => {
    setDraft(c);
    setServerPointer(null);
  };

  const doSave = (expected: number, after?: () => void) => {
    if (!draft) return;
    setServerPointer(null);
    save.mutate(
      { id: profileId, config: draft, expectedVersion: expected },
      {
        onSuccess: ({ profile: saved, created }) => {
          setBase({ version: saved.current_version, config: saved.config });
          setDraft(saved.config);
          setConflict(null);
          after?.();
          showToast({
            kind: "success",
            title: created
              ? t.profiles.saved(saved.current_version)
              : t.profiles.unchanged(saved.current_version),
          });
        },
        onError: (e) => {
          if (blockerRef.current.state === "blocked") blockerRef.current.reset();
          const cur = conflictVersion(e);
          if (cur !== null) {
            setConflict(cur);
            void profile.refetch();
            return;
          }
          const ptr = errorPointer(e);
          if (ptr) {
            setServerPointer(ptr);
            const sec = pointerSection(ptr);
            if (sec) setSection(sec);
          }
          showToast({ kind: "error", title: errorText(e) });
        },
      },
    );
  };

  const loadLatest = async () => {
    const res = await profile.refetch();
    const latest = res.data;
    if (!latest) return;
    setBase({ version: latest.current_version, config: latest.config });
    setDraft(latest.config);
    setConflict(null);
    setServerPointer(null);
  };

  const canSave =
    draft !== null && base !== null && dirty && problems.size === 0 && !save.isPending;

  return (
    <div className={p.page}>
      <header className={p.header}>
        <Link to="/profiles" aria-label={t.profiles.title}>
          <ArrowLeft aria-hidden="true" width={16} height={16} />
        </Link>
        <h1 className={p.title}>{pr?.name ?? ""}</h1>
        {base ? <span className={s.mono}>{t.profiles.version(base.version)}</span> : null}
        {dirty ? <span className={cx(s.badge, s.badgeWarn)}>{t.profiles.dirty}</span> : null}
        <span className={p.spacer} />
        <Button
          size="sm"
          variant={previewOpen ? "primary" : "default"}
          aria-pressed={previewOpen}
          onClick={() => setPreviewOpen((v) => !v)}
        >
          {t.profiles.previewToggle}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={!dirty}
          onClick={() => base && change(base.config)}
        >
          {t.profiles.revert}
        </Button>
        <Button
          size="sm"
          variant="primary"
          disabled={!canSave}
          onClick={() => base && doSave(base.version)}
        >
          {t.profiles.save}
        </Button>
        <Button size="sm" variant="ghost" onClick={() => setRenaming(true)} disabled={!pr}>
          {t.profiles.rename}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          danger
          onClick={() => setConfirmDelete(true)}
          disabled={!pr}
        >
          {t.profiles.delete}
        </Button>
      </header>
      {newer !== null && dirty ? (
        <div className={s.banner} role="status">
          <span>{conflict !== null ? t.profiles.conflict(newer) : t.profiles.newer(newer)}</span>
          <Button size="sm" onClick={() => void loadLatest()}>
            {t.profiles.loadLatest}
          </Button>
          <Button size="sm" variant="ghost" disabled={!canSave} onClick={() => doSave(newer)}>
            {t.profiles.saveAnyway}
          </Button>
        </div>
      ) : null}
      {profile.isError ? <div className={p.empty}>{errorText(profile.error)}</div> : null}
      {draft && pr ? (
        <EditorContext.Provider value={{ problems, readOnly: false }}>
          <div className={s.editor}>
            <nav className={s.editorNav} aria-label={t.profiles.title}>
              {SECTIONS.map((sec) => (
                <button
                  key={sec}
                  type="button"
                  className={cx(p.sideItem, sec === section && p.sideActive)}
                  aria-current={sec === section ? "true" : undefined}
                  onClick={() => setSection(sec)}
                >
                  {t.profiles.sections[sec]}
                  {sec !== "versions" && hasProblemWithin(problems, `/${sec}`) ? (
                    <span className={s.navDot} aria-hidden="true" />
                  ) : null}
                </button>
              ))}
            </nav>
            <section className={s.editorMain} aria-label={t.profiles.sections[section]}>
              {section === "versions" ? (
                <Versions profileId={profileId} current={pr.current_version} />
              ) : (
                <SectionBody section={section} config={draft} onChange={change} />
              )}
            </section>
            {previewOpen ? <PreviewPanel config={draft} profileId={profileId} /> : null}
          </div>
        </EditorContext.Provider>
      ) : null}
      {renaming && pr ? (
        <RenameDialog id={pr.profile_id} name={pr.name} onClose={() => setRenaming(false)} />
      ) : null}
      <ConfirmDialog
        open={confirmDelete}
        title={t.profiles.delete}
        message={pr ? t.profiles.deleteConfirm(pr.name) : null}
        confirmLabel={t.profiles.delete}
        danger
        busy={remove.isPending}
        onClose={() => {
          if (!remove.isPending) setConfirmDelete(false);
        }}
        onConfirm={() => {
          // 对话框保留到请求结束（不能重复删除）；删除之后先离开，不再拉取已删除的 profile
          if (remove.isPending) return;
          remove.mutate(profileId, {
            onSuccess: () => {
              leaving.current = true;
              navigate("/profiles");
            },
            onSettled: () => setConfirmDelete(false),
            onError: (e) =>
              showToast({
                kind: "error",
                title:
                  e instanceof ApiRequestError && e.code === "conflict"
                    ? t.profiles.referenced
                    : errorText(e),
              }),
          });
        }}
      />
      <Dialog
        open={blocker.state === "blocked"}
        title={t.review.leaveTitle}
        onClose={() => {
          if (!save.isPending) blocker.reset?.();
        }}
        style={{ width: 460 }}
        footer={
          <>
            {/* 保存进行中不能取消或丢弃：保存的结果决定是否离开 */}
            <Button disabled={save.isPending} onClick={() => blocker.reset?.()}>
              {t.common.cancel}
            </Button>
            <Button danger disabled={save.isPending} onClick={() => blocker.proceed?.()}>
              {t.review.discard}
            </Button>
            <Button
              variant="primary"
              disabled={!canSave}
              onClick={() =>
                base &&
                doSave(base.version, () => {
                  const live = blockerRef.current;
                  if (live.state === "blocked") live.proceed();
                })
              }
            >
              {t.profiles.save}
            </Button>
          </>
        }
      >
        {pr ? t.profiles.deleteConfirm(pr.name) : null}
      </Dialog>
    </div>
  );
}
