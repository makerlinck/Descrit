// profile 编辑器的分区（plan §4.3）：参数声明、准入、删除规则、插入规则、渲染。
// 每个分区读写同一份完整配置（lib/profileEdit 的纯函数），出错的字段按 JSON Pointer 标红（本地校验与服务端 400）。
// readOnly 时只读（版本历史的查看）。
import { ArrowDown, ArrowUp, GripVertical, Trash2, X } from "lucide-react";
import {
  createContext,
  type ReactNode,
  useContext,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import {
  CATEGORY_RENDER_ORDER,
  DELETE_RULE_TYPES,
  type DeleteRule,
  INSERT_RULE_TYPES,
  type InsertRule,
  ITEM_LABELS,
  type ParamDecl,
  type ProfileConfig,
  RATINGS,
  REQUIRE_FIELDS,
  REVIEW_STATES,
  TAG_ORDERS,
} from "../../api/types";
import { useReferenceVocabularies, useTermPicker } from "../../api/vocab";
import p from "../../components/page.module.css";
import { Button, cx, IconButton, StateDot, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import {
  addParam,
  addRule,
  type ConfigProblemKind,
  moveRule,
  newDeleteRule,
  newInsertRule,
  PARAM_NAME_RE,
  paramRef,
  paramsOfType,
  paramUsages,
  parseParamRef,
  pointerWithin,
  type RuleSection,
  removeParam,
  removeRule,
  renameParam,
  toggleRule,
  updateParam,
  updateRule,
} from "../../lib/profileEdit";
import s from "../datasets/datasets.module.css";
import { EntityName, EntityPicker } from "../datasets/EntityPicker";

export interface SectionProps {
  config: ProfileConfig;
  onChange: (next: ProfileConfig) => void;
}

/** 出错的字段（本地校验与服务端 400 details.pointer）与只读 */
interface EditorCtx {
  problems: ReadonlyMap<string, ConfigProblemKind | "server">;
  readOnly: boolean;
}

export const EditorContext = createContext<EditorCtx>({ problems: new Map(), readOnly: false });

function useProblem(pointer: string): ConfigProblemKind | "server" | null {
  const { problems } = useContext(EditorContext);
  return problems.get(pointer) ?? null;
}

/** 这个前缀之内有没有问题（分区导航的红点、规则卡片） */
export function hasProblemWithin(problems: ReadonlyMap<string, unknown>, prefix: string): boolean {
  for (const k of problems.keys()) if (pointerWithin(k, prefix)) return true;
  return false;
}

function FieldError({ pointer }: { pointer: string }) {
  const kind = useProblem(pointer);
  if (!kind) return null;
  return (
    <span className={s.fieldError} data-problem={pointer}>
      {kind === "server" ? pointer : t.profiles.problem[kind]}
    </span>
  );
}

function Row({ label, children, top }: { label: string; children: ReactNode; top?: boolean }) {
  return (
    <div className={cx(s.row, top && s.rowTop)}>
      <span className={s.label}>{label}</span>
      <span className={s.controls}>{children}</span>
    </div>
  );
}

/** 多选的 chip 组（审核状态、分级、分类、条目类型） */
function ToggleGroup<T extends string>({
  label,
  values,
  options,
  render,
  onChange,
  pointer,
}: {
  label: string;
  values: readonly T[];
  options: readonly T[];
  render?: (v: T) => ReactNode;
  onChange: (next: T[]) => void;
  pointer: string;
}) {
  const { readOnly } = useContext(EditorContext);
  const bad = useProblem(pointer) !== null;
  return (
    <fieldset
      className={cx(s.inlineRow, bad && s.invalid)}
      aria-label={label}
      style={{ border: 0, margin: 0, padding: 0 }}
    >
      {options.map((o) => {
        const on = values.includes(o);
        return (
          <button
            key={o}
            type="button"
            className={s.toggleChip}
            aria-pressed={on}
            disabled={readOnly}
            onClick={() =>
              onChange(
                on
                  ? values.filter((v) => v !== o)
                  : options.filter((x) => x === o || values.includes(x)),
              )
            }
          >
            {render ? render(o) : o}
          </button>
        );
      })}
      <FieldError pointer={pointer} />
    </fieldset>
  );
}

/** 文本 chip 列表（词条名、常量 token）：Enter 加入，× 移除；参数引用以强调色显示 */
function ChipsInput({
  label,
  values,
  onChange,
  pointer,
  suggestions,
  extra,
  unique,
  onText,
}: {
  label: string;
  values: readonly string[];
  onChange: (next: string[]) => void;
  pointer: string;
  suggestions?: readonly string[];
  /** 输入框后面的附加控件（例如选择参数） */
  extra?: ReactNode;
  /** 不允许重复（词条名：契约 uniqueItems）；常量 token 可以重复 */
  unique?: boolean;
  /** 输入中的文字（补全用） */
  onText?: (text: string) => void;
}) {
  const { readOnly, problems } = useContext(EditorContext);
  const listId = useId();
  const [text, setText] = useState("");
  const add = (raw: string) => {
    const v = raw.trim();
    if (!v || (unique && values.includes(v))) return;
    onChange([...values, v]);
    setText("");
    onText?.("");
  };
  return (
    <span className={s.inlineRow}>
      {values.map((v, i) => (
        <span
          // biome-ignore lint/suspicious/noArrayIndexKey: 列表可以有重复项（由校验标出）
          key={i}
          className={cx(s.tokenChip, parseParamRef(v) !== null && s.tokenParam)}
          data-chip={v}
        >
          <span className={problems.has(`${pointer}/${i}`) ? s.fieldError : undefined}>{v}</span>
          {!readOnly ? (
            <button
              type="button"
              className={s.tokenRemove}
              aria-label={t.profiles.rule.removeItem(v)}
              onClick={() => onChange(values.filter((_x, j) => j !== i))}
            >
              <X />
            </button>
          ) : null}
        </span>
      ))}
      {!readOnly ? (
        <>
          <input
            className={cx(u.input, s.smallInput, s.mono)}
            aria-label={label}
            list={suggestions ? listId : undefined}
            value={text}
            maxLength={200}
            onChange={(e) => {
              setText(e.target.value);
              onText?.(e.target.value);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                add(text);
              }
            }}
            onBlur={() => add(text)}
          />
          {suggestions ? (
            <datalist id={listId}>
              {suggestions.map((x) => (
                <option key={x} value={x} />
              ))}
            </datalist>
          ) : null}
        </>
      ) : null}
      {extra}
      <FieldError pointer={pointer} />
      {values.map((_v, i) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: 按位置的错误
        <FieldError key={i} pointer={`${pointer}/${i}`} />
      ))}
    </span>
  );
}

