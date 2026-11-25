// 单图视图 · 查看模式（基础版，plan §4.3；docs/07 S2）。
// 视图条（返回、标题、状态）· 工具栏 + 画布（缩放、平移、适应窗口、1:1）+ 信息面板 · 胶片条（J / K 切换）。
// 标注与派生两个模式的切换在 M1 隐藏。
import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowLeft, Expand, Hand, ZoomIn } from "lucide-react";
import {
  type PointerEvent as ReactPointerEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { originalUrl, thumbUrl } from "../../api/client";
import { useAsset } from "../../api/hooks";
import type { AssetSummary } from "../../api/types";
import { Button, cx, Kbd, StateBadge, StateDot } from "../../components/ui";
import { t } from "../../i18n/zh";
import {
  formatBytes,
  formatDateTime,
  formatDimensions,
  formatMime,
  formatPercent,
  shortHash,
} from "../../lib/format";
import { isModalOpen, isTypingTarget } from "../../lib/keys";
import { CollectionChips, SourceList } from "../library/Inspector";
import s from "./Viewer.module.css";

const MIN_SCALE = 0.02;
const MAX_SCALE = 16;
const FILM_ITEM = 52;
const FILM_GAP = 6;

type Tool = "pan" | "zoom";

interface ViewState {
  /** 缩放比例；null 表示「适应窗口」 */
  scale: number | null;
  /** 图像中心相对画布中心的偏移（屏幕像素） */
  x: number;
  y: number;
}

function clampScale(v: number) {
  return Math.min(MAX_SCALE, Math.max(MIN_SCALE, v));
}

function Canvas({
  asset,
  tool,
  view,
  onView,
  onSize,
}: {
  asset: { asset_id: string; width: number; height: number };
  tool: Tool;
  view: ViewState;
  onView: (v: ViewState) => void;
  onSize: (w: number, h: number) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 800, h: 600 });
  const [loaded, setLoaded] = useState<string | null>(null);
  const drag = useRef<{ x: number; y: number; vx: number; vy: number; moved: boolean } | null>(
    null,
  );

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const update = () => {
      if (el.clientWidth > 0 && el.clientHeight > 0) {
        setSize({ w: el.clientWidth, h: el.clientHeight });
        onSize(el.clientWidth, el.clientHeight);
      }
    };
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, [onSize]);

  const fit = fitScale(asset, size.w, size.h);
  const scale = view.scale ?? fit;
  const w = asset.width * scale;
  const h = asset.height * scale;
  const left = size.w / 2 - w / 2 + view.x;
  const top = size.h / 2 - h / 2 + view.y;

  const zoomAt = (factor: number, clientX: number, clientY: number) => {
    const rect = ref.current?.getBoundingClientRect();
    const next = clampScale(scale * factor);
    const k = next / scale;
    // 以光标为中心缩放
    const px = clientX - (rect?.left ?? 0) - size.w / 2;
    const py = clientY - (rect?.top ?? 0) - size.h / 2;
    onView({ scale: next, x: px - (px - view.x) * k, y: py - (py - view.y) * k });
  };

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const factor = Math.exp(-e.deltaY * (e.deltaMode === 1 ? 0.05 : 0.0015));
      zoomAt(factor, e.clientX, e.clientY);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  });

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 && e.button !== 1) return;
    drag.current = { x: e.clientX, y: e.clientY, vx: view.x, vy: view.y, moved: false };
    e.currentTarget.setPointerCapture?.(e.pointerId);
  };
  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    if (!d.moved && Math.abs(dx) + Math.abs(dy) < 3) return;
    d.moved = true;
    onView({ scale, x: d.vx + dx, y: d.vy + dy });
  };
  const onPointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    drag.current = null;
    if (d && !d.moved && tool === "zoom") zoomAt(e.altKey ? 1 / 1.5 : 1.5, e.clientX, e.clientY);
  };

  return (
    <div
      ref={ref}
      className={cx(s.canvas, tool === "zoom" ? s.zoomCursor : s.panCursor)}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={() => {
        drag.current = null;
      }}
      onDoubleClick={() => onView({ scale: null, x: 0, y: 0 })}
    >
      <div className={s.imageBox} style={{ left, top, width: w, height: h }}>
        <img className={s.layer} src={thumbUrl(asset.asset_id, 512)} alt="" draggable={false} />
        <img
          className={cx(s.layer, loaded !== asset.asset_id && s.hidden)}
          src={originalUrl(asset.asset_id)}
          alt=""
          draggable={false}
          onLoad={() => setLoaded(asset.asset_id)}
        />
      </div>
    </div>
  );
}

