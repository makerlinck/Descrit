//! 参考词库（M2b 计划 §3.4.4）：导入（CSV / JSON / 每行一个名称）、改名 / 启用 / 分类映射、删除、排序、
//! 模型标签表的登记与按名称更新，以及 unknown 词条的补全。
//!
//! 参考词库从不批量并入资源库词表。唯一会改动资源库词表的参考词库操作是 unknown 的补全：分类为 unknown 的
//! 资源库词条在已启用的参考词库中（按优先顺序）找到同名、映射为具体分类的词条时改为该分类，从不改动已有分类。

use std::collections::{BTreeMap, HashMap, HashSet};

use descrit_domain::{
    BOORU_SOURCE_CHARACTER, BOORU_SOURCE_GENERAL, CategoryMap, CategoryPreset, REFERENCE_COUNT_MAX,
    REFERENCE_FILE_MAX_BYTES, REFERENCE_NAMES_MAX, ReferenceCategory, ReferenceFormat,
    ReferenceTermId, TermId, Timestamp, VocabularyId, VocabularyOrigin, clean_provider_tag,
    new_term_category, unique_vocabulary_name, validate_note, validate_vocabulary_name,
};
use serde::Deserialize;

use crate::issues::{IssueChanges, IssueEffects};
use crate::{
    App, AppError, AppResult, Event, MemberRef, ModelInfo, ReferenceTermInput,
    ReferenceVocabularyRecord, TagCategory, TagTable, Tx,
};

/// CSV 的列（契约 `ReferenceVocabularyImport.csv`，列号从 0 开始）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CsvOptions {
    pub has_header: bool,
    pub name_column: usize,
    /// None 表示没有分类列（来源分类为空串）
    pub category_column: Option<usize>,
    pub count_column: Option<usize>,
}

impl Default for CsvOptions {
    fn default() -> Self {
        Self {
            has_header: false,
            name_column: 0,
            category_column: Some(1),
            count_column: Some(2),
        }
    }
}

/// 导入一个参考词库（契约 `ReferenceVocabularyImport` 加上文件）。
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceImport {
    pub name: String,
    pub format: ReferenceFormat,
    /// 只用于 csv
    pub csv: CsvOptions,
    pub enabled: bool,
    pub category_preset: CategoryPreset,
    pub note: Option<String>,
    /// 上传时的文件名
    pub file_name: Option<String>,
    pub bytes: Vec<u8>,
}

/// 修改参考词库（契约 `ReferenceVocabularyPatch`）；None 表示不修改。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReferencePatch {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    /// 整体替换；没有出现的来源分类映射为 unknown
    pub category_map: Option<BTreeMap<String, ReferenceCategory>>,
    /// Some(None) 清除备注
    pub note: Option<Option<String>>,
}

/// 上传文件名的长度上限（超出时截断，只用于显示）。
const FILE_NAME_MAX_CHARS: usize = 255;

fn invalid_line(line: u64, message: impl Into<String>) -> AppError {
    AppError::InvalidLine {
        line,
        message: message.into(),
    }
}

/// 解析结果：清理并去重后的名称（重复的保留第一个），超过上限时为 400。
struct Collector {
    seen: HashSet<String>,
    out: Vec<ReferenceTermInput>,
}

impl Collector {
    fn new() -> Self {
        Self {
            seen: HashSet::new(),
            out: Vec::new(),
        }
    }

    fn push(&mut self, raw: &str, category: String, count: Option<u64>) -> AppResult<()> {
        let Some(name) = clean_provider_tag(raw) else {
            return Ok(()); // 清理后为空的跳过
        };
        if !self.seen.insert(name.clone()) {
            return Ok(()); // 重复的保留第一个
        }
        if self.out.len() >= REFERENCE_NAMES_MAX {
            return Err(AppError::Invalid(format!(
                "a reference vocabulary has at most {REFERENCE_NAMES_MAX} names"
            )));
        }
        self.out.push(ReferenceTermInput {
            name,
            source_category: category,
            count,
        });
        Ok(())
    }
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

/// 次数：空为 None，否则必须是 0..=[`REFERENCE_COUNT_MAX`] 的整数。
fn parse_count(raw: &str, line: u64) -> AppResult<Option<u64>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse::<u64>()
        .ok()
        .filter(|n| *n <= REFERENCE_COUNT_MAX)
        .map(Some)
        .ok_or_else(|| {
            invalid_line(
                line,
                format!("count must be an integer from 0 to {REFERENCE_COUNT_MAX}, got {raw:?}"),
            )
        })
}

