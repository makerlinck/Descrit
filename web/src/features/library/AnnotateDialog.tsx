// 「运行标注」弹窗（docs/07 S1「运行标注」）：四种模式——完整采集（词条 → 区域 → 描述三步）、画面词条（WD14）、
// 画面描述（LLM）、区域条目（区域提供方）。
// - 提供方只来自 /api/annotators（是否可用、是否缺少凭据），WD14 模型来自 /api/models；结果的去向按 /api/settings 的自动填充推算；
// - 依赖的数据都加载完之后才建立表单：模式与参数在打开时由本机记住的值得出（annotatePrefs），之后只随用户的操作变化；
//   记住的提供方不存在时回到第一个可用的；
// - 提交时的 409（模型、LLM 或区域提供方不可用）在弹窗内显示并给出设置的入口，直到换了提供方，或刷新后的列表显示它可用；
// - 画面描述的提示词：预设与版本（跟随最新或固定的版本），按 LLM 提供方记住上次的选择；记住的预设已不存在时回到内置预设；
// - 区域条目的相关查询合并（开关与 IoU 阈值）按区域提供方记在单独的键中（annotatePrefs 的 REGION_MERGE_KEY）；
//   关闭时阈值不可编辑，请求中仍带上两个字段。
import { useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  Bot,
  Box,
  ChevronDown,
  ChevronUp,
  CircleAlert,
  Cpu,
  ExternalLink,
  Inbox,
  Layers,
  MessageSquare,
  Plus,
  Settings,
  Sparkles,
  SquareDashed,
  Tag,
  X,
} from "lucide-react";
import {
  type KeyboardEvent,
  type ReactNode,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import {
  annotationKeys,
  useAnnotate,
  useAnnotators,
  useModels,
  useSettings,
} from "../../api/annotation";
import { ApiRequestError } from "../../api/client";
import { promptKeys, usePromptPresets } from "../../api/prompts";
import type {
  Annotator,
  AnnotatorRun,
  Settings as AppSettings,
  Model,
  PromptPresetSummary,
  PromptRef,
  Selection,
} from "../../api/types";
import { showToast } from "../../components/toast";
import { Button, cx, IconButton, Kbd, uiStyles as u } from "../../components/ui";
import { useModal } from "../../components/useModal";
import { t } from "../../i18n/zh";
import { annotatorLabel, llmProviderName, regionProviderName } from "../../lib/annotators";
import { formatCount } from "../../lib/format";
import { modLabel } from "../../lib/keys";
import { DESCRIPTION_PURPOSE, promptForRun, resolvePromptChoice } from "../../lib/prompts";
import { type SettingsSection, ui } from "../../shell/uiStore";
import s from "./AnnotateDialog.module.css";
import {
  type AnnotateConflict,
  type AnnotateConflictCode,
  annotateConflict,
  annotateErrorText,
  conflictSection,
  problemText,
} from "./annotateErrors";
import {
  ANNOTATE_MODES,
  type AnnotateMode,
  type AnnotatePrefs,
  DEFAULT_REGION_MERGE,
  FIXED_QUERIES,
  type FixedQuery,
  isOverlapIou,
  loadAnnotatePrefs,
  loadRegionMerge,
  MAX_CUSTOM_QUERIES,
  MAX_OVERLAP_IOU,
  MIN_OVERLAP_IOU,
  normalizeQuery,
  type RegionMergePrefs,
  recentPrompts,
  saveAnnotatePrefs,
  saveRegionMerge,
  type TaggerKind,
} from "./annotatePrefs";
import { type PickerGroup, ProviderPicker } from "./ProviderPicker";

const WD14 = "builtin:wd14";
const KINDS: readonly TaggerKind[] = ["tags", "rating"];
const STEP_KEYS = ["tagger", "region", "description"] as const;
const MODE_ICONS: Record<AnnotateMode, typeof Layers> = {
  full: Layers,
  tags: Tag,
  nl: MessageSquare,
  items: SquareDashed,
};
/** 单独的模式对应的步骤 */
const MODE_STEP: Record<Exclude<AnnotateMode, "full">, StepKey> = {
  tags: "tagger",
  items: "region",
  nl: "description",
};
const STEP_SECTION: Record<StepKey, SettingsSection> = {
  tagger: "models",
  region: "regions",
  description: "llm",
};

// ---------- 表单状态 ----------

interface TaggerForm {
  modelId: string | null;
  kinds: TaggerKind[];
  general: string;
  character: string;
}

interface RegionForm {
  provider: string | null;
  localizable: boolean;
  fixed: FixedQuery[];
  custom: string[];
  maxBoxes: string;
}

/** 一个区域提供方的相关查询合并（阈值为输入中的文字） */
interface MergeForm {
  related: boolean;
  iou: string;
}

interface DescriptionForm {
  provider: string | null;
  character: boolean;
  localizable: boolean;
  otherGeneral: boolean;
  regions: boolean;
  maxTerms: string;
}

type Steps = AnnotatePrefs["steps"];
type StepKey = keyof Steps;
type DestKind = "tags" | "rating" | "items" | "nl" | "disagreement";

/** 提供方的可用性：ok；none（没有可选的）；credential（缺少凭据）；blocked（提交时 409） */
type Avail =
  | { state: "ok" }
  | { state: "none" }
  | { state: "credential" }
  | { state: "blocked"; conflict: AnnotateConflict };

function parseThreshold(v: string): number | null {
  const n = Number(v);
  return v.trim() !== "" && Number.isFinite(n) && n > 0 && n < 1 ? n : null;
}

function parseCount(v: string, min: number, max: number): number | null {
  const n = Number(v);
  return v.trim() !== "" && Number.isInteger(n) && n >= min && n <= max ? n : null;
}

function parseIou(v: string): number | null {
  const n = Number(v);
  return v.trim() !== "" && isOverlapIou(n) ? n : null;
}

/** 记住的阈值原样显示（0.875 仍为 0.875）；只有默认的 0.8 显示为 0.80 */
const mergeForm = (m: Readonly<RegionMergePrefs>): MergeForm => ({
  related: m.related,
  iou: m.iou === DEFAULT_REGION_MERGE.iou ? m.iou.toFixed(2) : String(m.iou),
});
const DEFAULT_MERGE_FORM = mergeForm(DEFAULT_REGION_MERGE);

/** 下拉的初始值：记住的（仍在列表中）优先，其次是第一个可用的，再次是第一个 */
function pickProvider(remembered: string | null, list: readonly Annotator[]): string | null {
  if (remembered && list.some((a) => a.provider === remembered)) return remembered;
  return (list.find((a) => a.available) ?? list[0])?.provider ?? null;
}

function remoteAvail(a: Annotator | null): Avail {
  if (!a) return { state: "none" };
  return a.available && a.problem === null ? { state: "ok" } : { state: "credential" };
}

function toggle<T>(list: readonly T[], v: T, on: boolean): T[] {
  const rest = list.filter((x) => x !== v);
  return on ? [...rest, v] : rest;
}

// ---------- 弹窗 ----------

export function AnnotateDialog({
  open,
  selection,
  count,
  name,
  onClose,
}: {
  open: boolean;
  selection: Selection | null;
  /** 选择中 active 的资源数（标题与预计调用量） */
  count: number;
  /** 单图视图中打开：资源的显示名（标题改为它） */
  name?: string;
  onClose: () => void;
}) {
  if (!open) return null;
  return <AnnotateDialogBody selection={selection} count={count} name={name} onClose={onClose} />;
}

function AnnotateDialogBody({
  selection,
  count,
  name,
  onClose,
}: {
  selection: Selection | null;
  count: number;
  name?: string;
  onClose: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const models = useModels();
  const annotators = useAnnotators();
  const settings = useSettings();
  const presets = usePromptPresets();
  // 只在打开时读一次
  const [prefs] = useState(loadAnnotatePrefs);
  // 表单在数据加载完之后才出现：之前焦点先放在弹窗上，表单出现时移到选中的模式
  useModal(
    ref,
    true,
    onClose,
    (el) => el.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]') ?? el,
  );
  const title =
    name !== undefined ? t.annotateDialog.titleOne(name) : t.annotateDialog.title(count);

  return createPortal(
    <div
      className={u.scrim}
      onPointerDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={ref}
        className={cx(u.dialog, s.dialog)}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
      >
        <header className={u.dialogHeader}>
          <h2 id={titleId} className={u.dialogTitle}>
            {title}
          </h2>
          <div className={u.dialogHeaderActions}>
            <Kbd>Esc</Kbd>
            <IconButton label={t.common.close} onClick={onClose} data-dialog-close>
              <X />
            </IconButton>
          </div>
        </header>
        {/* 提示词预设读取失败（第一次失败即可，重试在后台继续）不挡住弹窗：只提供内置预设 */}
        {models.data &&
        annotators.data &&
        settings.data &&
        (presets.data !== undefined || presets.failureCount > 0) ? (
          <AnnotateForm
            prefs={prefs}
            selection={selection}
            count={count}
            models={models.data.items}
            runtimeOk={models.data.runtime.status === "available"}
            modelsUpdatedAt={models.dataUpdatedAt}
            annotators={annotators.data}
            annotatorsUpdatedAt={annotators.dataUpdatedAt}
            settings={settings.data}
            presets={presets.data ?? null}
            onClose={onClose}
          />
        ) : (
          <>
            <div className={s.body} aria-busy="true" />
            <footer className={cx(u.dialogFooter, s.footer)}>
              <span className={s.spacer} />
              <Button onClick={onClose}>{t.common.cancel}</Button>
              <Button variant="primary" icon={<Sparkles />} kbd={`${modLabel} ↵`} disabled>
                {t.annotateDialog.submit}
              </Button>
            </footer>
          </>
        )}
      </div>
    </div>,
    document.body,
  );
}

function AnnotateForm({
  prefs,
  selection,
  count,
  models,
  runtimeOk,
  modelsUpdatedAt,
  annotators,
  annotatorsUpdatedAt,
  settings,
  presets,
  onClose,
}: {
  prefs: AnnotatePrefs;
  selection: Selection | null;
  count: number;
  models: Model[];
  runtimeOk: boolean;
  modelsUpdatedAt: number;
  annotators: Annotator[];
  annotatorsUpdatedAt: number;
  settings: AppSettings;
  /** null：读取失败（只提供内置预设，记住的选择不清除） */
  presets: PromptPresetSummary[] | null;
  onClose: () => void;
}) {
  const qc = useQueryClient();
  const annotate = useAnnotate();
  const ids = useId();
  const wd14 = useMemo(
    () => models.filter((m) => m.status === "available" && m.provider === WD14),
    [models],
  );
  const regionList = useMemo(
    () => annotators.filter((a) => a.provider.startsWith("region:")),
    [annotators],
  );
  const llmList = useMemo(
    () => annotators.filter((a) => a.provider.startsWith("llm:")),
    [annotators],
  );
  const descPresets = useMemo(
    () => (presets ?? []).filter((p) => p.purpose === DESCRIPTION_PURPOSE),
    [presets],
  );
  const presetsFailed = presets === null;

  // 打开时由记住的值与数据得出；之后只随用户的操作变化
  const [mode, setMode] = useState<AnnotateMode>(prefs.mode);
  const [steps, setSteps] = useState<Steps>(prefs.steps);
  const [tagger, setTagger] = useState<TaggerForm>(() => {
    const m = wd14.find((x) => x.model_id === prefs.tagger.modelId) ?? wd14[0];
    return {
      modelId: m?.model_id ?? null,
      kinds: prefs.tagger.kinds,
      general: m ? String(prefs.tagger.general ?? m.thresholds.general) : "",
      character: m ? String(prefs.tagger.character ?? m.thresholds.character) : "",
    };
  });
  const [region, setRegion] = useState<RegionForm>(() => ({
    ...prefs.region,
    provider: pickProvider(prefs.region.provider, regionList),
    maxBoxes: String(prefs.region.maxBoxes),
  }));
  /**
   * 各区域提供方的合并设置（记住的与用户改过的）；没有的为默认。只在打开时读一次。
   * 顺序为最近改动（越靠后越近）：改动一个提供方的设置时把它移到最后，只是切换提供方不改变顺序
   */
  const [mergeMap, setMergeMap] = useState<Record<string, MergeForm>>(() =>
    Object.fromEntries(Object.entries(loadRegionMerge()).map(([k, v]) => [k, mergeForm(v)])),
  );
  const merge = (region.provider ? mergeMap[region.provider] : undefined) ?? DEFAULT_MERGE_FORM;
  const setMerge = (patch: Partial<MergeForm>) => {
    const provider = region.provider;
    if (provider) {
      setMergeMap((m) => {
        const { [provider]: mine, ...rest } = m;
        return { ...rest, [provider]: { ...(mine ?? DEFAULT_MERGE_FORM), ...patch } };
      });
    }
  };
  const [desc, setDesc] = useState<DescriptionForm>(() => ({
    ...prefs.description,
    provider: pickProvider(prefs.description.provider, llmList),
    maxTerms: String(prefs.description.maxTerms),
  }));
  const [expanded, setExpanded] = useState<Record<StepKey, boolean>>({
    tagger: false,
    region: true,
    description: true,
  });
  const [conflict, setConflict] = useState<AnnotateConflict | null>(null);
  /** 各 LLM 提供方所选的提示词（用户的选择）；当前的选择按刷新后的预设列表核对（已删除的回到内置预设） */
  const [promptMap, setPromptMap] = useState<Record<string, PromptRef>>(
    () => prefs.description.prompts,
  );
  const promptChoice = resolvePromptChoice(
    desc.provider ? promptMap[desc.provider] : null,
    descPresets,
  );
  const choosePrompt = (choice: PromptRef) => {
    const provider = desc.provider;
    if (provider) setPromptMap((m) => ({ ...m, [provider]: choice }));
  };

  // 选中的提供方或模型在刷新后的列表中已不存在：回到第一个可用的（只在列表变化时修正）
  useEffect(() => {
    if (!regionList.some((a) => a.provider === region.provider)) {
      const next = pickProvider(null, regionList);
      if (next !== region.provider) setRegion((r) => ({ ...r, provider: next }));
    }
  }, [regionList, region.provider]);
  useEffect(() => {
    if (!llmList.some((a) => a.provider === desc.provider)) {
      const next = pickProvider(null, llmList);
      if (next !== desc.provider) setDesc((d) => ({ ...d, provider: next }));
    }
  }, [llmList, desc.provider]);
  useEffect(() => {
    if (wd14.some((m) => m.model_id === tagger.modelId)) return;
    const m = wd14[0];
    if (!m && tagger.modelId === null) return;
    setTagger((cur) => ({
      ...cur,
      modelId: m?.model_id ?? null,
      general: m ? String(m.thresholds.general) : "",
      character: m ? String(m.thresholds.character) : "",
    }));
  }, [wd14, tagger.modelId]);

  // 记住模式与参数（提示词只记仍存在的预设；列表读取失败时原样保留）
  useEffect(() => {
    const kept: Record<string, PromptRef> = {};
    for (const [provider, choice] of Object.entries(promptMap)) {
      if (presetsFailed) kept[provider] = choice;
      else if (descPresets.some((p) => p.preset_id === choice.preset)) {
        kept[provider] = resolvePromptChoice(choice, descPresets);
      }
    }
    const prompts = recentPrompts(kept, desc.provider);
    saveAnnotatePrefs({
      v: 2,
      mode,
      steps,
      tagger: {
        modelId: tagger.modelId,
        kinds: tagger.kinds.length > 0 ? tagger.kinds : [...KINDS],
        general: parseThreshold(tagger.general),
        character: parseThreshold(tagger.character),
      },
      region: {
        provider: region.provider,
        localizable: region.localizable,
        fixed: region.fixed,
        custom: region.custom,
        maxBoxes: parseCount(region.maxBoxes, 1, 16) ?? 4,
      },
      description: {
        provider: desc.provider,
        character: desc.character,
        localizable: desc.localizable,
        otherGeneral: desc.otherGeneral,
        regions: desc.regions,
        maxTerms: parseCount(desc.maxTerms, 0, 128) ?? 48,
        prompts,
      },
    });
  }, [mode, steps, tagger, region, desc, promptMap, descPresets, presetsFailed]);
  // 合并设置另存（不改变上面 v2 的结构），按 mergeMap 的顺序；阈值无效时记默认值
  useEffect(() => {
    const merges: Record<string, RegionMergePrefs> = {};
    for (const [provider, m] of Object.entries(mergeMap)) {
      merges[provider] = { related: m.related, iou: parseIou(m.iou) ?? DEFAULT_REGION_MERGE.iou };
    }
    saveRegionMerge(merges);
  }, [mergeMap]);

  // ---------- 可用性 ----------

  const model = wd14.find((m) => m.model_id === tagger.modelId) ?? null;
  const regionSel = regionList.find((a) => a.provider === region.provider) ?? null;
  const llmSel = llmList.find((a) => a.provider === desc.provider) ?? null;
  const selectedFor = (code: AnnotateConflictCode) =>
    code === "model_unavailable"
      ? tagger.modelId
      : code === "llm_unavailable"
        ? desc.provider
        : region.provider;
  // 409 之后重新拉取的列表显示它已可用：解除
  useEffect(() => {
    if (!conflict) return;
    const ok =
      conflict.code === "model_unavailable"
        ? modelsUpdatedAt > conflict.at && wd14.some((m) => m.model_id === conflict.provider)
        : annotatorsUpdatedAt > conflict.at &&
          remoteAvail(annotators.find((a) => a.provider === conflict.provider) ?? null).state ===
            "ok";
    if (ok) setConflict(null);
  }, [conflict, modelsUpdatedAt, annotatorsUpdatedAt, wd14, annotators]);
  /** 用户换了这一类的提供方（或模型）：警示条不再适用 */
  const changed = (code: AnnotateConflictCode) => setConflict((c) => (c?.code === code ? null : c));
  // 409 说的提供方仍被选中时不能运行（列表刷新后自动换成别的提供方时，警示条保留，但不再阻止运行）
  const blocked = (code: AnnotateConflictCode): Avail | null =>
    conflict?.code === code && selectedFor(code) === conflict.provider
      ? { state: "blocked", conflict }
      : null;
  const avail: Record<StepKey, Avail> = {
    tagger:
      blocked("model_unavailable") ?? (runtimeOk && model ? { state: "ok" } : { state: "none" }),
    region: blocked("region_unavailable") ?? remoteAvail(regionSel),
    description: blocked("llm_unavailable") ?? remoteAvail(llmSel),
  };

  // ---------- 请求 ----------

  const general = parseThreshold(tagger.general);
  const character = parseThreshold(tagger.character);
  const maxBoxes = parseCount(region.maxBoxes, 1, 16);
  const overlapIou = parseIou(merge.iou);
  // 不合并时阈值不可编辑，也不挡住运行（输入的值无效时发送默认值）
  const iouOk = !merge.related || overlapIou !== null;
  const maxTerms = parseCount(desc.maxTerms, 0, 128);
  const hasQuery = region.localizable || region.fixed.length > 0 || region.custom.length > 0;
  const runOf: Record<StepKey, AnnotatorRun | null> = {
    tagger:
      model && tagger.kinds.length > 0 && general !== null && character !== null
        ? {
            type: "tagger",
            provider: WD14,
            model_id: model.model_id,
            kinds: KINDS.filter((k) => tagger.kinds.includes(k)),
            general_threshold: general,
            character_threshold: character,
          }
        : null,
    region:
      regionSel && hasQuery && maxBoxes !== null && iouOk
        ? {
            type: "region",
            provider: regionSel.provider,
            queries: {
              localizable_terms: region.localizable,
              custom: region.custom,
              fixed: FIXED_QUERIES.filter((f) => region.fixed.includes(f)),
            },
            max_boxes_per_query: maxBoxes,
            merge_related: merge.related,
            overlap_iou: overlapIou ?? DEFAULT_REGION_MERGE.iou,
          }
        : null,
    description:
      llmSel && maxTerms !== null
        ? {
            type: "description",
            provider: llmSel.provider,
            references: {
              character: desc.character,
              localizable: desc.localizable,
              other_general: desc.otherGeneral,
              regions: desc.regions,
            },
            max_reference_terms: maxTerms,
            ...(promptForRun(promptChoice) ? { prompt: promptForRun(promptChoice) } : {}),
          }
        : null,
  };
  /** 完整采集中这一步是否参与运行（勾选且可用） */
  const stepOn = (k: StepKey) => steps[k] && avail[k].state === "ok";
  const used: StepKey[] = mode === "full" ? STEP_KEYS.filter(stepOn) : [MODE_STEP[mode]];
  const canRun =
    selection !== null &&
    count > 0 &&
    used.length > 0 &&
    used.every((k) => avail[k].state === "ok" && runOf[k] !== null) &&
    !annotate.isPending;

  const submit = () => {
    if (!canRun || !selection) return;
    const runs = used.map((k) => runOf[k]).filter((r): r is AnnotatorRun => r !== null);
    const sent: Record<AnnotateConflictCode, string | null> = {
      model_unavailable: tagger.modelId,
      llm_unavailable: desc.provider,
      region_unavailable: region.provider,
    };
    annotate.mutate(
      { selection, runs },
      {
        onSuccess: () => {
          // 选择保持不变：标注之后常常还要对同一批资源继续操作
          showToast({ kind: "success", title: t.annotateDialog.started(count) });
          onClose();
        },
        onError: (e) => {
          // 所选的提示词预设或版本在提交前已被删除：刷新列表（选择回到内置预设）
          const path = e instanceof ApiRequestError ? e.details?.path : undefined;
          if (typeof path === "string" && /^runs\[\d+\]\.prompt/.test(path)) {
            showToast({ kind: "error", title: t.annotateDialog.promptGone });
            void qc.invalidateQueries({ queryKey: promptKeys.list });
            return;
          }
          const c = annotateConflict(e, (code) => sent[code]);
          if (!c) {
            showToast({ kind: "error", title: annotateErrorText(e) });
            return;
          }
          setConflict(c);
          void qc.invalidateQueries({
            queryKey:
              c.code === "model_unavailable" ? annotationKeys.models : annotationKeys.annotators,
          });
        },
      },
    );
  };

  // ---------- 模式（tablist） ----------

  const tabRefs = useRef<Partial<Record<AnnotateMode, HTMLButtonElement | null>>>({});
  // 数据加载完才出现表单：焦点还在弹窗本身时移到选中的模式上
  // biome-ignore lint/correctness/useExhaustiveDependencies: 只在表单出现时执行一次
  useLayoutEffect(() => {
    const active = document.activeElement;
    if (!active || active === document.body || active.getAttribute("role") === "dialog") {
      tabRefs.current[mode]?.focus();
    }
  }, []);
  const onTabKey = (e: KeyboardEvent<HTMLButtonElement>) => {
    const i = ANNOTATE_MODES.indexOf(mode);
    const last = ANNOTATE_MODES.length - 1;
    const to =
      e.key === "ArrowRight"
        ? (i + 1) % ANNOTATE_MODES.length
        : e.key === "ArrowLeft"
          ? (i + last) % ANNOTATE_MODES.length
          : e.key === "Home"
            ? 0
            : e.key === "End"
              ? last
              : -1;
    const next = ANNOTATE_MODES[to];
    if (!next) return;
    e.preventDefault();
    setMode(next);
    tabRefs.current[next]?.focus();
  };

  // ---------- 各部分 ----------

  const goSettings = (section: SettingsSection) => (
    <Button
      size="sm"
      icon={<Settings />}
      aria-label={t.annotateDialog.goSettingsLabel(t.settings.sections[section])}
      onClick={() => ui.openSettings(section)}
    >
      {t.annotateDialog.goSettings}
    </Button>
  );

  const noneText = (key: StepKey) =>
    key === "tagger"
      ? t.annotateDialog.noModel
      : key === "region"
        ? t.annotateDialog.noRegion
        : t.annotateDialog.noLlm;

  /** 不可用的原因（图标 + 文字）；没有配置或凭据缺失时附设置的入口（409 的入口在警示条上） */
  const problem = (key: StepKey): ReactNode => {
    const a = avail[key];
    if (a.state === "ok") return null;
    const text =
      a.state === "none"
        ? noneText(key)
        : a.state === "credential"
          ? t.annotateDialog.credentialMissing
          : (problemText(a.conflict.problem) ?? t.errors.byCode[a.conflict.code]);
    return (
      <span className={s.unavailable}>
        <span
          id={`${ids}-${key}-problem`}
          className={cx(s.problem, a.state === "none" && s.problemMuted)}
        >
          <CircleAlert aria-hidden="true" />
          {text}
        </span>
        {a.state === "blocked" ? null : goSettings(STEP_SECTION[key])}
      </span>
    );
  };

  const destOf = (k: DestKind) => {
    const source = k === "disagreement" ? null : settings.autofill[k];
    const fill =
      k === "tags" || k === "rating"
        ? source === WD14
        : k === "items"
          ? source !== null && source === region.provider
          : k === "nl"
            ? source !== null && source === desc.provider
            : false;
    return { source, fill };
  };
  const sourceLabel = (source: string | null) => {
    if (source === null) return t.common.noneOption;
    const a = annotators.find((x) => x.provider === source);
    return a && source !== WD14 ? annotatorLabel(a) : source;
  };
  /** 结果的去向；compact（完整采集）时去向相同的类合成一行 */
  const destination = (kinds: DestKind[], compact = false) => {
    const lines: { kinds: DestKind[]; source: string | null; fill: boolean }[] = [];
    for (const k of kinds) {
      const d = destOf(k);
      const prev = lines[lines.length - 1];
      if (
        compact &&
        prev &&
        k !== "disagreement" &&
        prev.source === d.source &&
        prev.fill === d.fill
      ) {
        prev.kinds.push(k);
      } else {
        lines.push({ kinds: [k], ...d });
      }
    }
    return (
      <div className={s.destList}>
        {lines.map((line) => {
          const k = line.kinds[0] as DestKind;
          return (
            <div key={line.kinds.join()} className={s.dest}>
              <span className={s.destKind}>
                {line.kinds.map((x) => t.annotateDialog.destKind[x]).join(" · ")}
              </span>
              {line.fill ? (
                <>
                  <span className={s.fill}>{t.annotateDialog.fill}</span>
                  <span className={s.cond}>
                    {k === "items"
                      ? t.annotateDialog.condItems
                      : k === "nl"
                        ? t.annotateDialog.condNl
                        : t.annotateDialog.condBlank}
                  </span>
                </>
              ) : null}
              <span className={s.review}>
                <Inbox aria-hidden="true" />
                {t.annotateDialog.review}
              </span>
              {line.fill ? <span className={s.cond}>{t.annotateDialog.condRest}</span> : null}
              {k === "disagreement" ? (
                <span className={s.cond}>{t.annotateDialog.condDisagreement}</span>
              ) : (
                <button
                  type="button"
                  className={s.autofillLink}
                  onClick={() => ui.openSettings("autofill")}
                >
                  {t.annotateDialog.autofill(sourceLabel(line.source))}
                  <ExternalLink aria-hidden="true" />
                </button>
              )}
            </div>
          );
        })}
      </div>
    );
  };

  /** 查询或参考里的词条来自哪里：前面参与运行的步骤，或基准 */
  const sourceBadge = (from: number[]) =>
    from.length > 0 ? (
      <span className={s.dep}>
        <ArrowLeft aria-hidden="true" />
        {t.annotateDialog.includes(from.join("、"))}
      </span>
    ) : (
      <span className={s.source}>{t.annotateDialog.sourceBase}</span>
    );
  const fromSteps = (keys: StepKey[]) =>
    mode === "full" ? keys.flatMap((k) => (stepOn(k) ? [STEP_KEYS.indexOf(k) + 1] : [])) : [];

  const modelSelect = (id: string, labelled: boolean) => (
    <select
      id={id}
      className={cx(u.select, s.modelSelect)}
      aria-label={labelled ? undefined : t.annotateDialog.model}
      aria-invalid={avail.tagger.state === "blocked" || undefined}
      aria-describedby={avail.tagger.state === "blocked" ? `${ids}-tagger-problem` : undefined}
      value={tagger.modelId ?? ""}
      onChange={(e) => {
        const m = wd14.find((x) => x.model_id === e.target.value);
        if (!m) return;
        changed("model_unavailable");
        // 换了模型：阈值换成新模型的默认值
        setTagger((cur) => ({
          ...cur,
          modelId: m.model_id,
          general: String(m.thresholds.general),
          character: String(m.thresholds.character),
        }));
      }}
    >
      {wd14.map((m) => (
        <option key={m.model_id} value={m.model_id}>
          {m.model_id}
        </option>
      ))}
    </select>
  );

  const regionGroups: PickerGroup[] = [
    {
      key: "region",
      label: t.annotateDialog.regionGroup,
      options: regionList.map((a) => ({
        value: a.provider,
        name: regionProviderName(a.provider) ?? a.provider,
        detail: a.model,
        disabled: a.problem !== null,
        problem: a.problem === "credential_missing" ? t.annotateDialog.credentialMissing : null,
      })),
    },
  ];
  const llmGroups: PickerGroup[] = [];
  for (const a of llmList) {
    const name = llmProviderName(a.provider) ?? a.provider;
    let g = llmGroups.find((x) => x.key === name);
    if (!g) {
      g = { key: name, label: name, problem: null, options: [] };
      llmGroups.push(g);
    }
    if (a.problem === "credential_missing") g.problem = t.annotateDialog.credentialMissing;
    g.options.push({ value: a.provider, name, detail: a.model, disabled: a.problem !== null });
  }

  const picker = (key: "region" | "description", id: string, labelledBy?: string) => {
    const a = avail[key];
    const bad = a.state === "credential" || a.state === "blocked";
    return (
      <ProviderPicker
        id={id}
        label={labelledBy ? undefined : t.annotateDialog.provider}
        labelledBy={labelledBy}
        groups={key === "region" ? regionGroups : llmGroups}
        value={key === "region" ? region.provider : desc.provider}
        onChange={(v) => {
          if (key === "region") {
            changed("region_unavailable");
            setRegion((r) => ({ ...r, provider: v }));
          } else {
            changed("llm_unavailable");
            setDesc((d) => ({ ...d, provider: v }));
          }
        }}
        icon={key === "region" ? <Box aria-hidden="true" /> : <Bot aria-hidden="true" />}
        manageLabel={key === "region" ? t.annotateDialog.manageRegion : t.annotateDialog.manageLlm}
        onManage={() => ui.openSettings(STEP_SECTION[key])}
        invalid={bad}
        describedBy={bad ? `${ids}-${key}-problem` : undefined}
      />
    );
  };

  /** 提供方一行：没有可选的时只有原因与入口；否则为下拉，凭据缺失或 409 时在旁边说明 */
  const providerControl = (key: StepKey, compact: boolean) => {
    if (avail[key].state === "none") return problem(key);
    const control =
      key === "tagger"
        ? modelSelect(compact ? `${ids}-step-model` : `${ids}-model`, !compact)
        : picker(
            key,
            compact ? `${ids}-step-${key}` : `${ids}-${key}`,
            compact ? undefined : `${ids}-${key}-label`,
          );
    return (
      <>
        {control}
        {key === "tagger" && !compact && model ? (
          <span className={s.meta}>
            {model.input_size ? `${WD14} · ${model.input_size} px` : WD14}
          </span>
        ) : null}
        {problem(key)}
      </>
    );
  };

  const taggerFields = (compact: boolean) => {
    const off = avail.tagger.state === "none";
    return (
      <div className={cx(s.fields, off && s.fieldsDisabled)}>
        {compact ? null : (
          <Row label={t.annotateDialog.model} htmlFor={off ? undefined : `${ids}-model`}>
            {providerControl("tagger", false)}
          </Row>
        )}
        <Row compact={compact} label={t.annotateDialog.kinds} group>
          <span className={s.checks}>
            {KINDS.map((k) => (
              <Check
                key={k}
                checked={tagger.kinds.includes(k)}
                disabled={off}
                onChange={(on) => setTagger((cur) => ({ ...cur, kinds: toggle(cur.kinds, k, on) }))}
              >
                {t.annotateDialog.kind[k]}
              </Check>
            ))}
          </span>
        </Row>
        <Row compact={compact} label={t.annotateDialog.generalThreshold} htmlFor={`${ids}-general`}>
          <NumberInput
            id={`${ids}-general`}
            value={tagger.general}
            valid={general !== null}
            min={0.01}
            max={0.99}
            step={0.01}
            disabled={off}
            onChange={(v) => setTagger((cur) => ({ ...cur, general: v }))}
          />
        </Row>
        <Row
          compact={compact}
          label={t.annotateDialog.characterThreshold}
          htmlFor={`${ids}-character`}
        >
          <NumberInput
            id={`${ids}-character`}
            value={tagger.character}
            valid={character !== null}
            min={0.01}
            max={0.99}
            step={0.01}
            disabled={off}
            onChange={(v) => setTagger((cur) => ({ ...cur, character: v }))}
          />
        </Row>
        <Row compact={compact} label={t.annotateDialog.destination}>
          {destination(
            KINDS.filter((k) => tagger.kinds.includes(k)),
            compact,
          )}
        </Row>
      </div>
    );
  };

  const regionFields = (compact: boolean) => {
    const off = avail.region.state === "none";
    return (
      <div className={cx(s.fields, off && s.fieldsDisabled)}>
        {compact ? null : (
          <Row label={t.annotateDialog.provider} labelId={`${ids}-region-label`}>
            {providerControl("region", false)}
          </Row>
        )}
        <Row compact={compact} label={t.annotateDialog.queries} group>
          <div className={s.queries}>
            <div className={s.queryLine}>
              <label className={s.switchLabel}>
                <input
                  type="checkbox"
                  role="switch"
                  aria-checked={region.localizable}
                  className={s.switch}
                  checked={region.localizable}
                  disabled={off}
                  onChange={(e) => setRegion((r) => ({ ...r, localizable: e.target.checked }))}
                />
                {t.annotateDialog.localizableTerms}
              </label>
              {sourceBadge(fromSteps(["tagger"]))}
              {FIXED_QUERIES.map((f) => (
                <Check
                  key={f}
                  mono
                  disabled={off}
                  checked={region.fixed.includes(f)}
                  onChange={(on) => setRegion((r) => ({ ...r, fixed: toggle(r.fixed, f, on) }))}
                >
                  {f}
                </Check>
              ))}
            </div>
            <div className={s.queryLine}>
              <CustomQueries
                id={`${ids}-custom`}
                value={region.custom}
                disabled={off}
                onChange={(custom) => setRegion((r) => ({ ...r, custom }))}
              />
            </div>
          </div>
        </Row>
        <Row compact={compact} label={t.annotateDialog.maxBoxes} htmlFor={`${ids}-boxes`}>
          <NumberInput
            id={`${ids}-boxes`}
            value={region.maxBoxes}
            valid={maxBoxes !== null}
            min={1}
            max={16}
            step={1}
            disabled={off}
            onChange={(v) => setRegion((r) => ({ ...r, maxBoxes: v }))}
          />
        </Row>
        <Row compact={compact} label={t.annotateDialog.duplicates} group>
          <span className={s.checks}>
            <Check
              checked={merge.related}
              disabled={off}
              title={t.annotateDialog.mergeRelatedHint}
              onChange={(on) => setMerge({ related: on })}
            >
              {t.annotateDialog.mergeRelated}
            </Check>
            <span className={cx(s.inline, !merge.related && s.inlineOff)}>
              <label htmlFor={`${ids}-iou`}>{t.annotateDialog.overlapIou}</label>
              <NumberInput
                id={`${ids}-iou`}
                value={merge.iou}
                valid={iouOk}
                min={MIN_OVERLAP_IOU}
                max={MAX_OVERLAP_IOU}
                step={0.05}
                disabled={off || !merge.related}
                onChange={(v) => setMerge({ iou: v })}
              />
            </span>
          </span>
        </Row>
        <Row compact={compact} label={t.annotateDialog.destination}>
          {destination(["items"], compact)}
        </Row>
      </div>
    );
  };

  /** 提示词：预设、版本（最新或固定的 vN）与「管理」（设置 · LLM 提示词，定位到所选的预设） */
  const promptControl = (off: boolean) => {
    const sel = descPresets.find((p) => p.preset_id === promptChoice.preset);
    const latest = sel?.latest.version ?? 1;
    return (
      <span className={cx(s.inline, s.wrap)}>
        <select
          className={cx(u.select, s.promptSelect)}
          aria-label={t.annotateDialog.promptPreset}
          value={promptChoice.preset}
          disabled={off}
          onChange={(e) => choosePrompt({ preset: e.target.value, version: null })}
        >
          {descPresets.map((p) => (
            <option key={p.preset_id} value={p.preset_id}>
              {p.builtin ? t.annotateDialog.promptBuiltin(p.name) : p.name}
            </option>
          ))}
          {/* 列表没有内置预设（读取失败）：仍可以用它 */}
          {sel ? null : (
            <option value={promptChoice.preset}>
              {t.annotateDialog.promptBuiltin(t.annotateDialog.promptBuiltinName)}
            </option>
          )}
        </select>
        <select
          className={cx(u.select, s.versionSelect)}
          aria-label={t.annotateDialog.promptVersion}
          value={promptChoice.version === null ? "" : String(promptChoice.version)}
          // 内置预设只有一个版本，随程序更新
          disabled={off || !sel || sel.builtin}
          onChange={(e) =>
            choosePrompt({
              preset: promptChoice.preset,
              version: e.target.value === "" ? null : Number(e.target.value),
            })
          }
        >
          <option value="">{t.annotateDialog.promptLatest(latest)}</option>
          {Array.from({ length: latest }, (_, i) => latest - i).map((v) => (
            <option key={v} value={String(v)}>
              {t.annotateDialog.promptVersionOption(v)}
            </option>
          ))}
        </select>
        <Button
          size="sm"
          variant="ghost"
          icon={<Settings />}
          aria-label={t.annotateDialog.managePromptsLabel}
          onClick={() => ui.openSettings("prompts", promptChoice.preset)}
        >
          {t.annotateDialog.managePrompts}
        </Button>
        {presetsFailed ? (
          <span className={cx(s.problem, s.problemMuted)} role="note">
            <CircleAlert aria-hidden="true" />
            {t.annotateDialog.promptsLoadFailed}
          </span>
        ) : null}
      </span>
    );
  };

  const descFields = (compact: boolean) => {
    const off = avail.description.state === "none";
    const flag = (key: "character" | "localizable" | "otherGeneral") => (
      <Check
        key={key}
        disabled={off}
        checked={desc[key]}
        onChange={(on) => setDesc((d) => ({ ...d, [key]: on }))}
      >
        {t.annotateDialog.refs[key]}
      </Check>
    );
    return (
      <div className={cx(s.fields, off && s.fieldsDisabled)}>
        {compact ? null : (
          <Row label={t.annotateDialog.provider} labelId={`${ids}-description-label`}>
            {providerControl("description", false)}
          </Row>
        )}
        <Row compact={compact} label={t.annotateDialog.prompt} labelId={`${ids}-prompt-label`}>
          {promptControl(off)}
        </Row>
        <Row compact={compact} label={t.annotateDialog.termRefs} group>
          <span className={s.checks}>
            {flag("character")}
            {flag("localizable")}
            {flag("otherGeneral")}
            {sourceBadge(fromSteps(["tagger", "region"]))}
          </span>
        </Row>
        <Row compact={compact} label={t.annotateDialog.maxTerms} htmlFor={`${ids}-terms`}>
          <span className={s.inline}>
            <span aria-hidden="true">{t.annotateDialog.maxTermsBefore}</span>
            <NumberInput
              id={`${ids}-terms`}
              value={desc.maxTerms}
              valid={maxTerms !== null}
              min={0}
              max={128}
              step={1}
              disabled={off}
              onChange={(v) => setDesc((d) => ({ ...d, maxTerms: v }))}
            />
            <span aria-hidden="true">{t.annotateDialog.maxTermsAfter}</span>
          </span>
        </Row>
        <Row compact={compact} label={t.annotateDialog.regionRefs} group>
          <span className={s.checks}>
            <Check
              disabled={off}
              checked={desc.regions}
              onChange={(on) => setDesc((d) => ({ ...d, regions: on }))}
            >
              {t.annotateDialog.regionRef}
            </Check>
            <span className={s.meta}>{t.annotateDialog.regionRefNote}</span>
          </span>
        </Row>
        <Row compact={compact} label={t.annotateDialog.destination}>
          {destination(["nl", "disagreement"], compact)}
        </Row>
      </div>
    );
  };

  const fieldsOf: Record<StepKey, (compact: boolean) => ReactNode> = {
    tagger: taggerFields,
    region: regionFields,
    description: descFields,
  };
  const callText = (key: StepKey) =>
    key === "description" ? `${formatCount(count)}–${formatCount(count * 2)}` : formatCount(count);
  const callLabel: Record<StepKey, string> = {
    tagger: t.annotateDialog.estimateKind.local,
    region: t.annotateDialog.estimateKind.region,
    description: t.annotateDialog.estimateKind.llm,
  };
  const callIcon: Record<StepKey, ReactNode> = {
    tagger: <Cpu aria-hidden="true" />,
    region: <Box aria-hidden="true" />,
    description: <Bot aria-hidden="true" />,
  };

  const fullSteps = (
    <ol className={s.steps}>
      {STEP_KEYS.map((key, i) => {
        const ok = avail[key].state === "ok";
        const on = stepOn(key);
        const open = on && expanded[key];
        const stepName = t.annotateDialog.steps[key];
        return (
          <li key={key} className={s.step}>
            <span className={cx(s.stepNum, !on && s.stepNumOff)} aria-hidden="true">
              {i + 1}
            </span>
            <fieldset className={s.stepCard}>
              <legend className="visually-hidden">
                {t.annotateDialog.stepLegend(i + 1, stepName)}
              </legend>
              <div className={s.stepHead}>
                <label className={s.stepCheck}>
                  <input
                    type="checkbox"
                    className={u.checkbox}
                    checked={on}
                    disabled={!ok}
                    aria-describedby={ok ? undefined : `${ids}-${key}-problem`}
                    onChange={(e) => setSteps((st) => ({ ...st, [key]: e.target.checked }))}
                  />
                  <span className={s.stepName}>{stepName}</span>
                </label>
                {providerControl(key, true)}
                {key === "tagger" && on && !open ? (
                  <span className={s.summary}>
                    {t.annotateDialog.taggerSummary(
                      KINDS.filter((k) => tagger.kinds.includes(k))
                        .map((k) => t.annotateDialog.kind[k])
                        .join(" · "),
                      tagger.general,
                      tagger.character,
                    )}
                  </span>
                ) : null}
                <span className={s.spacer} />
                {on ? (
                  <span className={s.stepCalls}>
                    {callLabel[key]} <span className={s.mono}>{callText(key)}</span>
                  </span>
                ) : null}
                {on ? (
                  <IconButton
                    size="sm"
                    label={t.annotateDialog.stepParams(stepName)}
                    aria-expanded={open}
                    onClick={() => setExpanded((x) => ({ ...x, [key]: !x[key] }))}
                  >
                    {open ? <ChevronUp /> : <ChevronDown />}
                  </IconButton>
                ) : null}
              </div>
              {open ? <div className={s.stepBody}>{fieldsOf[key](true)}</div> : null}
              {on && !open ? (
                <div className={s.stepBody}>
                  <Row compact label={t.annotateDialog.destination}>
                    {key === "tagger"
                      ? destination(
                          KINDS.filter((k) => tagger.kinds.includes(k)),
                          true,
                        )
                      : key === "region"
                        ? destination(["items"], true)
                        : destination(["nl", "disagreement"], true)}
                  </Row>
                </div>
              ) : null}
            </fieldset>
          </li>
        );
      })}
    </ol>
  );

  return (
    <>
      <div className={s.tabsWrap}>
        <div className={s.tabs} role="tablist" aria-label={t.annotateDialog.modesLabel}>
          {ANNOTATE_MODES.map((m) => {
            const Icon = MODE_ICONS[m];
            const a = m === "full" ? null : avail[MODE_STEP[m]];
            return (
              <button
                key={m}
                ref={(el) => {
                  tabRefs.current[m] = el;
                }}
                type="button"
                role="tab"
                id={`${ids}-tab-${m}`}
                aria-selected={mode === m}
                aria-controls={`${ids}-panel`}
                tabIndex={mode === m ? 0 : -1}
                className={cx(s.tab, mode === m && s.tabActive)}
                onClick={() => setMode(m)}
                onKeyDown={onTabKey}
              >
                <Icon aria-hidden="true" />
                {t.annotateDialog.modes[m]}
                {m !== "full" && a && a.state !== "ok" ? (
                  <>
                    <CircleAlert
                      className={cx(s.tabAlert, a.state !== "none" && s.tabAlertBad)}
                      aria-hidden="true"
                    />
                    <span className="visually-hidden">
                      {a.state === "none"
                        ? noneText(MODE_STEP[m])
                        : a.state === "credential"
                          ? t.annotateDialog.credentialMissing
                          : t.annotateDialog.blocked}
                    </span>
                  </>
                ) : null}
              </button>
            );
          })}
        </div>
      </div>
      <div
        id={`${ids}-panel`}
        role="tabpanel"
        aria-labelledby={`${ids}-tab-${mode}`}
        className={s.body}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
            e.preventDefault();
            submit();
          }
        }}
      >
        {conflict ? (
          <div className={s.banner} role="alert">
            <CircleAlert aria-hidden="true" />
            <span className={s.bannerTitle}>{t.annotateDialog.blocked}</span>
            <span className={cx(s.mono, s.bannerCode)}>{conflict.code}</span>
            {conflict.provider ? (
              <span className={s.mono}>{sourceLabel(conflict.provider)}</span>
            ) : null}
            {problemText(conflict.problem) ? <span>{problemText(conflict.problem)}</span> : null}
            <span className={s.spacer} />
            {goSettings(conflictSection(conflict.code))}
          </div>
        ) : null}
        {mode === "full" ? fullSteps : fieldsOf[MODE_STEP[mode]](false)}
      </div>
      <footer className={cx(u.dialogFooter, s.footer)}>
        <div className={s.estimate}>
          <span className={s.estimateLabel}>{t.annotateDialog.estimate}</span>
          <span className={s.estimateValues} aria-live="polite">
            {canRun
              ? used.map((k) => (
                  <span key={k} className={s.estimateItem}>
                    {callIcon[k]}
                    {callLabel[k]}
                    <span className={s.mono}>{callText(k)}</span>
                  </span>
                ))
              : t.common.none}
          </span>
        </div>
        <span className={s.spacer} />
        <Button onClick={onClose}>{t.common.cancel}</Button>
        <Button
          variant="primary"
          icon={<Sparkles />}
          kbd={`${modLabel} ↵`}
          disabled={!canRun}
          onClick={submit}
        >
          {t.annotateDialog.submit}
        </Button>
      </footer>
    </>
  );
}

