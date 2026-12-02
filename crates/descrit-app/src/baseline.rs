//! 基准：唯一的写入口 `BaselineCommitter`（人工提交与自动填充都经过它），以及人工提交的用例。

use std::collections::HashMap;

use descrit_domain::{
    ACTOR_HUMAN, AssetId, AssetStatus, BaselineContent, BaselineDocument, BatchId, BatchVerdict,
    CommitKind, EntryResolution, Proposal, ProposalId, ProposalKind, ReferenceSize, ReviewState,
    RevisionAction, TermId, Timestamp, Transition, VocabularyId, content_names, normalize_content,
    provider_version_model, transition,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::issues::{IssueChanges, IssueClock};
use crate::vocabulary::{ResolveStep, Resolver};
use crate::{
    App, AppError, AppResult, BaselineRecord, BaselineState, BaselineWrite, Event, RevisionRecord,
    Tx,
};

/// sha256 的小写十六进制。
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    descrit_domain::hex_lower(&digest)
}

/// 规范化 JSON：对象的键按字典序（UTF-8 字节序），没有多余空白；数字与字符串按 serde_json 的输出。
/// 不依赖 `serde_json::Map` 的实现（`preserve_order` 特性会改变它的顺序）。
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => out.push_str(&serde_json::to_string(s).expect("string serializes")),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("key serializes"));
                out.push(':');
                write_canonical(&map[key], out);
            }
            out.push('}');
        }
    }
}

/// 文档的规范化 JSON。
pub(crate) fn document_json(doc: &BaselineDocument) -> String {
    canonical_json(&serde_json::to_value(doc).expect("baseline document serializes"))
}

/// 空基准的规范化文档（新资源的 revision 0）。
pub fn empty_document_json(size: ReferenceSize) -> String {
    document_json(&BaselineDocument::new(size, BaselineContent::default()))
}

/// 读取某个哈希对应的文档内容。
pub(crate) fn load_content(tx: &mut dyn Tx, hash: &str) -> AppResult<BaselineContent> {
    let body = tx
        .blob(hash)?
        .ok_or_else(|| AppError::Internal(format!("baseline blob {hash} is missing")))?;
    let doc: BaselineDocument = serde_json::from_str(&body)
        .map_err(|e| AppError::Internal(format!("invalid baseline blob {hash}: {e}")))?;
    Ok(doc.content())
}

/// 新资源的初始基准：revision 0、empty，空文档写入 blobs。
pub(crate) fn init_baseline(
    tx: &mut dyn Tx,
    asset: &AssetId,
    size: ReferenceSize,
) -> AppResult<()> {
    let body = empty_document_json(size);
    let hash = sha256_hex(body.as_bytes());
    tx.insert_blob(&hash, &body)?;
    tx.insert_baseline(asset, &hash)?;
    Ok(())
}

/// 规范化、校验并推出新状态之后、写入之前的提交。
pub(crate) struct PreparedCommit {
    pub content: BaselineContent,
    pub transition: Transition,
    pub body: String,
    pub hash: String,
    /// 文档哈希、状态或 protected 与当前不同；否则为空操作，不产生修订
    pub changed: bool,
}

/// 写入后的结果。
pub(crate) struct Written {
    pub record: BaselineRecord,
    /// 新建的资源库词条数
    pub new_terms: u64,
    /// usage 变化了的词条（进出这个基准的，含新建的）：unknown_terms 问题的条件随之重新判断
    pub usage_changed: Vec<TermId>,
}

/// 新词条的分类优先看的参考词库：名称 → 本次提交接受的提议所属提供方的参考词库。
pub(crate) type PreferredVocabularies = HashMap<String, VocabularyId>;

/// 基准的唯一写入口（docs/05 §2.2 规则 3）。在调用方的事务中完成：规范化与校验 → 状态机 →
/// 空操作判断（`prepare`），由调用方处理提议后，再写 blob、修订、基准行与投影（`write`）。名称按
/// [`Resolver`] 解析（人工提交与提供方输出各有自己的上下文）。
pub(crate) struct BaselineCommitter;