/// JSON 的 `count`：null 或省略为 None，否则必须是 0..=[`REFERENCE_COUNT_MAX`] 的整数（错误带行号）。
fn json_count<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    match Option::<u64>::deserialize(d)? {
        Some(n) if n > REFERENCE_COUNT_MAX => Err(serde::de::Error::custom(format!(
            "count must be an integer from 0 to {REFERENCE_COUNT_MAX}, got {n}"
        ))),
        n => Ok(n),
    }
}

fn parse_csv(bytes: &[u8], opts: CsvOptions) -> AppResult<Vec<ReferenceTermInput>> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(opts.has_header)
        .flexible(true)
        .from_reader(strip_bom(bytes));
    let mut c = Collector::new();
    let mut record = csv::StringRecord::new();
    loop {
        match reader.read_record(&mut record) {
            Ok(false) => break,
            Ok(true) => {}
            Err(e) => {
                let line = e.position().map_or(1, |p| p.line().max(1));
                return Err(invalid_line(line, format!("cannot parse CSV: {e}")));
            }
        }
        let line = record.position().map_or(1, |p| p.line().max(1));
        let name = record.get(opts.name_column).ok_or_else(|| {
            invalid_line(line, format!("the row has no column {}", opts.name_column))
        })?;
        let category = opts
            .category_column
            .and_then(|i| record.get(i))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let count = match opts.count_column.and_then(|i| record.get(i)) {
            Some(raw) => parse_count(raw, line)?,
            None => None,
        };
        c.push(name, category, count)?;
    }
    Ok(c.out)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum JsonCategory {
    Text(String),
    Number(serde_json::Number),
}

#[derive(Deserialize)]
struct JsonEntry {
    name: String,
    #[serde(default)]
    category: Option<JsonCategory>,
    #[serde(default, deserialize_with = "json_count")]
    count: Option<u64>,
}

fn parse_json(bytes: &[u8]) -> AppResult<Vec<ReferenceTermInput>> {
    let entries: Vec<JsonEntry> = serde_json::from_slice(strip_bom(bytes))
        .map_err(|e| invalid_line(e.line().max(1) as u64, format!("cannot parse JSON: {e}")))?;
    let mut c = Collector::new();
    for e in entries {
        let category = match e.category {
            None => String::new(),
            Some(JsonCategory::Text(s)) => s.trim().to_string(),
            Some(JsonCategory::Number(n)) => n.to_string(),
        };
        c.push(&e.name, category, e.count)?;
    }
    Ok(c.out)
}

fn parse_lines(bytes: &[u8]) -> AppResult<Vec<ReferenceTermInput>> {
    let body = strip_bom(bytes);
    let text = std::str::from_utf8(body).map_err(|e| {
        let line = body[..e.valid_up_to()]
            .iter()
            .filter(|b| **b == b'\n')
            .count() as u64
            + 1;
        invalid_line(line, "the file is not valid UTF-8")
    })?;
    let mut c = Collector::new();
    for raw in text.split('\n') {
        c.push(raw.strip_suffix('\r').unwrap_or(raw), String::new(), None)?;
    }
    Ok(c.out)
}

/// 解析导入的文件（名称清理、去重、上限）。
pub(crate) fn parse_reference_file(
    format: ReferenceFormat,
    csv: CsvOptions,
    bytes: &[u8],
) -> AppResult<Vec<ReferenceTermInput>> {
    if bytes.len() as u64 > REFERENCE_FILE_MAX_BYTES {
        return Err(AppError::TooLarge(format!(
            "the file must be at most {REFERENCE_FILE_MAX_BYTES} bytes"
        )));
    }
    match format {
        ReferenceFormat::Csv => parse_csv(bytes, csv),
        ReferenceFormat::Json => parse_json(bytes),
        ReferenceFormat::Lines => parse_lines(bytes),
    }
}

