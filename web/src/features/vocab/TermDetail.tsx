// 词条详情（S9）：分类、特征、别名、蕴含、被蕴含、镜像、实体、使用次数；等价（成员、添加、移出）、
// 「统一资源库中的词条记录…」（组中有两个以上资源库词条时）、「弃用…」/「取消弃用」。名称一律原样。
import { X } from "lucide-react";
import { useState } from "react";
import { Link } from "react-router";
import { usePatchTerm, useTerm } from "../../api/annotation";
import { ApiRequestError } from "../../api/client";
import { errorText } from "../../api/errorText";
import {
  type EquivalenceMemberRef,
  TERM_CATEGORIES,
  TERM_TRAITS,
  type Term,
  type TermBrief,
  type TermCategory,
  type TermPatch,
} from "../../api/types";
import {
  useAddEquivalence,
  useRemoveEquivalence,
  useUnify,
  useUnifyPreview,
} from "../../api/vocab";
import { Dialog } from "../../components/Dialog";
import s from "../../components/page.module.css";
import { TermChip } from "../../components/TermChip";
import { showToast } from "../../components/toast";
import { Button, cx, IconButton, uiStyles as u } from "../../components/ui";
import { t } from "../../i18n/zh";
import { formatCount } from "../../lib/format";
import { type Picked, TermPicker } from "./TermPicker";
import v from "./Vocab.module.css";

function Chip({
  term,
  onRemove,
  disabled,
}: {
  term: TermBrief;
  onRemove?: () => void;
  disabled?: boolean;
}) {
  return (
    <span className={v.chipRow}>
      <TermChip raw name={term.name} category={term.category} traits={term.traits} small />
      {onRemove ? (
        <button
          type="button"
          className={v.remove}
          aria-label={t.vocab.remove(term.name)}
          disabled={disabled}
          onClick={onRemove}
        >
          <X />
        </button>
      ) : null}
    </span>
  );
}

function memberRef(p: Picked): EquivalenceMemberRef {
  return p.kind === "library"
    ? { kind: "library", term_id: p.term.term_id }
    : { kind: "reference", reference_term_id: p.ref.reference_term_id };
}