impl BaselineCommitter {
    pub(crate) fn prepare(
        tx: &mut dyn Tx,
        current: &BaselineRecord,
        kind: CommitKind,
        content: &BaselineContent,
        resolver: &Resolver,
    ) -> AppResult<PreparedCommit> {
        // 名称解析的第 1–4 步：别名、等价的参考词条（与提供方输出的弃用替代）换成资源库词条名
        let mut aliases = HashMap::new();
        let mut seen = std::collections::HashSet::new();
        for name in content_names(content)? {
            if !seen.insert(name.clone()) {
                continue;
            }
            if let Some((term, step)) = resolver.existing(tx, &name)?
                && step != ResolveStep::Name
            {
                aliases.insert(name, term.name);
            }
        }
        let content = normalize_content(content, current.reference_size, &aliases)?;
        let transition = transition(
            kind,
            current.review_state,
            current.protected,
            content.is_empty(),
        )?;
        let body = document_json(&BaselineDocument::new(
            current.reference_size,
            content.clone(),
        ));
        let hash = sha256_hex(body.as_bytes());
        let changed = hash != current.content_hash
            || transition.state != current.review_state
            || transition.protected != current.protected;
        Ok(PreparedCommit {
            content,
            transition,
            body,
            hash,
            changed,
        })
    }

    /// 写入新修订（revision + 1）。内容中不在资源库词表中的名称新建词条（名称解析的第 5 步：分类取自参考
    /// 词库，见 [`Resolver::new_term`]），不做近似重复检查。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write(
        tx: &mut dyn Tx,
        current: &BaselineRecord,
        prepared: &PreparedCommit,
        actor: &str,
        proposal_ids: Vec<ProposalId>,
        now: Timestamp,
        resolver: &Resolver,
        preferred: &PreferredVocabularies,
    ) -> AppResult<Written> {
        debug_assert!(prepared.changed);
        let content = &prepared.content;
        let mut ids: HashMap<&str, TermId> = HashMap::with_capacity(content.tags.len());
        let mut term_ids = Vec::with_capacity(content.tags.len());
        let mut new_terms = 0;
        for name in &content.tags {
            let id = match tx.term_by_name(name)? {
                Some(t) => t.id,
                None => {
                    new_terms += 1;
                    let (category, traits) =
                        resolver.new_term(tx, name, preferred.get(name).copied())?;
                    tx.insert_term(name, category, &traits)?
                }
            };
            ids.insert(name.as_str(), id);
            term_ids.push(id);
        }
        let item_terms = content
            .items
            .iter()
            .map(|item| item.terms.iter().map(|t| ids[t.as_str()]).collect())
            .collect();
        let before: std::collections::BTreeSet<TermId> = tx
            .baseline_term_ids(&current.asset_id)?
            .into_iter()
            .collect();
        let after: std::collections::BTreeSet<TermId> = term_ids.iter().copied().collect();
        let usage_changed = before.symmetric_difference(&after).copied().collect();
        let revision = current.revision + 1;
        tx.insert_blob(&prepared.hash, &prepared.body)?;
        tx.insert_revision(&RevisionRecord {
            asset_id: current.asset_id.clone(),
            revision,
            content_hash: prepared.hash.clone(),
            review_state: prepared.transition.state,
            protected: prepared.transition.protected,
            action: prepared.transition.action,
            actor: actor.to_string(),
            proposal_ids,
            tag_count: content.tags.len() as u64,
            item_count: content.items.len() as u64,
            has_nl: content.nl.is_some(),
            rating: content.rating,
            created_at: now,
        })?;
        tx.write_baseline(&BaselineWrite {
            asset_id: current.asset_id.clone(),
            revision,
            review_state: prepared.transition.state,
            protected: prepared.transition.protected,
            content_hash: prepared.hash.clone(),
            content: content.clone(),
            term_ids,
            item_terms,
            updated_at: now,
        })?;
        // revision 0 的空文档不在修订中：第一次提交后若已没有任何基准或修订引用它（同尺寸的资源共用
        // 一份），就删除，不留下孤立的 blob
        if current.revision == 0 && current.content_hash != prepared.hash {
            tx.delete_unreferenced_blob(&current.content_hash)?;
        }
        let record = BaselineRecord {
            revision,
            review_state: prepared.transition.state,
            protected: prepared.transition.protected,
            content_hash: prepared.hash.clone(),
            updated_at: Some(now),
            ..current.clone()
        };
        Ok(Written {
            record,
            new_terms,
            usage_changed,
        })
    }

    /// 内容不变、只改状态的新修订（revision + 1）：抽检批次的升级（`batch_pass`，sampled）与撤销
    /// （`batch_revoke`，回到 draft）。修订的内容摘要取自当前修订；投影与词条的 usage 不变，统计表与批次的
    /// still_sampled 由存储层随状态与 `review_batch` 维护。返回新的修订号。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn restate(
        tx: &mut dyn Tx,
        current: &BaselineRecord,
        state: ReviewState,
        protected: bool,
        action: RevisionAction,
        actor: &str,
        review_batch: Option<BatchId>,
        now: Timestamp,
    ) -> AppResult<u64> {
        let prev = tx
            .revision(&current.asset_id, current.revision)?
            .ok_or_else(|| {
                AppError::Internal(format!(
                    "revision {} of {} is missing",
                    current.revision, current.asset_id
                ))
            })?;
        let revision = current.revision + 1;
        tx.insert_revision(&RevisionRecord {
            asset_id: current.asset_id.clone(),
            revision,
            content_hash: current.content_hash.clone(),
            review_state: state,
            protected,
            action,
            actor: actor.to_string(),
            proposal_ids: Vec::new(),
            tag_count: prev.tag_count,
            item_count: prev.item_count,
            has_nl: prev.has_nl,
            rating: prev.rating,
            created_at: now,
        })?;
        tx.set_baseline_state(&BaselineState {
            asset_id: current.asset_id.clone(),
            revision,
            review_state: state,
            protected,
            review_batch,
            updated_at: now,
        })?;
        Ok(revision)
    }
}