// ---------- 行与字段 ----------

function Row({
  label,
  htmlFor,
  labelId,
  compact,
  group,
  children,
}: {
  label: string;
  /** 单个原生控件：标签指向它 */
  htmlFor?: string;
  /** 自定义控件用 aria-labelledby 指向标签 */
  labelId?: string;
  compact?: boolean;
  /** 一组控件：fieldset + legend */
  group?: boolean;
  children: ReactNode;
}) {
  if (group) {
    return (
      <fieldset className={cx(s.row, compact && s.rowCompact)}>
        <legend className={s.label}>{label}</legend>
        <div className={s.value}>{children}</div>
      </fieldset>
    );
  }
  return (
    <div className={cx(s.row, compact && s.rowCompact)}>
      {htmlFor ? (
        <label className={s.label} htmlFor={htmlFor}>
          {label}
        </label>
      ) : (
        <span id={labelId} className={s.label}>
          {label}
        </span>
      )}
      <div className={s.value}>{children}</div>
    </div>
  );
}

function Check({
  checked,
  onChange,
  children,
  mono,
  disabled,
  title,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  children: ReactNode;
  mono?: boolean;
  disabled?: boolean;
  /** 悬停时的说明 */
  title?: string;
}) {
  return (
    <label className={cx(s.check, mono && s.mono)} title={title}>
      <input
        type="checkbox"
        className={u.checkbox}
        checked={checked}
        disabled={disabled}
        onChange={(e) => onChange(e.target.checked)}
      />
      {children}
    </label>
  );
}

