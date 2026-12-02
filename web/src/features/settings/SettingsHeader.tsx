// 设置弹窗内容区的标头：分区名（子页为「‹ 分区 / 名称」）、分区自己的操作、Esc 键标与关闭按钮。
import { ChevronLeft, X } from "lucide-react";
import type { ReactNode, Ref } from "react";
import { IconButton, Kbd } from "../../components/ui";
import { t } from "../../i18n/zh";
import { ui } from "../../shell/uiStore";
import s from "./SettingsDialog.module.css";

export function SettingsHeader({
  titleId,
  title,
  sub,
  onBack,
  backRef,
  actions,
}: {
  titleId: string;
  title: string;
  /** 子页：标题后的名称 */
  sub?: ReactNode;
  onBack?: () => void;
  backRef?: Ref<HTMLButtonElement>;
  actions?: ReactNode;
}) {
  return (
    <header className={s.header}>
      {onBack ? (
        <IconButton
          ref={backRef}
          size="sm"
          label={t.providers.back(title)}
          className={s.back}
          onClick={onBack}
        >
          <ChevronLeft />
        </IconButton>
      ) : null}
      <h3 id={titleId} className={s.title}>
        {sub !== undefined ? (
          <>
            <span className={s.titleParent}>{title}</span>
            <span className={s.titleSep} aria-hidden="true">
              /
            </span>
            <span className={s.titleSub}>{sub}</span>
          </>
        ) : (
          title
        )}
      </h3>
      <div className={s.headerActions}>
        {actions}
        <Kbd>Esc</Kbd>
        <IconButton label={t.common.close} onClick={() => ui.closeSettings()}>
          <X />
        </IconButton>
      </div>
    </header>
  );
}
