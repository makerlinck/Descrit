// 导出器与参数（目标的默认导出参数、导出页签）：builtin:folder（子目录、caption 扩展名、包含图片）
// 与 builtin:jsonl（包含图片）。返回的 ExportSpec 总是补全默认值（契约 ExportSpec）。
import { EXPORTERS, type ExporterId, type ExportSpec } from "../../api/types";
import { cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import s from "./datasets.module.css";

export function defaultExportSpec(exporter: ExporterId = "builtin:folder"): ExportSpec {
  return exporter === "builtin:folder"
    ? { exporter, subdir: null, caption_extension: ".txt", include_images: true }
    : { exporter, include_images: true };
}

/** 参数的摘要（目标卡片） */
export function exportSpecSummary(spec: ExportSpec): string {
  const parts: string[] = [t.datasets.exporter[spec.exporter]];
  if (spec.exporter === "builtin:folder") {
    if (spec.subdir) parts.push(`${spec.subdir}/`);
    parts.push(spec.caption_extension);
  }
  if (!spec.include_images) parts.push(`${t.datasets.exportParams.includeImages} ✕`);
  return parts.join(" · ");
}

export function ExportSpecFields({
  spec,
  onChange,
  idPrefix,
}: {
  spec: ExportSpec;
  onChange: (next: ExportSpec) => void;
  idPrefix: string;
}) {
  return (
    <>
      <div className={s.row}>
        <label className={s.label} htmlFor={`${idPrefix}-exporter`}>
          {t.datasets.targets.exporter}
        </label>
        <select
          id={`${idPrefix}-exporter`}
          className={cx(u.select, s.control)}
          value={spec.exporter}
          onChange={(e) => onChange(defaultExportSpec(e.target.value as ExporterId))}
        >
          {EXPORTERS.map((x) => (
            <option key={x} value={x}>
              {t.datasets.exporter[x]}
            </option>
          ))}
        </select>
      </div>
      {spec.exporter === "builtin:folder" ? (
        <>
          <label className={s.row}>
            <span className={s.label}>{t.datasets.exportParams.subdir}</span>
            <input
              className={cx(u.input, s.control, s.mono)}
              value={spec.subdir ?? ""}
              maxLength={100}
              onChange={(e) =>
                onChange({ ...spec, subdir: e.target.value ? e.target.value : null })
              }
            />
          </label>
          <div className={s.row}>
            <label className={s.label} htmlFor={`${idPrefix}-ext`}>
              {t.datasets.exportParams.captionExtension}
            </label>
            <select
              id={`${idPrefix}-ext`}
              className={cx(u.select, s.smallInput)}
              value={spec.caption_extension}
              onChange={(e) =>
                onChange({ ...spec, caption_extension: e.target.value as ".txt" | ".caption" })
              }
            >
              <option value=".txt">.txt</option>
              <option value=".caption">.caption</option>
            </select>
          </div>
        </>
      ) : null}
      <label className={s.row}>
        <span className={s.label}>{t.datasets.exportParams.includeImages}</span>
        <input
          type="checkbox"
          className={u.checkbox}
          checked={spec.include_images}
          onChange={(e) => onChange({ ...spec, include_images: e.target.checked })}
        />
      </label>
    </>
  );
}