/** 选择一个已声明的参数，加入为 `${name}` */
function ParamSelect({
  config,
  type,
  onPick,
}: {
  config: ProfileConfig;
  type: ParamDecl["type"];
  onPick: (ref: string) => void;
}) {
  const { readOnly } = useContext(EditorContext);
  const names = paramsOfType(config, type);
  if (readOnly || names.length === 0) return null;
  return (
    <select
      className={u.select}
      aria-label={t.profiles.rule.addParam}
      value=""
      onChange={(e) => {
        if (e.target.value) onPick(paramRef(e.target.value));
      }}
    >
      <option value="">{t.profiles.rule.addParam}</option>
      {names.map((n) => (
        <option key={n} value={n}>
          {paramRef(n)}
        </option>
      ))}
    </select>
  );
}

// ---------- 参数 ----------

export function ParamsSection({ config, onChange }: SectionProps) {
  const { readOnly } = useContext(EditorContext);
  const [newName, setNewName] = useState("");
  const names = Object.keys(config.params).sort();
  const canAdd = PARAM_NAME_RE.test(newName) && !Object.hasOwn(config.params, newName);
  return (
    <div className={s.form}>
      {names.map((name) => {
        const decl = config.params[name] as ParamDecl;
        const usages = paramUsages(config, name).length;
        return (
          <div key={name} className={s.row} data-param={name}>
            <input
              className={cx(u.input, s.smallInput, s.mono)}
              aria-label={t.profiles.param.name}
              defaultValue={name}
              disabled={readOnly}
              maxLength={32}
              onBlur={(e) => {
                const to = e.target.value.trim();
                if (to !== name && PARAM_NAME_RE.test(to)) onChange(renameParam(config, name, to));
                else e.target.value = name;
              }}
            />
            <select
              className={u.select}
              aria-label={t.profiles.param.type}
              value={decl.type}
              disabled={readOnly}
              onChange={(e) =>
                onChange(
                  updateParam(config, name, { ...decl, type: e.target.value as ParamDecl["type"] }),
                )
              }
            >
              <option value="string">{t.profiles.param.types.string}</option>
              <option value="entity">{t.profiles.param.types.entity}</option>
            </select>
            <label className={s.check}>
              <input
                type="checkbox"
                className={u.checkbox}
                checked={decl.required}
                disabled={readOnly}
                onChange={(e) =>
                  onChange(updateParam(config, name, { ...decl, required: e.target.checked }))
                }
              />
              {t.profiles.param.required}
            </label>
            <input
              className={cx(u.input, s.control)}
              aria-label={t.profiles.param.description}
              placeholder={t.profiles.param.description}
              value={decl.description ?? ""}
              disabled={readOnly}
              maxLength={500}
              onChange={(e) =>
                onChange(
                  updateParam(config, name, {
                    ...decl,
                    description: e.target.value ? e.target.value : null,
                  }),
                )
              }
            />
            <span className={p.muted}>{t.profiles.param.usages(usages)}</span>
            {!readOnly ? (
              <IconButton
                size="sm"
                label={t.profiles.param.remove(name)}
                onClick={() => onChange(removeParam(config, name))}
              >
                <Trash2 />
              </IconButton>
            ) : null}
            <FieldError pointer={`/params/${name}`} />
          </div>
        );
      })}
      {!readOnly ? (
        <div className={s.row}>
          <input
            className={cx(u.input, s.smallInput, s.mono)}
            aria-label={t.profiles.param.newName}
            placeholder={t.profiles.param.newName}
            value={newName}
            maxLength={32}
            onChange={(e) => setNewName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && canAdd) {
                e.preventDefault();
                onChange(addParam(config, newName, { type: "string", required: false }));
                setNewName("");
              }
            }}
          />
          <Button
            size="sm"
            disabled={!canAdd}
            onClick={() => {
              onChange(addParam(config, newName, { type: "string", required: false }));
              setNewName("");
            }}
          >
            {t.profiles.param.add}
          </Button>
        </div>
      ) : null}
    </div>
  );
}