export function TermDetail({ termId, onClose }: { termId: number; onClose: () => void }) {
  const term = useTerm(termId);
  const patch = usePatchTerm();
  const addEq = useAddEquivalence();
  const removeEq = useRemoveEquivalence();
  const [aliasText, setAliasText] = useState("");
  const [unifying, setUnifying] = useState(false);
  const [deprecating, setDeprecating] = useState(false);
  const onError = (e: unknown) => showToast({ kind: "error", title: errorText(e) });
  const d = term.data;
  if (!d) {
    return (
      <aside className={s.detail} aria-label={t.vocab.tabs.terms}>
        {term.isError ? <div className={s.empty}>{errorText(term.error)}</div> : null}
      </aside>
    );
  }
  const apply = (p: TermPatch) => patch.mutate({ id: d.term_id, patch: p }, { onError });
  // 已关联实体的词条改成与实体类型不对应的分类：409 conflict（details.entity_id），说明是实体的限制
  const applyCategory = (category: TermCategory) =>
    patch.mutate(
      { id: d.term_id, patch: { category } },
      {
        onError: (e) => {
          const entity = d.entity;
          if (
            entity &&
            e instanceof ApiRequestError &&
            e.code === "conflict" &&
            e.details?.entity_id === entity.entity_id
          ) {
            showToast({ kind: "error", title: t.vocab.categoryEntityConflict(entity.name) });
          } else onError(e);
        },
      },
    );
  // 特征与蕴含按完整列表提交，由当前显示的值算出：上一次修改返回之前不能再改，否则会覆盖掉它
  const saving = patch.isPending;
  const libMembers = d.equivalence?.members.flatMap((m) => (m.kind === "library" ? [m] : [])) ?? [];

  return (
    <aside className={s.detail} aria-label={d.name}>
      <section className={s.section}>
        <h2 className={s.sectionHead}>
          <span className={cx(v.name, s.grow, d.deprecated && v.deprecated)}>{d.name}</span>
          <IconButton size="sm" label={t.common.close} onClick={onClose}>
            <X />
          </IconButton>
        </h2>
        <div className={s.fieldRow}>
          <label className={s.fieldLabel} htmlFor="term-category">
            {t.vocab.category}
          </label>
          <select
            id="term-category"
            className={u.select}
            value={d.category}
            onChange={(e) => applyCategory(e.target.value as TermCategory)}
          >
            {TERM_CATEGORIES.map((c) => (
              <option key={c} value={c}>
                {t.terms.category[c]}
              </option>
            ))}
          </select>
        </div>
        <div className={s.fieldRow}>
          <span className={s.fieldLabel}>{t.vocab.traits}</span>
          <span className={s.chips}>
            {TERM_TRAITS.map((tr) => (
              <label key={tr} className={v.check}>
                <input
                  type="checkbox"
                  className={u.checkbox}
                  checked={d.traits.includes(tr)}
                  disabled={saving}
                  onChange={() =>
                    apply({
                      traits: d.traits.includes(tr)
                        ? d.traits.filter((x) => x !== tr)
                        : [...d.traits, tr],
                    })
                  }
                />
                {t.terms.trait[tr]}
              </label>
            ))}
          </span>
        </div>
        <div className={s.fieldRow}>
          <label className={s.fieldLabel} htmlFor="term-localizable">
            {t.vocab.localizable}
          </label>
          <select
            id="term-localizable"
            className={u.select}
            value={d.localizable_manual ? String(d.localizable) : "default"}
            disabled={saving}
            onChange={(e) =>
              apply({
                localizable: e.target.value === "default" ? null : e.target.value === "true",
              })
            }
          >
            <option value="default">
              {d.localizable_manual
                ? t.vocab.localizableDefault
                : t.vocab.localizableDefaultIs(d.localizable)}
            </option>
            <option value="true">{t.vocab.yes}</option>
            <option value="false">{t.vocab.no}</option>
          </select>
        </div>
        <div className={s.fieldRow}>
          <span className={s.fieldLabel}>{t.vocab.usage}</span>
          <span className={v.mono}>
            {formatCount(d.usage)}{" "}
            <Link to={`/library?${new URLSearchParams({ tag: d.name }).toString()}`}>
              {t.vocab.viewInLibrary}
            </Link>
          </span>
        </div>
        {d.entity ? (
          <div className={s.fieldRow}>
            <span className={s.fieldLabel}>{t.vocab.entity}</span>
            <Link to={`/vocab?tab=entities&entity=${d.entity.entity_id}`}>{d.entity.name}</Link>
          </div>
        ) : null}
      </section>

      <section className={s.section} aria-label={t.vocab.aliases}>
        <h3 className={s.sectionHead}>{t.vocab.aliases}</h3>
        <span className={s.chips}>
          {d.aliases.map((a) => (
            <span key={a} className={v.chipRow}>
              <span className={v.name}>{a}</span>
              <button
                type="button"
                className={v.remove}
                aria-label={t.vocab.remove(a)}
                onClick={() => apply({ remove_aliases: [a] })}
              >
                <X />
              </button>
            </span>
          ))}
        </span>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            const a = aliasText.trim();
            if (!a) return;
            patch.mutate(
              { id: d.term_id, patch: { add_aliases: [a] } },
              { onSuccess: () => setAliasText(""), onError },
            );
          }}
        >
          <input
            className={cx(u.input, v.pickerInput)}
            aria-label={t.vocab.addAlias}
            value={aliasText}
            spellCheck={false}
            onChange={(e) => setAliasText(e.target.value)}
          />
        </form>
      </section>

      <section className={s.section} aria-label={t.vocab.implies}>
        <h3 className={s.sectionHead}>{t.vocab.implies}</h3>
        <span className={s.chips}>
          {d.implies.map((x) => (
            <Chip
              key={x.term_id}
              term={x}
              disabled={saving}
              onRemove={() =>
                apply({
                  implies: d.implies.filter((y) => y.term_id !== x.term_id).map((y) => y.term_id),
                })
              }
            />
          ))}
        </span>
        <TermPicker
          label={t.vocab.addImplied}
          disabled={saving}
          excludeIds={new Set([d.term_id, ...d.implies.map((x) => x.term_id)])}
          onPick={(p) => {
            if (p.kind === "library") {
              apply({ implies: [...d.implies.map((x) => x.term_id), p.term.term_id] });
            }
          }}
        />
        {d.implied_by.length > 0 ? (
          <div className={s.fieldRow}>
            <span className={s.fieldLabel}>{t.vocab.impliedBy}</span>
            <span className={s.chips}>
              {d.implied_by.map((x) => (
                <Chip key={x.term_id} term={x} />
              ))}
            </span>
          </div>
        ) : null}
      </section>

      <section className={s.section} aria-label={t.vocab.mirror}>
        <h3 className={s.sectionHead}>{t.vocab.mirror}</h3>
        {d.mirror_of ? (
          <Chip term={d.mirror_of} onRemove={() => apply({ mirror_of: null })} />
        ) : (
          <TermPicker
            label={t.vocab.setMirror}
            excludeIds={new Set([d.term_id])}
            onPick={(p) => {
              if (p.kind === "library") apply({ mirror_of: p.term.term_id });
            }}
          />
        )}
      </section>

      <section className={s.section} aria-label={t.vocab.equivalence}>
        <h3 className={s.sectionHead}>{t.vocab.equivalence}</h3>
        {d.equivalence?.members.map((m) =>
          m.kind === "library" ? (
            <div key={`l${m.term.term_id}`} className={v.memberRow}>
              <TermChip
                raw
                name={m.term.name}
                category={m.term.category}
                traits={m.term.traits}
                small
              />
              <span className={cx(v.muted, s.grow)}>{t.vocab.library}</span>
              <span className={v.mono}>{formatCount(m.usage)}</span>
              <button
                type="button"
                className={v.remove}
                aria-label={t.vocab.removeMember(m.term.name)}
                onClick={() =>
                  removeEq.mutate({ kind: "library", term_id: m.term.term_id }, { onError })
                }
              >
                <X />
              </button>
            </div>
          ) : (
            <div key={`r${m.reference_term.reference_term_id}`} className={v.memberRow}>
              <TermChip
                raw
                name={m.reference_term.name}
                category={refCategory(m.reference_term.category)}
                small
              />
              <span className={cx(v.muted, s.grow)}>{m.reference_term.vocabulary_name}</span>
              <button
                type="button"
                className={v.remove}
                aria-label={t.vocab.removeMember(m.reference_term.name)}
                onClick={() =>
                  removeEq.mutate(
                    { kind: "reference", reference_term_id: m.reference_term.reference_term_id },
                    { onError },
                  )
                }
              >
                <X />
              </button>
            </div>
          ),
        )}
        <TermPicker
          label={t.vocab.addEquivalent}
          references
          includeDeprecated
          excludeIds={new Set([d.term_id])}
          onPick={(p) =>
            addEq.mutate(
              { a: { kind: "library", term_id: d.term_id }, b: memberRef(p) },
              { onError },
            )
          }
        />
        <div className={v.actions}>
          {libMembers.length >= 2 ? (
            <Button size="sm" onClick={() => setUnifying(true)}>
              {t.vocab.unify}
            </Button>
          ) : null}
          {d.deprecated ? (
            <Button size="sm" onClick={() => apply({ deprecated: false })}>
              {t.vocab.undeprecate}
            </Button>
          ) : (
            <Button size="sm" onClick={() => setDeprecating(true)}>
              {t.vocab.deprecate}
            </Button>
          )}
        </div>
        {d.deprecated ? (
          <div className={s.fieldRow}>
            <span className={s.fieldLabel}>{t.vocab.replacedBy}</span>
            {d.replaced_by ? (
              <Chip term={d.replaced_by} />
            ) : (
              <span className={v.muted}>{t.vocab.noReplacement}</span>
            )}
          </div>
        ) : null}
      </section>
      {unifying && d.equivalence ? (
        <UnifyDialog term={d} onClose={() => setUnifying(false)} />
      ) : null}
      {deprecating ? (
        <DeprecateDialog
          term={d}
          onClose={() => setDeprecating(false)}
          onConfirm={(replacedBy) => {
            setDeprecating(false);
            apply({ deprecated: true, replaced_by: replacedBy });
          }}
        />
      ) : null}
    </aside>
  );
}

