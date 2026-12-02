// 运行标注弹窗中的提供方下拉：按组列出（LLM 按提供方分组），不可选的项标出原因，最后一项打开对应的设置。
// 只读的组合框（role=combobox 的按钮 + listbox）：焦点留在按钮上，aria-activedescendant 指向当前项；
// ↑ ↓ Home End 移动，Enter / Space 选择，Esc 收起（不关闭弹窗），Tab 收起并离开。列表渲染在弹窗内（不用 portal），
// 这样仍在弹窗的焦点范围与 inert 计算之内。
import { Check, ChevronDown, CircleAlert, ExternalLink, Settings } from "lucide-react";
import { type KeyboardEvent, type ReactNode, useEffect, useId, useRef, useState } from "react";
import { cx } from "../../components/ui";
import s from "./AnnotateDialog.module.css";

export interface PickerOption {
  value: string;
  /** 主名称（等宽） */
  name: string;
  /** 名称之后的部分（例如模型） */
  detail: string | null;
  disabled?: boolean;
  /** 不可选的原因，显示在行尾 */
  problem?: string | null;
}

export interface PickerGroup {
  key: string;
  label: string;
  /** 整组不可选的原因，显示在组标题的行尾 */
  problem?: string | null;
  options: PickerOption[];
}

type Item = { kind: "option"; option: PickerOption; disabled: boolean } | { kind: "manage" };

export function ProviderPicker({
  id,
  label,
  labelledBy,
  groups,
  value,
  onChange,
  icon,
  manageLabel,
  onManage,
  invalid,
  describedBy,
  disabled,
}: {
  id: string;
  /** 没有可见的标签时用 */
  label?: string;
  labelledBy?: string;
  groups: PickerGroup[];
  value: string | null;
  onChange: (value: string) => void;
  icon: ReactNode;
  manageLabel: string;
  onManage: () => void;
  invalid?: boolean;
  describedBy?: string;
  disabled?: boolean;
}) {
  const uid = useId();
  const wrap = useRef<HTMLSpanElement>(null);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);

  const items: Item[] = [];
  for (const g of groups) {
    for (const o of g.options) {
      items.push({ kind: "option", option: o, disabled: Boolean(o.disabled || g.problem) });
    }
  }
  items.push({ kind: "manage" });
  const enabled = (i: number) => {
    const it = items[i];
    return it !== undefined && !(it.kind === "option" && it.disabled);
  };
  const optionId = (i: number) => `${uid}-opt-${i}`;
  const selected = groups.flatMap((g) => g.options).find((o) => o.value === value) ?? null;

  const show = () => {
    const i = items.findIndex((it) => it.kind === "option" && it.option.value === value);
    setActive(i >= 0 && enabled(i) ? i : items.findIndex((_, j) => enabled(j)));
    setOpen(true);
  };
  const choose = (i: number) => {
    const it = items[i];
    if (!it || !enabled(i)) return;
    setOpen(false);
    if (it.kind === "manage") onManage();
    else onChange(it.option.value);
  };
  const move = (from: number, step: 1 | -1) => {
    for (let i = from + step; i >= 0 && i < items.length; i += step) if (enabled(i)) return i;
    return from;
  };

  // 点在下拉之外：收起
  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (!wrap.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", onDown, true);
    return () => document.removeEventListener("pointerdown", onDown, true);
  }, [open]);
  useEffect(() => {
    if (open && active >= 0) {
      document.getElementById(optionId(active))?.scrollIntoView?.({ block: "nearest" });
    }
  });

  const onKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    if (!open) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        show();
      }
      return;
    }
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
    } else if (e.key === "Tab") {
      setOpen(false);
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      setActive((i) => move(i, e.key === "ArrowDown" ? 1 : -1));
    } else if (e.key === "Home") {
      e.preventDefault();
      setActive(move(-1, 1));
    } else if (e.key === "End") {
      e.preventDefault();
      setActive(move(items.length, -1));
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      choose(active);
    }
  };

  const renderOption = (o: PickerOption, i: number, groupProblem: boolean) => {
    const off = Boolean(o.disabled || groupProblem);
    return (
      <div
        key={o.value}
        id={optionId(i)}
        role="option"
        tabIndex={-1}
        aria-selected={o.value === value}
        aria-disabled={off || undefined}
        className={cx(s.pickerOption, i === active && s.pickerOptionActive)}
        onPointerDown={(e) => e.preventDefault()}
        onPointerEnter={() => !off && setActive(i)}
        onClick={() => choose(i)}
      >
        {icon}
        <span className={s.mono}>{o.name}</span>
        {o.detail ? <span className={cx(s.mono, s.meta)}>· {o.detail}</span> : null}
        {o.problem ? (
          <span className={s.pickerProblem}>
            <CircleAlert aria-hidden="true" />
            {o.problem}
          </span>
        ) : o.value === value ? (
          <Check className={s.pickerCheck} aria-hidden="true" />
        ) : null}
      </div>
    );
  };
  /** 每组第一项在全部项中的序号 */
  const starts = groups.map((_, gi) =>
    groups.slice(0, gi).reduce((sum, g) => sum + g.options.length, 0),
  );

  const manageIndex = items.length - 1;
  return (
    <span ref={wrap} className={s.picker}>
      <button
        id={id}
        type="button"
        role="combobox"
        aria-label={label}
        aria-labelledby={labelledBy}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={`${uid}-list`}
        aria-activedescendant={open && active >= 0 ? optionId(active) : undefined}
        aria-invalid={invalid || undefined}
        aria-describedby={describedBy}
        className={cx(s.pickerButton, invalid && s.pickerInvalid)}
        disabled={disabled}
        onClick={() => (open ? setOpen(false) : show())}
        onKeyDown={onKeyDown}
      >
        {icon}
        <span className={s.pickerValue}>
          {selected ? (
            <>
              <span className={s.mono}>{selected.name}</span>
              {selected.detail ? <span className={s.mono}> · {selected.detail}</span> : null}
            </>
          ) : null}
        </span>
        <ChevronDown aria-hidden="true" />
      </button>
      {open ? (
        <div
          id={`${uid}-list`}
          role="listbox"
          aria-label={label}
          aria-labelledby={labelledBy}
          className={s.pickerList}
        >
          {groups.map((g, gi) => (
            <fieldset key={g.key} className={s.pickerGroup} aria-labelledby={`${uid}-g-${g.key}`}>
              <div id={`${uid}-g-${g.key}`} className={s.pickerGroupLabel}>
                {g.label}
                {g.problem ? (
                  <span className={s.pickerProblem}>
                    <CircleAlert aria-hidden="true" />
                    {g.problem}
                  </span>
                ) : null}
              </div>
              {g.options.map((o, k) => renderOption(o, (starts[gi] ?? 0) + k, Boolean(g.problem)))}
            </fieldset>
          ))}
          <div
            id={optionId(manageIndex)}
            role="option"
            tabIndex={-1}
            aria-selected={false}
            className={cx(
              s.pickerOption,
              s.pickerManage,
              manageIndex === active && s.pickerOptionActive,
            )}
            onPointerDown={(e) => e.preventDefault()}
            onPointerEnter={() => setActive(manageIndex)}
            onClick={() => choose(manageIndex)}
          >
            <Settings aria-hidden="true" />
            {manageLabel}
            <ExternalLink className={s.pickerCheck} aria-hidden="true" />
          </div>
        </div>
      ) : null}
    </span>
  );
}