// ---------- 准入 ----------

export function AdmissionSection({ config, onChange }: SectionProps) {
  const { readOnly } = useContext(EditorContext);
  const adm = config.admission;
  const set = (patch: Partial<typeof adm>) =>
    onChange({ ...config, admission: { ...adm, ...patch } });
  return (
    <div className={s.form}>
      <Row label={t.profiles.admission.reviewStates}>
        <ToggleGroup
          label={t.profiles.admission.reviewStates}
          values={adm.review_states}
          options={REVIEW_STATES}
          pointer="/admission/review_states"
          render={(st) => (
            <span className={s.inlineRow} style={{ gap: 6 }}>
              <StateDot state={st} small />
              {t.library.reviewState[st]}
            </span>
          )}
          onChange={(v) => set({ review_states: v })}
        />
      </Row>
      <Row label={t.profiles.admission.ratings}>
        <label className={s.check}>
          <input
            type="checkbox"
            className={u.checkbox}
            checked={adm.ratings === null}
            disabled={readOnly}
            onChange={(e) => set({ ratings: e.target.checked ? null : [...RATINGS] })}
          />
          {t.profiles.admission.anyRating}
        </label>
        {adm.ratings !== null ? (
          <ToggleGroup
            label={t.profiles.admission.ratings}
            values={adm.ratings}
            options={RATINGS}
            pointer="/admission/ratings"
            render={(r) => t.rating[r]}
            onChange={(v) => set({ ratings: v })}
          />
        ) : null}
      </Row>
      <Row label={t.profiles.admission.require}>
        <ToggleGroup
          label={t.profiles.admission.require}
          values={adm.require}
          options={REQUIRE_FIELDS}
          pointer="/admission/require"
          render={(f) => t.profiles.admission.requireField[f]}
          onChange={(v) => set({ require: v })}
        />
      </Row>
    </div>
  );
}

