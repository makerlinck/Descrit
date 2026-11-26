// 词表（S9，plan §4.3）：「词条」「参考词库」「实体」三个页签（地址栏 tab）。名称一律原样显示，
// 不受「下划线显示为空格」影响。
import { useSearchParams } from "react-router";
import s from "../../components/page.module.css";
import { cx } from "../../components/ui";
import { t } from "../../i18n/zh";
import { EntitiesTab } from "./EntitiesTab";
import { ReferencesTab } from "./ReferencesTab";
import { TermsTab } from "./TermsTab";

type Tab = "terms" | "references" | "entities";
const TABS: readonly Tab[] = ["terms", "references", "entities"];

export function VocabPage() {
  const [params, setParams] = useSearchParams();
  const raw = params.get("tab");
  const tab: Tab = (TABS as readonly string[]).includes(raw ?? "") ? (raw as Tab) : "terms";
  return (
    <div className={s.page}>
      <header className={s.header}>
        <h1 className={s.title}>{t.vocab.title}</h1>
        <div className={s.tabs} role="tablist" aria-label={t.vocab.title}>
          {TABS.map((k) => (
            <button
              key={k}
              type="button"
              role="tab"
              aria-selected={k === tab}
              className={cx(s.tab, k === tab && s.tabActive)}
              onClick={() => setParams(k === "terms" ? {} : { tab: k }, { replace: true })}
            >
              {t.vocab.tabs[k]}
            </button>
          ))}
        </div>
      </header>
      {tab === "terms" ? <TermsTab /> : tab === "references" ? <ReferencesTab /> : <EntitiesTab />}
    </div>
  );
}