fn source_counts(terms: &[ReferenceTermInput]) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for t in terms {
        *out.entry(t.source_category.clone()).or_insert(0) += 1;
    }
    out
}

/// 模型标签表的词条：来源分类为 booru 的数字分类（0 general、4 character；rating 行不在标签表中），
/// 同名的行保留第一个；超过 [`REFERENCE_COUNT_MAX`] 的次数按没有次数处理（与无法解析的次数相同）。
fn table_entries(table: &TagTable) -> Vec<ReferenceTermInput> {
    let mut seen = HashSet::new();
    table
        .tags
        .iter()
        .filter(|t| seen.insert(t.name.as_str()))
        .map(|t| ReferenceTermInput {
            name: t.name.clone(),
            source_category: match t.category {
                TagCategory::General => BOORU_SOURCE_GENERAL,
                TagCategory::Character => BOORU_SOURCE_CHARACTER,
            }
            .to_string(),
            count: t.count.filter(|n| *n <= REFERENCE_COUNT_MAX),
        })
        .collect()
}

/// 已启用的参考词库，按优先顺序。
pub(crate) fn enabled_vocabularies(tx: &mut dyn Tx) -> AppResult<Vec<ReferenceVocabularyRecord>> {
    Ok(tx
        .reference_vocabularies()?
        .into_iter()
        .filter(|v| v.enabled)
        .collect())
}

/// unknown 的补全（一个事务内）：分类为 unknown 的资源库词条在已启用的参考词库中按优先顺序找到同名、映射为
/// 具体分类的词条时改为该分类；exclude 与 unknown 的映射跳过；从不改动已有分类。返回改了分类的词条。
pub(crate) fn complete_unknown_terms(tx: &mut dyn Tx) -> AppResult<Vec<TermId>> {
    let enabled = enabled_vocabularies(tx)?;
    if enabled.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<VocabularyId> = enabled.iter().map(|v| v.id).collect();
    let rank: HashMap<VocabularyId, usize> = ids.iter().enumerate().map(|(i, v)| (*v, i)).collect();
    let mut by_term: BTreeMap<TermId, Vec<(usize, ReferenceCategory)>> = BTreeMap::new();
    for (term, r) in tx.unknown_term_references(&ids)? {
        let i = rank[&r.vocabulary];
        by_term
            .entry(term)
            .or_default()
            .push((i, enabled[i].category_map.get(&r.source_category)));
    }
    let mut changed = Vec::new();
    for (term, mut candidates) in by_term {
        candidates.sort_by_key(|(i, _)| *i);
        let category = new_term_category(candidates.into_iter().map(|(_, c)| c));
        if category == descrit_domain::TermCategory::Unknown {
            continue;
        }
        let Some(record) = tx.term(term)? else {
            continue;
        };
        tx.update_term(term, category, &record.traits)?;
        changed.push(term);
    }
    Ok(changed)
}

/// 移除一个等价成员；组只剩一个成员时解散。返回是否移除了成员。
pub(crate) fn remove_equivalence_member(tx: &mut dyn Tx, member: MemberRef) -> AppResult<bool> {
    let Some(group) = tx.equivalence_group_of(member)? else {
        return Ok(false);
    };
    tx.delete_equivalence_member(member)?;
    let rest = tx.equivalence_members(group)?;
    if rest.len() < 2 {
        for m in rest {
            tx.delete_equivalence_member(m)?;
        }
        tx.delete_equivalence_group(group)?;
    }
    Ok(true)
}

/// 参考词库的顺序改为 0..n-1（删除之后保持相对顺序）。
fn renumber(tx: &mut dyn Tx, now: Timestamp) -> AppResult<()> {
    for (i, mut v) in tx.reference_vocabularies()?.into_iter().enumerate() {
        let i = i as u32;
        if v.priority != i {
            v.priority = i;
            v.updated_at = now;
            tx.update_reference_vocabulary(&v)?;
        }
    }
    Ok(())
}

/// 一个模型标签表的登记结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Registration {
    Unchanged,
    Created,
    /// `equivalences`：消失的名称带走了等价成员（组可能随之解散），资源库词条的 `Term.equivalence` 可能变化
    Updated {
        equivalences: bool,
    },
}

