// 设置 · 模型中的自动获取：运行库的来源与「已校验」标记、获取 ONNX Runtime 的入口、可获取的模型，
// 调用接口前必须经过的确认对话框，以及清单项内的进度、取消、失败与重试。
// 清单项的状态来自模型列表（ModelList.catalog），获取中的进度来自任务缓存（由任务事件更新，不轮询）。
import { useQueryClient } from "@tanstack/react-query";
import {
  CircleAlert,
  CircleCheck,
  CircleDashed,
  CloudDownload,
  FolderInput,
  LoaderCircle,
  RotateCcw,
  ShieldAlert,
  ShieldCheck,
  Star,
  TriangleAlert,
} from "lucide-react";
import { Fragment, useId, useState } from "react";
import { annotationKeys } from "../../api/annotation";
import { catalogJobs, fetchConflict, isFetchable, useFetchCatalogItem } from "../../api/catalog";
import { ApiRequestError } from "../../api/client";
import { errorText } from "../../api/errorText";
import { useJobAction } from "../../api/hooks";
import type { CatalogItem, CatalogItemState, InferenceRuntime, Job } from "../../api/types";
import { Dialog } from "../../components/Dialog";
import { showToast } from "../../components/toast";
import { Button, cx, ProgressBar, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatBytes, formatPercent, shortVersion } from "../../lib/format";
import { canCancel, jobProgress } from "../../lib/jobGroups";
import { errorLabel, fetchRate, formatEta, jobProgressText } from "../jobs/jobText";
import c from "./Catalog.module.css";
import { showFetchError, showFetchRetryError } from "./catalogFeedback";

/** 清单项在界面上的状态：清单中的状态，叠加任务缓存中已知的进行中任务与最近一次失败 */
export interface CatalogView {
  item: CatalogItem;
  state: CatalogItemState;
  /** 进行中的任务（state 为 fetching 时；任务还没加载到时为 null） */
  active: Job | null;
  /** 最近一次失败的任务（没有进行中的任务、且没有按清单安装好时显示） */
  failed: Job | null;
}

/** 有可以续传的失败任务：只提供「重试」（重试会依次尝试所有来源），不另外提供「获取」 */
function canResume(view: CatalogView): boolean {
  return view.failed?.retryable === true && isFetchable(view.state);
}

/** 「获取」「重新获取」：可以获取、且没有可以续传的失败任务时 */
function canStartFetch(view: CatalogView): boolean {
  return isFetchable(view.state) && !canResume(view);
}

export function catalogView(item: CatalogItem, jobs: readonly Job[]): CatalogView {
  const { active, latest } = catalogJobs(item, jobs);
  // 任务事件可能先于模型列表的刷新到达：已知有进行中的任务时就是 fetching
  if (active || item.state === "fetching") return { item, state: "fetching", active, failed: null };
  const failed = latest?.status === "failed" && item.state !== "installed" ? latest : null;
  return { item, state: item.state, active: null, failed };
}

const STATE_ICON: Record<CatalogItemState, typeof CircleCheck> = {
  not_installed: CircleDashed,
  installed: CircleCheck,
  present: FolderInput,
  damaged: TriangleAlert,
  fetching: LoaderCircle,
};

/** 状态：图标 + 文字（不只靠颜色） */
export function CatalogState({ state }: { state: CatalogItemState }) {
  const Icon = STATE_ICON[state];
  return (
    <span className={cx(c.state, c[`state_${state}`])}>
      <Icon className={state === "fetching" ? u.spin : undefined} aria-hidden="true" />
      {t.catalog.state[state]}
    </span>
  );
}

function Recommended() {
  return (
    <span className={c.recommended}>
      <Star aria-hidden="true" />
      {t.catalog.recommended}
    </span>
  );
}

/** 运行库的来源与「已校验」标记 */
export function RuntimeOrigin({ runtime }: { runtime: InferenceRuntime }) {
  return (
    <>
      {runtime.origin ? (
        <span className={c.origin}>
          {t.catalog.originLabel} · {t.catalog.origin[runtime.origin]}
        </span>
      ) : null}
      {runtime.verified ? (
        <span className={c.verified}>
          <ShieldCheck aria-hidden="true" />
          {t.catalog.verified}
        </span>
      ) : null}
    </>
  );
}