export function fitScale(asset: { width: number; height: number }, cw: number, ch: number): number {
  const margin = 32;
  return Math.min(
    1,
    Math.max(MIN_SCALE, Math.min((cw - margin) / asset.width, (ch - margin) / asset.height)),
  );
}

function Filmstrip({
  items,
  index,
  total,
  queueLabel,
  onPick,
  onNeedMore,
}: {
  items: readonly AssetSummary[];
  index: number;
  total: number;
  queueLabel: string;
  onPick: (id: string) => void;
  onNeedMore: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    horizontal: true,
    count: items.length,
    getScrollElement: () => ref.current,
    estimateSize: () => FILM_ITEM + FILM_GAP,
    overscan: 8,
    initialRect: { width: 1000, height: 72 },
  });
  useEffect(() => {
    if (index >= 0) virtualizer.scrollToIndex(index, { align: "center" });
  }, [index, virtualizer]);
  const virtualItems = virtualizer.getVirtualItems();
  const last = virtualItems[virtualItems.length - 1]?.index ?? 0;
  useEffect(() => {
    if (last >= items.length - 10) onNeedMore();
  }, [last, items.length, onNeedMore]);

  return (
    <footer className={s.filmstrip}>
      <div className={s.queue}>
        <span className={s.queueLabel}>
          {t.viewer.queue} · {queueLabel}
        </span>
        <span className={s.position}>
          {index >= 0 ? t.viewer.position(index + 1, total) : t.viewer.position(0, total)}
          <Kbd>K</Kbd>
          <Kbd>J</Kbd>
        </span>
      </div>
      <div ref={ref} className={s.film} role="listbox" aria-label={t.viewer.filmstripLabel}>
        <div style={{ width: virtualizer.getTotalSize(), height: "100%", position: "relative" }}>
          {virtualItems.map((v) => {
            const a = items[v.index];
            if (!a) return null;
            return (
              <button
                key={a.asset_id}
                type="button"
                role="option"
                aria-selected={v.index === index}
                aria-label={a.title}
                className={cx(s.filmItem, v.index === index && s.filmCurrent)}
                style={{ transform: `translateX(${v.start}px)` }}
                onClick={() => onPick(a.asset_id)}
              >
                <img src={thumbUrl(a.asset_id)} alt="" draggable={false} loading="lazy" />
                <span className={s.filmDot}>
                  <StateDot state={a.review_state} small />
                </span>
              </button>
            );
          })}
        </div>
      </div>
    </footer>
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
  const detail = useAsset(assetId);
  const index = items.findIndex((a) => a.asset_id === assetId);
  const summary = index >= 0 ? items[index] : undefined;
  const asset = detail.data ?? summary;
  const [tool, setTool] = useState<Tool>("pan");
  const [view, setView] = useState<ViewState>({ scale: null, x: 0, y: 0 });
  const canvasSize = useRef({ w: 800, h: 600 });
  // 打开时把焦点移入单图视图（关闭时资源库把焦点还给网格）
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    root.current?.focus({ preventScroll: true });
  }, []);

  // 换图时回到「适应窗口」
  // biome-ignore lint/correctness/useExhaustiveDependencies: 只在切换资源时重置
  useEffect(() => setView({ scale: null, x: 0, y: 0 }), [assetId]);

  // J 越过已加载内容的末尾时：先加载下一页，到达后再前进（仍停留在原资源时）
  const pending = useRef<{ from: string; index: number } | null>(null);

  const go = useCallback(
    (delta: number) => {
      // 不在已加载的列表中（例如通过链接打开）：没有前后，不跳到第一项
      if (index < 0) return;
      const next = index + delta;
      if (next < 0) return;
      const target = items[next];
      if (target) {
        pending.current = null;
        onNavigate(target.asset_id);
      } else if (hasNextPage) {
        pending.current = { from: assetId, index: next };
      }
      if (next >= items.length - 5 && hasNextPage) fetchNextPage();
    },
    [index, items, assetId, onNavigate, hasNextPage, fetchNextPage],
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

  const onSize = useCallback((w: number, h: number) => {
    canvasSize.current = { w, h };
  }, []);

  const setActual = useCallback(() => setView({ scale: 1, x: 0, y: 0 }), []);
  const setFit = useCallback(() => setView({ scale: null, x: 0, y: 0 }), []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (isTypingTarget(e.target) || isModalOpen()) return;
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      switch (e.key) {
        case "Escape":
          e.preventDefault();
          onClose();
          break;
        case "j":
        case "J":
        case "ArrowRight":
          e.preventDefault();
          go(1);
          break;
        case "k":
        case "K":
        case "ArrowLeft":
          e.preventDefault();
          go(-1);
          break;
        case "h":
        case "H":
          setTool("pan");
          break;
        case "z":
        case "Z":
          setTool("zoom");
          break;
        case "f":
        case "F":
          setFit();
          break;
        case "0":
          setActual();
          break;
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [go, onClose, setFit, setActual]);

  const shownScale = asset
    ? (view.scale ?? fitScale(asset, canvasSize.current.w, canvasSize.current.h))
    : 1;

  return (
    <div
      ref={root}
      className={s.viewer}
      role="dialog"
      aria-label={asset?.title ?? t.viewer.notFound}
      tabIndex={-1}
    >
      <div className={s.viewbar}>
        <Button variant="ghost" size="sm" icon={<ArrowLeft />} kbd="Esc" onClick={onClose}>
          {t.viewer.back}
        </Button>
        <span className={s.viewbarSep} />
        <span className={s.viewTitle}>{asset?.title ?? ""}</span>
        {asset ? <span className={s.viewHash}>{shortHash(asset.asset_id)}</span> : null}
        <span className={s.spacer} />
        {asset ? <StateBadge state={asset.review_state} revision={asset.revision} /> : null}
      </div>
      <div className={s.body}>
        <div className={s.tools} role="toolbar" aria-label={t.viewer.tools.pan}>
          <button
            type="button"
            className={cx(s.tool, tool === "pan" && s.toolActive)}
            aria-pressed={tool === "pan"}
            aria-label={t.viewer.tools.pan}
            title={t.viewer.tools.pan}
            onClick={() => setTool("pan")}
          >
            <Hand />
            <Kbd>H</Kbd>
          </button>
          <button
            type="button"
            className={cx(s.tool, tool === "zoom" && s.toolActive)}
            aria-pressed={tool === "zoom"}
            aria-label={t.viewer.tools.zoom}
            title={t.viewer.tools.zoom}
            onClick={() => setTool("zoom")}
          >
            <ZoomIn />
            <Kbd>Z</Kbd>
          </button>
          <button
            type="button"
            className={s.tool}
            aria-label={t.viewer.tools.fit}
            title={t.viewer.tools.fit}
            onClick={setFit}
          >
            <Expand />
            <Kbd>F</Kbd>
          </button>
          <button
            type="button"
            className={s.tool}
            aria-label={t.viewer.tools.actual}
            title={t.viewer.tools.actual}
            onClick={setActual}
          >
            <span className={s.toolText}>{t.viewer.tools.actual}</span>
            <Kbd>0</Kbd>
          </button>
        </div>
        <div className={s.stage}>
          {asset ? (
            <Canvas asset={asset} tool={tool} view={view} onView={setView} onSize={onSize} />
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
        <aside className={s.panel}>
          {detail.data ? (
            <>
              <section className={s.section}>
                <div className={s.panelTitle}>
                  <span className={s.panelName}>{detail.data.title}</span>
                  <span className={s.viewHash}>{shortHash(detail.data.asset_id)}</span>
                </div>
                <dl className={s.rows}>
                  <dt>{t.viewer.fileSection}</dt>
                  <dd>
                    {formatDimensions(detail.data.width, detail.data.height)} ·{" "}
                    {formatMime(detail.data.mime)} · {formatBytes(detail.data.byte_size)}
                  </dd>
                  <dt>{t.inspector.imported}</dt>
                  <dd>{formatDateTime(detail.data.imported_at)}</dd>
                  <dt>{t.inspector.origin}</dt>
                  <dd>{t.library.origin[detail.data.origin]}</dd>
                  <dt>{t.inspector.hash}</dt>
                  <dd className={s.hash} title={detail.data.asset_id}>
                    {detail.data.asset_id}
                  </dd>
                </dl>
              </section>
              <section className={s.section}>
                <h3 className={s.sectionTitle}>
                  {t.viewer.sourcesSection}{" "}
                  <span className={s.sectionCount}>{detail.data.sources.length}</span>
                </h3>
                <SourceList sources={detail.data.sources} />
              </section>
              <section className={s.section}>
                <h3 className={s.sectionTitle}>{t.viewer.collectionsSection}</h3>
                <CollectionChips detail={detail.data} onOpenCollection={onOpenCollection} />
              </section>
            </>
          ) : null}
        </aside>
      </div>
      <Filmstrip
        items={items}
        index={index}
        total={total}
        queueLabel={queueLabel}
        onPick={onNavigate}
        onNeedMore={() => {
          if (hasNextPage) fetchNextPage();
        }}
      />
    </div>
  );
}
