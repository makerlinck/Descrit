// 词表 · 参考词库（S9）：按优先顺序排列（上下按钮调整，POST …/order）；每行名称、来源（模型 / 文件名）、
// 词条数、启用开关。「导入…」（自定义词库）：文件与格式（CSV 的表头与列号）、名称、分类预设（默认 booru）→
// 导入后进入分类映射。详情：来源分类映射表（含「排除」）、浏览参考词条并「设为等价…」、删除（模型登记的只能停用）。

import { ArrowDown, ArrowUp, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useSearchParams } from "react-router";
import { errorText } from "../../api/errorText";
import { usePaging } from "../../api/paging";
import {
  REFERENCE_CATEGORIES,
  type ReferenceCategory,
  type ReferenceTermMatch,
  type ReferenceVocabulary,
  type ReferenceVocabularyImport,
} from "../../api/types";
import {
  useAddEquivalence,
  useDeleteReferenceVocabulary,
  useImportReferenceVocabulary,
  useOrderReferenceVocabularies,
  usePatchReferenceVocabulary,
  useReferenceBrowse,
  useReferenceVocabularies,
  useReferenceVocabulary,
} from "../../api/vocab";
import { ConfirmDialog, Dialog } from "../../components/Dialog";
import s from "../../components/page.module.css";
import { TermChip } from "../../components/TermChip";
import { showToast } from "../../components/toast";
import { Button, cx, IconButton, uiStyles as u } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { formatCount } from "../../lib/format";
import { TermPicker } from "./TermPicker";
import v from "./Vocab.module.css";

const ROW = 44;

export function ReferencesTab() {
  const [params, setParams] = useSearchParams();
  const list = useReferenceVocabularies();
  const vocabs = list.data ?? [];
  const selected = params.get("vocab");
  const order = useOrderReferenceVocabularies();
  const patch = usePatchReferenceVocabulary();
  const [importing, setImporting] = useState(false);
  const onError = (e: unknown) => showToast({ kind: "error", title: errorText(e) });
  const select = (id: string | null) => {
    const p = new URLSearchParams(params);
    if (id) p.set("vocab", id);
    else p.delete("vocab");
    setParams(p, { replace: true });
  };
  const move = (i: number, delta: number) => {
    const ids = vocabs.map((x) => x.vocabulary_id);
    const j = i + delta;
    if (j < 0 || j >= ids.length) return;
    [ids[i], ids[j]] = [ids[j] as string, ids[i] as string];
    order.mutate(ids, { onError });
  };

  return (
    <div className={s.body}>
      <div className={s.main}>
        <div className={s.toolbar}>
          <span className={cx(s.muted, s.grow)}>{t.vocab.tabs.references}</span>
          <Button size="sm" onClick={() => setImporting(true)}>
            {t.vocab.import}
          </Button>
        </div>
        <ul
          className={s.listScroll}
          aria-label={t.vocab.referenceListLabel}
          style={{ margin: 0, padding: 0, listStyle: "none" }}
        >
          {vocabs.map((x, i) => (
            <li
              key={x.vocabulary_id}
              className={cx(s.listRow, x.vocabulary_id === selected && s.rowSelected)}
              style={{ height: ROW }}
            >
              <span className={v.orderButtons}>
                <IconButton
                  size="sm"
                  label={t.vocab.moveUp(x.name)}
                  disabled={i === 0 || order.isPending}
                  onClick={() => move(i, -1)}
                >
                  <ArrowUp />
                </IconButton>
                <IconButton
                  size="sm"
                  label={t.vocab.moveDown(x.name)}
                  disabled={i === vocabs.length - 1 || order.isPending}
                  onClick={() => move(i, 1)}
                >
                  <ArrowDown />
                </IconButton>
              </span>
              <button
                type="button"
                className={cx(v.rowButton, s.grow)}
                aria-current={x.vocabulary_id === selected ? "true" : undefined}
                onClick={() => select(x.vocabulary_id)}
              >
                <span className={v.name}>{x.name}</span>
                <span className={v.muted}>
                  {x.origin.kind === "model"
                    ? t.vocab.origin.model
                    : (x.origin.file_name ?? t.vocab.origin.file)}
                </span>
                <span className={cx(v.mono, s.grow)} style={{ textAlign: "right" }}>
                  {t.vocab.termCount(x.term_count)}
                </span>
              </button>
              <label className={v.check}>
                <input
                  type="checkbox"
                  role="switch"
                  aria-checked={x.enabled}
                  className={u.checkbox}
                  aria-label={`${t.vocab.enabled} ${x.name}`}
                  checked={x.enabled}
                  onChange={(e) =>
                    patch.mutate(
                      { id: x.vocabulary_id, patch: { enabled: e.target.checked } },
                      { onError },
                    )
                  }
                />
                {t.vocab.enabled}
              </label>
            </li>
          ))}
        </ul>
      </div>
      {selected ? <ReferenceDetail id={selected} onClose={() => select(null)} /> : null}
      {importing ? (
        <ImportDialog
          onClose={() => setImporting(false)}
          onImported={(id) => {
            setImporting(false);
            select(id);
          }}
        />
      ) : null}
    </div>
  );
}

