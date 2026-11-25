//! 基准：唯一的写入口 `BaselineCommitter`（人工提交与自动填充都经过它），以及人工提交的用例。

use std::collections::HashMap;

use descrit_domain::{
    ACTOR_HUMAN, AssetId, AssetStatus, BaselineContent, BaselineDocument, CommitKind, Proposal,
    ProposalId, ReferenceSize, RevisionAction, TermCategory, TermId, Timestamp, Transition,
    content_names, normalize_content, transition,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{App, AppError, AppResult, BaselineRecord, BaselineWrite, Event, RevisionRecord, Tx};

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
    /// 自动新建的 unknown 词条数
    pub new_terms: u64,
}

/// 基准的唯一写入口（docs/05 §2.2 规则 3）。在调用方的事务中完成：规范化与校验 → 状态机 →
/// 空操作判断（`prepare`），由调用方处理提议后，再写 blob、修订、基准行与投影（`write`）。
pub(crate) struct BaselineCommitter;

impl BaselineCommitter {
    pub(crate) fn prepare(
        tx: &mut dyn Tx,
        current: &BaselineRecord,
        kind: CommitKind,
        content: &BaselineContent,
    ) -> AppResult<PreparedCommit> {
        let mut aliases = HashMap::new();
        for name in content_names(content)? {
            if aliases.contains_key(&name) {
                continue;
            }
            if let Some(term) = tx.term_by_alias(&name)? {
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

    /// 写入新修订（revision + 1）。内容中不在词表中的名称建为 unknown 词条，不做近似重复检查。
    pub(crate) fn write(
        tx: &mut dyn Tx,
        current: &BaselineRecord,
        prepared: &PreparedCommit,
        actor: &str,
        proposal_ids: Vec<ProposalId>,
        now: Timestamp,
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
                    tx.insert_term(name, TermCategory::Unknown, &[])?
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
        Ok(Written { record, new_terms })
    }
}

/// 本次提交一并拒绝的提议条目（契约 `ProposalRejection`）。
#[derive(Clone, Debug, PartialEq)]
pub struct ProposalRejection {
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
    },
    SaveDraft {
        expected_revision: u64,
        content: BaselineContent,
        reject: Vec<ProposalRejection>,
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
        let (kind, content, rejects) = match req {
            BaselineCommitRequest::Verify {
                content, reject, ..
            } => (CommitKind::Verify, content, reject),
            BaselineCommitRequest::SaveDraft {
                content, reject, ..
            } => (CommitKind::SaveDraft, content, reject),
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
                (CommitKind::Revert, content, Vec::new())
            }
            BaselineCommitRequest::Clear { .. } => {
                (CommitKind::Clear, BaselineContent::default(), Vec::new())
            }
        };
        let prepared = BaselineCommitter::prepare(tx.as_mut(), &current, kind, &content)?;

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
                for p in &mut pending {
                    if p.accept_satisfied(&prepared.content) {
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
            CommitKind::AutoFill => unreachable!("auto fill is not a human action"),
        }
        let mut proposals_changed = false;
        for (p, old) in pending.iter().zip(&before) {
            if p != old {
                tx.update_proposal(p)?;
                proposals_changed = true;
            }
        }

        let (revision, new_terms) = if prepared.changed {
            let written = BaselineCommitter::write(
                tx.as_mut(),
                &current,
                &prepared,
                ACTOR_HUMAN,
                accepted,
                now,
            )?;
            (written.record.revision, written.new_terms)
        } else {
            (current.revision, 0)
        };
        let smart = prepared.changed && tx.has_smart_collections()?;
        tx.commit()?;

        if prepared.changed {
            self.publish(Event::baseline_changed(vec![(asset.clone(), revision)]));
        }
        if proposals_changed {
            self.publish(Event::proposals_changed(vec![asset.clone()]));
        }
        if prepared.changed || proposals_changed {
            self.publish(Event::assets_changed(vec![asset.clone()]));
            self.publish(Event::LibraryChanged);
        }
        if new_terms > 0 {
            self.publish(Event::TermsChanged);
        }
        if smart {
            self.publish(Event::CollectionsChanged);
        }
        Ok(CommitResult {
            changed: prepared.changed,
            revision,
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
            r#"{"bbox_coord_space":"abs_centralized","bbox_format":"yxyx","items":[],"nl":null,"rating":null,"reference_size":{"height":3,"width":4},"schema":"descrit.baseline.v1","tags":[]}"#
        );
        assert_eq!(sha256_hex(b"abc").len(), 64);
    }
}