// ---------- 规则卡片 ----------

const TERM_DEBOUNCE_MS = 150;

const RULE_DRAG_TYPE = "application/x-descrit-rule";

function RuleCard({
  config,
  section,
  index,
  count,
  onChange,
  dragFrom,
  children,
  typeLabel,
}: {
  config: ProfileConfig;
  section: RuleSection;
  index: number;
  count: number;
  onChange: (next: ProfileConfig) => void;
  /** 正在拖动的规则（同一分区内） */
  dragFrom: { current: number | null };
  children: ReactNode;
  typeLabel: string;
}) {
  const { readOnly, problems } = useContext(EditorContext);
  const rule = config[section][index] as DeleteRule | InsertRule;
  const enabled = rule.enabled ?? true;
  const [over, setOver] = useState(false);
  const bad = hasProblemWithin(problems, `/${section}/${index}`);
  return (
    <li
      className={cx(s.rule, !enabled && s.ruleDisabled, over && s.ruleDropTarget, bad && s.invalid)}
      data-rule={`${section}/${index}`}
      onDragOver={(e) => {
        if (readOnly || dragFrom.current === null || !e.dataTransfer.types.includes(RULE_DRAG_TYPE))
          return;
        e.preventDefault();
        e.dataTransfer.dropEffect = "move";
        setOver(true);
      }}
      onDragLeave={() => setOver(false)}
      onDrop={(e) => {
        setOver(false);
        const from = dragFrom.current;
        dragFrom.current = null;
        if (from === null || readOnly) return;
        e.preventDefault();
        onChange(moveRule(config, section, from, index));
      }}
    >
      <div className={s.ruleHead}>
        {!readOnly ? (
          <span
            className={s.grip}
            draggable
            role="img"
            aria-label={t.profiles.rule.drag(index)}
            onDragStart={(e) => {
              dragFrom.current = index;
              e.dataTransfer.setData(RULE_DRAG_TYPE, String(index));
              e.dataTransfer.effectAllowed = "move";
              const card = (e.currentTarget as HTMLElement).closest("li");
              if (card) e.dataTransfer.setDragImage(card, 12, 12);
            }}
            onDragEnd={() => {
              dragFrom.current = null;
            }}
          >
            <GripVertical />
          </span>
        ) : null}
        <span className={s.ruleIndex}>{t.profiles.rule.index(index)}</span>
        <span className={s.ruleType}>{typeLabel}</span>
        <input
          className={cx(u.input, s.control)}
          aria-label={t.profiles.rule.label}
          placeholder={t.profiles.rule.label}
          value={rule.label ?? ""}
          disabled={readOnly}
          maxLength={120}
          onChange={(e) =>
            onChange(
              updateRule(config, section, index, {
                ...rule,
                label: e.target.value ? e.target.value : null,
              } as never),
            )
          }
        />
        <label className={s.check}>
          <input
            type="checkbox"
            className={u.checkbox}
            checked={enabled}
            disabled={readOnly}
            onChange={() => onChange(toggleRule(config, section, index))}
          />
          {t.profiles.rule.enabled}
        </label>
        {!readOnly ? (
          <>
            <IconButton
              size="sm"
              label={t.profiles.rule.moveUp(index)}
              disabled={index === 0}
              onClick={() => onChange(moveRule(config, section, index, index - 1))}
            >
              <ArrowUp />
            </IconButton>
            <IconButton
              size="sm"
              label={t.profiles.rule.moveDown(index)}
              disabled={index === count - 1}
              onClick={() => onChange(moveRule(config, section, index, index + 1))}
            >
              <ArrowDown />
            </IconButton>
            <IconButton
              size="sm"
              label={t.profiles.rule.remove(index)}
              onClick={() => onChange(removeRule(config, section, index))}
            >
              <Trash2 />
            </IconButton>
          </>
        ) : null}
      </div>
      <div className={s.ruleBody}>{children}</div>
    </li>
  );
}