/** 获取中：进度条（已下载 / 总大小、速率、剩余时间）与「取消」 */
function FetchProgress({ view }: { view: CatalogView }) {
  const qc = useQueryClient();
  const cancel = useJobAction("cancel");
  const job = view.active;
  const progress = job ? jobProgress(job) : null;
  const rate = job ? fetchRate(job) : null;
  const meta = job
    ? [
        job.status === "queued"
          ? job.queue_position !== null
            ? t.taskQueue.queuePosition(job.queue_position)
            : t.jobs.status.queued
          : null,
        job.status === "running" || job.progress.done > 0 ? jobProgressText(job) : null,
        job.status === "running" && progress !== null ? formatPercent(progress) : null,
        rate !== null ? t.catalog.rate(formatBytes(rate)) : null,
        job.eta_seconds !== null ? t.taskQueue.eta(formatEta(job.eta_seconds)) : null,
      ]
        .filter(Boolean)
        .join(" · ")
    : t.catalog.state.fetching;
  return (
    <div className={c.progress}>
      <ProgressBar
        value={job && job.status === "running" ? progress : null}
        width="100%"
        label={t.catalog.progressLabel(view.item.name)}
      />
      <span className={c.meta}>{meta}</span>
      {job && canCancel(job) ? (
        <Button
          size="sm"
          variant="ghost"
          aria-label={t.catalog.cancelItem(view.item.name)}
          onClick={() =>
            cancel.mutate(job.job_id, {
              onError: (e) => {
                // 例如任务刚好结束：重新拉取清单状态
                void qc.invalidateQueries({ queryKey: annotationKeys.models });
                showToast({ kind: "error", title: errorText(e) });
              },
            })
          }
          disabled={cancel.isPending}
        >
          {t.jobs.cancel}
        </Button>
      ) : null}
    </div>
  );
}

/** 失败：错误（checksum_mismatch 用不同的图标与样式）与「重试」（续传；retryable，且仍可以获取时） */
function FetchFailure({ view }: { view: CatalogView }) {
  const qc = useQueryClient();
  const retry = useJobAction("retry");
  const job = view.failed;
  if (!job) return null;
  const err = job.error;
  const checksum = err?.code === "checksum_mismatch";
  const Icon = checksum ? ShieldAlert : CircleAlert;
  return (
    <div className={cx(c.failure, checksum && c.failureChecksum)}>
      <Icon aria-hidden="true" />
      <span className={c.failureText} title={err?.message}>
        {err ? errorLabel(err, "fetch") : t.jobs.status.failed}
      </span>
      {canResume(view) ? (
        <Button
          size="sm"
          icon={<RotateCcw />}
          aria-label={t.catalog.retryItem(view.item.name)}
          onClick={() => retry.mutate(job.job_id, { onError: (e) => showFetchRetryError(qc, e) })}
          disabled={retry.isPending}
        >
          {t.common.retry}
        </Button>
      ) : null}
    </div>
  );
}

function fetchLabel(state: CatalogItemState): string {
  return state === "damaged" ? t.catalog.refetch : t.catalog.fetch;
}

/** 按钮的可访问名称带上清单项的名称（表格中每一行都有同样的按钮） */
function fetchItemLabel(view: CatalogView): string {
  return view.state === "damaged"
    ? t.catalog.refetchItem(view.item.name)
    : t.catalog.fetchItem(view.item.name);
}

/**
 * 运行库的清单项是否显示：运行库可用时不提供获取，未安装的清单项不显示；
 * 其它状态只留一行状态文字（获取中另有进度）
 */
export function runtimeItemVisible(view: CatalogView, runtimeAvailable: boolean): boolean {
  return !runtimeAvailable || view.state !== "not_installed";
}

/**
 * 运行库的清单项。运行库不可用时是醒目的「获取 ONNX Runtime」入口（含进度、失败与重试）；
 * 可用时（不论来源）没有获取操作，只有一行状态文字，获取中时另有进度与取消
 */
