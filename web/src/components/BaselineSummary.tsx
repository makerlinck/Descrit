// 基准摘要（资源库检查器的单选、单图视图的查看模式）：按分类分组的词条、分级、NL、条目数。
import type { BaselineContent, TermBrief, TermCategory } from "../api/types";
import { TERM_CATEGORY_ORDER } from "../api/types";
import { t } from "../i18n/zh";
import { formatCount } from "../lib/format";
import s from "./BaselineSummary.module.css";
import { TermChip } from "./TermChip";

/** 按分类分组（unknown 在前，general 在后） */
export function groupByCategory<T extends { category: TermCategory }>(
  list: readonly T[],
): { category: TermCategory; items: T[] }[] {
  return TERM_CATEGORY_ORDER.map((category) => ({
    category,
    items: list.filter((x) => x.category === category),
  })).filter((g) => g.items.length > 0);
}

export function BaselineSummary({
  content,
  terms,
  nlLines = 3,
  small,
}: {
  content: BaselineContent;
  terms: readonly TermBrief[];
  nlLines?: number;
  small?: boolean;
}) {
  const byName = new Map(terms.map((x) => [x.name, x]));
  const list = content.tags.map(
    (name) => byName.get(name) ?? { term_id: 0, name, category: "unknown" as const, traits: [] },
  );
  const groups = groupByCategory(list);
  return (
    <div className={s.summary}>
      {groups.length > 0 ? (
        <div className={s.groups}>
          {groups.map((g) => (
            <div key={g.category} className={s.group}>
              <span className={s.groupHead}>
                <span className={s.catDot} data-category={g.category} />
                {t.terms.category[g.category]}
                <span className={s.groupCount}>{formatCount(g.items.length)}</span>
              </span>
              <span className={s.chips}>
                {g.items.map((x) => (
                  <TermChip
                    key={x.name}
                    name={x.name}
                    category={x.category}
                    traits={x.traits}
                    small={small}
                  />
                ))}
              </span>
            </div>
          ))}
        </div>
      ) : null}
      <dl className={s.rows}>
        <dt>{t.inspector.rating}</dt>
        <dd className={s.mono}>{content.rating ? t.rating[content.rating] : t.common.none}</dd>
        <dt>{t.inspector.nl}</dt>
        <dd className={s.nl} style={{ WebkitLineClamp: nlLines }}>
          {content.nl ?? t.common.none}
        </dd>
        <dt>{t.inspector.items}</dt>
        <dd className={s.mono}>{formatCount(content.items.length)}</dd>
      </dl>
    </div>
  );
}
