// 翻页失败时列表末尾的一行：状态与「重试」（M2b 评审 #1：失败后不自动重发，由用户恢复）。
import { t } from "../i18n/zh";
import s from "./page.module.css";
import { Button } from "./ui";

export function LoadMoreError({ onRetry }: { onRetry: () => void }) {
  return (
    <div className={s.loadMoreError} role="status">
      <span>{t.common.loadMoreFailed}</span>
      <Button size="sm" onClick={onRetry}>
        {t.common.retry}
      </Button>
    </div>
  );
}
