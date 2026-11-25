// 词条 chip（docs/07 §2）：等宽字体原样显示名称，分类色调，特征小标 V / Q；
// 基准词条为实心，待加入为绿色虚线框（带置信度），待删除为红色删除线（带置信度）。
import { CircleAlert, Plus } from "lucide-react";
import { forwardRef, type ReactNode } from "react";
import type { TermCategory, TermTrait } from "../api/types";
import { t } from "../i18n/zh";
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

/** 只读的 chip（检查器、查看模式的基准摘要、筛选栏） */
export function TermChip({
  name,
  category,
  traits = [],
  variant = "base",
  confidence,
  small,
  className,
}: {
  name: string;
  category: TermCategory;
  traits?: readonly TermTrait[];
  variant?: ChipVariant;
  confidence?: number;
  small?: boolean;
  className?: string;
}) {
  return (
    <span className={cx(chipClass(category, variant), small && s.small, className)}>
      <ChipBody
        name={name}
        category={category}
        traits={traits}
        variant={variant}
        confidence={confidence}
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
}: {
  name: string;
  category: TermCategory;
  traits?: readonly TermTrait[];
  variant?: ChipVariant;
  confidence?: number;
}) {
  return (
    <>
      {variant === "add" ? <Plus className={s.icon} aria-hidden="true" /> : null}
      {category === "unknown" ? <CircleAlert className={s.icon} aria-hidden="true" /> : null}
      <span className={cx(s.name, variant === "remove" && s.strike)}>{name}</span>
      <TraitBadges traits={traits} />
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
  }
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
  },
  ref,
) {
  return (
    <span
      className={cx(chipClass(category, variant), highlighted && s.linked, s.interactive)}
      data-chip={dataKey}
    >
      <button
        ref={ref}
        type="button"
        className={s.main}
        tabIndex={tabIndex}
        aria-label={label}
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
        />
      </button>
      {actions}
    </span>
  );
});

export { s as chipStyles };