function TermNames({
  values,
  onChange,
  pointer,
}: {
  values: readonly string[];
  onChange: (v: string[]) => void;
  pointer: string;
}) {
  // 补全：资源库词条（与词表页的选择器相同的接口），输入停止 150 ms 后请求（评审 #7）；
  // 可以写不在词表中的名称（解析不到时不命中）
  const [text, setText] = useState("");
  const [q, setQ] = useState("");
  useEffect(() => {
    const h = setTimeout(() => setQ(text.trim()), TERM_DEBOUNCE_MS);
    return () => clearTimeout(h);
  }, [text]);
  const lib = useTermPicker(q, {});
  return (
    <ChipsInput
      label={t.profiles.rule.addTerm}
      values={values}
      onChange={onChange}
      pointer={pointer}
      unique
      onText={setText}
      suggestions={q ? (lib.data ?? []).map((m) => m.name) : []}
    />
  );
}

function DeleteRuleBody({
  config,
  index,
  rule,
  onChange,
}: {
  config: ProfileConfig;
  index: number;
  rule: DeleteRule;
  onChange: (next: ProfileConfig) => void;
}) {
  const { readOnly } = useContext(EditorContext);
  const base = `/delete/${index}`;
  const set = (r: DeleteRule) => onChange(updateRule(config, "delete", index, r));
  switch (rule.type) {
    case "category":
      return (
        <ToggleGroup
          label={t.profiles.rule.categories}
          values={rule.categories}
          options={CATEGORY_RENDER_ORDER}
          pointer={`${base}/categories`}
          render={(c) => t.terms.category[c]}
          onChange={(v) => set({ ...rule, categories: v })}
        />
      );
    case "entity_intrinsics": {
      const listed = Array.isArray(rule.entities);
      const list = Array.isArray(rule.entities) ? rule.entities : [];
      return (
        <>
          <span className={s.inlineRow}>
            <label className={s.check}>
              <input
                type="radio"
                name={`${base}-mode`}
                checked={!listed}
                disabled={readOnly}
                onChange={() => set({ ...rule, entities: "present" })}
              />
              {t.profiles.rule.present}
            </label>
            <label className={s.check}>
              <input
                type="radio"
                name={`${base}-mode`}
                checked={listed}
                disabled={readOnly}
                onChange={() => {
                  const first = paramsOfType(config, "entity")[0];
                  set({ ...rule, entities: first ? [paramRef(first)] : [] });
                }}
              />
              {t.profiles.rule.listed}
            </label>
            <label className={s.check}>
              <input
                type="checkbox"
                className={u.checkbox}
                checked={rule.include_identity}
                disabled={readOnly}
                onChange={(e) => set({ ...rule, include_identity: e.target.checked })}
              />
              {t.profiles.rule.includeIdentity}
            </label>
          </span>
          {listed ? (
            <span className={s.inlineRow}>
              {list.map((e, i) => {
                const ref = parseParamRef(e);
                return (
                  <span
                    // biome-ignore lint/suspicious/noArrayIndexKey: 列表可以有重复项
                    key={i}
                    className={cx(s.tokenChip, ref !== null && s.tokenParam)}
                    data-chip={e}
                  >
                    {ref !== null || !/^[0-9A-HJKMNP-TV-Z]{26}$/.test(e) ? (
                      e
                    ) : (
                      <EntityName id={e} />
                    )}
                    {!readOnly ? (
                      <button
                        type="button"
                        className={s.tokenRemove}
                        aria-label={t.profiles.rule.removeItem(e)}
                        onClick={() => set({ ...rule, entities: list.filter((_x, j) => j !== i) })}
                      >
                        <X />
                      </button>
                    ) : null}
                  </span>
                );
              })}
              {!readOnly ? (
                <span style={{ width: 200 }}>
                  <EntityPicker
                    label={t.profiles.rule.addEntity}
                    value={null}
                    onChange={(id) => {
                      if (id && !list.includes(id)) set({ ...rule, entities: [...list, id] });
                    }}
                  />
                </span>
              ) : null}
              <ParamSelect
                config={config}
                type="entity"
                onPick={(r) => {
                  if (!list.includes(r)) set({ ...rule, entities: [...list, r] });
                }}
              />
              <FieldError pointer={`${base}/entities`} />
              {list.map((_e, i) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: 按位置的错误
                <FieldError key={i} pointer={`${base}/entities/${i}`} />
              ))}
            </span>
          ) : null}
        </>
      );
    }
    case "terms":
      return (
        <>
          <TermNames
            values={rule.terms}
            pointer={`${base}/terms`}
            onChange={(v) => set({ ...rule, terms: v })}
          />
          <label className={s.check}>
            <input
              type="checkbox"
              className={u.checkbox}
              checked={rule.expand_implied}
              disabled={readOnly}
              onChange={(e) => set({ ...rule, expand_implied: e.target.checked })}
            />
            {t.profiles.rule.expandImplied}
          </label>
        </>
      );
    case "item_labels":
      return (
        <>
          <ToggleGroup
            label={t.profiles.rule.labels}
            values={rule.labels}
            options={ITEM_LABELS}
            pointer={`${base}/labels`}
            render={(l) => t.itemLabel[l]}
            onChange={(v) => set({ ...rule, labels: v })}
          />
          <label className={s.check}>
            <input
              type="checkbox"
              className={u.checkbox}
              checked={rule.with_grounded_terms}
              disabled={readOnly}
              onChange={(e) => set({ ...rule, with_grounded_terms: e.target.checked })}
            />
            {t.profiles.rule.withGroundedTerms}
          </label>
        </>
      );
  }
}