function refCategory(c: string): TermCategory {
  return (TERM_CATEGORIES as readonly string[]).includes(c) ? (c as TermCategory) : "unknown";
}

/** 弃用：可选替代词条（不得是已弃用的词条或自身） */
function DeprecateDialog({
  term,
  onClose,
  onConfirm,
}: {
  term: Term;
  onClose: () => void;
  onConfirm: (replacedBy: number | null) => void;
}) {
  const [replacement, setReplacement] = useState<TermBrief | null>(null);
  return (
    <Dialog
      open
      title={t.vocab.deprecate}
      onClose={onClose}
      style={{ width: 420 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button variant="primary" onClick={() => onConfirm(replacement?.term_id ?? null)}>
            {t.vocab.confirmDeprecate}
          </Button>
        </>
      }
    >
      <div className={v.form}>
        <div className={v.formRow}>
          <span className={v.muted}>{t.vocab.replacedBy}</span>
          {replacement ? (
            <Chip term={replacement} onRemove={() => setReplacement(null)} />
          ) : (
            <TermPicker
              label={t.vocab.replacedBy}
              excludeIds={new Set([term.term_id])}
              onPick={(p) => {
                if (p.kind === "library") setReplacement(p.term);
              }}
            />
          )}
        </div>
      </div>
    </Dialog>
  );
}

/** 统一资源库中的词条记录：选择代表词条 → 预览（按审核状态、开放批次成员）→ 可选同时弃用 → 启动任务 */
function UnifyDialog({ term, onClose }: { term: Term; onClose: () => void }) {
  const group = term.equivalence;
  const members = group?.members.flatMap((m) => (m.kind === "library" ? [m.term] : [])) ?? [];
  const [rep, setRep] = useState<number>(term.term_id);
  const [deprecateOthers, setDeprecateOthers] = useState(false);
  const preview = useUnifyPreview(group?.group_id ?? null, rep);
  const unify = useUnify();
  const p = preview.data;
  // 只按与当前代表词条对应的预览；没有要改写的基准时，勾选「同时弃用其它成员」仍可以执行
  const ready = preview.isSuccess && !preview.isPlaceholderData && !!p;
  const canRun = ready && (p.total > 0 || deprecateOthers) && !unify.isPending;
  return (
    <Dialog
      open
      title={t.vocab.unifyTitle}
      onClose={onClose}
      style={{ width: 560 }}
      footer={
        <>
          <Button onClick={onClose}>{t.common.cancel}</Button>
          <Button
            variant="primary"
            disabled={!canRun}
            onClick={() =>
              unify.mutate(
                {
                  groupId: group?.group_id ?? "",
                  body: { representative: rep, deprecate_others: deprecateOthers },
                },
                {
                  onSuccess: () => {
                    showToast({
                      kind: "success",
                      title: t.vocab.unifyStarted(
                        members.find((m) => m.term_id === rep)?.name ?? "",
                      ),
                    });
                    onClose();
                  },
                  onError: (e) => showToast({ kind: "error", title: errorText(e) }),
                },
              )
            }
          >
            {t.vocab.startUnify}
          </Button>
        </>
      }
    >
      <div className={v.form}>
        <label className={v.formRow}>
          <span className={v.muted}>{t.vocab.representative}</span>
          <select className={u.select} value={rep} onChange={(e) => setRep(Number(e.target.value))}>
            {members.map((m) => (
              <option key={m.term_id} value={m.term_id}>
                {m.name}
              </option>
            ))}
          </select>
        </label>
        {preview.isError ? (
          <div className={v.muted} role="alert">
            {errorText(preview.error)}
          </div>
        ) : null}
        {p ? (
          <>
            <table className={v.table}>
              <thead>
                <tr>
                  <th>{t.vocab.tabs.terms}</th>
                  <th>{t.library.reviewState.draft}</th>
                  <th>{t.library.reviewState.derived}</th>
                  <th>{t.library.reviewState.sampled}</th>
                  <th>{t.library.reviewState.verified}</th>
                  <th>{t.vocab.trashed}</th>
                </tr>
              </thead>
              <tbody>
                {p.rewrites.map((r) => (
                  <tr key={r.term.term_id}>
                    <td>{r.term.name}</td>
                    <td>{formatCount(r.draft)}</td>
                    <td>{formatCount(r.derived)}</td>
                    <td>{formatCount(r.sampled)}</td>
                    <td>{formatCount(r.verified)}</td>
                    <td>{formatCount(r.trashed)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
            <span className={v.mono} data-unify-total="">
              {t.vocab.rewriteTotal(p.total)}
              {p.open_batch_members > 0
                ? ` · ${t.vocab.openBatchMembers(p.open_batch_members)}`
                : ""}
            </span>
          </>
        ) : null}
        <label className={v.check}>
          <input
            type="checkbox"
            className={u.checkbox}
            checked={deprecateOthers}
            onChange={(e) => setDeprecateOthers(e.target.checked)}
          />
          {t.vocab.deprecateOthers}
        </label>
      </div>
    </Dialog>
  );
}
