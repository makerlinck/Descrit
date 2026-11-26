//! SQLite 仓储（M2b）：参考词库、参考词条与等价成员。由 `SqliteTx` 的同名方法调用。
//!
//! 参考词库在表中有内部整数键 `vrid`（参考词条与等价成员按它引用），对外只用 `vocabulary_id`。

use std::collections::BTreeMap;

use descrit_app::{
    MemberRef, ReferenceTermInput, ReferenceTermRecord, ReferenceVocabularyRecord, StoreError,
    StoreResult, TermRecord,
};
use descrit_domain::{
    CategoryMap, EquivalenceGroupId, ReferenceFormat, ReferenceTermId, TermId, Timestamp,
    VocabularyId, VocabularyOrigin, near_key,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

use crate::annotation::{TERM_COLUMNS as LIBRARY_TERM_COLUMNS, term_from_row};

fn db(e: rusqlite::Error) -> StoreError {
    StoreError(e.to_string())
}

fn conversion(msg: impl std::fmt::Display) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        msg.to_string().into(),
    )
}

fn ts(t: Timestamp) -> String {
    t.to_rfc3339()
}

fn parse_ts(s: &str) -> rusqlite::Result<Timestamp> {
    Timestamp::parse(s).map_err(conversion)
}

fn vocabulary_id(s: &str) -> rusqlite::Result<VocabularyId> {
    VocabularyId::parse(s).map_err(conversion)
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(", ")
}

fn ids_param(ids: &[VocabularyId]) -> Vec<Value> {
    ids.iter().map(|v| Value::from(v.to_string())).collect()
}

/// 参考词库的内部整数键；不存在时为存储错误。
fn vrid(conn: &Connection, id: VocabularyId) -> StoreResult<i64> {
    conn.prepare_cached("SELECT vrid FROM reference_vocabularies WHERE vocabulary_id = ?1")
        .and_then(|mut st| st.query_row([id.to_string()], |r| r.get(0)).optional())
        .map_err(db)?
        .ok_or_else(|| StoreError(format!("reference vocabulary {id} does not exist")))
}

const VOCABULARY_COLUMNS: &str = "vocabulary_id, name, origin_kind, model_id, file_name, format, \
     enabled, priority, category_map_json, tags_sha256, verbatim_list, note, term_count, \
     source_counts_json, created_at, updated_at";

fn vocabulary_from_row(r: &Row<'_>) -> rusqlite::Result<ReferenceVocabularyRecord> {
    let kind: String = r.get(2)?;
    let origin = match kind.as_str() {
        "model" => VocabularyOrigin::Model {
            model_id: r.get(3)?,
        },
        "file" => {
            let format: String = r.get(5)?;
            VocabularyOrigin::File {
                file_name: r.get(4)?,
                format: ReferenceFormat::parse(&format)
                    .ok_or_else(|| conversion(format!("reference format {format}")))?,
            }
        }
        other => return Err(conversion(format!("origin kind {other}"))),
    };
    let map: String = r.get(8)?;
    let counts: String = r.get(13)?;
    Ok(ReferenceVocabularyRecord {
        id: vocabulary_id(&r.get::<_, String>(0)?)?,
        name: r.get(1)?,
        origin,
        enabled: r.get(6)?,
        priority: r.get(7)?,
        category_map: serde_json::from_str::<CategoryMap>(&map).map_err(conversion)?,
        tags_sha256: r.get(9)?,
        verbatim_list: r.get(10)?,
        note: r.get(11)?,
        term_count: r.get::<_, i64>(12)? as u64,
        source_counts: serde_json::from_str::<BTreeMap<String, u64>>(&counts)
            .map_err(conversion)?,
        created_at: parse_ts(&r.get::<_, String>(14)?)?,
        updated_at: parse_ts(&r.get::<_, String>(15)?)?,
    })
}