function InsertRuleBody({
  config,
  index,
  rule,
  onChange,
}: {
  config: ProfileConfig;
  index: number;
  rule: InsertRule;
  onChange: (next: ProfileConfig) => void;
}) {
  const { readOnly } = useContext(EditorContext);
  const base = `/insert/${index}`;
  const set = (r: InsertRule) => onChange(updateRule(config, "insert", index, r));
  const position = (
    <span className={s.inlineRow}>
      <span className={p.muted}>{t.profiles.rule.position}</span>
      <select
        className={u.select}
        aria-label={t.profiles.rule.position}
        value={rule.position}
        disabled={readOnly}
        onChange={(e) => set({ ...rule, position: e.target.value as InsertRule["position"] })}
      >
        <option value="head">{t.profiles.rule.positions.head}</option>
        <option value="tail">{t.profiles.rule.positions.tail}</option>
      </select>
    </span>
  );
  if (rule.type === "constant") {
    return (
      <>
        <ChipsInput
          label={t.profiles.rule.addToken}
          values={rule.tokens}
          pointer={`${base}/tokens`}
          onChange={(v) => set({ ...rule, tokens: v })}
          extra={
            <ParamSelect
              config={config}
              type="string"
              onPick={(r) => set({ ...rule, tokens: [...rule.tokens, r] })}
            />
          }
        />
        {position}
      </>
    );
  }
  return (
    <>
      <span className={s.stack} style={{ gap: 6 }}>
        {RATINGS.map((r) => (
          <span key={r} className={s.inlineRow}>
            <span className={cx(s.mono, s.tinyInput)}>{t.rating[r]}</span>
            <input
              className={cx(u.input, s.smallInput, s.mono)}
              aria-label={`${t.profiles.rule.map} ${t.rating[r]}`}
              value={rule.map[r] ?? ""}
              disabled={readOnly}
              maxLength={200}
              onChange={(e) => {
                const next = { ...rule.map };
                if (e.target.value) next[r] = e.target.value;
                else delete next[r];
                set({ ...rule, map: next });
              }}
            />
            <FieldError pointer={`${base}/map/${r}`} />
          </span>
        ))}
        <FieldError pointer={`${base}/map`} />
      </span>
      {position}
    </>
  );
}