function NumberInput({
  id,
  value,
  valid,
  min,
  max,
  step,
  disabled,
  onChange,
}: {
  id: string;
  value: string;
  valid: boolean;
  min: number;
  max: number;
  step: number;
  disabled?: boolean;
  onChange: (v: string) => void;
}) {
  return (
    <input
      id={id}
      className={cx(u.input, s.number, !valid && s.invalid)}
      type="number"
      min={min}
      max={max}
      step={step}
      value={value}
      disabled={disabled}
      aria-invalid={!valid || undefined}
      onChange={(e) => onChange(e.target.value)}
    />
  );
}

/** 自定义查询：Enter 添加，输入为空时 Backspace 移除最后一个 */
function CustomQueries({
  id,
  value,
  onChange,
  disabled,
}: {
  id: string;
  value: string[];
  onChange: (v: string[]) => void;
  disabled?: boolean;
}) {
  const [input, setInput] = useState("");
  const q = normalizeQuery(input);
  const full = value.length >= MAX_CUSTOM_QUERIES;
  const canAdd = q !== null && !full && !value.includes(q);
  const add = () => {
    if (!canAdd || q === null) return;
    onChange([...value, q]);
    setInput("");
  };
  return (
    <span className={s.chips}>
      {value.map((c) => (
        <span key={c} className={s.chip}>
          <span className={s.mono}>{c}</span>
          <button
            type="button"
            className={s.chipRemove}
            aria-label={t.annotateDialog.removeQuery(c)}
            title={t.annotateDialog.removeQuery(c)}
            disabled={disabled}
            onClick={() => onChange(value.filter((x) => x !== c))}
          >
            <X aria-hidden="true" />
          </button>
        </span>
      ))}
      <input
        id={id}
        className={cx(u.input, s.chipInput)}
        aria-label={t.annotateDialog.customInput}
        placeholder={t.annotateDialog.customInput}
        value={input}
        maxLength={64}
        spellCheck={false}
        autoComplete="off"
        disabled={disabled || full}
        onChange={(e) => setInput(e.target.value)}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === "Enter" && !(e.ctrlKey || e.metaKey)) {
            e.preventDefault();
            add();
          } else if (e.key === "Backspace" && input === "" && value.length > 0) {
            e.preventDefault();
            onChange(value.slice(0, -1));
          }
        }}
      />
      <Button size="sm" icon={<Plus />} disabled={disabled || !canAdd} onClick={add}>
        {t.annotateDialog.addQuery}
      </Button>
      <span className={s.meta}>
        {t.annotateDialog.queryCount(value.length, MAX_CUSTOM_QUERIES)}
      </span>
    </span>
  );
}
