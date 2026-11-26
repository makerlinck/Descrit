// 「基准 → 产物」的 diff（docs/07 S4 与 §2）：删除标红删除线、插入标绿虚线、保留为中性色；
// 字符转换与改名用点线框写作「原文 → 渲染结果」并带小标，与内容删除区分；去重为灰色删除线。
// 下面是产物文本，插入的 token 为绿色，被转换或改名的词用斜体。预览、产物详情与修补编辑器共用。
import { Fragment } from "react";
import type { CompileTrace, ProfileConfig } from "../../api/types";
import { cx } from "../../components/ui";
import { t } from "../../i18n/zh";
import { type DiffSegment, itemSegments, outputTokens, traceSegments } from "../../lib/compileDiff";
import s from "./datasets.module.css";

/** 规则的显示名：label，或「类型 #下标」 */
export function ruleName(
  config: ProfileConfig | null | undefined,
  section: "delete" | "insert",
  index: number,
): string {
  const rule = config?.[section][index];
  if (!rule) return t.profiles.rule.index(index);
  if (rule.label) return rule.label;
  const type =
    section === "delete"
      ? t.profiles.ruleType[rule.type as keyof typeof t.profiles.ruleType]
      : t.profiles.insertType[rule.type as keyof typeof t.profiles.insertType];
  return `${type} ${t.profiles.rule.index(index)}`;
}

function segmentTitle(seg: DiffSegment, config: ProfileConfig | null | undefined): string {
  const parts: string[] = [t.compile.segment[seg.kind]];
  if (seg.kind === "delete") {
    parts.push(seg.rules.map((r) => ruleName(config, "delete", r)).join(" · "));
  }
  if (seg.inserted) {
    parts.push(
      `${seg.rules.map((r) => ruleName(config, "insert", r)).join(" · ")} · ${
        seg.position ? t.compile.insertedAt[seg.position] : ""
      }`,
    );
  }
  for (const r of seg.renames) parts.push(`${t.compile.rename[r.reason]} ${r.from} → ${r.to}`);
  for (const tr of seg.transforms) parts.push(t.compile.transform[tr]);
  if (seg.verbatim) parts.push(t.terms.trait.verbatim);
  return parts.join(" · ");
}

/**
 * 一个片段。删除与去重用 <del>、插入用 <ins>（评审 #11）；读屏只读 visually-hidden 的一句（去向、规则名、改名与字符转换，
 * 然后是词条）。看得见的部分（词条、箭头与小标）不朗读，鼠标悬停时显示同样的说明（title 只在不朗读的部分上，不重复）。
 * verbatim 的词条带 V 小标（docs/07 §2）。
 */
function Segment({ seg, config }: { seg: DiffSegment; config: ProfileConfig | null | undefined }) {
  const changed = seg.kind === "rename" || seg.kind === "transform";
  const cls = seg.inserted && seg.kind === "dedupe" ? s.seg_dedupe : s[`seg_${seg.kind}`];
  const title = segmentTitle(seg, config);
  const Tag =
    seg.kind === "delete" || seg.kind === "dedupe" ? "del" : seg.kind === "insert" ? "ins" : "span";
  return (
    <Tag
      className={cx(s.seg, cls)}
      data-segment={seg.kind}
      data-inserted={seg.inserted ? "" : undefined}
    >
      <span className="visually-hidden">{`${title}：${changed ? seg.output : seg.source}`}</span>
      <span aria-hidden="true" title={title}>
        {changed ? (
          <>
            {seg.source}
            <span className={s.segArrow}>{" → "}</span>
            {seg.output}
          </>
        ) : (
          seg.source
        )}
        {seg.verbatim ? <span className={s.segTag}>{t.terms.traitBadge.verbatim}</span> : null}
        {seg.renames.map((r, i) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: 改名按顺序记录，可能重复
          <span key={i} className={s.segTag}>
            {t.compile.rename[r.reason]}
          </span>
        ))}
        {seg.transforms.map((tr) => (
          <span key={tr} className={s.segTag}>
            {t.compile.transform[tr]}
          </span>
        ))}
        {seg.kind === "dedupe" ? (
          <span className={s.segTag}>{t.compile.segment.dedupe}</span>
        ) : null}
      </span>
    </Tag>
  );
}

