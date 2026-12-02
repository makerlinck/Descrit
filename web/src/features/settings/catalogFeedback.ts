// 自动获取的错误提示：获取（fetchCatalogItem）与重试 fetch 任务失败时，409 按原因提示（已安装、安装位置被占用、
// 已有进行中的任务），并重新拉取清单。设置、顶栏任务队列与任务中心共用（不含样式，可以放进首屏的代码）。
import type { QueryClient } from "@tanstack/react-query";
import { annotationKeys } from "../../api/annotation";
import { fetchConflict } from "../../api/catalog";
import { ApiRequestError } from "../../api/client";
import { errorText } from "../../api/errorText";
import { showToast } from "../../components/toast";
import { t } from "../../i18n/zh";

/** 获取失败的提示：409 按原因（info）；404 清单中没有这一项；400 来源不在当前的来源列表中 */
export function showFetchError(e: unknown) {
  const conflict = fetchConflict(e);
  if (conflict) showToast({ kind: "info", title: t.catalog.conflict[conflict] });
  else if (e instanceof ApiRequestError && e.status === 404)
    showToast({ kind: "error", title: t.catalog.missing });
  else if (e instanceof ApiRequestError && e.status === 400)
    showToast({ kind: "error", title: t.catalog.sourceRejected });
  else showToast({ kind: "error", title: errorText(e) });
}

/** 重试 fetch 任务失败：重新拉取清单（409 时清单项已安装、被占用或已有另一个任务），409 按原因提示 */
export function showFetchRetryError(qc: QueryClient, e: unknown) {
  void qc.invalidateQueries({ queryKey: annotationKeys.models });
  const conflict = fetchConflict(e);
  showToast(
    conflict
      ? { kind: "info", title: t.catalog.conflict[conflict] }
      : { kind: "error", title: errorText(e) },
  );
}