export function RuntimeCatalogItem({
  view,
  runtimeAvailable,
  onFetch,
}: {
  view: CatalogView;
  runtimeAvailable: boolean;
  onFetch: () => void;
}) {
  const { item, state } = view;
  if (runtimeAvailable) {
    return (
      <div className={c.runtimeItem}>
        <div className={c.runtimeItemHead}>
          <span className={c.itemName}>{item.name}</span>
          <span className={c.mono} title={item.version}>
            {shortVersion(item.version)}
          </span>
          <CatalogState state={state} />
        </div>
        {state === "fetching" ? <FetchProgress view={view} /> : null}
      </div>
    );
  }
  return (
    <div className={cx(c.runtimeItem, c.runtimeItemProminent)}>
      <div className={c.runtimeItemHead}>
        <span className={c.itemName}>{item.name}</span>
        <span className={c.mono} title={item.version}>
          {shortVersion(item.version)}
        </span>
        <span className={c.mono} title={t.catalog.bytes(item.size)}>
          {formatBytes(item.size)}
        </span>
        {item.license ? <span className={c.mono}>{item.license}</span> : null}
        <CatalogState state={state} />
        {canStartFetch(view) ? (
          <Button
            size="sm"
            variant="primary"
            icon={<CloudDownload />}
            className={c.itemAction}
            title={state === "damaged" ? t.catalog.replaces : undefined}
            aria-label={state === "damaged" ? fetchItemLabel(view) : undefined}
            onClick={onFetch}
          >
            {state === "not_installed" ? t.catalog.fetchRuntime : fetchLabel(state)}
          </Button>
        ) : null}
      </div>
      {state === "fetching" ? <FetchProgress view={view} /> : null}
      <FetchFailure view={view} />
    </div>
  );
}

/** 可获取的模型：名称（推荐）、版本、大小、license、状态与获取 */
export function CatalogTable({
  views,
  onFetch,
}: {
  views: readonly CatalogView[];
  onFetch: (itemId: string) => void;
}) {
  return (
    <table className={c.table} aria-label={t.catalog.title}>
      <thead>
        <tr>
          <th>{t.catalog.columns.name}</th>
          <th>{t.catalog.columns.version}</th>
          <th>{t.catalog.columns.size}</th>
          <th>{t.catalog.columns.license}</th>
          <th>{t.catalog.columns.status}</th>
          <th />
        </tr>
      </thead>
      <tbody>
        {views.map((view) => {
          const { item, state } = view;
          const detail = state === "fetching" || view.failed !== null;
          return (
            <Fragment key={item.item_id}>
              <tr className={cx(detail && c.rowWithDetail)}>
                <td>
                  <span className={c.nameCell}>
                    <span className={c.itemName}>{item.name}</span>
                    {item.recommended ? <Recommended /> : null}
                  </span>
                  {item.name !== item.item_id ? (
                    <span className={c.itemId}>{item.item_id}</span>
                  ) : null}
                </td>
                <td className={c.mono} title={item.version}>
                  {shortVersion(item.version)}
                </td>
                <td className={c.mono} title={t.catalog.bytes(item.size)}>
                  {formatBytes(item.size)}
                </td>
                <td className={c.mono}>{item.license ?? t.common.none}</td>
                <td>
                  <CatalogState state={state} />
                </td>
                <td className={c.actionCell}>
                  {canStartFetch(view) ? (
                    <Button
                      size="sm"
                      icon={<CloudDownload />}
                      title={state === "damaged" ? t.catalog.replaces : undefined}
                      aria-label={fetchItemLabel(view)}
                      onClick={() => onFetch(item.item_id)}
                    >
                      {fetchLabel(state)}
                    </Button>
                  ) : null}
                </td>
              </tr>
              {detail ? (
                <tr className={c.detailRow}>
                  <td colSpan={6}>
                    {state === "fetching" ? <FetchProgress view={view} /> : null}
                    <FetchFailure view={view} />
                  </td>
                </tr>
              ) : null}
            </Fragment>
          );
        })}
      </tbody>
    </table>
  );
}

/**
 * 获取前的确认（调用 fetchCatalogItem 的唯一入口）：名称、版本、大小、license、来源（按尝试顺序，可以选择先试哪一个）、
 * 安装位置与「只认内置校验值」。清单项取自最新的模型列表，选中的来源存在状态中，列表刷新不会重置它
 */