/// 本次提交一并拒绝的提议条目（契约 `ProposalRejection`）。
#[derive(Clone, Debug, PartialEq)]
pub struct ProposalRejection {
    pub proposal_id: ProposalId,
    pub keys: Vec<String>,
}

/// 显式接受的 nl 提议条目（契约 `ProposalAcceptance`）：接受提议的 NL 之后又编辑过，内容不再等于条目的 nl。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalAcceptance {
    pub proposal_id: ProposalId,
    pub keys: Vec<String>,
}

/// 人工提交（契约 `BaselineCommit`）。
#[derive(Clone, Debug, PartialEq)]
pub enum BaselineCommitRequest {
    Verify {
        expected_revision: u64,
        content: BaselineContent,
        reject: Vec<ProposalRejection>,
        accept: Vec<ProposalAcceptance>,
    },
    SaveDraft {
        expected_revision: u64,
        content: BaselineContent,
        reject: Vec<ProposalRejection>,
        accept: Vec<ProposalAcceptance>,
    },
    Revert {
        expected_revision: u64,
        to_revision: u64,
    },
    Clear {
        expected_revision: u64,
    },
}

impl BaselineCommitRequest {
    fn expected_revision(&self) -> u64 {
        match self {
            Self::Verify {
                expected_revision, ..
            }
            | Self::SaveDraft {
                expected_revision, ..
            }
            | Self::Revert {
                expected_revision, ..
            }
            | Self::Clear { expected_revision } => *expected_revision,
        }
    }
}

/// 人工提交的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitResult {
    /// 是否产生了新修订
    pub changed: bool,
    pub revision: u64,
    /// 本次为抽检批次记录的结论（契约 `BaselineCommitResult.batch_verdict`）
    pub batch_verdict: Option<BatchVerdict>,
}

