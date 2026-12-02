// 「运行标注」对话框：选择模型（GET /api/models 中可用的 WD14 模型，记住上次的选择）、
// 类型（tags、rating）、阈值 general / character（预填模型的默认值），用当前的 Selection 提交 POST /api/annotate。
import { useEffect, useId, useMemo, useState } from "react";
import { useAnnotate, useModels } from "../../api/annotation";
import { ApiRequestError } from "../../api/client";
import { errorText } from "../../api/errorText";
import type { Model, ModelProblem, Selection } from "../../api/types";
import { Dialog } from "../../components/Dialog";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import s from "./AnnotateDialog.module.css";

const MODEL_KEY = "descrit.annotateModel";
const KINDS = ["tags", "rating"] as const;
type Kind = (typeof KINDS)[number];

function rememberedModel(): string | null {
  try {
    return localStorage.getItem(MODEL_KEY);
  } catch {
    return null;
  }
}

function parseThreshold(v: string): number | null {
  const n = Number(v);
  return Number.isFinite(n) && n > 0 && n < 1 ? n : null;
}

/** 提交失败的提示：model_unavailable 附上 details.problem 的文案 */
export function annotateErrorText(e: unknown): string {
  if (e instanceof ApiRequestError && e.code === "model_unavailable") {
    const p = e.details?.problem as ModelProblem | undefined;
    if (p && p in t.modelProblem) return `${errorText(e)} · ${t.modelProblem[p]}`;
  }
  return errorText(e);
}

export function AnnotateDialog({
  open,
  selection,
  count,
  onClose,
}: {
  open: boolean;
  selection: Selection | null;
  count: number;
  onClose: () => void;
}) {
  const formId = useId();
  const models = useModels(open);
  const annotate = useAnnotate();
  const available = useMemo<Model[]>(
    () =>
      (models.data?.items ?? []).filter(
        (m) => m.status === "available" && m.provider === "builtin:wd14",
      ),
    [models.data],
  );
  const [modelId, setModelId] = useState<string | null>(null);
  const [kinds, setKinds] = useState<Kind[]>(["tags", "rating"]);
  const [general, setGeneral] = useState("");
  const [character, setCharacter] = useState("");
  const model = available.find((m) => m.model_id === modelId) ?? null;

  // 打开时：上次选择的模型（仍可用时），否则第一个可用模型
  useEffect(() => {
    if (!open || available.length === 0) return;
    setModelId((cur) => {
      if (cur && available.some((m) => m.model_id === cur)) return cur;
      const last = rememberedModel();
      return available.find((m) => m.model_id === last)?.model_id ?? available[0]?.model_id ?? null;
    });
  }, [open, available]);

  // 阈值预填模型的默认值：只在换了模型时预填，模型列表重新拉取（事件、加载状态变化）不覆盖已输入的值
  const modelKey = model?.model_id ?? null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: 按模型 id 预填，不随模型对象的刷新
  useEffect(() => {
    if (!model) return;
    setGeneral(String(model.thresholds.general));
    setCharacter(String(model.thresholds.character));
  }, [modelKey]);

  const g = parseThreshold(general);
  const c = parseThreshold(character);
  const canSubmit =
    !!model && !!selection && kinds.length > 0 && g !== null && c !== null && !annotate.isPending;

  const submit = () => {
    if (!canSubmit || !model || !selection || g === null || c === null) return;
    try {
      localStorage.setItem(MODEL_KEY, model.model_id);
    } catch {
      // 忽略
    }
    annotate.mutate(
      {
        selection,
        runs: [
          {
            type: "tagger",
            provider: "builtin:wd14",
            model_id: model.model_id,
            kinds: KINDS.filter((k) => kinds.includes(k)),
            general_threshold: g,
            character_threshold: c,
          },
        ],
      },
      {
        onSuccess: () => {
          // 选择保持不变：标注之后常常还要对同一批资源继续操作（发起抽检、加入集合）
          showToast({ kind: "success", title: t.annotateDialog.started(count) });
          onClose();
        },
        onError: (e) => showToast({ kind: "error", title: annotateErrorText(e) }),
      },
    );
  };

  return (
    <Dialog
      open={open}
      title={t.annotateDialog.title}
      onClose={onClose}
      style={{ width: 460 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" disabled={!canSubmit} onClick={submit}>
            {t.annotateDialog.submit}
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
        <div className={s.row}>
          <span className={s.label}>{t.annotateDialog.target}</span>
          <span className={s.value}>{t.selection.selected(count)}</span>
        </div>
        <div className={s.row}>
          <label className={s.label} htmlFor={`${formId}-model`}>
            {t.annotateDialog.model}
          </label>
          {available.length > 0 ? (
            <select
              id={`${formId}-model`}
              className={cx(u.select, s.control)}
              value={modelId ?? ""}
              onChange={(e) => setModelId(e.target.value)}
            >
              {available.map((m) => (
                <option key={m.model_id} value={m.model_id}>
                  {m.name === m.model_id ? m.model_id : `${m.name} · ${m.model_id}`}
                </option>
              ))}
            </select>
          ) : (
            <span className={s.muted}>{models.isPending ? "" : t.annotateDialog.noModel}</span>
          )}
        </div>
        <fieldset className={s.row}>
          <legend className={s.label}>{t.annotateDialog.kinds}</legend>
          <span className={s.checks}>
            {KINDS.map((k) => (
              <label key={k} className={s.check}>
                <input
                  type="checkbox"
                  className={u.checkbox}
                  checked={kinds.includes(k)}
                  onChange={() =>
                    setKinds((cur) => (cur.includes(k) ? cur.filter((x) => x !== k) : [...cur, k]))
                  }
                />
                {t.annotateDialog.kind[k]}
              </label>
            ))}
          </span>
        </fieldset>
        <label className={s.row}>
          <span className={s.label}>{t.annotateDialog.generalThreshold}</span>
          <input
            className={cx(u.input, s.number, g === null && s.invalid)}
            type="number"
            min={0.01}
            max={0.99}
            step={0.01}
            value={general}
            onChange={(e) => setGeneral(e.target.value)}
          />
        </label>
        <label className={s.row}>
          <span className={s.label}>{t.annotateDialog.characterThreshold}</span>
          <input
            className={cx(u.input, s.number, c === null && s.invalid)}
            type="number"
            min={0.01}
            max={0.99}
            step={0.01}
            value={character}
            onChange={(e) => setCharacter(e.target.value)}
          />
        </label>
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}