pub fn reference_vocabularies(conn: &Connection) -> StoreResult<Vec<ReferenceVocabularyRecord>> {
    let mut st = conn
        .prepare_cached(&format!(
            "SELECT {VOCABULARY_COLUMNS} FROM reference_vocabularies ORDER BY priority, vocabulary_id"
        ))
        .map_err(db)?;
    let rows = st
        .query_map([], vocabulary_from_row)
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn reference_vocabulary(
    conn: &Connection,
    id: VocabularyId,
) -> StoreResult<Option<ReferenceVocabularyRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {VOCABULARY_COLUMNS} FROM reference_vocabularies WHERE vocabulary_id = ?1"
    ))
    .and_then(|mut st| {
        st.query_row([id.to_string()], vocabulary_from_row)
            .optional()
    })
    .map_err(db)
}

fn json<T: serde::Serialize>(v: &T) -> StoreResult<String> {
    serde_json::to_string(v).map_err(|e| StoreError(format!("cannot serialize: {e}")))
}

pub fn insert_reference_vocabulary(
    conn: &Connection,
    v: &ReferenceVocabularyRecord,
) -> StoreResult<()> {
    let (kind, model_id, file_name, format) = match &v.origin {
        VocabularyOrigin::Model { model_id } => ("model", Some(model_id.as_str()), None, None),
        VocabularyOrigin::File { file_name, format } => {
            ("file", None, file_name.as_deref(), Some(format.as_str()))
        }
    };
    conn.prepare_cached(
        "INSERT INTO reference_vocabularies (vocabulary_id, name, origin_kind, model_id, file_name, format,
           enabled, priority, category_map_json, tags_sha256, verbatim_list, note, term_count,
           source_counts_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )
    .and_then(|mut st| {
        st.execute(params![
            v.id.to_string(),
            v.name,
            kind,
            model_id,
            file_name,
            format,
            v.enabled,
            v.priority,
            json(&v.category_map).map_err(|e| conversion(e.0))?,
            v.tags_sha256,
            v.verbatim_list,
            v.note,
            v.term_count as i64,
            json(&v.source_counts).map_err(|e| conversion(e.0))?,
            ts(v.created_at),
            ts(v.updated_at),
        ])
    })
    .map_err(db)?;
    Ok(())
}

pub fn update_reference_vocabulary(
    conn: &Connection,
    v: &ReferenceVocabularyRecord,
) -> StoreResult<()> {
    let n = conn
        .prepare_cached(
            "UPDATE reference_vocabularies SET name = ?2, enabled = ?3, priority = ?4, category_map_json = ?5,
               tags_sha256 = ?6, verbatim_list = ?7, note = ?8, term_count = ?9, source_counts_json = ?10,
               updated_at = ?11
             WHERE vocabulary_id = ?1",
        )
        .and_then(|mut st| {
            st.execute(params![
                v.id.to_string(),
                v.name,
                v.enabled,
                v.priority,
                json(&v.category_map).map_err(|e| conversion(e.0))?,
                v.tags_sha256,
                v.verbatim_list,
                v.note,
                v.term_count as i64,
                json(&v.source_counts).map_err(|e| conversion(e.0))?,
                ts(v.updated_at),
            ])
        })
        .map_err(db)?;
    if n != 1 {
        return Err(StoreError(format!(
            "reference vocabulary {} does not exist",
            v.id
        )));
    }
    Ok(())
}

pub fn delete_reference_vocabulary(conn: &Connection, id: VocabularyId) -> StoreResult<()> {
    let vrid = vrid(conn, id)?;
    // 外键：被等价成员引用的词条不能删除（先检查，失败时不改动三元组索引）
    let referenced = conn
        .prepare_cached("SELECT 1 FROM equivalence_members WHERE vrid = ?1 LIMIT 1")
        .and_then(|mut st| st.query_row([vrid], |_| Ok(())).optional())
        .map_err(db)?;
    if referenced.is_some() {
        return Err(StoreError(format!(
            "FOREIGN KEY constraint failed: reference vocabulary {id} has equivalence members"
        )));
    }
    // 三元组索引（外部内容表）：先按旧值删除，再删除词条行
    conn.prepare_cached(
        "INSERT INTO reference_terms_fts (reference_terms_fts, rowid, near_key)
         SELECT 'delete', reference_term_id, near_key FROM reference_terms WHERE vrid = ?1",
    )
    .and_then(|mut st| st.execute([vrid]))
    .map_err(db)?;
    conn.prepare_cached("DELETE FROM reference_terms WHERE vrid = ?1")
        .and_then(|mut st| st.execute([vrid]))
        .map_err(db)?;
    conn.prepare_cached("DELETE FROM reference_vocabularies WHERE vrid = ?1")
        .and_then(|mut st| st.execute([vrid]))
        .map_err(db)?;
    Ok(())
}

