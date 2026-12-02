// 单图视图（docs/07 S2）：视图条（返回、标题、模式切换「查看 1」「标注 3」、状态与修订号）·
// 工具栏 + 画布 + 右侧面板（随模式切换）· 胶片条（J / K 切换）。
// 标注模式的修改是本地草稿（lib/draft）：切换模式时保留；切换图片或离开时有未保存修改则询问
// 「确认 / 存草稿 / 丢弃 / 取消」；409 revision_conflict 时保留草稿并显示冲突横幅。
import { useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  Expand,
  Eye,
  EyeOff,
  Hand,
  MousePointer2,
  Sparkles,
  SquareDashed,
  ZoomIn,
} from "lucide-react";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { type BlockerFunction, Link, useBlocker, useLocation, useNavigate } from "react-router";
import {
  annotationKeys,
  baselineQuery,
  prefetchAnnotation,
  useBaseline,
  useCommitBaseline,
  useProposals,
  useRevision,
} from "../../api/annotation";
import { ApiRequestError } from "../../api/client";
import { errorText } from "../../api/errorText";
import { useAsset } from "../../api/hooks";
import { useReviewBatch } from "../../api/review";
import type {
  AssetSummary,
  BaselineCommit,
  BaselineItem,
  BaselineReviewBatch,
  Proposal,
} from "../../api/types";
import { Dialog } from "../../components/Dialog";
import { showToast } from "../../components/toast";
import { Button, cx, Kbd, StateBadge } from "../../components/ui";
import { t } from "../../i18n/zh";
import { batchConfirmLabel } from "../../lib/batchLabel";
import type { Box } from "../../lib/bbox";
import { nextItemId } from "../../lib/bbox";
import {
  acceptAll,
  afterCommit,
  commitBody,
  createDraft,
  type Draft,
  draftStore,
  edit,
  isDirty,
  rebase,
  redo,
  syncWithServer,
  undo,
  useDraft,
  visibleEntries,
} from "../../lib/draft";
import { formatPercent, shortHash } from "../../lib/format";
import { isModalOpen, isTypingTarget } from "../../lib/keys";
import {
  getAdvanceAfterConfirm,
  lastViewerMode,
  rememberViewerMode,
  type ViewerMode,
} from "../../lib/reviewPrefs";
import { AnnotateDialog } from "../library/AnnotateDialog";
import { AnnotatePanel } from "./annotate/AnnotatePanel";
import { type AnnotateTool, BboxOverlay, type OverlayHandle } from "./annotate/BboxOverlay";
import type { TermInputHandle } from "./annotate/TermInput";
import { Canvas, fitScale, type ViewState } from "./Canvas";
import { Filmstrip } from "./Filmstrip";
import s from "./Viewer.module.css";
import { ViewPanel, type ViewPanelHandle } from "./ViewPanel";

const NO_PROPOSALS: readonly Proposal[] = [];
const FIT: ViewState = { scale: null, x: 0, y: 0 };

/** 按键是否属于控件本身（Enter、空格、Delete、方向键不作为快捷键） */
function isControl(target: HTMLElement | null, root: HTMLElement | null): boolean {
  if (!target || target === root || target === document.body) return false;
  return !!target.closest(
    'button,a[href],select,[role="option"],[role="radio"],[role="menuitem"],[role="tab"]',
  );
}

/**
 * 按方向找相邻的资源（at 为它在列表中的下标）。当前资源已离开列表时，优先它原来的邻居，
 * 否则取占了它原位置的资源。
 */
function neighbour(
  items: readonly AssetSummary[],
  index: number,
  left: { index: number; prev: string | null; next: string | null } | null,
  delta: number,
): { id: string | undefined; at: number } {
  if (index >= 0) return { id: items[index + delta]?.asset_id, at: index + delta };
  if (!left) return { id: undefined, at: -1 };
  const remembered = delta > 0 ? left.next : left.prev;
  const at = remembered ? items.findIndex((a) => a.asset_id === remembered) : -1;
  if (at >= 0) return { id: remembered ?? undefined, at };
  const fallback = delta > 0 ? left.index : left.index - 1;
  return { id: fallback >= 0 ? items[fallback]?.asset_id : undefined, at: fallback };
}

