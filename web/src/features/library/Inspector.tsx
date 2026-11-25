// 右侧检查器：单选显示详情，多选显示计数与缩略图（plan §4.3）。
import { Folder, X } from "lucide-react";
import { useState } from "react";
import { useBaseline } from "../../api/annotation";
import { thumbUrl } from "../../api/client";
import { errorText } from "../../api/errorText";
import { useAsset, usePatchAsset } from "../../api/hooks";
import type { AssetDetail, AssetSummary, Source } from "../../api/types";
import { BaselineSummary } from "../../components/BaselineSummary";
import { showToast } from "../../components/toast";
import { Button, cx, IconButton, StateBadge, StateDot, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import {
  formatBytes,
  formatCount,
  formatDateTime,
  formatDimensions,
  formatMime,
  shortHash,
} from "../../lib/format";
import { modLabel } from "../../lib/keys";
import s from "./Inspector.module.css";

export function sourceImporterLabel(importer: string): string {
  return t.source.importer[importer] ?? importer;
}

export function SourceList({ sources }: { sources: readonly Source[] }) {
  return (
    <ul className={s.sources}>
      {sources.map((src) => (
        <li key={src.source_id} className={s.source}>
          <div className={s.sourceHead}>
            <span className={s.sourceImporter}>{sourceImporterLabel(src.importer)}</span>
            <span className={s.sourceTime}>{formatDateTime(src.fetched_at)}</span>
          </div>
          <span className={s.mono} title={src.original_name}>
            {src.original_name}
          </span>
          {src.original_path ? (
            <span className={cx(s.mono, s.muted)} title={src.original_path}>
              {src.original_path}
            </span>
          ) : null}
          {src.site || src.author ? (
            <span className={s.muted}>{[src.site, src.author].filter(Boolean).join(" · ")}</span>
          ) : null}
          {src.url ? (
            <a
              className={cx(s.mono, s.link)}
              href={src.url}
              target="_blank"
              rel="noreferrer noopener"
            >
              {src.url}
            </a>
          ) : null}
        </li>
      ))}
    </ul>
  );
}

export function FileInfo({ asset }: { asset: AssetSummary }) {
  return (
    <dl className={s.info}>
      <dt>{t.inspector.dimensions}</dt>
      <dd>{formatDimensions(asset.width, asset.height)}</dd>
      <dt>{t.inspector.format}</dt>
      <dd>{formatMime(asset.mime)}</dd>
      <dt>{t.inspector.size}</dt>
      <dd>{formatBytes(asset.byte_size)}</dd>
      <dt>{t.inspector.imported}</dt>
      <dd>{formatDateTime(asset.imported_at)}</dd>
      {asset.trashed_at ? (
        <>
          <dt>{t.inspector.trashed}</dt>
          <dd>{formatDateTime(asset.trashed_at)}</dd>
        </>
      ) : null}
      <dt>{t.inspector.origin}</dt>
      <dd>{t.library.origin[asset.origin]}</dd>
      <dt>{t.inspector.hash}</dt>
      <dd className={s.hash} title={asset.asset_id}>
        {asset.asset_id}
      </dd>
    </dl>
  );
}

export function CollectionChips({
  detail,
  onOpenCollection,
}: {
  detail: AssetDetail;
  onOpenCollection: (id: string) => void;
}) {
  if (detail.collections.length === 0)
    return <span className={s.muted}>{t.inspector.noCollections}</span>;
  return (
    <div className={s.chips}>
      {detail.collections.map((c) => (
        <button
          key={c.collection_id}
          type="button"
          className={s.collectionChip}
          onClick={() => onOpenCollection(c.collection_id)}
        >
          <Folder aria-hidden="true" />
          {c.name}
        </button>
      ))}
    </div>
  );
}

function TitleEditor({ detail }: { detail: AssetDetail }) {
  const [editing, setEditing] = useState(false);
  const [value, setValue] = useState(detail.title);
  const patch = usePatchAsset();
  const commit = () => {
    setEditing(false);
    const title = value.trim().slice(0, 200);
    if (!title || title === detail.title) return;
    patch.mutate(
      { id: detail.asset_id, title },
      { onError: (e) => showToast({ kind: "error", title: errorText(e) }) },
    );
  };
  if (editing) {
    return (
      <input
        className={cx(u.input, s.titleInput)}
        aria-label={t.inspector.title}
        // biome-ignore lint/a11y/noAutofocus: 进入编辑时直接输入
        autoFocus
        value={value}
        maxLength={200}
        onChange={(e) => setValue(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          e.stopPropagation();
          if (e.key === "Enter") commit();
          if (e.key === "Escape") {
            setValue(detail.title);
            setEditing(false);
          }
        }}
      />
    );
  }
  return (
    <button
      type="button"
      className={s.title}
      title={t.inspector.editTitle}
      onClick={() => {
        setValue(detail.title);
        setEditing(true);
      }}
    >
      {detail.title}
    </button>
  );
}

function Single({ id, onOpenCollection }: { id: string; onOpenCollection: (id: string) => void }) {
  const asset = useAsset(id);
  const baseline = useBaseline(id);
  const b = baseline.data?.asset_id === id ? baseline.data : undefined;
  const d = asset.data;
  return (
    <div className={s.single}>
      <div className={s.preview}>
        <img src={thumbUrl(id, 512)} alt="" draggable={false} />
      </div>
      {d ? (
        <>
          <div className={s.block}>
            <div className={s.titleRow}>
              <TitleEditor key={`${d.asset_id}:${d.title}`} detail={d} />
              <span className={s.short}>{shortHash(d.asset_id)}</span>
            </div>
            <div className={s.badgeRow}>
              <StateBadge
                state={b?.review_state ?? d.review_state}
                revision={b?.revision ?? d.revision}
                locked={
                  (b?.protected ?? d.protected) && (b?.review_state ?? d.review_state) === "draft"
                }
              />
            </div>
          </div>
          {b && b.review_state !== "empty" ? (
            <section className={s.block}>
              <h4 className={s.blockTitle}>
                {t.inspector.baseline}{" "}
                <span className={s.blockCount}>{t.library.revision(b.revision)}</span>
              </h4>
              <BaselineSummary content={b.content} terms={b.terms} small />
            </section>
          ) : null}
          <section className={s.block}>
            <h4 className={s.blockTitle}>{t.inspector.file}</h4>
            <FileInfo asset={d} />
          </section>
          <section className={s.block}>
            <h4 className={s.blockTitle}>
              {t.inspector.sources} <span className={s.blockCount}>{d.sources.length}</span>
            </h4>
            <SourceList sources={d.sources} />
          </section>
          <section className={s.block}>
            <h4 className={s.blockTitle}>{t.inspector.collections}</h4>
            <CollectionChips detail={d} onOpenCollection={onOpenCollection} />
          </section>
        </>
      ) : null}
    </div>
  );
}

function Multi({
  count,
  total,
  allMode,
  loadedSelected,
  onSelectAll,
  onClear,
}: {
  count: number;
  total: number;
  allMode: boolean;
  loadedSelected: readonly AssetSummary[];
  onSelectAll: () => void;
  onClear: () => void;
}) {
  const byState = new Map<string, number>();
  for (const a of loadedSelected)
    byState.set(a.review_state, (byState.get(a.review_state) ?? 0) + 1);
  return (
    <div className={s.multi}>
      <header className={s.multiHeader}>
        <span className={s.multiTitle}>{t.selection.selected(count)}</span>
        {allMode ? <span className={s.muted}>{t.selection.fromFilter(total)}</span> : null}
        <span className={s.spacer} />
        {count < total ? (
          <Button size="sm" variant="ghost" kbd={`${modLabel} A`} onClick={onSelectAll}>
            {t.selection.selectAll}
          </Button>
        ) : null}
        <IconButton size="sm" label={t.selection.clearSelection} onClick={onClear}>
          <X />
        </IconButton>
      </header>
      <div className={s.thumbs}>
        {loadedSelected.slice(0, 4).map((a) => (
          <div key={a.asset_id} className={s.thumb}>
            <img src={thumbUrl(a.asset_id)} alt="" draggable={false} />
            <span className={s.thumbDot}>
              <StateDot state={a.review_state} small locked={a.protected} />
            </span>
          </div>
        ))}
      </div>
      <div className={s.stateSummary}>
        {[...byState.entries()].map(([state, n]) => (
          <span key={state} className={s.stateCount}>
            <StateDot state={state as AssetSummary["review_state"]} small />
            {t.library.reviewState[state as AssetSummary["review_state"]]} {formatCount(n)}
          </span>
        ))}
      </div>
      <section className={s.block}>
        <h4 className={s.blockTitle}>
          {t.selection.selectedItems} <span className={s.blockCount}>{formatCount(count)}</span>
        </h4>
        <ul className={s.selectedList}>
          {loadedSelected.slice(0, 200).map((a) => (
            <li key={a.asset_id} className={s.selectedItem}>
              <StateDot state={a.review_state} small locked={a.protected} />
              <span className={s.selectedTitle}>{a.title}</span>
              <span className={s.selectedMeta}>
                {t.library.reviewState[a.review_state]} · {t.library.revision(a.revision)}
              </span>
            </li>
          ))}
        </ul>
      </section>
    </div>
  );
}

export function Inspector({
  singleId,
  count,
  total,
  allMode,
  loadedSelected,
  scopeLabel,
  onSelectAll,
  onClear,
  onOpenCollection,
  inert,
}: {
  singleId: string | null;
  count: number;
  total: number;
  allMode: boolean;
  loadedSelected: readonly AssetSummary[];
  scopeLabel: string;
  onSelectAll: () => void;
  onClear: () => void;
  onOpenCollection: (id: string) => void;
  /** 单图视图盖在资源库上时不可交互 */
  inert?: boolean;
}) {
  return (
    <aside className={s.inspector} aria-label={t.inspector.label} inert={inert}>
      {singleId ? (
        <Single id={singleId} onOpenCollection={onOpenCollection} />
      ) : count > 1 ? (
        <Multi
          count={count}
          total={total}
          allMode={allMode}
          loadedSelected={loadedSelected}
          onSelectAll={onSelectAll}
          onClear={onClear}
        />
      ) : (
        <div className={s.scope}>
          <span className={s.scopeName}>{scopeLabel}</span>
          <span className={s.muted}>{t.library.count(total)}</span>
        </div>
      )}
    </aside>
  );
}
