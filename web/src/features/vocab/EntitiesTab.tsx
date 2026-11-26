// 词表 · 实体（S9）：列表（kind 筛选、名称包含）；编辑器：kind（只在新建时）、名称、备注、
// 身份词条（补全只列出对应分类的资源库词条）、固有属性、asset_count；只有一个身份词条时「在资源库中查看」；删除（确认）。

import { X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { Link, useSearchParams } from "react-router";
import { errorText } from "../../api/errorText";
import { usePaging } from "../../api/paging";
import { ENTITY_KINDS, type EntityKind, type TermBrief, type TermCategory } from "../../api/types";
import {
  useCreateEntity,
  useDeleteEntity,
  useEntities,
  useEntity,
  usePatchEntity,
} from "../../api/vocab";
import { ConfirmDialog } from "../../components/Dialog";
import s from "../../components/page.module.css";
import { TermChip } from "../../components/TermChip";
import { showToast } from "../../components/toast";
import { Button, cx, IconButton, uiStyles as u } from "../../components/ui";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/zh";
import { formatCount } from "../../lib/format";
import { TermPicker } from "./TermPicker";
import v from "./Vocab.module.css";

/** 实体 kind 对应的身份词条分类（plan §3.4.3） */
export const ENTITY_CATEGORY: Record<EntityKind, TermCategory> = {
  character: "character",
  copyright: "copyright",
  artist: "artist",
  object: "general",
};

export function EntitiesTab() {
  const [params, setParams] = useSearchParams();
  const selected = params.get("entity");
  const [kinds, setKinds] = useState<EntityKind[]>([]);
  const [contains, setContains] = useState("");
  const list = useEntities(kinds, contains);
  const items = useMemo(() => list.data?.pages.flatMap((p) => p.items) ?? [], [list.data]);
  const paging = usePaging(list);
  const select = (id: string | null) => {
    const p = new URLSearchParams(params);
    if (id) p.set("entity", id);
    else p.delete("entity");
    setParams(p, { replace: true });
  };
  return (
    <div className={s.body}>
      <div className={s.main}>
        <div className={cx(s.toolbar, v.filters)}>
          <input
            className={cx(u.input, v.search)}
            aria-label={t.vocab.contains}
            maxLength={120}
            placeholder={t.vocab.contains}
            value={contains}
            onChange={(e) => setContains(e.target.value)}
          />
          <fieldset className={s.tabs} aria-label={t.vocab.entityKindLabel}>
            {ENTITY_KINDS.map((k) => (
              <button
                key={k}
                type="button"
                aria-pressed={kinds.includes(k)}
                className={cx(v.catToggle, kinds.includes(k) && v.catActive)}
                onClick={() =>
                  setKinds((cur) => (cur.includes(k) ? cur.filter((x) => x !== k) : [...cur, k]))
                }
              >
                {t.vocab.entityKind[k]}
              </button>
            ))}
          </fieldset>
          <span className={s.spacer} />
          <Button size="sm" onClick={() => select("new")}>
            {t.vocab.newEntity}
          </Button>
        </div>
        {list.isError ? <div className={s.empty}>{errorText(list.error)}</div> : null}
        <VirtualList
          items={items}
          rowHeight={40}
          getKey={(e) => e.entity_id}
          label={t.vocab.entityListLabel}
          paging={paging}
          rowClassName={(e) => (e.entity_id === selected ? s.rowSelected : null)}
          renderRow={(e) => (
            <button type="button" className={v.rowButton} onClick={() => select(e.entity_id)}>
              <span className={s.grow}>{e.name}</span>
              <span className={v.muted} style={{ width: 56 }}>
                {t.vocab.entityKind[e.kind]}
              </span>
              <span className={s.chips} style={{ width: 220, overflow: "hidden" }}>
                {e.terms.map((x) => (
                  <TermChip raw key={x.term_id} name={x.name} category={x.category} small />
                ))}
              </span>
              <span className={v.mono} style={{ width: 64 }}>
                {formatCount(e.intrinsic_count)}
              </span>
              <span className={v.mono} style={{ width: 72, textAlign: "right" }}>
                {t.vocab.assetCount(e.asset_count)}
              </span>
            </button>
          )}
        />
      </div>
      {selected ? (
        <EntityEditor key={selected} id={selected === "new" ? null : selected} onDone={select} />
      ) : null}
    </div>
  );
}

function ChipList({
  terms,
  onRemove,
}: {
  terms: readonly TermBrief[];
  onRemove: (id: number) => void;
}) {
  return (
    <span className={s.chips}>
      {terms.map((x) => (
        <span key={x.term_id} className={v.chipRow}>
          <TermChip raw name={x.name} category={x.category} traits={x.traits} small />
          <button
            type="button"
            className={v.remove}
            aria-label={t.vocab.remove(x.name)}
            onClick={() => onRemove(x.term_id)}
          >
            <X />
          </button>
        </span>
      ))}
    </span>
  );
}

function EntityEditor({ id, onDone }: { id: string | null; onDone: (id: string | null) => void }) {
  const entity = useEntity(id);
  const create = useCreateEntity();
  const patch = usePatchEntity();
  const remove = useDeleteEntity();
  const [kind, setKind] = useState<EntityKind>("character");
  const [name, setName] = useState("");
  const [note, setNote] = useState("");
  const [terms, setTerms] = useState<TermBrief[]>([]);
  const [intrinsics, setIntrinsics] = useState<TermBrief[]>([]);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const e = entity.data;
  // 有未保存的修改时，重新拉取（事件、他处修改）不覆盖表单；保存成功后恢复同步
  const edited = useRef(false);
  const mark = () => {
    edited.current = true;
  };
  useEffect(() => {
    if (!e || edited.current) return;
    setKind(e.kind);
    setName(e.name);
    setNote(e.note ?? "");
    setTerms(e.terms);
    setIntrinsics(e.intrinsics);
  }, [e]);
  const onError = (err: unknown) => showToast({ kind: "error", title: errorText(err) });
  const taken = new Set([...terms, ...intrinsics].map((x) => x.term_id));
  const save = () => {
    const body = {
      name: name.trim(),
      note: note.trim() ? note.trim() : null,
      terms: terms.map((x) => x.term_id),
      intrinsics: intrinsics.map((x) => x.term_id),
    };
    if (id === null) {
      create.mutate({ kind, ...body }, { onSuccess: (c) => onDone(c.entity_id), onError });
    } else {
      patch.mutate(
        { id, patch: body },
        {
          onSuccess: (saved) => {
            edited.current = false;
            setName(saved.name);
            setNote(saved.note ?? "");
            setTerms(saved.terms);
            setIntrinsics(saved.intrinsics);
          },
          onError,
        },
      );
    }
  };
  const single = terms.length === 1 ? terms[0] : null;
  return (
    <aside className={s.detail} aria-label={id === null ? t.vocab.newEntity : name}>
      <section className={s.section}>
        <h2 className={s.sectionHead}>
          <span className={s.grow}>{id === null ? t.vocab.newEntity : name}</span>
          <IconButton size="sm" label={t.common.close} onClick={() => onDone(null)}>
            <X />
          </IconButton>
        </h2>
        <label className={s.fieldRow}>
          <span className={s.fieldLabel}>{t.vocab.entityKindLabel}</span>
          <select
            className={u.select}
            value={kind}
            disabled={id !== null}
            onChange={(ev) => {
              setKind(ev.target.value as EntityKind);
              setTerms([]);
            }}
          >
            {ENTITY_KINDS.map((k) => (
              <option key={k} value={k}>
                {t.vocab.entityKind[k]}
              </option>
            ))}
          </select>
        </label>
        <label className={s.fieldRow}>
          <span className={s.fieldLabel}>{t.vocab.entityName}</span>
          <input
            className={u.input}
            value={name}
            maxLength={120}
            onChange={(ev) => {
              mark();
              setName(ev.target.value);
            }}
          />
        </label>
        <label className={s.fieldRow}>
          <span className={s.fieldLabel}>{t.vocab.entityNote}</span>
          <input
            className={u.input}
            value={note}
            maxLength={2000}
            onChange={(ev) => {
              mark();
              setNote(ev.target.value);
            }}
          />
        </label>
        {e ? (
          <div className={s.fieldRow}>
            <span className={s.fieldLabel}>{t.vocab.usage}</span>
            <span className={v.mono}>
              {t.vocab.assetCount(e.asset_count)}{" "}
              {single ? (
                <Link to={`/library?${new URLSearchParams({ tag: single.name }).toString()}`}>
                  {t.vocab.viewInLibrary}
                </Link>
              ) : null}
            </span>
          </div>
        ) : null}
      </section>
      <section className={s.section} aria-label={t.vocab.identityTerms}>
        <h3 className={s.sectionHead}>{t.vocab.identityTerms}</h3>
        <ChipList
          terms={terms}
          onRemove={(tid) => {
            mark();
            setTerms((cur) => cur.filter((x) => x.term_id !== tid));
          }}
        />
        <TermPicker
          label={t.vocab.identityTerms}
          categories={[ENTITY_CATEGORY[kind]]}
          excludeIds={taken}
          onPick={(p) => {
            if (p.kind !== "library") return;
            mark();
            setTerms((cur) => [...cur, p.term]);
          }}
        />
      </section>
      <section className={s.section} aria-label={t.vocab.intrinsics}>
        <h3 className={s.sectionHead}>{t.vocab.intrinsics}</h3>
        <ChipList
          terms={intrinsics}
          onRemove={(tid) => {
            mark();
            setIntrinsics((cur) => cur.filter((x) => x.term_id !== tid));
          }}
        />
        <TermPicker
          label={t.vocab.intrinsics}
          includeDeprecated
          excludeIds={taken}
          onPick={(p) => {
            if (p.kind !== "library") return;
            mark();
            setIntrinsics((cur) => [...cur, p.term]);
          }}
        />
      </section>
      <section className={s.section}>
        <div className={v.actions}>
          <Button
            size="sm"
            variant="primary"
            disabled={!name.trim() || create.isPending || patch.isPending}
            onClick={save}
          >
            {id === null ? t.vocab.create : t.vocab.save}
          </Button>
          {id !== null ? (
            <Button size="sm" danger onClick={() => setConfirmDelete(true)}>
              {t.vocab.delete}
            </Button>
          ) : null}
        </div>
      </section>
      <ConfirmDialog
        open={confirmDelete}
        title={t.vocab.delete}
        message={t.vocab.deleteEntityConfirm(name)}
        confirmLabel={t.vocab.delete}
        danger
        busy={remove.isPending}
        onClose={() => setConfirmDelete(false)}
        onConfirm={() => {
          setConfirmDelete(false);
          if (id) remove.mutate(id, { onSuccess: () => onDone(null), onError });
        }}
      />
    </aside>
  );
}