/** 单图视图之外的控件或区域（顶栏、导航、浮层与弹窗中的元素） */
function isOutsideControl(target: HTMLElement): boolean {
  return !!target.closest(
    'button,a[href],input,select,textarea,[contenteditable="true"],header,nav,[role="dialog"],[role="menu"]',
  );
}

function ToolButton({
  label,
  active,
  kbd,
  onClick,
  children,
}: {
  label: string;
  active?: boolean;
  kbd?: string;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      className={cx(s.tool, active && s.toolActive)}
      aria-pressed={active}
      aria-label={label}
      title={label}
      onClick={onClick}
    >
      {children}
      {kbd ? <Kbd>{kbd}</Kbd> : null}
    </button>
  );
}

export function Viewer({
  assetId,
  items,
  total,
  hasNextPage,
  fetchNextPage,
  queueLabel,
  onNavigate,
  onClose,
  onOpenCollection,
}: {
  assetId: string;
  items: readonly AssetSummary[];
  total: number;
  hasNextPage: boolean;
  fetchNextPage: () => void;
  queueLabel: string;
  onNavigate: (id: string) => void;
  onClose: () => void;
  onOpenCollection: (id: string) => void;
}) {
  const qc = useQueryClient();
  const detail = useAsset(assetId);
  const index = items.findIndex((a) => a.asset_id === assetId);
  // 当前资源在来源列表中的位置与前后的资源。列表刷新后它可能不再属于列表（例如按「有待审提议」
  // 筛选时确认了它），这时按记下的位置继续导航，胶片条的位置也照旧显示
  const lastPos = useRef<{
    assetId: string;
    index: number;
    prev: string | null;
    next: string | null;
  } | null>(null);
  if (index >= 0) {
    lastPos.current = {
      assetId,
      index,
      prev: items[index - 1]?.asset_id ?? null,
      next: items[index + 1]?.asset_id ?? null,
    };
  }
  const leftPos = index < 0 && lastPos.current?.assetId === assetId ? lastPos.current : null;
  const summary = index >= 0 ? items[index] : undefined;
  const asset = detail.data ?? summary;
  const baselineQ = useBaseline(assetId);
  const baseline = baselineQ.data;
  // 抽检上下文：抽中、尚无结论的成员按本地内容与入批修订是否相同预告「通过 / 修正后通过」
  const reviewBatch = baseline?.asset_id === assetId ? (baseline.review_batch ?? null) : null;
  const entryRevision = useRevision(
    assetId,
    reviewBatch?.sampled && reviewBatch.verdict === "pending" ? reviewBatch.entry_revision : null,
  );
  const proposalsQ = useProposals(assetId);
  const proposals = proposalsQ.data ?? NO_PROPOSALS;
  // 提议读到之前不能提交：否则本地的接受 / 拒绝与服务端的待审提议对不上。
  // 读取失败（没有可用的数据）时面板显示原因与重试，并允许提交：基准照常保存，不带拒绝，
  // 待审提议留在服务端以后再审。重新读取失败但有上次的数据时照常使用上次的数据。
  // 重试期间查询回到 pending（没有数据时），按「失败过且仍没有数据」判断，提示与提交在重试期间保持
  const proposalsFailed = proposalsQ.data === undefined && proposalsQ.errorUpdateCount > 0;
  const proposalsReady = proposalsQ.data !== undefined || proposalsFailed;
  const commit = useCommitBaseline();

  const [mode, setModeState] = useState<ViewerMode>(lastViewerMode);
  const [viewTool, setViewTool] = useState<"pan" | "zoom">("pan");
  const [tool, setTool] = useState<AnnotateTool>("select");
  const [layerHidden, setLayerHidden] = useState(false);
  const [view, setView] = useState<ViewState>(FIT);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [committing, setCommitting] = useState(false);
  const committingRef = useRef(false);
  /** 离开时的未保存提示：run 继续离开，cancel 取消（被拦下的路由跳转需要复位） */
  const [leave, setLeave] = useState<{ run: () => void; cancel?: () => void } | null>(null);
  const [annotating, setAnnotating] = useState(false);
  /** 片段链接指向的条目（悬停或聚焦链接时） */
  const [highlightId, setHighlightId] = useState<string | null>(null);
  const cancelLeave = useCallback(() => {
    // 复位被拦下的跳转不放进状态更新函数：更新函数应当没有副作用（严格模式下会执行两次）
    leave?.cancel?.();
    setLeave(null);
  }, [leave]);
  const canvasSize = useRef({ w: 800, h: 600 });
  const root = useRef<HTMLDivElement>(null);
  const overlay = useRef<OverlayHandle>(null);
  const termInput = useRef<TermInputHandle | null>(null);
  const viewPanel = useRef<ViewPanelHandle>(null);

  const stored = useDraft(assetId);
  const draft: Draft | undefined =
    stored ?? (baseline && baseline.asset_id === assetId ? createDraft(baseline) : undefined);

  const setMode = useCallback((m: ViewerMode) => {
    setModeState(m);
    rememberViewerMode(m);
  }, []);

  // 打开时把焦点移入单图视图（关闭时资源库把焦点还给网格）；在绘制之前，按键不会落到下面的网格上
  useLayoutEffect(() => {
    root.current?.focus({ preventScroll: true });
  }, []);

  // 换图时回到「适应窗口」，取消选中
  // biome-ignore lint/correctness/useExhaustiveDependencies: 只在切换资源时重置
  useEffect(() => {
    setView(FIT);
    setSelectedId(null);
  }, [assetId]);

  // 本地草稿：第一次读到基准时建立；之后服务端有更新的修订时同步
  useEffect(() => {
    if (!baseline || baseline.asset_id !== assetId) return;
    if (!draftStore.get(assetId)) {
      draftStore.set(createDraft(baseline));
      return;
    }
    if (committingRef.current) return;
    draftStore.update(assetId, (d) => syncWithServer(d, baseline));
  }, [baseline, assetId]);

  // 预取胶片条前后各一张的基准与提议
  const prev = neighbour(items, index, leftPos, -1).id;
  const next = neighbour(items, index, leftPos, 1).id;
  useEffect(() => {
    if (prev) prefetchAnnotation(qc, prev);
    if (next) prefetchAnnotation(qc, next);
  }, [qc, prev, next]);

  // ---------- 导航 ----------

  // J 越过已加载内容的末尾时：先加载下一页，到达后再前进（仍停留在原资源时）
  const pending = useRef<{ from: string; index: number } | null>(null);

  const goRaw = useCallback(
    (delta: number) => {
      // 从来不在已加载的列表中（例如通过链接打开）：没有前后，不跳到第一项
      if (index < 0 && !leftPos) return;
      const { id, at } = neighbour(items, index, leftPos, delta);
      if (at < 0) return;
      if (id) {
        pending.current = null;
        onNavigate(id);
      } else if (hasNextPage) {
        pending.current = { from: assetId, index: at };
      }
      if (at >= items.length - 5 && hasNextPage) fetchNextPage();
    },
    [index, items, assetId, onNavigate, hasNextPage, fetchNextPage, leftPos],
  );

  useEffect(() => {
    const p = pending.current;
    if (!p) return;
    if (p.from !== assetId) {
      pending.current = null;
      return;
    }
    const target = items[p.index];
    if (target) {
      pending.current = null;
      onNavigate(target.asset_id);
    } else if (!hasNextPage) {
      pending.current = null;
    }
  }, [items, hasNextPage, assetId, onNavigate]);

  /** 离开当前图片（J / K / Esc / 胶片条）：有未保存修改时先询问 */
  const guard = useCallback(
    (run: () => void) => {
      if (draftStore.isDirty(assetId)) {
        setLeave({ run });
        return;
      }
      draftStore.delete(assetId);
      run();
    },
    [assetId],
  );

  const go = useCallback((delta: number) => guard(() => goRaw(delta)), [guard, goRaw]);

  // 其它会卸下单图视图的跳转（所属集合、顶栏、导航、浏览器的后退）：有未保存修改时同样询问
  const shouldBlock = useCallback<BlockerFunction>(
    ({ nextLocation }) =>
      draftStore.isDirty(assetId) &&
      new URLSearchParams(nextLocation.search).get("asset") !== assetId,
    [assetId],
  );
  const blocker = useBlocker(shouldBlock);
  useEffect(() => {
    if (blocker.state !== "blocked") return;
    setLeave({ run: () => blocker.proceed(), cancel: () => blocker.reset() });
  }, [blocker]);

  // 关闭或刷新页面：有未保存修改时由浏览器询问
  useEffect(() => {
    const onUnload = (e: BeforeUnloadEvent) => {
      if (!draftStore.anyDirty()) return;
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", onUnload);
    return () => window.removeEventListener("beforeunload", onUnload);
  }, []);

  // ---------- 提交 ----------

  const send = useCallback(
    async (body: BaselineCommit, opts: { advance: boolean; sent?: Draft }): Promise<boolean> => {
      if (committingRef.current) return false;
      committingRef.current = true;
      setCommitting(true);
      try {
        const res = await commit.mutateAsync({ assetId, body });
        // 抽检批次的结论以响应为准
        if (res.batch_verdict) {
          showToast({ kind: "success", title: t.batch.verdict[res.batch_verdict] });
        }
        let kept = false;
        if (opts.sent) {
          // 提交期间做的修改不被响应覆盖
          const next = afterCommit(draftStore.get(assetId), opts.sent, res.baseline);
          kept = next.kept;
          draftStore.set(next.draft);
        } else {
          // 回退 / 清空：有未保存修改时不覆盖草稿，按冲突处理
          draftStore.update(assetId, (d) =>
            isDirty(d)
              ? { ...d, conflict: { serverRevision: res.baseline.revision, action: null } }
              : createDraft(res.baseline),
          );
        }
        setSelectedId((sel) =>
          sel && res.baseline.content.items.some((it) => it.id === sel) ? sel : null,
        );
        // 提交期间又有了修改：留在这张图上，不跳转
        if (body.action === "verify" && opts.advance && !kept && getAdvanceAfterConfirm()) goRaw(1);
        return true;
      } catch (e) {
        if (e instanceof ApiRequestError && e.code === "revision_conflict") {
          const cur = Number(e.details?.current_revision);
          const action =
            body.action === "verify" || body.action === "save_draft" ? body.action : null;
          // 回退与清空在查看模式中发起，没有冲突横幅：提示一次，随后载入最新的修订
          if (action === null) showToast({ kind: "error", title: errorText(e) });
          // 保留本地草稿，只标记冲突
          draftStore.update(assetId, (d) => ({
            ...d,
            conflict: { serverRevision: Number.isFinite(cur) ? cur : d.baseRevision, action },
          }));
          void qc.invalidateQueries({ queryKey: annotationKeys.baseline(assetId) });
          void qc.invalidateQueries({ queryKey: annotationKeys.proposals(assetId) });
        } else {
          showToast({ kind: "error", title: errorText(e) });
        }
        return false;
      } finally {
        committingRef.current = false;
        setCommitting(false);
      }
    },
    [assetId, commit, goRaw, qc],
  );

  const submit = useCallback(
    (action: "verify" | "save_draft", opts: { advance?: boolean; expected?: number } = {}) => {
      const d = draftStore.get(assetId) ?? draft;
      if (!d || !proposalsReady) return Promise.resolve(false);
      const expected = opts.expected ?? d.baseRevision;
      const body = commitBody(d, action, proposals, expected);
      if (proposalsFailed && "reject" in body) delete body.reject;
      return send(body, { advance: opts.advance ?? true, sent: d });
    },
    [assetId, draft, proposals, proposalsReady, proposalsFailed, send],
  );

  const latestBaseline = useCallback(async () => {
    return qc.fetchQuery({ ...baselineQuery(qc, assetId), staleTime: 0 });
  }, [qc, assetId]);

  const onConflictReload = useCallback(() => {
    void latestBaseline().then((b) => draftStore.set(createDraft(b)));
  }, [latestBaseline]);

  const onConflictResubmit = useCallback(() => {
    const d = draftStore.get(assetId);
    const c = d?.conflict;
    if (!d || !c) return;
    if (c.action) {
      void submit(c.action, { expected: c.serverRevision });
    } else {
      void latestBaseline().then((b) => draftStore.update(assetId, (x) => rebase(x, b)));
    }
  }, [assetId, submit, latestBaseline]);

  const onDraft = useCallback(
    (fn: (d: Draft) => Draft) => {
      const d = draftStore.get(assetId) ?? draft;
      if (!d) return;
      draftStore.set(fn(d));
    },
    [assetId, draft],
  );

  // ---------- 键盘 ----------

  const onEscapeKey = useCallback(() => {
    if (overlay.current?.cancelDrawing()) return;
    if (selectedId) {
      setSelectedId(null);
      return;
    }
    guard(onClose);
  }, [selectedId, guard, onClose]);

  const setFit = useCallback(() => setView(FIT), []);
  const setActual = useCallback(() => setView({ scale: 1, x: 0, y: 0 }), []);

  const deleteSelected = useCallback(() => {
    if (!selectedId) return;
    const id = selectedId;
    setSelectedId(null);
    onDraft((d) =>
      edit(d, { content: { ...d.content, items: d.content.items.filter((it) => it.id !== id) } }),
    );
  }, [selectedId, onDraft]);

  const keyState = useRef({ mode, onEscapeKey, go, submit, deleteSelected, proposals });
  keyState.current = { mode, onEscapeKey, go, submit, deleteSelected, proposals };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (isModalOpen()) return;
      const el = root.current;
      const target =
        e.target instanceof HTMLElement || e.target instanceof SVGElement
          ? (e.target as HTMLElement)
          : null;
      // 快捷键只在焦点位于单图视图内（或没有焦点）时生效，不从顶栏、浮层等处的控件漏进来；
      // 打开视图之前留在下面网格上的焦点（卡片不是控件）不影响
      if (target && target !== document.body && !el?.contains(target) && isOutsideControl(target)) {
        return;
      }
      const st = keyState.current;
      const annotate = st.mode === "annotate";
      const typing = isTypingTarget(target);
      const mod = e.ctrlKey || e.metaKey;
      const control = isControl(target, el);
      // 按住不放产生的重复按键不提交、不删除：否则按住 Enter 会一张接一张地确认下去
      if (e.repeat && (e.key === "Enter" || e.key === "Delete" || e.key === "Backspace")) {
        if (!typing && !control) e.preventDefault();
        return;
      }
      if (e.key === "Enter" && annotate && !e.altKey && (mod || (!typing && !control))) {
        e.preventDefault();
        void st.submit(e.shiftKey ? "save_draft" : "verify");
        return;
      }
      if (mod && !e.altKey && annotate && !typing && /^[zZyY]$/.test(e.key)) {
        e.preventDefault();
        draftStore.update(assetId, e.shiftKey || e.key === "y" || e.key === "Y" ? redo : undo);
        return;
      }
      if (typing || mod || e.altKey) return;
      switch (e.key) {
        case "Escape":
          e.preventDefault();
          st.onEscapeKey();
          return;
        case "j":
        case "J":
          e.preventDefault();
          st.go(1);
          return;
        case "k":
        case "K":
          e.preventDefault();
          st.go(-1);
          return;
        case "ArrowRight":
        case "ArrowLeft":
          if (control) return;
          e.preventDefault();
          st.go(e.key === "ArrowRight" ? 1 : -1);
          return;
        case "1":
          setMode("view");
          return;
        case "3":
          setMode("annotate");
          return;
        case "f":
        case "F":
          setFit();
          return;
        case "0":
          setActual();
          return;
      }
      if (!annotate) {
        if (e.key === "h" || e.key === "H") setViewTool("pan");
        else if (e.key === "z" || e.key === "Z") setViewTool("zoom");
        return;
      }
      switch (e.key) {
        case "a":
        case "A":
          e.preventDefault();
          draftStore.update(assetId, (d) => acceptAll(d, st.proposals));
          break;
        case "b":
        case "B":
          setTool("draw");
          break;
        case "v":
        case "V":
          setTool("select");
          break;
        case "h":
        case "H":
          setTool("pan");
          break;
        case "t":
        case "T":
          e.preventDefault();
          termInput.current?.focus();
          break;
        case "Delete":
        case "Backspace":
          if (control) return;
          e.preventDefault();
          st.deleteSelected();
          break;
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [assetId, setMode, setFit, setActual]);

  const onSize = useCallback((w: number, h: number) => {
    canvasSize.current = { w, h };
  }, []);

  const shownScale = asset
    ? (view.scale ?? fitScale(asset, canvasSize.current.w, canvasSize.current.h))
    : 1;
  const annotate = mode === "annotate";
  const state = baseline?.review_state ?? asset?.review_state ?? "empty";
  const revision = baseline?.revision ?? asset?.revision ?? 0;
  const locked = baseline?.protected ?? asset?.protected ?? false;
  const size =
    baseline?.reference_size ?? (asset ? { width: asset.width, height: asset.height } : null);
  const ready = !!draft && !!baseline && baseline.asset_id === assetId;

  const showHistory = useCallback(() => {
    setMode("view");
    requestAnimationFrame(() => viewPanel.current?.showHistory());
  }, [setMode]);

  const onCreateBox = useCallback(
    (box: Box) => {
      const d = draftStore.get(assetId) ?? draft;
      if (!d) return;
      const item: BaselineItem = {
        id: nextItemId(d.content.items),
        label: "object",
        text: "",
        content: null,
        bbox: box,
        terms: [],
      };
      draftStore.set(edit(d, { content: { ...d.content, items: [...d.content.items, item] } }));
      setSelectedId(item.id);
      setTool("select");
    },
    [assetId, draft],
  );

  const onChangeBox = useCallback(
    (id: string, box: Box, coalesce?: string) =>
      onDraft((d) =>
        edit(
          d,
          {
            content: {
              ...d.content,
              items: d.content.items.map((it) => (it.id === id ? { ...it, bbox: box } : it)),
            },
          },
          coalesce ? `${coalesce}:${id}` : undefined,
        ),
      ),
    [onDraft],
  );

  const overlayItems = useMemo(() => draft?.content.items ?? [], [draft]);
  // 待审的区域条目提议（未接受、未拒绝）：画布上的虚线框
  const proposedItems = useMemo(
    () =>
      draft
        ? visibleEntries(draft, proposals).flatMap((e) =>
            e.kind === "items" ? [e.entry.item] : [],
          )
        : [],
    [draft, proposals],
  );

  return (
    <div
      ref={root}
      className={s.viewer}
      role="dialog"
      aria-label={asset?.title ?? t.viewer.notFound}
      tabIndex={-1}
    >
      <div className={s.viewbar}>
        <Button
          variant="ghost"
          size="sm"
          icon={<ArrowLeft />}
          kbd="Esc"
          onClick={() => guard(onClose)}
        >
          {t.viewer.back}
        </Button>
        <span className={s.viewbarSep} />
        <span className={s.viewTitle}>{asset?.title ?? ""}</span>
        {asset ? <span className={s.viewHash}>{shortHash(asset.asset_id)}</span> : null}
        <span className={s.spacer} />
        <fieldset className={s.modes} aria-label={t.viewer.modeLabel}>
          {(
            [
              ["view", "1"],
              ["annotate", "3"],
            ] as const
          ).map(([m, key]) => (
            <button
              key={m}
              type="button"
              className={cx(s.mode, mode === m && s.modeActive)}
              aria-pressed={mode === m}
              onClick={() => setMode(m)}
            >
              {t.viewer.modes[m]}
              <Kbd>{key}</Kbd>
            </button>
          ))}
        </fieldset>
        <span className={s.spacer} />
        {baseline?.asset_id === assetId && baseline.review_batch ? (
          <BatchChip batch={baseline.review_batch} />
        ) : null}
        {asset ? (
          <Button variant="ghost" size="sm" icon={<Sparkles />} onClick={() => setAnnotating(true)}>
            {t.selection.runAnnotate}
          </Button>
        ) : null}
        {asset ? (
          <StateBadge
            state={state}
            revision={revision}
            locked={state === "draft" && locked}
            onRevision={showHistory}
            revisionLabel={`${t.viewer.historySection} ${t.viewer.revision(revision)}`}
          />
        ) : null}
      </div>
      <div className={s.body}>
        <div className={s.tools} role="toolbar" aria-label={t.viewer.toolsLabel}>
          {annotate ? (
            <>
              <ToolButton
                label={t.viewer.annotateTools.select}
                active={tool === "select"}
                kbd="V"
                onClick={() => setTool("select")}
              >
                <MousePointer2 />
              </ToolButton>
              <ToolButton
                label={t.viewer.annotateTools.draw}
                active={tool === "draw"}
                kbd="B"
                onClick={() => setTool("draw")}
              >
                <SquareDashed />
              </ToolButton>
              <ToolButton
                label={t.viewer.annotateTools.pan}
                active={tool === "pan"}
                kbd="H"
                onClick={() => setTool("pan")}
              >
                <Hand />
              </ToolButton>
              <span className={s.toolSep} />
              <ToolButton
                label={t.review.items}
                active={!layerHidden}
                onClick={() => setLayerHidden((v) => !v)}
              >
                {layerHidden ? <EyeOff /> : <Eye />}
              </ToolButton>
            </>
          ) : (
            <>
              <ToolButton
                label={t.viewer.tools.pan}
                active={viewTool === "pan"}
                kbd="H"
                onClick={() => setViewTool("pan")}
              >
                <Hand />
              </ToolButton>
              <ToolButton
                label={t.viewer.tools.zoom}
                active={viewTool === "zoom"}
                kbd="Z"
                onClick={() => setViewTool("zoom")}
              >
                <ZoomIn />
              </ToolButton>
            </>
          )}
          <ToolButton label={t.viewer.tools.fit} kbd="F" onClick={setFit}>
            <Expand />
          </ToolButton>
          <ToolButton label={t.viewer.tools.actual} kbd="0" onClick={setActual}>
            <span className={s.toolText}>{t.viewer.tools.actual}</span>
          </ToolButton>
        </div>
        <div className={s.stage}>
          {asset ? (
            <Canvas
              asset={asset}
              cursor={
                annotate ? (tool === "pan" ? "pan" : tool === "draw" ? "draw" : "select") : viewTool
              }
              panOnPrimary={!annotate || tool === "pan"}
              zoomOnClick={!annotate && viewTool === "zoom"}
              view={view}
              onView={setView}
              onSize={onSize}
              overlay={
                annotate && ready && size
                  ? (scale) => (
                      <BboxOverlay
                        handle={overlay}
                        items={overlayItems}
                        size={size}
                        scale={scale}
                        tool={tool}
                        selectedId={selectedId}
                        highlightId={highlightId}
                        proposed={proposedItems}
                        hidden={layerHidden}
                        onSelect={setSelectedId}
                        onChangeBox={onChangeBox}
                        onCreate={onCreateBox}
                      />
                    )
                  : undefined
              }
            />
          ) : detail.isError ? (
            <div className={s.notFound}>{t.viewer.notFound}</div>
          ) : null}
          <div className={s.zoomBar}>
            <span className={s.zoomValue}>{formatPercent(shownScale)}</span>
            <button
              type="button"
              className={cx(s.zoomButton, view.scale === null && s.zoomButtonActive)}
              onClick={setFit}
            >
              {t.viewer.fit}
            </button>
            <button
              type="button"
              className={cx(s.zoomButton, view.scale === 1 && s.zoomButtonActive)}
              onClick={setActual}
            >
              {t.viewer.tools.actual}
            </button>
          </div>
        </div>
        <aside className={cx(s.panel, annotate && s.panelAnnotate)}>
          {annotate ? (
            ready && draft && baseline ? (
              <AnnotatePanel
                // 每张图一个面板：输入框中未加入的词条等局部状态不会带到下一张
                key={assetId}
                baseline={baseline}
                draft={draft}
                verifyLabel={batchVerifyLabel(
                  batchConfirmLabel(
                    reviewBatch,
                    draft.content,
                    entryRevision.data?.content ?? null,
                  ),
                )}
                proposals={proposals}
                proposalsError={
                  proposalsFailed
                    ? {
                        reason: errorText(proposalsQ.error),
                        retrying: proposalsQ.isFetching,
                        onRetry: () => void proposalsQ.refetch(),
                      }
                    : null
                }
                selectedId={selectedId}
                drawing={tool === "draw"}
                committing={committing || !proposalsReady}
                onSelect={setSelectedId}
                onDraft={onDraft}
                onCommit={(action) => void submit(action)}
                onDraw={() => setTool("draw")}
                onConflictReload={onConflictReload}
                onConflictResubmit={onConflictResubmit}
                onEscape={() => root.current?.focus({ preventScroll: true })}
                onHighlightItem={setHighlightId}
                highlightId={highlightId}
                inputHandle={termInput}
              />
            ) : null
          ) : (
            <ViewPanel
              handle={viewPanel}
              detail={detail.data}
              baseline={baseline && baseline.asset_id === assetId ? baseline : undefined}
              busy={committing}
              onRevert={(to) =>
                void send(
                  { action: "revert", expected_revision: revision, to_revision: to },
                  { advance: false },
                )
              }
              onClear={() =>
                void send({ action: "clear", expected_revision: revision }, { advance: false })
              }
              onOpenCollection={onOpenCollection}
            />
          )}
        </aside>
      </div>
      <Filmstrip
        items={items}
        index={index}
        position={index >= 0 ? index : (leftPos?.index ?? -1)}
        total={total}
        queueLabel={queueLabel}
        onPick={(id) => {
          if (id !== assetId) guard(() => onNavigate(id));
        }}
        onNeedMore={() => {
          if (hasNextPage) fetchNextPage();
        }}
      />
      <AnnotateDialog
        open={annotating && asset !== undefined && asset !== null}
        selection={{ kind: "ids", ids: [assetId] }}
        count={1}
        name={asset?.title ?? ""}
        onClose={() => setAnnotating(false)}
      />
      <Dialog
        open={leave !== null}
        title={t.review.leaveTitle}
        onClose={cancelLeave}
        style={{ width: 460 }}
        footer={
          <>
            <Button onClick={cancelLeave}>{t.common.cancel}</Button>
            <Button
              danger
              onClick={() => {
                const l = leave;
                setLeave(null);
                draftStore.delete(assetId);
                l?.run();
              }}
            >
              {t.review.discard}
            </Button>
            <Button
              disabled={committing || !proposalsReady}
              onClick={() => {
                const l = leave;
                void submit("save_draft", { advance: false }).then((ok) => {
                  setLeave(null);
                  if (ok) {
                    draftStore.delete(assetId);
                    l?.run();
                  } else {
                    l?.cancel?.();
                  }
                });
              }}
            >
              {t.review.saveDraft}
            </Button>
            <Button
              variant="primary"
              disabled={committing || !proposalsReady}
              onClick={() => {
                const l = leave;
                void submit("verify", { advance: false }).then((ok) => {
                  setLeave(null);
                  if (ok) {
                    draftStore.delete(assetId);
                    l?.run();
                  } else {
                    l?.cancel?.();
                  }
                });
              }}
            >
              {t.review.verify}
            </Button>
          </>
        }
      >
        <span className={s.leaveTarget}>
          {asset?.title ?? ""} · {t.viewer.revision(draft?.baseRevision ?? revision)}
        </span>
      </Dialog>
    </div>
  );
}

function batchVerifyLabel(label: "pass" | "fixed" | null): string | undefined {
  return label === "pass" ? t.batch.passLabel : label === "fixed" ? t.batch.fixedLabel : undefined;
}

/**
 * 视图条上的批次 chip：标题与「已审 P+F / 抽中数」，点击进入批次详情；
 * 胶片条来源为该批次的成员时可以在「待审」与「全部抽中项」之间切换
 */
function BatchChip({ batch }: { batch: BaselineReviewBatch }) {
  const detail = useReviewBatch(batch.batch_id);
  const location = useLocation();
  const navigate = useNavigate();
  const params = new URLSearchParams(location.search);
  const inBatchQueue =
    params.get("batch") === batch.batch_id && params.get("batch_sampled") === "1";
  const pendingOnly = params.get("verdict") === "pending";
  const d = detail.data;
  const label = d
    ? t.batch.chip(d.title, d.verdicts.pass + d.verdicts.fixed, d.sampled_count)
    : batch.title;
  return (
    <span className={s.batchChip}>
      <Link to={`/review/${batch.batch_id}`} className={s.batchChipLink}>
        {label}
      </Link>
      {inBatchQueue ? (
        <button
          type="button"
          className={s.batchChipToggle}
          aria-pressed={!pendingOnly}
          onClick={() => {
            const p = new URLSearchParams(location.search);
            if (pendingOnly) p.delete("verdict");
            else p.set("verdict", "pending");
            navigate(`${location.pathname}?${p.toString()}`, {
              replace: true,
              state: location.state,
            });
          }}
        >
          {pendingOnly ? t.batch.allSampled : t.batch.pendingOnly}
        </button>
      ) : null}
    </span>
  );
}
