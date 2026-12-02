// 词条 chip（docs/07 §2）：等宽字体原样显示名称，分类色调，特征小标 V / Q；
// 基准词条为实心，待加入为绿色虚线框（带置信度），待删除为红色删除线（带置信度）。
import { CircleAlert, Plus } from "lucide-react";
import { forwardRef, type ReactNode, useId } from "react";
import type { TermCategory, TermTrait } from "../api/types";
import { t } from "../i18n/zh";
import { useDisplayName } from "../lib/displayName";
import s from "./TermChip.module.css";
import { cx } from "./ui";

export type ChipVariant = "base" | "add" | "remove";

export function TraitBadges({ traits }: { traits: readonly TermTrait[] }) {
  const badges = traits.flatMap((tr) => {
    const b = t.terms.traitBadge[tr];
    return b ? [{ trait: tr, badge: b }] : [];
  });
  if (badges.length === 0) return null;
  return (
    <>
      {badges.map(({ trait, badge }) => (
        <span key={trait} className={s.trait} title={t.terms.trait[trait]}>
          {badge}
        </span>
      ))}
    </>
  );
}

/** chip 上的状态小标（M2b）：已弃用为「弃」、还不在资源库中的提议词条为「新」，与 V / Q 同一套样式 */
export interface ChipFlags {
  deprecated?: boolean;
  isNew?: boolean;
  /** 名称原样显示（词表页）：不受「下划线显示为空格」影响 */
  raw?: boolean;
}

/** 只读的 chip（检查器、查看模式的基准摘要、筛选栏） */
export function TermChip({
  name,
  category,
  traits = [],
  variant = "base",
  confidence,
  small,
  className,
  deprecated,
  isNew,
  raw,
}: {
  name: string;
  category: TermCategory;
  traits?: readonly TermTrait[];
  variant?: ChipVariant;
  confidence?: number;
  small?: boolean;
  className?: string;
} & ChipFlags) {
  return (
    <span
      className={cx(
        chipClass(category, variant),
        small && s.small,
        deprecated && s.deprecated,
        className,
      )}
    >
      <ChipBody
        name={name}
        category={category}
        traits={traits}
        variant={variant}
        confidence={confidence}
        deprecated={deprecated}
        isNew={isNew}
        raw={raw}
      />
    </span>
  );
}

export function chipClass(category: TermCategory, variant: ChipVariant): string {
  return cx(
    s.chip,
    variant === "base" && s[`cat_${category}`],
    variant === "add" && s.add,
    variant === "remove" && s.remove,
  );
}

export function ChipBody({
  name,
  category,
  traits = [],
  variant = "base",
  confidence,
  deprecated,
  isNew,
  raw,
}: {
  name: string;
  category: TermCategory;
  traits?: readonly TermTrait[];
  variant?: ChipVariant;
  confidence?: number;
} & ChipFlags) {
  const display = useDisplayName();
  return (
    <>
      {variant === "add" ? <Plus className={s.icon} aria-hidden="true" /> : null}
      {category === "unknown" ? <CircleAlert className={s.icon} aria-hidden="true" /> : null}
      <span className={cx(s.name, variant === "remove" && s.strike)}>
        {raw ? name : display({ name, traits })}
      </span>
      <TraitBadges traits={traits} />
      {deprecated ? (
        <span className={s.trait} title={t.review.deprecated}>
          {t.vocab.deprecatedBadge}
        </span>
      ) : null}
      {isNew ? (
        <span className={s.trait} title={t.review.newTerm}>
          {t.review.newBadge}
        </span>
      ) : null}
      {confidence !== undefined ? (
        <span className={s.confidence}>{t.review.confidence(confidence)}</span>
      ) : null}
    </>
  );
}

/** 交互的 chip：主按钮（名称）加可选的附加按钮（接受 / 拒绝） */
export const InteractiveChip = forwardRef<
  HTMLButtonElement,
  {
    name: string;
    category: TermCategory;
    traits?: readonly TermTrait[];
    variant?: ChipVariant;
    confidence?: number;
    highlighted?: boolean;
    label: string;
    tabIndex: number;
    onClick: () => void;
    onKeyDown: (e: React.KeyboardEvent<HTMLButtonElement>) => void;
    onFocus?: () => void;
    actions?: ReactNode;
    dataKey: string;
    /** chip 下方的第二行文字（例如分歧的理由），作为按钮的描述 */
    note?: string;
  } & ChipFlags
>(function InteractiveChip(
  {
    name,
    category,
    traits,
    variant = "base",
    confidence,
    highlighted,
    label,
    tabIndex,
    onClick,
    onKeyDown,
    onFocus,
    actions,
    dataKey,
    note,
    deprecated,
    isNew,
    raw,
  },
  ref,
) {
  const noteId = useId();
  const chip = (
    <span
      className={cx(
        chipClass(category, variant),
        highlighted && s.linked,
        s.interactive,
        deprecated && s.deprecated,
      )}
      data-chip={dataKey}
    >
      <button
        ref={ref}
        type="button"
        className={s.main}
        tabIndex={tabIndex}
        aria-label={label}
        aria-describedby={note ? noteId : undefined}
        onClick={onClick}
        onKeyDown={onKeyDown}
        onFocus={onFocus}
      >
        <ChipBody
          name={name}
          category={category}
          traits={traits}
          variant={variant}
          confidence={confidence}
          deprecated={deprecated}
          isNew={isNew}
          raw={raw}
        />
      </button>
      {actions}
    </span>
  );
  if (!note) return chip;
  return (
    <span className={s.noted}>
      {chip}
      <span id={noteId} className={s.note}>
        {note}
      </span>
    </span>
  );
});

export { s as chipStyles };