/// 把模型标签表写成参考词库（在调用方的事务中）：
/// - 还没有登记时新建：名称取模型名称（重名时加序号），默认启用、排在最后，按 booru 预设映射；
/// - 标签表的 sha256 变化时按名称更新：仍存在的名称保留 reference_term_id（来源分类与次数随标签表），
///   新增的插入，消失的删除（连同它的等价成员）；用户修改过的名称、启用、映射与备注不变；
/// - 不触碰资源库词表（unknown 的补全由调用方在之后执行）。
pub(crate) fn register_model_table(
    tx: &mut dyn Tx,
    model: &ModelInfo,
    table: &TagTable,
    new_id: impl FnOnce() -> VocabularyId,
    now: Timestamp,
) -> AppResult<Registration> {
    let all = tx.reference_vocabularies()?;
    let existing = all
        .iter()
        .find(|v| v.origin.model_id() == Some(model.model_id.as_str()));
    if existing.is_some_and(|v| v.tags_sha256.as_deref() == Some(table.sha256.as_str())) {
        return Ok(Registration::Unchanged);
    }
    let entries = table_entries(table);
    let counts = source_counts(&entries);
    let Some(existing) = existing.cloned() else {
        let name = unique_vocabulary_name(&model.name, |n| all.iter().any(|v| v.name == n));
        let record = ReferenceVocabularyRecord {
            id: new_id(),
            name,
            origin: VocabularyOrigin::Model {
                model_id: model.model_id.clone(),
            },
            enabled: true,
            priority: all.len() as u32,
            category_map: CategoryMap::from_preset(
                CategoryPreset::Booru,
                counts.keys().map(String::as_str),
            ),
            tags_sha256: Some(table.sha256.clone()),
            verbatim_list: table.verbatim_list.clone(),
            note: None,
            term_count: entries.len() as u64,
            source_counts: counts,
            created_at: now,
            updated_at: now,
        };
        tx.insert_reference_vocabulary(&record)?;
        tx.insert_reference_terms(record.id, &entries)?;
        return Ok(Registration::Created);
    };
    let old = tx.reference_terms_of(existing.id)?;
    let by_name: HashMap<&str, usize> = old
        .iter()
        .enumerate()
        .map(|(i, r)| (r.name.as_str(), i))
        .collect();
    let mut kept = vec![false; old.len()];
    let mut added = Vec::new();
    for e in &entries {
        match by_name.get(e.name.as_str()) {
            Some(&i) => {
                kept[i] = true;
                let r = &old[i];
                if r.source_category != e.source_category || r.count != e.count {
                    tx.update_reference_term(r.id, &e.source_category, e.count)?;
                }
            }
            None => added.push(e.clone()),
        }
    }
    let vanished: Vec<ReferenceTermId> = old
        .iter()
        .zip(&kept)
        .filter(|(_, k)| !**k)
        .map(|(r, _)| r.id)
        .collect();
    let mut equivalences = false;
    for id in &vanished {
        equivalences |= remove_equivalence_member(tx, MemberRef::Reference(*id))?;
    }
    tx.delete_reference_terms(&vanished)?;
    tx.insert_reference_terms(existing.id, &added)?;
    let record = ReferenceVocabularyRecord {
        tags_sha256: Some(table.sha256.clone()),
        verbatim_list: table.verbatim_list.clone(),
        term_count: entries.len() as u64,
        source_counts: counts,
        updated_at: now,
        ..existing
    };
    tx.update_reference_vocabulary(&record)?;
    Ok(Registration::Updated { equivalences })
}

/// 一组模型标签表的登记结果（`App::register_tables`）。
#[derive(Debug, Default)]
pub(crate) struct Registered {
    /// 新建与更新的参考词库数
    pub changed: u64,
    /// 登记失败的模型（它们的参考词库保持原样）
    pub failed: Vec<(String, AppError)>,
}

/// unknown 的补全的结果。
#[derive(Default)]
struct Completion {
    /// 改了分类的词条数
    terms: u64,
    /// 同一事务中移除了等价成员（`Term.equivalence` 随之变化，推送 terms.changed）
    equivalences: bool,
    issues: IssueEffects,
}

impl App {
    fn new_vocabulary_id(&self) -> VocabularyId {
        VocabularyId(self.ports.ids.ulid())
    }