export function FetchConfirmDialog({
  view,
  blocked = null,
  onClose,
}: {
  view: CatalogView | null;
  /** 不能获取的原因（例如对话框打开期间运行库变为可用）；有值时确认不可用 */
  blocked?: string | null;
  onClose: () => void;
}) {
  const item = view?.item ?? null;
  const radioName = useId();
  // 默认先试第一个来源：只在打开时取一次
  const [source, setSource] = useState<string | null>(() => item?.sources[0] ?? null);
  // 提示放在 hook 级的回调中：请求进行中关闭了对话框，之后到达的错误仍有提示
  const fetchItem = useFetchCatalogItem({ onError: showFetchError });
  // 选中的来源不在刷新后的列表中（服务器配置变化）：不替用户换一个，要求重新选择
  const chosen = item && source !== null && item.sources.includes(source) ? source : null;
  const order = item ? (chosen ? [chosen, ...item.sources.filter((s) => s !== chosen)] : []) : [];
  const fetchable = view !== null && isFetchable(view.state);
  const canConfirm =
    item !== null && fetchable && blocked === null && chosen !== null && !fetchItem.isPending;

  const confirm = () => {
    if (!canConfirm || !item || !chosen) return;
    fetchItem.mutate(
      { itemId: item.item_id, source: chosen },
      {
        onSuccess: () => onClose(),
        // 提示由 hook 显示，这里只决定对话框是否关闭：409（已安装、已被占用或已有任务）与 404 关闭；
        // 400（来源已不在列表中）与其它错误保持打开，显示刷新后的来源。清单在 hook 的 onSettled 中重新拉取
        onError: (e) => {
          if (fetchConflict(e) || (e instanceof ApiRequestError && e.status === 404)) onClose();
        },
      },
    );
  };

  return (
    <Dialog
      open
      title={item ? t.catalog.confirmTitle(item.name) : t.catalog.missing}
      onClose={onClose}
      style={{ width: 600 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button
            variant="primary"
            icon={fetchItem.isPending ? <LoaderCircle className={u.spin} /> : <CloudDownload />}
            disabled={!canConfirm}
            onClick={confirm}
          >
            {fetchLabel(view?.state ?? "not_installed")}
          </Button>
        </>
      }
    >
      {item && view ? (
        <div className={c.form}>
          <div className={c.formRow}>
            <span className={c.formLabel}>{t.catalog.fields.name}</span>
            <span className={c.formValue}>
              {item.name}
              {item.recommended ? <Recommended /> : null}
            </span>
          </div>
          <div className={c.formRow}>
            <span className={c.formLabel}>{t.catalog.fields.version}</span>
            <span className={c.formMono} title={item.version}>
              {item.version}
            </span>
          </div>
          <div className={c.formRow}>
            <span className={c.formLabel}>{t.catalog.fields.size}</span>
            <span className={c.formMono} title={t.catalog.bytes(item.size)}>
              {formatBytes(item.size)}
            </span>
          </div>
          <div className={c.formRow}>
            <span className={c.formLabel}>{t.catalog.fields.license}</span>
            <span className={c.formMono}>{item.license ?? t.common.none}</span>
          </div>
          {item.homepage ? (
            <div className={c.formRow}>
              <span className={c.formLabel}>{t.catalog.fields.homepage}</span>
              <a className={c.formLink} href={item.homepage} target="_blank" rel="noreferrer">
                {item.homepage}
              </a>
            </div>
          ) : null}
          <fieldset className={cx(c.formRow, c.formRowTop)}>
            <legend className={c.formLabel}>{t.catalog.fields.sources}</legend>
            <span className={c.sources}>
              {item.sources.map((src) => {
                const pos = order.indexOf(src) + 1;
                return (
                  <label key={src} className={c.source}>
                    <input
                      type="radio"
                      name={radioName}
                      value={src}
                      checked={chosen === src}
                      onChange={() => setSource(src)}
                    />
                    <span
                      className={c.sourceOrder}
                      title={pos > 0 ? t.catalog.tryOrder(pos) : undefined}
                    >
                      {pos > 0 ? pos : ""}
                    </span>
                    <span className={c.sourceUrl}>{src}</span>
                    {chosen === src ? (
                      <span className={c.tryFirst}>{t.catalog.tryFirst}</span>
                    ) : null}
                  </label>
                );
              })}
            </span>
          </fieldset>
          <div className={c.formRow}>
            <span className={c.formLabel}>{t.catalog.fields.destination}</span>
            <span className={c.formMono} title={item.destination}>
              {item.destination}
            </span>
          </div>
          {!fetchable ? (
            <div className={c.formRow}>
              <span className={c.formLabel}>{t.catalog.fields.state}</span>
              <CatalogState state={view.state} />
            </div>
          ) : null}
          {blocked !== null ? (
            <p className={c.warn}>
              <CircleAlert aria-hidden="true" />
              {blocked}
            </p>
          ) : null}
          {view.state === "damaged" ? (
            <p className={c.warn}>
              <TriangleAlert aria-hidden="true" />
              {t.catalog.replaces}
            </p>
          ) : null}
          <p className={c.note}>
            <ShieldCheck aria-hidden="true" />
            {t.catalog.checksumOnly}
          </p>
        </div>
      ) : (
        <p className={c.note}>{t.catalog.missing}</p>
      )}
    </Dialog>
  );
}