/** 产物文本：插入为绿色，转换或改名的词为斜体；与追踪对不上时直接显示文本 */
export function OutputText({ trace, text }: { trace: CompileTrace | null; text: string | null }) {
  const parsed = trace ? outputTokens(trace) : null;
  if (text === null) return null;
  if (!parsed || (trace && trace.text !== text)) {
    return <pre className={s.outputText}>{text === "" ? t.compile.emptyText : text}</pre>;
  }
  if (parsed.tokens.length === 0) {
    return <pre className={s.outputText}>{t.compile.emptyText}</pre>;
  }
  return (
    <pre className={s.outputText} data-output-text="">
      {parsed.tokens.map((tok, i) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: token 序列按位置排列
        <Fragment key={i}>
          {i > 0 ? <span className={s.sep}>{parsed.separator}</span> : null}
          <span className={cx(tok.inserted && s.tokInserted, tok.changed && s.tokChanged)}>
            {tok.text}
          </span>
        </Fragment>
      ))}
    </pre>
  );
}

export function WarningBadges({
  warnings,
}: {
  warnings: readonly CompileTrace["warnings"][number][];
}) {
  if (warnings.length === 0) return null;
  return (
    <span className={s.warnings}>
      {warnings.map((w) => (
        <span key={w} className={cx(s.badge, s.badgeWarn)}>
          {t.compile.warning[w]}
        </span>
      ))}
    </span>
  );
}

/** diff 与产物文本。showText 为 false 时只画 diff（修补编辑器另外显示文本） */
export function TraceDiff({
  trace,
  config,
  showText = true,
}: {
  trace: CompileTrace;
  /** 追踪所用的配置（显示规则名）；没有时按下标显示 */
  config?: ProfileConfig | null;
  showText?: boolean;
}) {
  const segments = traceSegments(trace);
  const items = itemSegments(trace);
  return (
    <div className={s.diffBlock}>
      <div className={s.diffHead}>
        <span>{t.compile.diffLabel}</span>
        <span className={s.mono}>{t.compile.revision(trace.revision)}</span>
        {trace.skip_reason ? (
          <span className={cx(s.badge, s.badgeMuted)}>
            {t.compile.outputStatus.skipped} · {t.compile.skipReason[trace.skip_reason]}
          </span>
        ) : null}
        <WarningBadges warnings={trace.warnings} />
      </div>
      {segments.length > 0 ? (
        <ul className={s.diff} aria-label={t.compile.diffLabel}>
          {segments.map((seg, i) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: 片段按基准顺序排列，名称可能重复
            <li key={i}>
              <Segment seg={seg} config={config} />
            </li>
          ))}
        </ul>
      ) : null}
      {items.length > 0 ? (
        <fieldset
          className={s.diff}
          aria-label={t.compile.items}
          style={{ border: 0, minWidth: 0 }}
        >
          <span className={s.metaLabel}>{t.compile.items}</span>
          {items.map((it) => {
            const rules = it.rules.map((r) => ruleName(config, "delete", r)).join(" · ");
            return it.deleted ? (
              <del key={it.id} className={cx(s.seg, s.seg_delete)}>
                <span className="visually-hidden">
                  {`${t.compile.segment.delete} · ${rules}：${t.itemLabel[it.label]}`}
                </span>
                <span aria-hidden="true" title={rules}>
                  {t.itemLabel[it.label]}
                </span>
              </del>
            ) : (
              <span key={it.id} className={s.seg}>
                {t.itemLabel[it.label]}
              </span>
            );
          })}
        </fieldset>
      ) : null}
      {showText ? <OutputText trace={trace} text={trace.text} /> : null}
    </div>
  );
}
