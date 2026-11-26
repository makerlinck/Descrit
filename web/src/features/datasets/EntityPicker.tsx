// 实体选择器（绑定表单的 entity 参数、删除规则 entity_intrinsics 的实体）：按名称包含搜索实体，
// 选中后显示实体名（类型 · 名称）；实体不存在时标出。
import { X } from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";
import type { EntityListItem } from "../../api/types";
import { useEntities, useEntity } from "../../api/vocab";
import { cx, IconButton, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import s from "./datasets.module.css";

const DEBOUNCE_MS = 150;

/** 已选实体的名称 */
export function EntityName({ id }: { id: string }) {
  const e = useEntity(id);
  if (e.isError)
    return <span className={cx(s.badge, s.badgeBad)}>{t.datasets.entity.missing}</span>;
  if (!e.data) return <span className={s.mono}>{id.slice(0, 10)}</span>;
  return (
    <span>
      <span className={s.metaLabel}>{t.vocab.entityKind[e.data.kind]} · </span>
      {e.data.name}
    </span>
  );
}

export function EntityPicker({
  value,
  onChange,
  label,
  invalid,
  disabled,
}: {
  value: string | null;
  onChange: (id: string | null) => void;
  label: string;
  invalid?: boolean;
  disabled?: boolean;
}) {
  const id = useId();
  const [text, setText] = useState("");
  const [q, setQ] = useState("");
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  useEffect(() => {
    const h = setTimeout(() => setQ(text.trim()), DEBOUNCE_MS);
    return () => clearTimeout(h);
  }, [text]);
  const list = useEntities([], q);
  // 只显示与当前输入对应的结果（去抖中、placeholderData 时不显示）
  const settled = q === text.trim() && !list.isPlaceholderData;
  const options = useMemo<EntityListItem[]>(
    () => (settled ? (list.data?.pages.flatMap((p) => p.items) ?? []).slice(0, 50) : []),
    [list.data, settled],
  );

  const pick = (e: EntityListItem) => {
    onChange(e.entity_id);
    setText("");
    setQ("");
    setOpen(false);
  };

  if (value) {
    return (
      <span className={s.picker}>
        <EntityName id={value} />
        {!disabled ? (
          <IconButton size="sm" label={t.datasets.entity.clear} onClick={() => onChange(null)}>
            <X />
          </IconButton>
        ) : null}
      </span>
    );
  }
  return (
    <span className={s.picker}>
      <input
        className={cx(u.input, s.control, invalid && s.invalid)}
        aria-label={label}
        role="combobox"
        aria-expanded={open && options.length > 0}
        aria-controls={`${id}-list`}
        aria-autocomplete="list"
        aria-activedescendant={open && options[active] ? `${id}-opt-${active}` : undefined}
        placeholder={t.datasets.entity.search}
        value={text}
        disabled={disabled}
        maxLength={120}
        onChange={(e) => {
          setText(e.target.value);
          setOpen(true);
          setActive(0);
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => setTimeout(() => setOpen(false), 150)}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown") {
            e.preventDefault();
            setActive((i) => Math.min(i + 1, options.length - 1));
          } else if (e.key === "ArrowUp") {
            e.preventDefault();
            setActive((i) => Math.max(i - 1, 0));
          } else if (e.key === "Enter") {
            const o = options[active];
            if (o) {
              e.preventDefault();
              pick(o);
            }
          } else if (e.key === "Escape" && open) {
            e.stopPropagation();
            setOpen(false);
          }
        }}
      />
      {open && options.length > 0 ? (
        <div id={`${id}-list`} className={s.pickerList} role="listbox" aria-label={label}>
          {options.map((o, i) => (
            <div key={o.entity_id}>
              <button
                type="button"
                id={`${id}-opt-${i}`}
                role="option"
                aria-selected={i === active}
                className={s.pickerOption}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => pick(o)}
              >
                <span className={s.metaLabel}>{t.vocab.entityKind[o.kind]}</span>
                {o.name}
              </button>
            </div>
          ))}
        </div>
      ) : null}
    </span>
  );
}
