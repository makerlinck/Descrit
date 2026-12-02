// 词表 · 词条（资源库词表）：筛选栏（包含、分类、可定位、排序、只看使用中、显示已弃用）、
// 虚拟列表（名称原样、分类、特征小标、使用次数、实体、等价与弃用标记），右侧为词条详情。

import { useMemo, useState } from "react";
import { useSearchParams } from "react-router";
import { errorText } from "../../api/errorText";
import { usePaging } from "../../api/paging";
import { TERM_CATEGORIES, type TermCategory } from "../../api/types";
import { type TermBrowseParams, useTermBrowse } from "../../api/vocab";
import s from "../../components/page.module.css";
import { TraitBadges } from "../../components/TermChip";
import { cx, uiStyles as u } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { formatCount } from "../../lib/format";
import { TermDetail } from "./TermDetail";
import v from "./Vocab.module.css";

const ROW = 36;

export function categoryColor(c: TermCategory): string {
  return `var(--cat-${c}, var(--text-tertiary))`;
}

export function TermsTab() {
  const [params, setParams] = useSearchParams();
  const selected = Number(params.get("term")) || null;
  const [contains, setContains] = useState("");
  const [categories, setCategories] = useState<TermCategory[]>([]);
  const [sort, setSort] = useState<TermBrowseParams["sort"]>("name");
  const [inUse, setInUse] = useState(false);
  const [includeDeprecated, setIncludeDeprecated] = useState(false);
  const [localizable, setLocalizable] = useState<boolean | null>(null);
  const browse = useTermBrowse({
    contains,
    categories,
    sort,
    inUse,
    includeDeprecated,
    localizable,
  });
  const items = useMemo(() => browse.data?.pages.flatMap((p) => p.items) ?? [], [browse.data]);
  const paging = usePaging(browse);
  const select = (id: number | null) => {
    const p = new URLSearchParams(params);
    if (id === null) p.delete("term");
    else p.set("term", String(id));
    setParams(p, { replace: true });
  };

  return (
    <div className={s.body}>
      <div className={s.main}>
        <div className={cx(s.toolbar, v.filters)}>
          <input
            className={cx(u.input, v.search)}
            aria-label={t.vocab.contains}
            maxLength={200}
            placeholder={t.vocab.contains}
            value={contains}
            spellCheck={false}
            onChange={(e) => setContains(e.target.value)}
          />
          <fieldset className={s.tabs} aria-label={t.vocab.categories}>
            {TERM_CATEGORIES.map((c) => (
              <button
                key={c}
                type="button"
                aria-pressed={categories.includes(c)}
                className={cx(v.catToggle, categories.includes(c) && v.catActive)}
                onClick={() =>
                  setCategories((cur) =>
                    cur.includes(c) ? cur.filter((x) => x !== c) : [...cur, c],
                  )
                }
              >
                {t.terms.category[c]}
              </button>
            ))}
          </fieldset>
          <select
            className={u.select}
            aria-label={t.vocab.localizable}
            value={localizable === null ? "all" : String(localizable)}
            onChange={(e) =>
              setLocalizable(e.target.value === "all" ? null : e.target.value === "true")
            }
          >
            <option value="all">{t.vocab.localizableFilter.all}</option>
            <option value="true">{t.vocab.localizableFilter.yes}</option>
            <option value="false">{t.vocab.localizableFilter.no}</option>
          </select>
          <select
            className={u.select}
            aria-label={t.vocab.sortLabel}
            value={sort}
            onChange={(e) => setSort(e.target.value as TermBrowseParams["sort"])}
          >
            <option value="name">{t.vocab.sort.name}</option>
            <option value="usage">{t.vocab.sort.usage}</option>
          </select>
          <label className={v.check}>
            <input
              type="checkbox"
              className={u.checkbox}
              checked={inUse}
              onChange={(e) => setInUse(e.target.checked)}
            />
            {t.vocab.inUse}
          </label>
          <label className={v.check}>
            <input
              type="checkbox"
              className={u.checkbox}
              checked={includeDeprecated}
              onChange={(e) => setIncludeDeprecated(e.target.checked)}
            />
            {t.vocab.showDeprecated}
          </label>
        </div>
        {browse.isError ? <div className={s.empty}>{errorText(browse.error)}</div> : null}
        <VirtualList
          items={items}
          rowHeight={ROW}
          getKey={(m) => m.term_id}
          label={t.vocab.listLabel}
          paging={paging}
          rowClassName={(m) => (m.term_id === selected ? s.rowSelected : null)}
          renderRow={(m) => (
            <button
              type="button"
              className={cx(v.rowButton, m.deprecated && v.deprecated)}
              aria-current={m.term_id === selected ? "true" : undefined}
              onClick={() => select(m.term_id)}
            >
              <span className={v.catDot} style={{ background: categoryColor(m.category) }} />
              <span className={cx(v.name, s.grow)}>{m.name}</span>
              <TraitBadges traits={m.traits} />
              {m.equivalence_group_id ? (
                <span
                  className={v.badge}
                  role="img"
                  title={t.vocab.equivalence}
                  aria-label={t.vocab.equivalence}
                >
                  {t.vocab.equivalentBadge}
                </span>
              ) : null}
              {m.deprecated ? <span className={v.badge}>{t.vocab.deprecatedBadge}</span> : null}
              <span className={v.muted} style={{ width: 72 }}>
                {t.terms.category[m.category]}
              </span>
              <span className={v.muted} style={{ width: 120 }}>
                {m.entity?.name ?? ""}
              </span>
              <span className={v.mono} style={{ width: 64, textAlign: "right" }}>
                {formatCount(m.usage)}
              </span>
            </button>
          )}
        />
      </div>
      {selected !== null ? (
        // 换一个词条时重新挂载：别名输入、打开中的对话框等本地状态不带到另一个词条
        <TermDetail key={selected} termId={selected} onClose={() => select(null)} />
      ) : null}
    </div>
  );
}
