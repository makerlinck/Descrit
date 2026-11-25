// 快速预览：空格打开的叠加层，不进入单图视图（docs/07 S1、S2）。
// 先显示 512 缩略图，原图加载完成后替换。按键由资源库页面处理（空格 / Esc 关闭，方向键切换）。
import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { originalUrl, thumbUrl } from "../../api/client";
import type { AssetSummary } from "../../api/types";
import { StateDot } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatBytes, formatDimensions, formatMime } from "../../lib/format";
import s from "./QuickPreview.module.css";

export function QuickPreview({ asset, onClose }: { asset: AssetSummary; onClose: () => void }) {
  const [loaded, setLoaded] = useState<string | null>(null);
  useEffect(() => {
    setLoaded(null);
    const img = new Image();
    img.onload = () => setLoaded(asset.asset_id);
    img.src = originalUrl(asset.asset_id);
    return () => {
      img.onload = null;
    };
  }, [asset.asset_id]);
  const src =
    loaded === asset.asset_id ? originalUrl(asset.asset_id) : thumbUrl(asset.asset_id, 512);
  return createPortal(
    <div
      className={s.overlay}
      role="dialog"
      aria-label={t.preview.label}
      onPointerDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <figure className={s.figure}>
        <img
          className={s.image}
          src={src}
          alt={asset.title}
          style={{ aspectRatio: `${asset.width} / ${asset.height}` }}
          draggable={false}
        />
        <figcaption className={s.caption}>
          <StateDot state={asset.review_state} small />
          <span className={s.title}>{asset.title}</span>
          <span className={s.meta}>
            {formatDimensions(asset.width, asset.height)} · {formatMime(asset.mime)} ·{" "}
            {formatBytes(asset.byte_size)}
          </span>
        </figcaption>
      </figure>
    </div>,
    document.body,
  );
}