interface RuleKeys {
  rules: readonly object[];
  keys: string[];
  counter: number;
}

/**
 * 规则卡片的稳定 key（评审）：规则对象随排序与删除移动时 key 跟着走；被修改（换成新对象）时继承原位置的 key，
 * 卡片内未提交的输入不因此丢失；新增的规则给新 key。纯函数：由上一次的结果得到这一次的。
 */
export function nextRuleKeys(prev: RuleKeys, rules: readonly object[]): RuleKeys {
  const present = new Set(rules);
  const used = new Set<string>();
  let counter = prev.counter;
  const keys = rules.map((r, i) => {
    const j = prev.rules.indexOf(r);
    const old = prev.rules[i];
    let id =
      j >= 0 ? prev.keys[j] : old !== undefined && !present.has(old) ? prev.keys[i] : undefined;
    if (id === undefined || used.has(id)) {
      counter += 1;
      id = `rule-${counter}`;
    }
    used.add(id);
    return id;
  });
  return { rules, keys, counter };
}

const NO_RULE_KEYS: RuleKeys = { rules: [], keys: [], counter: 0 };

/** 按上一次渲染的结果调整（React 的“根据上一次渲染调整状态”）：渲染中不写 ref */
function useRuleKeys(rules: readonly object[]): string[] {
  const [state, setState] = useState(() => nextRuleKeys(NO_RULE_KEYS, rules));
  if (state.rules !== rules) {
    const next = nextRuleKeys(state, rules);
    setState(next);
    return next.keys;
  }
  return state.keys;
}

export function RulesSection({
  config,
  onChange,
  section,
}: SectionProps & { section: RuleSection }) {
  const { readOnly } = useContext(EditorContext);
  const dragFrom = useRef<number | null>(null);
  const [adding, setAdding] = useState("");
  const rules = config[section];
  const keys = useRuleKeys(rules);
  const types = section === "delete" ? DELETE_RULE_TYPES : INSERT_RULE_TYPES;
  const typeLabel = (type: string) =>
    section === "delete"
      ? t.profiles.ruleType[type as DeleteRule["type"]]
      : t.profiles.insertType[type as InsertRule["type"]];
  return (
    <div className={s.stack}>
      <ol className={s.rules} aria-label={t.profiles.sections[section]}>
        {rules.map((rule, i) => (
          <RuleCard
            key={keys[i]}
            config={config}
            section={section}
            index={i}
            count={rules.length}
            onChange={onChange}
            dragFrom={dragFrom}
            typeLabel={typeLabel(rule.type)}
          >
            {section === "delete" ? (
              <DeleteRuleBody
                config={config}
                index={i}
                rule={rule as DeleteRule}
                onChange={onChange}
              />
            ) : (
              <InsertRuleBody
                config={config}
                index={i}
                rule={rule as InsertRule}
                onChange={onChange}
              />
            )}
          </RuleCard>
        ))}
      </ol>
      {!readOnly ? (
        <span className={s.inlineRow}>
          <select
            className={u.select}
            aria-label={t.profiles.rule.add}
            value={adding}
            onChange={(e) => setAdding(e.target.value)}
          >
            <option value="" />
            {types.map((type) => (
              <option key={type} value={type}>
                {typeLabel(type)}
              </option>
            ))}
          </select>
          <Button
            size="sm"
            disabled={!adding}
            onClick={() => {
              if (section === "delete") {
                onChange(addRule(config, "delete", newDeleteRule(adding as DeleteRule["type"])));
              } else {
                onChange(
                  addRule(config, "insert", newInsertRule(adding as InsertRule["type"], config)),
                );
              }
              setAdding("");
            }}
          >
            {t.profiles.rule.add}
          </Button>
        </span>
      ) : null}
    </div>
  );
}

