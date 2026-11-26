// 参数绑定表单：按参数声明生成（lib/bindings），string 为文本框，entity 为实体选择器；
// 缺少的必填参数与不合法的值标红（与目标的 problems 一致）。
import type { Bindings, ParamDecl } from "../../api/types";
import { cx, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { BINDING_MAX_LENGTH, bindingForm, setBinding } from "../../lib/bindings";
import s from "./datasets.module.css";
import { EntityPicker } from "./EntityPicker";

export function BindingsForm({
  params,
  bindings,
  onChange,
  /** 服务端指出的出错字段（400 details.pointer 为 /bindings/<name>） */
  errorParam,
}: {
  params: Readonly<Record<string, ParamDecl>>;
  bindings: Readonly<Bindings>;
  onChange: (next: Bindings) => void;
  errorParam?: string | null;
}) {
  const form = bindingForm(params, bindings);
  if (form.fields.length === 0) return null;
  return (
    <>
      {form.fields.map((f) => {
        const bad = f.missing || f.invalid || errorParam === f.name;
        const label = `${f.name}${f.required ? ` · ${t.datasets.targets.required}` : ""}`;
        return (
          <div key={f.name} className={s.row} data-binding={f.name}>
            <span className={cx(s.label, s.mono)} title={f.description ?? undefined}>
              {label}
            </span>
            {f.type === "entity" ? (
              <EntityPicker
                label={f.name}
                value={f.value || null}
                invalid={bad}
                onChange={(id) => onChange(setBinding(bindings, f.name, id ?? ""))}
              />
            ) : (
              <input
                className={cx(u.input, s.control, s.mono, bad && s.invalid)}
                aria-label={f.name}
                aria-invalid={bad || undefined}
                value={f.value}
                maxLength={BINDING_MAX_LENGTH}
                placeholder={f.required ? "" : t.datasets.targets.unbound}
                onChange={(e) => onChange(setBinding(bindings, f.name, e.target.value))}
              />
            )}
          </div>
        );
      })}
    </>
  );
}