/// 次数按 64 位有符号整数存储：超出时为存储错误（不写入任何行；应用层在导入时报告行号，模型标签表按没有次数
/// 处理，所以这里不会遇到）。
fn count_value(count: Option<u64>) -> StoreResult<Option<i64>> {
    count
        .map(|c| {
            i64::try_from(c)
                .map_err(|_| StoreError(format!("reference term count {c} is out of range")))
        })
        .transpose()
}

pub fn insert_reference_terms(
    conn: &Connection,
    vocabulary: VocabularyId,
    terms: &[ReferenceTermInput],
) -> StoreResult<()> {
    let vrid = vrid(conn, vocabulary)?;
    if terms.is_empty() {
        return Ok(());
    }
    for t in terms {
        count_value(t.count)?;
    }
    // AUTOINCREMENT：新行的 ID 都大于此前的最大 ID
    let before: i64 = conn
        .prepare_cached("SELECT COALESCE(MAX(reference_term_id), 0) FROM reference_terms")
        .and_then(|mut st| st.query_row([], |r| r.get(0)))
        .map_err(db)?;
    let mut st = conn
        .prepare_cached(
            "INSERT INTO reference_terms (vrid, name, near_key, source_category, count)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .map_err(db)?;
    // 按名称顺序插入：(vrid, name) 与 (vrid, near_key, …) 两个索引都接近顺序追加，大批导入快得多
    let mut sorted: Vec<&ReferenceTermInput> = terms.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    for t in sorted {
        st.execute(params![
            vrid,
            t.name,
            near_key(&t.name),
            t.source_category,
            count_value(t.count)?
        ])
        .map_err(db)?;
    }
    // 三元组索引一次批量写入（比逐行快得多）
    conn.prepare_cached(
        "INSERT INTO reference_terms_fts (rowid, near_key)
         SELECT reference_term_id, near_key FROM reference_terms WHERE vrid = ?1 AND reference_term_id > ?2",
    )
    .and_then(|mut st| st.execute(params![vrid, before]))
    .map_err(db)?;
    Ok(())
}

const TERM_COLUMNS: &str =
    "rt.reference_term_id, rv.vocabulary_id, rt.name, rt.source_category, rt.count";

fn reference_term_from_row(r: &Row<'_>, at: usize) -> rusqlite::Result<ReferenceTermRecord> {
    Ok(ReferenceTermRecord {
        id: ReferenceTermId(r.get(at)?),
        vocabulary: vocabulary_id(&r.get::<_, String>(at + 1)?)?,
        name: r.get(at + 2)?,
        source_category: r.get(at + 3)?,
        count: r.get::<_, Option<i64>>(at + 4)?.map(|c| c as u64),
    })
}

pub fn reference_term(
    conn: &Connection,
    id: ReferenceTermId,
) -> StoreResult<Option<ReferenceTermRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {TERM_COLUMNS} FROM reference_terms rt JOIN reference_vocabularies rv ON rv.vrid = rt.vrid
         WHERE rt.reference_term_id = ?1"
    ))
    .and_then(|mut st| st.query_row([id.0], |r| reference_term_from_row(r, 0)).optional())
    .map_err(db)
}