// ---------- 渲染 ----------

export function RenderSection({ config, onChange }: SectionProps) {
  const { readOnly } = useContext(EditorContext);
  const vocabs = useReferenceVocabularies();
  const r = config.render;
  const set = (patch: Partial<typeof r>) => onChange({ ...config, render: { ...r, ...patch } });
  const known = (vocabs.data ?? []).some((v) => v.vocabulary_id === r.target_vocabulary);
  return (
    <div className={s.form}>
      <Row label={t.profiles.render.format}>
        <span className={s.mono}>{r.format}</span>
      </Row>
      <Row label={t.profiles.render.tagOrder}>
        <select
          className={u.select}
          aria-label={t.profiles.render.tagOrder}
          value={r.tag_order}
          disabled={readOnly}
          onChange={(e) => set({ tag_order: e.target.value as typeof r.tag_order })}
        >
          {TAG_ORDERS.map((o) => (
            <option key={o} value={o}>
              {t.profiles.render.tagOrders[o]}
            </option>
          ))}
        </select>
        {r.tag_order === "shuffle" ? (
          <input
            className={cx(u.input, s.smallInput, s.mono)}
            aria-label={t.profiles.render.shuffleSeed}
            placeholder={t.profiles.render.shuffleSeed}
            value={r.shuffle_seed ?? ""}
            disabled={readOnly}
            maxLength={64}
            onChange={(e) => set({ shuffle_seed: e.target.value ? e.target.value : null })}
          />
        ) : null}
        <FieldError pointer="/render/shuffle_seed" />
      </Row>
      <Row label={t.profiles.render.targetVocabulary}>
        <select
          className={u.select}
          aria-label={t.profiles.render.targetVocabulary}
          value={r.target_vocabulary ?? ""}
          disabled={readOnly}
          onChange={(e) => set({ target_vocabulary: e.target.value ? e.target.value : null })}
        >
          <option value="">{t.profiles.render.libraryNames}</option>
          {(vocabs.data ?? []).map((v) => (
            <option key={v.vocabulary_id} value={v.vocabulary_id}>
              {v.name}
            </option>
          ))}
          {r.target_vocabulary && !known ? (
            <option value={r.target_vocabulary}>{r.target_vocabulary}</option>
          ) : null}
        </select>
        <FieldError pointer="/render/target_vocabulary" />
      </Row>
      <Row label={t.profiles.render.underscore}>
        <select
          className={u.select}
          aria-label={t.profiles.render.underscore}
          value={r.underscore}
          disabled={readOnly}
          onChange={(e) => set({ underscore: e.target.value as typeof r.underscore })}
        >
          <option value="keep">{t.profiles.render.underscores.keep}</option>
          <option value="space">{t.profiles.render.underscores.space}</option>
        </select>
      </Row>
      <Row label={t.profiles.render.escapeParens}>
        <input
          type="checkbox"
          className={u.checkbox}
          aria-label={t.profiles.render.escapeParens}
          checked={r.escape_parens}
          disabled={readOnly}
          onChange={(e) => set({ escape_parens: e.target.checked })}
        />
      </Row>
      <Row label={t.profiles.render.separator}>
        <input
          className={cx(u.input, s.tinyInput, s.mono)}
          aria-label={t.profiles.render.separator}
          value={r.separator}
          disabled={readOnly}
          maxLength={16}
          onChange={(e) => set({ separator: e.target.value })}
        />
        <span className={s.mono}>{JSON.stringify(r.separator)}</span>
        <FieldError pointer="/render/separator" />
      </Row>
    </div>
  );
}