/** 文件名去掉扩展名 */
function baseName(fileName: string): string {
  return fileName.replace(/\.[^.]+$/, "");
}

/** 按扩展名判断导入格式（不区分大小写）；认不出时为 null（保持当前选择） */
export function formatOf(fileName: string): ReferenceVocabularyImport["format"] | null {
  const ext = /\.([^.]+)$/.exec(fileName)?.[1]?.toLowerCase();
  if (ext === "json") return "json";
  if (ext === "txt") return "lines";
  if (ext === "csv") return "csv";
  return null;
}

function ReferenceDetail({ id, onClose }: { id: string; onClose: () => void }) {
  const vocab = useReferenceVocabulary(id);
  const patch = usePatchReferenceVocabulary();
  const remove = useDeleteReferenceVocabulary();
  const browse = useReferenceBrowse(id);
  const addEq = useAddEquivalence();
  const [map, setMap] = useState<Record<string, ReferenceCategory>>({});
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [equivalentFor, setEquivalentFor] = useState<ReferenceTermMatch | null>(null);
  const x = vocab.data;
  // 上一次从服务端同步到表单的映射：表单与它不同即有未保存的修改，重新拉取（事件、他处修改）时保留这些修改
  const synced = useRef<Record<string, ReferenceCategory> | null>(null);
  useEffect(() => {
    if (!x) return;
    const server = Object.fromEntries(x.source_categories.map((c) => [c.value, c.maps_to]));
    setMap((cur) => {
      const prev = synced.current;
      synced.current = server;
      const edited = prev !== null && Object.keys(cur).some((k) => cur[k] !== prev[k]);
      return edited ? { ...server, ...cur } : server;
    });
  }, [x]);
  const items = useMemo(() => browse.data?.pages.flatMap((p) => p.items) ?? [], [browse.data]);
  const paging = usePaging(browse);
  const onError = (e: unknown) => showToast({ kind: "error", title: errorText(e) });
  if (!x) return <aside className={s.detail} />;
  const dirty = x.source_categories.some((c) => map[c.value] !== c.maps_to);
  return (
    <aside
      className={s.detail}
      aria-label={x.name}
      style={{ display: "flex", flexDirection: "column" }}
    >
      <section className={s.section}>
        <h2 className={s.sectionHead}>
          <span className={cx(v.name, s.grow)}>{x.name}</span>
          <IconButton size="sm" label={t.common.close} onClick={onClose}>
            <X />
          </IconButton>
        </h2>
        <span className={v.muted}>
          {x.origin.kind === "model" ? t.vocab.origin.model : (x.origin.file_name ?? "")} ·{" "}
          {t.vocab.termCount(x.term_count)}
        </span>
      </section>
      <section className={s.section} aria-label={t.vocab.mapping}>
        <h3 className={s.sectionHead}>{t.vocab.mapping}</h3>
        <table className={v.table}>
          <thead>
            <tr>
              <th>{t.vocab.sourceCategory}</th>
              <th>{t.vocab.count}</th>
              <th>{t.vocab.mapsTo}</th>
            </tr>
          </thead>
          <tbody>
            {x.source_categories.map((c) => (
              <tr key={c.value}>
                <td>{c.value || t.vocab.sourceEmpty}</td>
                <td>{formatCount(c.count)}</td>
                <td>
                  <select
                    className={u.select}
                    aria-label={`${t.vocab.mapsTo} ${c.value || t.vocab.sourceEmpty}`}
                    value={map[c.value] ?? c.maps_to}
                    onChange={(e) =>
                      setMap((m) => ({ ...m, [c.value]: e.target.value as ReferenceCategory }))
                    }
                  >
                    {REFERENCE_CATEGORIES.map((rc) => (
                      <option key={rc} value={rc}>
                        {t.vocab.referenceCategory[rc]}
                      </option>
                    ))}
                  </select>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        <div className={v.actions}>
          <Button
            size="sm"
            variant="primary"
            disabled={!dirty || patch.isPending}
            onClick={() => patch.mutate({ id, patch: { category_map: map } }, { onError })}
          >
            {t.vocab.saveMapping}
          </Button>
          {x.origin.kind === "file" ? (
            <Button size="sm" danger onClick={() => setConfirmDelete(true)}>
              {t.vocab.delete}
            </Button>
          ) : null}
        </div>
      </section>
      <h3 className={s.sectionHead} style={{ padding: "12px 20px 4px" }}>
        {t.vocab.browse}
      </h3>
      <VirtualList
        items={items}
        rowHeight={36}
        getKey={(r) => r.reference_term_id}
        label={t.vocab.referenceTermsLabel}
        paging={paging}
        renderRow={(r) => (
          <>
            <TermChip raw name={r.name} category={r.category} small />
            <span className={cx(v.mono, s.grow)}>
              {r.count === null ? "" : formatCount(r.count)}
            </span>
            {r.library_term ? (
              <span className={v.muted}>
                {t.vocab.equivalentBadge} {r.library_term.name}
              </span>
            ) : (
              <Button size="sm" variant="ghost" onClick={() => setEquivalentFor(r)}>
                {t.vocab.setEquivalent}
              </Button>
            )}
          </>
        )}
      />
      <ConfirmDialog
        open={confirmDelete}
        title={t.vocab.delete}
        message={t.vocab.deleteConfirm(x.name)}
        confirmLabel={t.vocab.delete}
        danger
        busy={remove.isPending}
        onClose={() => setConfirmDelete(false)}
        onConfirm={() => {
          setConfirmDelete(false);
          remove.mutate(id, { onSuccess: onClose, onError });
        }}
      />
      {equivalentFor ? (
        <Dialog
          open
          title={t.vocab.setEquivalent}
          onClose={() => setEquivalentFor(null)}
          style={{ width: 420 }}
          footer={<Button onClick={() => setEquivalentFor(null)}>{t.common.cancel}</Button>}
        >
          <div className={v.form}>
            <TermChip raw name={equivalentFor.name} category={equivalentFor.category} small />
            <TermPicker
              label={t.vocab.addEquivalent}
              onPick={(p) => {
                if (p.kind !== "library") return;
                addEq.mutate(
                  {
                    a: { kind: "reference", reference_term_id: equivalentFor.reference_term_id },
                    b: { kind: "library", term_id: p.term.term_id },
                  },
                  { onSuccess: () => setEquivalentFor(null), onError },
                );
              }}
            />
          </div>
        </Dialog>
      ) : null}
    </aside>
  );
}

function ImportDialog({
  onClose,
  onImported,
}: {
  onClose: () => void;
  onImported: (id: string) => void;
}) {
  const imp = useImportReferenceVocabulary();
  const [file, setFile] = useState<File | null>(null);
  const [name, setName] = useState("");
  const [format, setFormat] = useState<ReferenceVocabularyImport["format"]>("csv");
  const [hasHeader, setHasHeader] = useState(false);
  const [nameCol, setNameCol] = useState("0");
  const [catCol, setCatCol] = useState("1");
  const [countCol, setCountCol] = useState("2");
  const [preset, setPreset] = useState<"booru" | "none">("booru");
  const col = (raw: string): number | null => {
    const n = Number(raw);
    return raw.trim() === "" ? null : Number.isInteger(n) && n >= 0 ? n : null;
  };
  const canSubmit = !!file && name.trim().length > 0 && !imp.isPending;
  const submit = () => {
    if (!file || !canSubmit) return;
    const options: ReferenceVocabularyImport = {
      name: name.trim(),
      format,
      enabled: true,
      category_preset: preset,
      ...(format === "csv"
        ? {
            csv: {
              has_header: hasHeader,
              name_column: col(nameCol) ?? 0,
              category_column: col(catCol),
              count_column: col(countCol),
            },
          }
        : {}),
    };
    imp.mutate(
      { file, options },
      {
        onSuccess: (vocab: ReferenceVocabulary) => onImported(vocab.vocabulary_id),
        onError: (e) => showToast({ kind: "error", title: errorText(e) }),
      },
    );
  };
  return (
    <Dialog
      open
      title={t.vocab.importTitle}
      onClose={onClose}
      style={{ width: 480 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" disabled={!canSubmit} onClick={submit}>
            {t.vocab.doImport}
          </Button>
        </>
      }
    >
      <form
        className={v.form}
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <label className={v.formRow}>
          <span className={v.muted}>{t.vocab.file}</span>
          <input
            type="file"
            aria-label={t.vocab.file}
            onChange={(e) => {
              const f = e.target.files?.[0] ?? null;
              const prevAuto = file ? baseName(file.name) : "";
              setFile(f);
              if (!f) return;
              // 名称还是上一个文件自动填的（或为空）时跟着换；格式每次按扩展名重新判断
              if (!name || name === prevAuto) setName(baseName(f.name));
              const detected = formatOf(f.name);
              if (detected) setFormat(detected);
            }}
          />
        </label>
        <label className={v.formRow}>
          <span className={v.muted}>{t.vocab.vocabName}</span>
          <input
            className={u.input}
            value={name}
            maxLength={120}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <label className={v.formRow}>
          <span className={v.muted}>{t.vocab.format}</span>
          <select
            className={u.select}
            value={format}
            onChange={(e) => setFormat(e.target.value as ReferenceVocabularyImport["format"])}
          >
            {(["csv", "json", "lines"] as const).map((f) => (
              <option key={f} value={f}>
                {t.vocab.formats[f]}
              </option>
            ))}
          </select>
        </label>
        {format === "csv" ? (
          <>
            <label className={v.check}>
              <input
                type="checkbox"
                className={u.checkbox}
                checked={hasHeader}
                onChange={(e) => setHasHeader(e.target.checked)}
              />
              {t.vocab.hasHeader}
            </label>
            {(
              [
                [t.vocab.nameColumn, nameCol, setNameCol],
                [t.vocab.categoryColumn, catCol, setCatCol],
                [t.vocab.countColumn, countCol, setCountCol],
              ] as const
            ).map(([label, value, set]) => (
              <label key={label} className={v.formRow}>
                <span className={v.muted}>{label}</span>
                <input
                  className={cx(u.input, v.number)}
                  inputMode="numeric"
                  value={value}
                  onChange={(e) => set(e.target.value)}
                />
              </label>
            ))}
          </>
        ) : null}
        <label className={v.formRow}>
          <span className={v.muted}>{t.vocab.preset}</span>
          <select
            className={u.select}
            value={preset}
            onChange={(e) => setPreset(e.target.value as "booru" | "none")}
          >
            <option value="booru">{t.vocab.presets.booru}</option>
            <option value="none">{t.vocab.presets.none}</option>
          </select>
        </label>
        <button type="submit" hidden />
      </form>
    </Dialog>
  );
}