fn invalid_at(path: String, message: impl Into<String>) -> AppError {
    AppError::InvalidAt {
        path,
        message: message.into(),
    }
}

/// verify / save_draft 的 reject：先校验（提议属于该资源、key 存在、被拒绝的 open 条目不被新内容满足），
/// 再把其中的 open 条目记为 rejected。已不是 pending 的提议，其条目都已不是 open，校验后忽略。
fn apply_rejections(
    tx: &mut dyn Tx,
    asset: &AssetId,
    pending: &mut [Proposal],
    rejects: &[ProposalRejection],
    content: &BaselineContent,
) -> AppResult<()> {
    for (i, r) in rejects.iter().enumerate() {
        if let Some(p) = pending.iter_mut().find(|p| p.id == r.proposal_id) {
            for (j, key) in r.keys.iter().enumerate() {
                if let Some(e) = p.entries.iter().find(|e| &e.key == key)
                    && e.is_open()
                    && e.satisfied_by(content)
                {
                    return Err(invalid_at(
                        format!("reject[{i}].keys[{j}]"),
                        format!("rejected entry {key} is satisfied by the submitted content"),
                    ));
                }
            }
            p.reject(Some(&r.keys), &format!("reject[{i}].keys"))?;
            continue;
        }
        let p = tx
            .proposal(r.proposal_id)?
            .filter(|p| &p.asset_id == asset)
            .ok_or_else(|| {
                invalid_at(
                    format!("reject[{i}].proposal_id"),
                    format!(
                        "proposal {} does not belong to asset {asset}",
                        r.proposal_id
                    ),
                )
            })?;
        if let Some((j, key)) = r
            .keys
            .iter()
            .enumerate()
            .find(|(_, k)| !p.entries.iter().any(|e| &e.key == *k))
        {
            return Err(invalid_at(
                format!("reject[{i}].keys[{j}]"),
                format!("proposal {} has no entry {key}", p.id),
            ));
        }
    }
    Ok(())
}

/// verify / save_draft 的 accept：提议属于该资源且 kind 为 nl，key 是其中的 `set:*` 条目，content.nl 不为 null，
/// 同一条目不在 reject 中；通过后把其中的 open 条目记为 accepted。已不是 pending 的提议校验后忽略。
fn apply_acceptances(
    tx: &mut dyn Tx,
    asset: &AssetId,
    pending: &mut [Proposal],
    accepts: &[ProposalAcceptance],
    rejects: &[ProposalRejection],
    content: &BaselineContent,
) -> AppResult<()> {
    for (i, a) in accepts.iter().enumerate() {
        if content.nl.is_none() {
            return Err(invalid_at(
                format!("accept[{i}]"),
                "accepting an nl proposal requires content.nl",
            ));
        }
        for (j, key) in a.keys.iter().enumerate() {
            if !key.starts_with("set:") {
                return Err(invalid_at(
                    format!("accept[{i}].keys[{j}]"),
                    format!("only nl entries (set:*) can be accepted explicitly, got {key}"),
                ));
            }
            if rejects
                .iter()
                .any(|r| r.proposal_id == a.proposal_id && r.keys.contains(key))
            {
                return Err(invalid_at(
                    format!("accept[{i}].keys[{j}]"),
                    format!("entry {key} is both accepted and rejected"),
                ));
            }
        }
        let not_nl = || {
            invalid_at(
                format!("accept[{i}].proposal_id"),
                format!(
                    "proposal {} is not an nl proposal of asset {asset}",
                    a.proposal_id
                ),
            )
        };
        if let Some(p) = pending.iter_mut().find(|p| p.id == a.proposal_id) {
            if p.kind != ProposalKind::Nl {
                return Err(not_nl());
            }
            p.accept(&a.keys, &format!("accept[{i}].keys"))?;
            continue;
        }
        let p = tx
            .proposal(a.proposal_id)?
            .filter(|p| &p.asset_id == asset && p.kind == ProposalKind::Nl)
            .ok_or_else(not_nl)?;
        if let Some((j, key)) = a
            .keys
            .iter()
            .enumerate()
            .find(|(_, k)| !p.entries.iter().any(|e| &e.key == *k))
        {
            return Err(invalid_at(
                format!("accept[{i}].keys[{j}]"),
                format!("proposal {} has no entry {key}", p.id),
            ));
        }
    }
    Ok(())
}

