// 发起抽检（plan §4.3）：标题、抽样率、合格率阈值，可展开设置种子与缺陷阈值；
// 用当前 Selection 实时预览（300 ms 去抖）可入批数、三类跳过数与抽中数。确定后进入批次详情。
// 资源库的批量操作条传入选择；抽检页的「新建」先选一个集合（手动或智能）。
import { useEffect, useId, useMemo, useState } from "react";
import { useNavigate } from "react-router";
import { errorText } from "../../api/errorText";
import { useCollections } from "../../api/hooks";
import { useBatchPreview, useCreateBatch } from "../../api/review";
import type { Selection } from "../../api/types";
import { Dialog } from "../../components/Dialog";
import { showToast } from "../../components/toast";
import { Button, cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import s from "../library/AnnotateDialog.module.css";

const PREVIEW_DEBOUNCE_MS = 300;

/** 0–1 之间的比例；输入可以是 0.05 或 5%（按百分数） */
export function parseRate(raw: string): number | null {
  const v = raw.trim();
  if (!v) return null;
  const pct = v.endsWith("%");
  const n = Number(pct ? v.slice(0, -1) : v);
  if (!Number.isFinite(n)) return null;
  const r = pct || n > 1 ? n / 100 : n;
  return r > 0 && r <= 1 ? r : null;
}

export function CreateBatchDialog({
  open,
  selection,
  count,
  chooseCollection,
  onClose,
}: {
  open: boolean;
  /** 资源库的当前选择；抽检页新建时为 null（先选集合） */
  selection: Selection | null;
  count?: number | null;
  chooseCollection?: boolean;
  onClose: () => void;
}) {
  const formId = useId();
  const navigate = useNavigate();
  const create = useCreateBatch();
  const collections = useCollections();
  const [title, setTitle] = useState("");
  const [rate, setRate] = useState("0.05");
  const [threshold, setThreshold] = useState("0.95");
  const [more, setMore] = useState(false);
  const [seed, setSeed] = useState("");
  const [defect, setDefect] = useState("");
  const [collectionId, setCollectionId] = useState("");

  useEffect(() => {
    if (!open) return;
    setTitle("");
    setSeed("");
    setDefect("");
    setMore(false);
  }, [open]);

  const sel: Selection | null = useMemo(() => {
    if (!chooseCollection) return selection;
    return collectionId
      ? { kind: "filter", filter: { status: "active", collection_id: collectionId } }
      : null;
  }, [chooseCollection, selection, collectionId]);

  const r = parseRate(rate);
  const th = parseRate(threshold);
  const dt = defect.trim() ? parseRate(defect) : undefined;

  // 预览：选择与抽样率 300 ms 内不再变化时请求
  const [debounced, setDebounced] = useState<{ sel: Selection; rate: number } | null>(null);
  useEffect(() => {
    if (!open || !sel || r === null) {
      setDebounced(null);
      return;
    }
    const id = setTimeout(() => setDebounced({ sel, rate: r }), PREVIEW_DEBOUNCE_MS);
    return () => clearTimeout(id);
  }, [open, sel, r]);
  const preview = useBatchPreview(debounced?.sel ?? null, debounced?.rate ?? 0);
  const p = preview.data;

  // 只按与当前选择、抽样率对应的预览决定能否提交（去抖中或 placeholderData 的旧预览不算）
  const previewCurrent =
    debounced !== null &&
    debounced.sel === sel &&
    debounced.rate === r &&
    preview.isSuccess &&
    !preview.isPlaceholderData;
  const canSubmit =
    open &&
    !!sel &&
    title.trim().length > 0 &&
    r !== null &&
    th !== null &&
    dt !== null &&
    previewCurrent &&
    (p?.eligible ?? 0) > 0 &&
    !create.isPending;

  const submit = () => {
    if (!canSubmit || !sel || r === null || th === null || dt === null) return;
    create.mutate(
      {
        title: title.trim(),
        selection: sel,
        sample_rate: r,
        pass_threshold: th,
        ...(dt !== undefined ? { defect_threshold: dt } : {}),
        ...(seed.trim() ? { sample_seed: seed.trim() } : {}),
      },
      {
        onSuccess: (b) => {
          showToast({ kind: "success", title: t.batch.created(b.title) });
          onClose();
          navigate(`/review/${b.batch_id}`);
        },
        onError: (e) => showToast({ kind: "error", title: errorText(e) }),
      },
    );
  };

  const manualAndSmart = (collections.data ?? []).filter(
    (c) => c.kind === "manual" || c.kind === "smart",
  );

  return (
    <Dialog
      open={open}
      title={t.batch.create}
      onClose={onClose}
      style={{ width: 480 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" disabled={!canSubmit} onClick={submit}>
            {t.batch.create}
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
        {chooseCollection ? (
          <div className={s.row}>
            <label className={s.label} htmlFor={`${formId}-collection`}>
              {t.batch.fields.collection}
            </label>
            <select
              id={`${formId}-collection`}
              className={cx(u.select, s.control)}
              value={collectionId}
              onChange={(e) => setCollectionId(e.target.value)}
            >
              <option value="" />
              {manualAndSmart.map((c) => (
                <option key={c.collection_id} value={c.collection_id}>
                  {c.name}
                </option>
              ))}
            </select>
          </div>
        ) : count !== undefined && count !== null ? (
          <div className={s.row}>
            <span className={s.label}>{t.annotateDialog.target}</span>
            <span className={s.value}>{t.selection.selected(count)}</span>
          </div>
        ) : null}
        <label className={s.row}>
          <span className={s.label}>{t.batch.fields.title}</span>
          <input
            className={cx(u.input, s.control)}
            value={title}
            maxLength={120}
            onChange={(e) => setTitle(e.target.value)}
          />
        </label>
        <label className={s.row}>
          <span className={s.label}>{t.batch.fields.sampleRate}</span>
          <input
            className={cx(u.input, s.number, r === null && s.invalid)}
            value={rate}
            inputMode="decimal"
            onChange={(e) => setRate(e.target.value)}
          />
        </label>
        <label className={s.row}>
          <span className={s.label}>{t.batch.fields.passThreshold}</span>
          <input
            className={cx(u.input, s.number, th === null && s.invalid)}
            value={threshold}
            inputMode="decimal"
            onChange={(e) => setThreshold(e.target.value)}
          />
        </label>
        <div className={s.row}>
          <Button size="sm" variant="ghost" aria-expanded={more} onClick={() => setMore((v) => !v)}>
            {t.batch.fields.more}
          </Button>
        </div>
        {more ? (
          <>
            <label className={s.row}>
              <span className={s.label}>{t.batch.fields.seed}</span>
              <input
                className={cx(u.input, s.control)}
                value={seed}
                maxLength={64}
                onChange={(e) => setSeed(e.target.value)}
              />
            </label>
            <label className={s.row}>
              <span className={s.label}>{t.batch.fields.defectThreshold}</span>
              <input
                className={cx(u.input, s.number, dt === null && s.invalid)}
                value={defect}
                inputMode="decimal"
                placeholder={th !== null ? String(Math.max(1 - th, 0.01).toFixed(2)) : ""}
                onChange={(e) => setDefect(e.target.value)}
              />
            </label>
          </>
        ) : null}
        <div className={s.row} aria-live="polite" data-batch-preview="">
          {p ? (
            <span className={s.value}>
              {[
                t.batch.preview.eligible(p.eligible),
                t.batch.preview.sampleCount(p.sample_count),
                p.skipped.state > 0 ? t.batch.preview.state(p.skipped.state) : null,
                p.skipped.in_open_batch > 0
                  ? t.batch.preview.inOpenBatch(p.skipped.in_open_batch)
                  : null,
                p.skipped.inactive > 0 ? t.batch.preview.inactive(p.skipped.inactive) : null,
              ]
                .filter(Boolean)
                .join(" · ")}
            </span>
          ) : null}
        </div>
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}