    /// 导入一个参考词库：解析文件（事务外）→ 一个事务内写入参考词库与词条、补全 unknown 词条。
    /// 新的参考词库排在最后；名称已存在时 409。
    pub fn import_reference_vocabulary(&self, req: ReferenceImport) -> AppResult<VocabularyId> {
        let name = validate_vocabulary_name(&req.name).map_err(|e| AppError::InvalidAt {
            path: "options.name".into(),
            message: e.to_string(),
        })?;
        let note = validate_note(req.note.as_deref()).map_err(|e| AppError::InvalidAt {
            path: "options.note".into(),
            message: e.to_string(),
        })?;
        let terms = parse_reference_file(req.format, req.csv, &req.bytes)?;
        let counts = source_counts(&terms);
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let all = tx.reference_vocabularies()?;
        if all.iter().any(|v| v.name == name) {
            return Err(AppError::Conflict(format!(
                "a reference vocabulary named {name:?} already exists"
            )));
        }
        let record = ReferenceVocabularyRecord {
            id: self.new_vocabulary_id(),
            name,
            origin: VocabularyOrigin::File {
                file_name: req
                    .file_name
                    .map(|f| f.chars().take(FILE_NAME_MAX_CHARS).collect::<String>())
                    .filter(|f| !f.trim().is_empty()),
                format: req.format,
            },
            enabled: req.enabled,
            priority: all.len() as u32,
            category_map: CategoryMap::from_preset(
                req.category_preset,
                counts.keys().map(String::as_str),
            ),
            tags_sha256: None,
            verbatim_list: None,
            note,
            term_count: terms.len() as u64,
            source_counts: counts,
            created_at: now,
            updated_at: now,
        };
        tx.insert_reference_vocabulary(&record)?;
        tx.insert_reference_terms(record.id, &terms)?;
        let completed = self.complete_unknown(tx.as_mut())?;
        tx.commit()?;
        tracing::info!(vocabulary = %record.id, terms = terms.len(), completed = completed.terms, "imported a reference vocabulary");
        self.publish_vocabulary_change(&completed);
        Ok(record.id)
    }