impl App {
    /// 人工提交基准（确认 / 存草稿 / 回退 / 清空），一个事务：读当前行 → 比较 expected_revision →
    /// 规范化与校验 → 新状态 → 是否为空操作 → 处理提议 → 写入 → 提交 → 推送事件。
    pub fn commit_baseline(
        &self,
        asset: &AssetId,
        req: BaselineCommitRequest,
    ) -> AppResult<CommitResult> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let current = tx
            .baseline(asset)?
            .ok_or_else(|| AppError::NotFound(format!("asset {asset}")))?;
        if current.status == AssetStatus::Trashed {
            return Err(AppError::Conflict(format!("asset {asset} is in the trash")));
        }
        if req.expected_revision() != current.revision {
            return Err(AppError::RevisionConflict {
                current: current.revision,
            });
        }
        let (kind, content, rejects, accepts) = match req {
            BaselineCommitRequest::Verify {
                content,
                reject,
                accept,
                ..
            } => (CommitKind::Verify, content, reject, accept),
            BaselineCommitRequest::SaveDraft {
                content,
                reject,
                accept,
                ..
            } => (CommitKind::SaveDraft, content, reject, accept),
            BaselineCommitRequest::Revert { to_revision, .. } => {
                if to_revision == 0 || to_revision >= current.revision {
                    return Err(invalid_at(
                        "to_revision".into(),
                        format!(
                            "to_revision must be an existing revision below {}",
                            current.revision
                        ),
                    ));
                }
                let rev = tx.revision(asset, to_revision)?.ok_or_else(|| {
                    invalid_at(
                        "to_revision".into(),
                        format!("revision {to_revision} does not exist"),
                    )
                })?;
                // 旧修订的内容按当前词表重新规范化（别名可能已经变了）
                let content = load_content(tx.as_mut(), &rev.content_hash)?;
                (CommitKind::Revert, content, Vec::new(), Vec::new())
            }
            BaselineCommitRequest::Clear { .. } => (
                CommitKind::Clear,
                BaselineContent::default(),
                Vec::new(),
                Vec::new(),
            ),
        };
        let resolver = Resolver::human(tx.as_mut())?;
        let prepared =
            BaselineCommitter::prepare(tx.as_mut(), &current, kind, &content, &resolver)?;

        let mut pending = tx.pending_proposals(asset)?;
        let before = pending.clone();
        let mut accepted = Vec::new();
        match kind {
            CommitKind::Verify | CommitKind::SaveDraft => {
                apply_rejections(
                    tx.as_mut(),
                    asset,
                    &mut pending,
                    &rejects,
                    &prepared.content,
                )?;
                apply_acceptances(
                    tx.as_mut(),
                    asset,
                    &mut pending,
                    &accepts,
                    &rejects,
                    &prepared.content,
                )?;
                for (p, old) in pending.iter_mut().zip(&before) {
                    let explicit =
                        p.entries.iter().zip(&old.entries).any(|(e, was)| {
                            e.resolution == EntryResolution::Accepted && was.is_open()
                        });
                    if p.accept_satisfied(&prepared.content) || explicit {
                        accepted.push(p.id);
                    }
                    p.settle(now);
                }
            }
            CommitKind::Revert | CommitKind::Clear => {
                for p in &mut pending {
                    p.supersede(now);
                }
            }
            CommitKind::AutoFill | CommitKind::Unify => {
                unreachable!("auto fill and term unify do not go through commit_baseline")
            }
        }
        let mut proposals_changed = false;
        // 新词条的分类先看本次接受的提议条目所属提供方（模型）的参考词库
        let mut preferred = PreferredVocabularies::new();
        for (p, old) in pending.iter().zip(&before) {
            if p != old {
                tx.update_proposal(p)?;
                proposals_changed = true;
            }
            let Some(vocabulary) = provider_version_model(&p.provider_version)
                .and_then(|m| resolver.model_vocabulary(m))
            else {
                continue;
            };
            for (e, was) in p.entries.iter().zip(&old.entries) {
                if e.resolution == EntryResolution::Accepted
                    && was.is_open()
                    && let Some(tag) = e.tag()
                {
                    preferred.entry(tag.to_string()).or_insert(vocabulary);
                }
            }
        }

