// 筛选栏与排序（plan §4.3）。筛选条件按契约 AssetFilter：词条包含 / 排除（chip 输入）、审核状态
// （含 protected、有待审提议）、分级、格式、来源、导入时间、最小尺寸；全文条件来自顶栏的全局搜索，
// 这里显示为可移除的标记。
import { ArrowUpDown, Check, ChevronDown, ImageIcon, Trash2, X } from "lucide-react";
import { type ReactNode, type Ref, useRef, useState } from "react";
import { useDataset } from "../../api/datasets";
import { useReviewBatch } from "../../api/review";
import {
  ASSET_MIMES,
  ASSET_ORIGINS,
  ASSET_SORTS,
  type AssetMime,
  type AssetOrigin,
  type AssetSort,
  RATINGS,
  type Rating,
  REVIEW_STATES,
  type ReviewState,
} from "../../api/types";
import { Popover } from "../../components/Popover";
import { Button, cx, IssueDot, StateDot, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import {
  emptyFilter,
  hasConditions,
  type LibraryFilter,
  localDateToTimestamp,
  timestampToLocalDate,
} from "../../lib/filterQuery";
import { formatMime } from "../../lib/format";
import s from "./FilterBar.module.css";
import { type TagFilterHandle, TagFilterInput } from "./TagFilterInput";
import type { FilterUpdate } from "./useLibraryView";

export const THUMB_MIN = 96;
export const THUMB_MAX = 256;

function Dropdown({
  label,
  value,
  active,
  children,
  width = 220,
}: {
  label: string;
  value: string | null;
  active: boolean;
  children: (close: () => void) => ReactNode;
  width?: number;
}) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLButtonElement>(null);
  return (
    <>
      <button
        ref={anchor}
        type="button"
        className={cx(s.chip, active && s.chipActive)}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span className={s.chipLabel}>{label}</span>
        {value ? <span className={s.chipValue}>{value}</span> : null}
        <ChevronDown className={s.chipChevron} aria-hidden="true" />
      </button>
      <Popover
        anchor={anchor}
        open={open}
        onClose={() => setOpen(false)}
        label={label}
        width={width}
      >
        <div className={s.panel}>{children(() => setOpen(false))}</div>
      </Popover>
    </>
  );
}

function summary<T>(values: readonly T[], show: (v: T) => string): string | null {
  if (values.length === 0) return null;
  const first = show(values[0] as T);
  return values.length > 1 ? `${first} ${t.library.filters.more(values.length - 1)}` : first;
}

function toggle<T>(values: readonly T[], v: T): T[] {
  return values.includes(v) ? values.filter((x) => x !== v) : [...values, v];
}

const DAY = 24 * 3600 * 1000;