    /// 改名、启用与分类映射（顺序用 `order_reference_vocabularies`）。启用或映射改变后补全 unknown 词条。
    pub fn patch_reference_vocabulary(
        &self,
        id: VocabularyId,
        patch: ReferencePatch,
    ) -> AppResult<()> {
        let name = patch
            .name
            .as_deref()
            .map(validate_vocabulary_name)
            .transpose()
            .map_err(|e| AppError::InvalidAt {
                path: "name".into(),
                message: e.to_string(),
            })?;
        let note = match &patch.note {
            Some(n) => Some(
                validate_note(n.as_deref()).map_err(|e| AppError::InvalidAt {
                    path: "note".into(),
                    message: e.to_string(),
                })?,
            ),
            None => None,
        };
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let all = tx.reference_vocabularies()?;
        let mut v = all
            .iter()
            .find(|v| v.id == id)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("reference vocabulary {id}")))?;
        if let Some(name) = name {
            if all.iter().any(|o| o.id != id && o.name == name) {
                return Err(AppError::Conflict(format!(
                    "a reference vocabulary named {name:?} already exists"
                )));
            }
            v.name = name;
        }
        let mut affects_terms = false;
        if let Some(enabled) = patch.enabled {
            affects_terms |= enabled != v.enabled;
            v.enabled = enabled;
        }
        if let Some(map) = patch.category_map {
            let map = CategoryMap::new(map);
            affects_terms |= map != v.category_map;
            v.category_map = map;
        }
        if let Some(note) = note {
            v.note = note;
        }
        v.updated_at = now;
        tx.update_reference_vocabulary(&v)?;
        let completed = if affects_terms {
            self.complete_unknown(tx.as_mut())?
        } else {
            Completion::default()
        };
        tx.commit()?;
        self.publish_vocabulary_change(&completed);
        Ok(())
    }

    /// 删除参考词库及其词条；等价组中它的成员一并移除（组只剩一个成员时解散）。模型登记的只能停用（409）。
    pub fn delete_reference_vocabulary(&self, id: VocabularyId) -> AppResult<()> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let v = tx
            .reference_vocabulary(id)?
            .ok_or_else(|| AppError::NotFound(format!("reference vocabulary {id}")))?;
        if let VocabularyOrigin::Model { model_id } = &v.origin {
            return Err(AppError::Conflict(format!(
                "reference vocabulary {id} is the tag table of model {model_id}; it can only be disabled"
            )));
        }
        let members = tx.equivalence_members_in(id)?;
        for r in &members {
            remove_equivalence_member(tx.as_mut(), MemberRef::Reference(*r))?;
        }
        tx.delete_reference_vocabulary(id)?;
        renumber(tx.as_mut(), now)?;
        tx.commit()?;
        self.publish(Event::ReferenceVocabulariesChanged);
        if !members.is_empty() {
            self.publish(Event::TermsChanged); // Term.equivalence 随之变化
        }
        Ok(())
    }

    /// 设置优先顺序：`ids` 必须正好是全部参考词库、各出现一次，否则 400。之后补全 unknown 词条。
    pub fn order_reference_vocabularies(&self, ids: &[VocabularyId]) -> AppResult<()> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let all = tx.reference_vocabularies()?;
        let mut seen = HashSet::new();
        for (i, id) in ids.iter().enumerate() {
            if !seen.insert(*id) {
                return Err(AppError::InvalidAt {
                    path: format!("vocabulary_ids[{i}]"),
                    message: format!("duplicate vocabulary {id}"),
                });
            }
            if !all.iter().any(|v| v.id == *id) {
                return Err(AppError::InvalidAt {
                    path: format!("vocabulary_ids[{i}]"),
                    message: format!("reference vocabulary {id} does not exist"),
                });
            }
        }
        if let Some(missing) = all.iter().find(|v| !seen.contains(&v.id)) {
            return Err(AppError::InvalidAt {
                path: "vocabulary_ids".into(),
                message: format!("reference vocabulary {} is missing", missing.id),
            });
        }
        for (i, id) in ids.iter().enumerate() {
            let mut v = all.iter().find(|v| v.id == *id).cloned().expect("checked");
            if v.priority != i as u32 {
                v.priority = i as u32;
                v.updated_at = now;
                tx.update_reference_vocabulary(&v)?;
            }
        }
        let completed = self.complete_unknown(tx.as_mut())?;
        tx.commit()?;
        self.publish_vocabulary_change(&completed);
        Ok(())
    }

    /// 把模型注册表中各模型的标签表登记为参考词库（启动时与重新扫描后调用；每个模型一个事务）：新的模型新建，
    /// 标签表变化的按名称更新，之后补全 unknown 词条。标签表无法读取、或登记失败的模型记录日志后跳过（它的参考
    /// 词库保持原样，不影响其它模型，也不使启动失败）；模型目录被移走时参考词库保留。返回新建与更新的参考词库数。
    pub fn register_model_references(&self) -> AppResult<u64> {
        let registry = self.ports.models.registry();
        let registered: HashMap<String, Option<String>> = {
            let mut tx = self.ports.store.begin()?;
            tx.reference_vocabularies()?
                .into_iter()
                .filter_map(|v| {
                    let model = v.origin.model_id()?.to_string();
                    Some((model, v.tags_sha256))
                })
                .collect()
        };
        // 标签表在事务外读取（可能读文件）
        let mut tables = Vec::new();
        for m in &registry.models {
            let Some(sha) = &m.tags_sha256 else { continue };
            if registered
                .get(&m.model_id)
                .is_some_and(|s| s.as_ref() == Some(sha))
            {
                continue;
            }
            match self.ports.models.tag_table(&m.model_id) {
                Ok(table) => tables.push((m.clone(), table)),
                Err(e) => {
                    tracing::warn!(model_id = %m.model_id, error = %e, "cannot read the tag table; not registered");
                }
            }
        }
        Ok(self.register_tables(&tables).changed)
    }

    /// 登记若干模型标签表：每个模型一个事务（登记并补全 unknown 词条），一个模型失败时回滚它自己的事务、记录
    /// 日志，其余模型照常登记。
    pub(crate) fn register_tables(&self, tables: &[(ModelInfo, TagTable)]) -> Registered {
        let mut out = Registered::default();
        for (model, table) in tables {
            match self.register_table(model, table) {
                Ok(Registration::Unchanged) => {}
                Ok(r) => {
                    tracing::info!(model_id = %model.model_id, registration = ?r, tags = table.tags.len(), "registered the model tag table as a reference vocabulary");
                    out.changed += 1;
                }
                Err(e) => {
                    tracing::warn!(model_id = %model.model_id, error = %e, "cannot register the model tag table as a reference vocabulary; skipped");
                    out.failed.push((model.model_id.clone(), e));
                }
            }
        }
        out
    }

    fn register_table(&self, model: &ModelInfo, table: &TagTable) -> AppResult<Registration> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let r = register_model_table(tx.as_mut(), model, table, || self.new_vocabulary_id(), now)?;
        if r == Registration::Unchanged {
            return Ok(r);
        }
        let mut completed = self.complete_unknown(tx.as_mut())?;
        completed.equivalences = matches!(r, Registration::Updated { equivalences: true });
        tx.commit()?;
        self.publish_vocabulary_change(&completed);
        Ok(r)
    }

    /// unknown 的补全，并维护改了分类的词条的 unknown_terms 问题（在调用方的事务中）。
    fn complete_unknown(&self, tx: &mut dyn Tx) -> AppResult<Completion> {
        let terms = complete_unknown_terms(tx)?;
        let issues = self.sync_issues(tx, &IssueChanges::terms(terms.iter().copied()))?;
        Ok(Completion {
            terms: terms.len() as u64,
            equivalences: false,
            issues,
        })
    }

    fn publish_vocabulary_change(&self, completed: &Completion) {
        self.publish(Event::ReferenceVocabulariesChanged);
        if completed.terms > 0 || completed.equivalences {
            self.publish(Event::TermsChanged);
        }
        self.publish_issue_effects(&completed.issues, &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[ReferenceTermInput]) -> Vec<(&str, &str, Option<u64>)> {
        v.iter()
            .map(|t| (t.name.as_str(), t.source_category.as_str(), t.count))
            .collect()
    }

    fn line_of(e: AppError) -> u64 {
        match e {
            AppError::InvalidLine { line, .. } => line,
            other => panic!("expected InvalidLine, got {other:?}"),
        }
    }

    #[test]
    fn csv_with_and_without_header_columns_quotes_and_crlf() {
        let opts = CsvOptions::default();
        // 无表头、默认列（0 名称、1 分类、2 次数）、CRLF、引号中的逗号与换行、BOM、空行
        let body = "\u{feff}long_hair,0,100\r\n\"a, b\",4,\r\n\"multi\nline\",1,7\r\n\r\n , ,\r\nlong_hair,4,1\r\nsolo\r\n";
        let out = parse_reference_file(ReferenceFormat::Csv, opts, body.as_bytes()).unwrap();
        assert_eq!(
            names(&out),
            [
                ("long_hair", "0", Some(100)),
                ("a b", "4", None),
                ("multi line", "1", Some(7)),
                ("solo", "", None),
            ],
            "清理、重复的保留第一个、缺少的列为空"
        );
        // 有表头、自定义列号、没有分类列与次数列
        let opts = CsvOptions {
            has_header: true,
            name_column: 1,
            category_column: None,
            count_column: Some(0),
        };
        let out = parse_reference_file(
            ReferenceFormat::Csv,
            opts,
            b"count,name,category\n5,x,9\n,y,0\n",
        )
        .unwrap();
        assert_eq!(names(&out), [("x", "", Some(5)), ("y", "", None)]);
        // 错误：次数不是整数、缺少名称列（details.line）
        let err = parse_reference_file(
            ReferenceFormat::Csv,
            CsvOptions::default(),
            b"a,0,1\nb,0,x\n",
        )
        .unwrap_err();
        assert_eq!(line_of(err), 2);
        let err = parse_reference_file(
            ReferenceFormat::Csv,
            CsvOptions {
                name_column: 3,
                ..CsvOptions::default()
            },
            b"a,0,1\n",
        )
        .unwrap_err();
        assert_eq!(line_of(err), 1);
        let err = parse_reference_file(
            ReferenceFormat::Csv,
            CsvOptions::default(),
            b"ok\n\xff\xfe,0\n",
        )
        .unwrap_err();
        assert_eq!(line_of(err), 2);
        // 次数至多 i64::MAX（按 64 位有符号整数存储）：恰好上限可以，多一为 400（评审修复 4）
        let max = format!("a,0,{REFERENCE_COUNT_MAX}\n");
        let out = parse_reference_file(ReferenceFormat::Csv, CsvOptions::default(), max.as_bytes())
            .unwrap();
        assert_eq!(names(&out), [("a", "0", Some(i64::MAX as u64))]);
        for over in [format!("{}", REFERENCE_COUNT_MAX + 1), u64::MAX.to_string()] {
            let body = format!("a,0,1\nb,0,{over}\n");
            let err =
                parse_reference_file(ReferenceFormat::Csv, CsvOptions::default(), body.as_bytes())
                    .unwrap_err();
            assert_eq!(line_of(err), 2, "{over}");
        }
    }

    #[test]
    fn json_categories_may_be_strings_or_numbers() {
        let body = br#"[
          {"name": "long_hair", "category": 0, "count": 3},
          {"name": "Alice  Liddell", "category": "character"},
          {"name": " ,", "category": 1},
          {"name": "long_hair", "category": 4},
          {"name": "x", "category": 1.5, "count": null, "extra": true}
        ]"#;
        let out = parse_reference_file(ReferenceFormat::Json, CsvOptions::default(), body).unwrap();
        assert_eq!(
            names(&out),
            [
                ("long_hair", "0", Some(3)),
                ("Alice Liddell", "character", None),
                ("x", "1.5", None),
            ]
        );
        let max = format!("[{{\"name\": \"a\", \"count\": {REFERENCE_COUNT_MAX}}}]");
        let out =
            parse_reference_file(ReferenceFormat::Json, CsvOptions::default(), max.as_bytes())
                .unwrap();
        assert_eq!(names(&out), [("a", "", Some(i64::MAX as u64))]);
        let over = format!(
            "[\n{{\"name\": \"a\"}},\n{{\"name\": \"b\", \"count\": {}}}]",
            REFERENCE_COUNT_MAX + 1
        );
        for (bad, line) in [
            (&b"[{\"name\": 1}]"[..], 1),
            (b"[\n{\"name\": \"a\", \"count\": -1}]", 2),
            (over.as_bytes(), 3),
            (b"{\"name\": \"a\"}", 1),
            (b"[\n\n{\"name\": \"a\",]", 3),
        ] {
            let err = parse_reference_file(ReferenceFormat::Json, CsvOptions::default(), bad)
                .unwrap_err();
            assert_eq!(line_of(err), line, "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn lines_limits_and_utf8() {
        let out = parse_reference_file(
            ReferenceFormat::Lines,
            CsvOptions::default(),
            "\u{feff}a\r\n\r\nb, c\nа\n a \n".as_bytes(),
        )
        .unwrap();
        assert_eq!(
            names(&out),
            [("a", "", None), ("b c", "", None), ("а", "", None)],
            "CRLF、BOM、清理（逗号删除、空白合并）、去重"
        );
        let err =
            parse_reference_file(ReferenceFormat::Lines, CsvOptions::default(), b"a\nb\n\xff")
                .unwrap_err();
        assert_eq!(line_of(err), 3);
        // 名称上限：恰好上限可以，多一个为 400；重复的名称不计
        let mut body = String::new();
        for i in 0..REFERENCE_NAMES_MAX {
            body.push_str(&format!("n{i}\n"));
        }
        body.push_str("n0\n");
        assert_eq!(
            parse_reference_file(
                ReferenceFormat::Lines,
                CsvOptions::default(),
                body.as_bytes()
            )
            .unwrap()
            .len(),
            REFERENCE_NAMES_MAX
        );
        body.push_str("extra\n");
        assert!(matches!(
            parse_reference_file(
                ReferenceFormat::Lines,
                CsvOptions::default(),
                body.as_bytes()
            ),
            Err(AppError::Invalid(_))
        ));
        let big = vec![b'a'; REFERENCE_FILE_MAX_BYTES as usize + 1];
        assert!(matches!(
            parse_reference_file(ReferenceFormat::Lines, CsvOptions::default(), &big),
            Err(AppError::TooLarge(_))
        ));
    }
}