pub fn reference_terms_of(
    conn: &Connection,
    vocabulary: VocabularyId,
) -> StoreResult<Vec<ReferenceTermRecord>> {
    let mut st = conn
        .prepare_cached(&format!(
            "SELECT {TERM_COLUMNS} FROM reference_terms rt JOIN reference_vocabularies rv ON rv.vrid = rt.vrid
             WHERE rv.vocabulary_id = ?1 ORDER BY rt.reference_term_id"
        ))
        .map_err(db)?;
    let rows = st
        .query_map([vocabulary.to_string()], |r| reference_term_from_row(r, 0))
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn update_reference_term(
    conn: &Connection,
    id: ReferenceTermId,
    source_category: &str,
    count: Option<u64>,
) -> StoreResult<()> {
    let count = count_value(count)?;
    conn.prepare_cached(
        "UPDATE reference_terms SET source_category = ?2, count = ?3 WHERE reference_term_id = ?1",
    )
    .and_then(|mut st| st.execute(params![id.0, source_category, count]))
    .map_err(db)?;
    Ok(())
}

pub fn delete_reference_terms(conn: &Connection, ids: &[ReferenceTermId]) -> StoreResult<()> {
    let mut fts = conn
        .prepare_cached(
            "INSERT INTO reference_terms_fts (reference_terms_fts, rowid, near_key)
             SELECT 'delete', reference_term_id, near_key FROM reference_terms WHERE reference_term_id = ?1",
        )
        .map_err(db)?;
    let mut st = conn
        .prepare_cached("DELETE FROM reference_terms WHERE reference_term_id = ?1")
        .map_err(db)?;
    let mut member = conn
        .prepare_cached("SELECT 1 FROM equivalence_members WHERE reference_term_id = ?1")
        .map_err(db)?;
    // 外键：被等价成员引用的词条不能删除（先全部检查，失败时不改动任何东西）
    for id in ids {
        if member
            .query_row([id.0], |_| Ok(()))
            .optional()
            .map_err(db)?
            .is_some()
        {
            return Err(StoreError(format!(
                "FOREIGN KEY constraint failed: reference term {id} is an equivalence member"
            )));
        }
    }
    for id in ids {
        fts.execute([id.0]).map_err(db)?;
        st.execute([id.0]).map_err(db)?;
    }
    Ok(())
}

pub fn reference_terms_named(
    conn: &Connection,
    name: &str,
    vocabularies: &[VocabularyId],
) -> StoreResult<Vec<ReferenceTermRecord>> {
    if vocabularies.is_empty() {
        return Ok(Vec::new());
    }
    // 按参考词库逐个走 (vrid, name) 唯一索引
    let sql = format!(
        "SELECT {TERM_COLUMNS} FROM reference_vocabularies rv CROSS JOIN reference_terms rt
         WHERE rv.vocabulary_id IN ({}) AND rt.vrid = rv.vrid AND rt.name = ?",
        placeholders(vocabularies.len())
    );
    let mut params = ids_param(vocabularies);
    params.push(Value::from(name.to_string()));
    let mut st = conn.prepare_cached(&sql).map_err(db)?;
    let rows = st
        .query_map(params_from_iter(params.iter()), |r| {
            reference_term_from_row(r, 0)
        })
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn unknown_term_references(
    conn: &Connection,
    vocabularies: &[VocabularyId],
) -> StoreResult<Vec<(TermId, ReferenceTermRecord)>> {
    if vocabularies.is_empty() {
        return Ok(Vec::new());
    }
    // 参考词库在外层（很少几个），unknown 词条走部分索引，同名参考词条走 (vrid, name) 唯一索引
    let sql = format!(
        "SELECT t.term_id, {TERM_COLUMNS}
         FROM reference_vocabularies rv CROSS JOIN terms t CROSS JOIN reference_terms rt
         WHERE rv.vocabulary_id IN ({}) AND t.category = 'unknown'
           AND rt.vrid = rv.vrid AND rt.name = t.name
         ORDER BY t.term_id",
        placeholders(vocabularies.len())
    );
    let mut st = conn.prepare_cached(&sql).map_err(db)?;
    let rows = st
        .query_map(params_from_iter(ids_param(vocabularies).iter()), |r| {
            Ok((TermId(r.get(0)?), reference_term_from_row(r, 1)?))
        })
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

// ---------- 等价 ----------

fn group_id(s: &str) -> rusqlite::Result<EquivalenceGroupId> {
    EquivalenceGroupId::parse(s).map_err(conversion)
}

pub fn equivalence_group_of(
    conn: &Connection,
    member: MemberRef,
) -> StoreResult<Option<EquivalenceGroupId>> {
    let (sql, id) = match member {
        MemberRef::Library(t) => (
            "SELECT group_id FROM equivalence_members WHERE term_id = ?1",
            t.0,
        ),
        MemberRef::Reference(r) => (
            "SELECT group_id FROM equivalence_members WHERE reference_term_id = ?1",
            r.0,
        ),
    };
    conn.prepare_cached(sql)
        .and_then(|mut st| {
            st.query_row([id], |r| group_id(&r.get::<_, String>(0)?))
                .optional()
        })
        .map_err(db)
}

pub fn equivalence_members(
    conn: &Connection,
    group: EquivalenceGroupId,
) -> StoreResult<Vec<MemberRef>> {
    let mut st = conn
        .prepare_cached(
            "SELECT term_id, reference_term_id FROM equivalence_members WHERE group_id = ?1
             ORDER BY term_id IS NULL, term_id, reference_term_id",
        )
        .map_err(db)?;
    let rows = st
        .query_map([group.to_string()], |r| {
            let term: Option<i64> = r.get(0)?;
            let reference: Option<i64> = r.get(1)?;
            match (term, reference) {
                (Some(t), None) => Ok(MemberRef::Library(TermId(t))),
                (None, Some(x)) => Ok(MemberRef::Reference(ReferenceTermId(x))),
                _ => Err(conversion("equivalence member")),
            }
        })
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn touch_equivalence_group(
    conn: &Connection,
    group: EquivalenceGroupId,
    at: Timestamp,
) -> StoreResult<()> {
    conn.prepare_cached("UPDATE equivalence_groups SET updated_at = ?2 WHERE group_id = ?1")
        .and_then(|mut st| st.execute(params![group.to_string(), at.to_rfc3339()]))
        .map_err(db)?;
    Ok(())
}

pub fn insert_equivalence_group(
    conn: &Connection,
    group: EquivalenceGroupId,
    at: Timestamp,
) -> StoreResult<()> {
    conn.prepare_cached(
        "INSERT INTO equivalence_groups (group_id, created_at, updated_at) VALUES (?1, ?2, ?2)",
    )
    .and_then(|mut st| st.execute(params![group.to_string(), ts(at)]))
    .map_err(db)?;
    Ok(())
}

pub fn insert_equivalence_member(
    conn: &Connection,
    group: EquivalenceGroupId,
    member: MemberRef,
) -> StoreResult<()> {
    let n = match member {
        MemberRef::Library(t) => conn
            .prepare_cached("INSERT INTO equivalence_members (group_id, term_id) VALUES (?1, ?2)")
            .and_then(|mut st| st.execute(params![group.to_string(), t.0])),
        MemberRef::Reference(r) => conn
            .prepare_cached(
                "INSERT INTO equivalence_members (group_id, reference_term_id, vrid, near_key)
                 SELECT ?1, reference_term_id, vrid, near_key FROM reference_terms
                  WHERE reference_term_id = ?2",
            )
            .and_then(|mut st| st.execute(params![group.to_string(), r.0])),
    }
    .map_err(db)?;
    if n != 1 {
        return Err(StoreError(format!(
            "equivalence member {member:?} does not exist"
        )));
    }
    Ok(())
}

pub fn delete_equivalence_member(conn: &Connection, member: MemberRef) -> StoreResult<bool> {
    let n = match member {
        MemberRef::Library(t) => conn
            .prepare_cached("DELETE FROM equivalence_members WHERE term_id = ?1")
            .and_then(|mut st| st.execute([t.0])),
        MemberRef::Reference(r) => conn
            .prepare_cached("DELETE FROM equivalence_members WHERE reference_term_id = ?1")
            .and_then(|mut st| st.execute([r.0])),
    }
    .map_err(db)?;
    Ok(n == 1)
}

pub fn delete_equivalence_group(conn: &Connection, group: EquivalenceGroupId) -> StoreResult<()> {
    conn.prepare_cached("DELETE FROM equivalence_groups WHERE group_id = ?1")
        .and_then(|mut st| st.execute([group.to_string()]))
        .map_err(db)?;
    Ok(())
}

pub fn library_equivalents(
    conn: &Connection,
    reference: ReferenceTermId,
) -> StoreResult<Vec<TermRecord>> {
    let mut st = conn
        .prepare_cached(&format!(
            "SELECT {LIBRARY_TERM_COLUMNS} FROM equivalence_members m
             JOIN equivalence_members l ON l.group_id = m.group_id AND l.term_id IS NOT NULL
             JOIN terms t ON t.term_id = l.term_id
             WHERE m.reference_term_id = ?1 ORDER BY t.name"
        ))
        .map_err(db)?;
    let rows = st
        .query_map([reference.0], term_from_row)
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

pub fn equivalence_members_in(
    conn: &Connection,
    vocabulary: VocabularyId,
) -> StoreResult<Vec<ReferenceTermId>> {
    let vrid = vrid(conn, vocabulary)?;
    let mut st = conn
        .prepare_cached(
            "SELECT reference_term_id FROM equivalence_members WHERE vrid = ?1 ORDER BY reference_term_id",
        )
        .map_err(db)?;
    let rows = st
        .query_map([vrid], |r| Ok(ReferenceTermId(r.get(0)?)))
        .map_err(db)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db)?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use descrit_app::Store;

    use crate::SqliteStore;

    /// 与内存实现同一组操作、同样的结果（含违反约束时的错误）；之后三元组索引与词条行一致。
    #[test]
    fn reference_port_matches_the_memory_implementation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let store = SqliteStore::open(&path).unwrap();
        descrit_app::testing::reference_port_conformance(&store as &dyn Store);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO reference_terms_fts (reference_terms_fts, rank) VALUES ('integrity-check', 1)",
        )
        .unwrap();
    }

    /// 词条的弃用、镜像、直接蕴含与等价组时间：与内存实现同一组操作、同样的结果（外键、CHECK 与部分唯一索引）。
    #[test]
    fn term_port_matches_the_memory_implementation() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("db.sqlite")).unwrap();
        descrit_app::testing::term_port_conformance(&store as &dyn Store);
    }

    /// 三元组索引随写入与删除批量维护：包含匹配能找到新词条，删除后找不到。
    #[test]
    fn trigram_index_follows_inserts_and_deletes() {
        use descrit_app::{ReferenceTermInput, ReferenceVocabularyRecord};
        use descrit_domain::{
            CategoryMap, ReferenceFormat, Timestamp, VocabularyId, VocabularyOrigin,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let store = SqliteStore::open(&path).unwrap();
        let t = Timestamp::from_unix_millis(0);
        let v = |n: u128, name: &str| ReferenceVocabularyRecord {
            id: VocabularyId(ulid::Ulid(n)),
            name: name.into(),
            origin: VocabularyOrigin::File {
                file_name: None,
                format: ReferenceFormat::Lines,
            },
            enabled: true,
            priority: 0,
            category_map: CategoryMap::default(),
            tags_sha256: None,
            verbatim_list: None,
            note: None,
            term_count: 0,
            source_counts: Default::default(),
            created_at: t,
            updated_at: t,
        };
        let input = |name: &str| ReferenceTermInput {
            name: name.into(),
            source_category: String::new(),
            count: None,
        };
        let (a, b) = (v(1, "a"), v(2, "b"));
        let mut tx = store.begin().unwrap();
        tx.insert_reference_vocabulary(&a).unwrap();
        tx.insert_reference_vocabulary(&b).unwrap();
        tx.insert_reference_terms(a.id, &[input("Blue Eyes"), input("long_hair")])
            .unwrap();
        tx.insert_reference_terms(b.id, &[input("blue_eyes")])
            .unwrap();
        tx.insert_reference_terms(a.id, &[input("hair_bow")])
            .unwrap();
        tx.commit().unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        let matches = |q: &str| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM reference_terms_fts WHERE reference_terms_fts MATCH ?1",
                [q],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(matches("\"e_e\""), 2);
        assert_eq!(matches("\"air\""), 2);
        let hair = store
            .begin()
            .unwrap()
            .reference_terms_named("long_hair", &[a.id])
            .unwrap()[0]
            .id;
        let mut tx = store.begin().unwrap();
        tx.delete_reference_terms(&[hair]).unwrap();
        tx.delete_reference_vocabulary(b.id).unwrap();
        tx.commit().unwrap();
        assert_eq!(matches("\"e_e\""), 1);
        assert_eq!(matches("\"air\""), 1);
        conn.execute_batch(
            "INSERT INTO reference_terms_fts (reference_terms_fts, rank) VALUES ('integrity-check', 1)",
        )
        .unwrap();
    }
}