export function FilterBar({
  filter,
  sort,
  total,
  loading,
  thumbSize,
  onFilter,
  onSort,
  onThumbSize,
  trash,
  onEmptyTrash,
  tagInput,
}: {
  filter: LibraryFilter;
  sort: AssetSort;
  total: number;
  loading: boolean;
  thumbSize: number;
  /** 修改筛选条件；以函数给出时基于调用时的当前条件计算（见 useLibraryView） */
  onFilter: (update: FilterUpdate) => void;
  onSort: (s: AssetSort) => void;
  onThumbSize: (n: number) => void;
  trash: boolean;
  onEmptyTrash: () => void;
  tagInput?: Ref<TagFilterHandle>;
}) {
  const f = t.library.filters;
  // 修改基于调用时的当前条件，不用渲染时的 filter：取反、增删按当前条件计算
  const set = (
    patch: Partial<LibraryFilter> | ((current: LibraryFilter) => Partial<LibraryFilter>),
  ) => onFilter((cur) => ({ ...cur, ...(typeof patch === "function" ? patch(cur) : patch) }));
  const sortAnchor = useRef<HTMLButtonElement>(null);
  const [sortOpen, setSortOpen] = useState(false);

  const sizeValue =
    filter.minWidth !== null || filter.minHeight !== null
      ? f.minSize(filter.minWidth, filter.minHeight)
      : null;
  const timeValue =
    filter.importedAfter || filter.importedBefore
      ? `${filter.importedAfter ? timestampToLocalDate(filter.importedAfter) : "…"} – ${
          filter.importedBefore ? timestampToLocalDate(filter.importedBefore, true) : "…"
        }`
      : null;

  const stateExtras = [
    filter.protected === true ? f.protectedDraft : null,
    filter.hasPendingProposals === true ? f.pendingProposals : null,
    filter.hasIssues === true ? t.library.hasIssues : null,
  ].filter((x): x is string => x !== null);
  const batch = useReviewBatch(filter.reviewBatch?.batch_id ?? null);
  const dataset = useDataset(filter.datasetId);
  // 漏斗跳转带来的 has_* 条件（M3）：每项一个可以移除的 chip
  const hasFlags = (
    [
      ["hasTags", f.has.tags],
      ["hasNl", f.has.nl],
      ["hasItems", f.has.items],
      ["hasRating", f.has.rating],
    ] as const
  ).filter(([key]) => filter[key] !== null);
  const stateValue = summary(
    [...filter.reviewStates.map((v) => t.library.reviewState[v]), ...stateExtras],
    (v) => v,
  );

  return (
    <div className={s.wrap}>
      <TagFilterInput
        handle={tagInput}
        include={filter.tagsInclude}
        exclude={filter.tagsExclude}
        onChange={(update) =>
          set((cur) => {
            const next = update({ include: cur.tagsInclude, exclude: cur.tagsExclude });
            return { tagsInclude: [...next.include], tagsExclude: [...next.exclude] };
          })
        }
      />
      <div className={s.bar}>
        <div className={s.filters}>
          <Dropdown label={f.state} value={stateValue} active={stateValue !== null}>
            {() => (
              <>
                {REVIEW_STATES.map((state: ReviewState) => (
                  <label key={state} className={s.option}>
                    <input
                      type="checkbox"
                      className={u.checkbox}
                      checked={filter.reviewStates.includes(state)}
                      onChange={() =>
                        set((cur) => ({ reviewStates: toggle(cur.reviewStates, state) }))
                      }
                    />
                    <StateDot state={state} />
                    <span className={s.mono}>{t.library.reviewState[state]}</span>
                  </label>
                ))}
                <div className={s.separator} />
                <label className={s.option}>
                  <input
                    type="checkbox"
                    className={u.checkbox}
                    checked={filter.protected === true}
                    onChange={() =>
                      set((cur) => ({ protected: cur.protected === true ? null : true }))
                    }
                  />
                  <StateDot state="draft" locked />
                  <span>{f.protectedDraft}</span>
                </label>
                <label className={s.option}>
                  <input
                    type="checkbox"
                    className={u.checkbox}
                    checked={filter.hasPendingProposals === true}
                    onChange={() =>
                      set((cur) => ({
                        hasPendingProposals: cur.hasPendingProposals === true ? null : true,
                      }))
                    }
                  />
                  <span className={s.pendingIcon} aria-hidden="true" />
                  <span>{f.pendingProposals}</span>
                </label>
                <label className={s.option}>
                  <input
                    type="checkbox"
                    className={u.checkbox}
                    checked={filter.hasIssues === true}
                    onChange={() =>
                      set((cur) => ({ hasIssues: cur.hasIssues === true ? null : true }))
                    }
                  />
                  <IssueDot count={1} />
                  <span>{t.library.hasIssues}</span>
                </label>
              </>
            )}
          </Dropdown>
          <Dropdown
            label={f.rating}
            value={summary(filter.ratings, (v) => t.rating[v])}
            active={filter.ratings.length > 0}
          >
            {() =>
              RATINGS.map((r: Rating) => (
                <label key={r} className={s.option}>
                  <input
                    type="checkbox"
                    className={u.checkbox}
                    checked={filter.ratings.includes(r)}
                    onChange={() => set((cur) => ({ ratings: toggle(cur.ratings, r) }))}
                  />
                  <span className={s.mono}>{t.rating[r]}</span>
                </label>
              ))
            }
          </Dropdown>
          <Dropdown
            label={f.format}
            value={summary(filter.mimes, formatMime)}
            active={filter.mimes.length > 0}
          >
            {() =>
              ASSET_MIMES.map((mime: AssetMime) => (
                <label key={mime} className={s.option}>
                  <input
                    type="checkbox"
                    className={u.checkbox}
                    checked={filter.mimes.includes(mime)}
                    onChange={() => set((cur) => ({ mimes: toggle(cur.mimes, mime) }))}
                  />
                  <span className={s.mono}>{formatMime(mime)}</span>
                </label>
              ))
            }
          </Dropdown>
          <Dropdown
            label={f.origin}
            value={filter.origin ? t.library.origin[filter.origin] : null}
            active={filter.origin !== null}
          >
            {(close) => (
              <>
                {[null, ...ASSET_ORIGINS].map((o: AssetOrigin | null) => (
                  <button
                    key={o ?? "any"}
                    type="button"
                    className={s.optionButton}
                    onClick={() => {
                      set({ origin: o });
                      close();
                    }}
                  >
                    <span className={s.checkSlot}>{filter.origin === o ? <Check /> : null}</span>
                    {o ? t.library.origin[o] : t.jobs.filterAll}
                  </button>
                ))}
              </>
            )}
          </Dropdown>
          <Dropdown label={f.imported} value={timeValue} active={timeValue !== null} width={260}>
            {(close) => (
              <>
                {(
                  [
                    [f.last24h, DAY],
                    [f.last7d, 7 * DAY],
                    [f.last30d, 30 * DAY],
                  ] as const
                ).map(([label, span]) => (
                  <button
                    key={label}
                    type="button"
                    className={s.optionButton}
                    onClick={() => {
                      const after = new Date(Date.now() - span)
                        .toISOString()
                        .replace(/\.\d{3}Z$/, "Z");
                      set({ importedAfter: after, importedBefore: null });
                      close();
                    }}
                  >
                    <span className={s.checkSlot} />
                    {label}
                  </button>
                ))}
                <div className={s.separator} />
                <label className={s.field}>
                  <span>{f.after}</span>
                  <input
                    type="date"
                    className={u.input}
                    value={filter.importedAfter ? timestampToLocalDate(filter.importedAfter) : ""}
                    onChange={(e) => set({ importedAfter: localDateToTimestamp(e.target.value) })}
                  />
                </label>
                <label className={s.field}>
                  <span>{f.before}</span>
                  <input
                    type="date"
                    className={u.input}
                    value={
                      filter.importedBefore ? timestampToLocalDate(filter.importedBefore, true) : ""
                    }
                    onChange={(e) =>
                      set({ importedBefore: localDateToTimestamp(e.target.value, true) })
                    }
                  />
                </label>
                {timeValue ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    className={s.reset}
                    onClick={() => set({ importedAfter: null, importedBefore: null })}
                  >
                    {f.reset}
                  </Button>
                ) : null}
              </>
            )}
          </Dropdown>
          <Dropdown label={f.size} value={sizeValue} active={sizeValue !== null} width={240}>
            {() => (
              <>
                <label className={s.field}>
                  <span>{f.minWidth}</span>
                  <input
                    type="number"
                    min={1}
                    step={1}
                    className={u.input}
                    value={filter.minWidth ?? ""}
                    onChange={(e) =>
                      set({ minWidth: e.target.value ? Number(e.target.value) : null })
                    }
                  />
                </label>
                <label className={s.field}>
                  <span>{f.minHeight}</span>
                  <input
                    type="number"
                    min={1}
                    step={1}
                    className={u.input}
                    value={filter.minHeight ?? ""}
                    onChange={(e) =>
                      set({ minHeight: e.target.value ? Number(e.target.value) : null })
                    }
                  />
                </label>
                {sizeValue ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    className={s.reset}
                    onClick={() => set({ minWidth: null, minHeight: null })}
                  >
                    {f.reset}
                  </Button>
                ) : null}
              </>
            )}
          </Dropdown>
          {filter.reviewBatch ? (
            <span className={cx(s.chip, s.chipActive, s.textChip)}>
              <span className={s.chipValue}>
                {t.batch.filterChip(batch.data?.title ?? t.batch.unknownBatch)}
                {filter.reviewBatch.verdicts?.includes("pending")
                  ? ` · ${t.batch.pendingOnly}`
                  : ""}
              </span>
              <button
                type="button"
                className={s.chipRemove}
                aria-label={f.clear}
                onClick={() => set({ reviewBatch: null })}
              >
                <X />
              </button>
            </span>
          ) : null}
          {filter.datasetId ? (
            <span className={cx(s.chip, s.chipActive, s.textChip)}>
              <span className={s.chipValue}>
                {f.datasetChip(dataset.data?.name ?? t.datasets.title)}
              </span>
              <button
                type="button"
                className={s.chipRemove}
                aria-label={f.clear}
                onClick={() => set({ datasetId: null })}
              >
                <X />
              </button>
            </span>
          ) : null}
          {hasFlags.map(([key, label]) => (
            <span key={key} className={cx(s.chip, s.chipActive, s.textChip)}>
              <span className={s.chipLabel}>{label}</span>
              <span className={s.chipValue}>{filter[key] ? f.has.yes : f.has.no}</span>
              <button
                type="button"
                className={s.chipRemove}
                aria-label={f.clear}
                onClick={() => set({ [key]: null })}
              >
                <X />
              </button>
            </span>
          ))}
          {filter.text.trim() ? (
            <span className={cx(s.chip, s.chipActive, s.textChip)}>
              <span className={s.chipLabel}>{f.text}</span>
              <span className={s.chipValue}>{filter.text.trim()}</span>
              <button
                type="button"
                className={s.chipRemove}
                aria-label={f.clear}
                onClick={() => set({ text: "" })}
              >
                <X />
              </button>
            </span>
          ) : null}
          {hasConditions(filter) ? (
            <Button size="sm" variant="ghost" onClick={() => onFilter(emptyFilter)}>
              {f.clear}
            </Button>
          ) : null}
        </div>
        <div className={s.right}>
          <span className={s.count} aria-live="polite">
            {loading ? "" : t.library.count(total)}
          </span>
          <button
            ref={sortAnchor}
            type="button"
            className={s.sortButton}
            aria-label={t.library.sortLabel}
            title={t.library.sort[sort]}
            aria-expanded={sortOpen}
            onClick={() => setSortOpen((v) => !v)}
          >
            <ArrowUpDown aria-hidden="true" />
            <span>{t.library.sort[sort]}</span>
          </button>
          <Popover
            anchor={sortAnchor}
            open={sortOpen}
            onClose={() => setSortOpen(false)}
            placement="bottom-end"
            label={t.library.sortLabel}
          >
            <div className={u.menu} role="menu">
              {ASSET_SORTS.map((value) => (
                <button
                  key={value}
                  type="button"
                  role="menuitemradio"
                  aria-checked={value === sort}
                  className={u.menuItem}
                  onClick={() => {
                    onSort(value);
                    setSortOpen(false);
                  }}
                >
                  <span className={s.checkSlot}>{value === sort ? <Check /> : null}</span>
                  {t.library.sort[value]}
                </button>
              ))}
            </div>
          </Popover>
          <label className={s.slider} title={t.library.thumbSize}>
            <ImageIcon aria-hidden="true" />
            <input
              type="range"
              min={THUMB_MIN}
              max={THUMB_MAX}
              step={8}
              value={thumbSize}
              aria-label={t.library.thumbSize}
              onChange={(e) => onThumbSize(Number(e.target.value))}
            />
          </label>
          {trash ? (
            <Button
              size="sm"
              danger
              icon={<Trash2 />}
              onClick={onEmptyTrash}
              disabled={loading || total === 0}
            >
              {t.library.emptyTrash}
            </Button>
          ) : null}
        </div>
      </div>
    </div>
  );
}