        let (revision, new_terms, usage_changed) = if prepared.changed {
            let written = BaselineCommitter::write(
                tx.as_mut(),
                &current,
                &prepared,
                ACTOR_HUMAN,
                accepted,
                now,
                &resolver,
                &preferred,
            )?;
            (
                written.record.revision,
                written.new_terms,
                written.usage_changed,
            )
        } else {
            (current.revision, 0, Vec::new())
        };
        // 抽检批次：结论（open 批次中抽中、尚无结论的成员）、事后缺陷与 batch_defects（sampled 的资源）
        let batch = crate::batches::on_human_commit(
            tx.as_mut(),
            &IssueClock {
                now,
                ids: self.ports.ids.as_ref(),
            },
            &current,
            kind,
            &prepared.hash,
            revision,
            prepared.changed,
        )?;
        // 问题条件：资源的状态与待审提议（pending_proposals）、进出基准的词条的 usage（unknown_terms）
        let issues = self.sync_issues(
            tx.as_mut(),
            &IssueChanges::assets([asset.clone()]).with_terms(usage_changed),
        )?;
        let issues = crate::batches::merge_issue_effects(issues, batch.issues_changed);
        let smart = prepared.changed && tx.has_smart_collections()?;
        tx.commit()?;

        if prepared.changed {
            self.publish(Event::baseline_changed(vec![(asset.clone(), revision)]));
        }
        if proposals_changed {
            self.publish(Event::proposals_changed(vec![asset.clone()]));
        }
        let asset_published = prepared.changed || proposals_changed;
        if asset_published {
            self.publish(Event::assets_changed(vec![asset.clone()]));
            self.publish(Event::LibraryChanged);
        }
        self.publish_issue_effects(
            &issues,
            if asset_published {
                std::slice::from_ref(asset)
            } else {
                &[]
            },
        );
        if new_terms > 0 {
            self.publish(Event::TermsChanged);
        }
        if smart {
            self.publish(Event::CollectionsChanged);
        }
        for e in crate::batches::batches_changed(&batch.batches) {
            self.publish(e);
        }
        Ok(CommitResult {
            changed: prepared.changed,
            revision,
            batch_verdict: batch.verdict,
        })
    }
}

/// 记录在修订中的动作是否来自人工（用于测试与日志）。
#[allow(dead_code)]
pub(crate) fn is_human(action: RevisionAction) -> bool {
    !matches!(action, RevisionAction::AutoFill)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_json_sorts_keys_and_keeps_nulls() {
        let v = serde_json::json!({"b": 1, "a": [true, null, "x\"y"], "c": {"z": 1.5, "y": -0.25}});
        assert_eq!(
            canonical_json(&v),
            r#"{"a":[true,null,"x\"y"],"b":1,"c":{"y":-0.25,"z":1.5}}"#
        );
        let body = empty_document_json(ReferenceSize {
            width: 4,
            height: 3,
        });
        assert_eq!(
            body,
            r#"{"bbox_coord_space":"abs_centralized","bbox_format":"yxyx","items":[],"nl":null,"nl_links":[],"rating":null,"reference_size":{"height":3,"width":4},"schema":"descrit.baseline.v1","tags":[]}"#
        );
        assert_eq!(sha256_hex(b"abc").len(), 64);
    }
}
