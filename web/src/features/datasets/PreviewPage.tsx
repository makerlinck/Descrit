// 预览页（从目标卡片进入，plan §4.3）：/datasets/:datasetId/preview?target=<target_id>。
// 换目标在页内切换；目标有 problems 时列出问题（预览会被 409 拒绝）。
import { ArrowLeft } from "lucide-react";
import { Link, useParams, useSearchParams } from "react-router";
import { useDataset } from "../../api/datasets";
import { errorText } from "../../api/errorText";
import p from "../../components/page.module.css";
import { cx } from "../../components/ui";
import { t } from "../../i18n/zh";
import { PreviewView } from "./PreviewView";
import { ProblemList } from "./TargetsTab";

export function PreviewPage() {
  const { datasetId = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const ds = useDataset(datasetId);
  const targets = ds.data?.targets ?? [];
  const target = targets.find((tg) => tg.target_id === params.get("target")) ?? targets[0];
  return (
    <div className={p.page}>
      <header className={p.header}>
        <Link to={`/datasets/${datasetId}?tab=targets`} aria-label={t.datasets.detailTabs.targets}>
          <ArrowLeft aria-hidden="true" width={16} height={16} />
        </Link>
        <h1 className={p.title}>{t.datasetPreview.title}</h1>
        {targets.length > 1 ? (
          <div className={p.tabs} role="tablist" aria-label={t.datasets.detailTabs.targets}>
            {targets.map((tg) => (
              <button
                key={tg.target_id}
                type="button"
                role="tab"
                aria-selected={tg.target_id === target?.target_id}
                className={cx(p.tab, tg.target_id === target?.target_id && p.tabActive)}
                onClick={() => setParams({ target: tg.target_id }, { replace: true })}
              >
                {tg.name}
              </button>
            ))}
          </div>
        ) : target ? (
          <span className={p.muted}>{target.name}</span>
        ) : null}
        {target ? <span className={p.muted}>{target.profile.name}</span> : null}
      </header>
      {ds.isError ? <div className={p.empty}>{errorText(ds.error)}</div> : null}
      {target && target.problems.length > 0 ? (
        <div className={p.section}>
          <ProblemList problems={target.problems} />
        </div>
      ) : target ? (
        <PreviewView
          key={target.target_id}
          datasetId={datasetId}
          source={{ kind: "target", target }}
        />
      ) : null}
    </div>
  );
}
