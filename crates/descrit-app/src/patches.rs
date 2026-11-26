//! 修补（契约 `/api/targets/{target_id}/patches*`；plans/M3-datasets.md §3.4.8）。
//!
//! 修补属于目标，是唯一允许人工写入任意文本的地方，按原样保存。它作用于写入（或 rebase）所基于的运行与之后
//! 编译的运行：指纹等于 base_fingerprint 时产物为修补文本，否则为编译结果并标为过期（`stale`，patch_stale 问题
//! 的条件）。更早的构建不变；丢弃修补不改动已经应用了它的产物。

use descrit_domain::{
    AssetId, BuildId, DatasetId, OutputStatus, PATCH_NOTE_MAX_CHARS, PATCH_TEXT_MAX_BYTES, RunId,
    TargetId, validate_text,
};

use crate::compile::{apply_patch, refresh_stale};
use crate::issues::IssueChanges;
use crate::{App, AppError, AppResult, Event, PatchRecord, RunRecord, Tx, sha256_hex};

/// 运行与它的产物：运行必须是该目标的（否则 400），产物必须存在（否则 404）且不是 skipped（否则 409），运行必须
/// 是该目标对该资源最近一次的运行（创建得最晚、产生了非 skipped 产物的运行；否则 409，details.run_id 为它）：
/// 修补的基线总是写入时最新的产物，较早的构建只读。
fn run_output(
    tx: &mut dyn Tx,
    target: TargetId,
    asset: &AssetId,
    run_id: RunId,
) -> AppResult<(RunRecord, crate::OutputRecord)> {
    let run = tx
        .run(run_id)?
        .filter(|r| r.target == target)
        .ok_or_else(|| {
            AppError::Invalid(format!("run {run_id} is not a run of target {target}"))
        })?;
    let output = tx
        .output(run_id, asset)?
        .ok_or_else(|| AppError::NotFound(format!("run {run_id} has no output for {asset}")))?;
    if output.status == OutputStatus::Skipped {
        return Err(AppError::Conflict(format!(
            "the output of {asset} in run {run_id} was skipped"
        )));
    }
    let latest = tx.latest_output(target, asset)?.map(|l| l.run);
    if latest != Some(run_id) {
        let latest = latest.ok_or_else(|| {
            AppError::Internal(format!(
                "{asset} has an output in run {run_id} but no latest run"
            ))
        })?;
        return Err(AppError::ConflictWith {
            message: format!(
                "run {run_id} is not the latest run of target {target} for {asset}; patches are based on run {latest}"
            ),
            details: crate::ConflictDetails::Run(latest),
        });
    }
    Ok((run, output))
}

/// 让这些产物不再使用修补（patched → ok、stale → none），运行统计随之更新。返回涉及的构建。
fn revert_outputs(tx: &mut dyn Tx, outputs: Vec<crate::OutputRecord>) -> AppResult<Vec<BuildId>> {
    let mut builds = Vec::new();
    for mut output in outputs {
        let mut run = tx
            .run(output.run)?
            .ok_or_else(|| AppError::Internal(format!("run {} is missing", output.run)))?;
        run.stats.tally(&output.tally(), -1);
        apply_patch(&mut output, None);
        tx.put_output(&output)?;
        run.stats.tally(&output.tally(), 1);
        tx.update_run(&run)?;
        if !builds.contains(&run.build) {
            builds.push(run.build);
        }
    }
    Ok(builds)
}

/// 资源被清除时：删除它在全部目标上的修补（§8.1 第 22 条），修补在其中过期的产物改为 none（stale 要求修补存在，
/// 启动检查核对）；应用过修补的产物保持历史。返回删除的修补的主题（patch_stale 问题随之由系统解决）。
pub(crate) fn delete_patches_of_purged(
    tx: &mut dyn Tx,
    asset: &AssetId,
) -> AppResult<crate::PatchSubjects> {
    let subjects = tx.delete_patches_of_asset(asset)?;
    for (target, asset) in &subjects {
        let stale = tx.stale_outputs(*target, asset)?;
        revert_outputs(tx, stale)?;
    }
    Ok(subjects)
}

/// 运行所属构建的 seq。
fn build_seq(tx: &mut dyn Tx, run: &RunRecord) -> AppResult<u64> {
    Ok(tx
        .build(run.build)?
        .ok_or_else(|| AppError::Internal(format!("build {} is missing", run.build)))?
        .seq)
}

impl App {
    fn target_dataset(tx: &mut dyn Tx, target: TargetId) -> AppResult<DatasetId> {
        Ok(tx
            .target(target)?
            .ok_or_else(|| AppError::NotFound(format!("target {target}")))?
            .dataset)
    }

    /// 让该运行中的产物使用修补（ok → patched），统计随之更新。
    fn patch_output(
        tx: &mut dyn Tx,
        run: &mut RunRecord,
        mut output: crate::OutputRecord,
        patch: &PatchRecord,
    ) -> AppResult<()> {
        run.stats.tally(&output.tally(), -1);
        apply_patch(&mut output, Some(patch));
        tx.put_output(&output)?;
        run.stats.tally(&output.tally(), 1);
        tx.update_run(run)?;
        Ok(())
    }

    /// 写入修补（新建或替换），基于 `run_id` 中该资源的产物：base_fingerprint 取该产物的指纹，该产物改为 patched。
    pub fn put_patch(
        &self,
        target: TargetId,
        asset: &AssetId,
        run_id: RunId,
        text: &str,
        note: Option<String>,
    ) -> AppResult<()> {
        if text.len() > PATCH_TEXT_MAX_BYTES {
            return Err(AppError::Invalid(format!(
                "text must be at most {PATCH_TEXT_MAX_BYTES} bytes (UTF-8)"
            )));
        }
        validate_text(note.as_deref(), PATCH_NOTE_MAX_CHARS, "note")?;
        let mut tx = self.ports.store.begin()?;
        let dataset = Self::target_dataset(tx.as_mut(), target)?;
        let (mut run, output) = run_output(tx.as_mut(), target, asset, run_id)?;
        let old_hash = tx.patch(target, asset)?.map(|p| p.content_hash);
        let hash = sha256_hex(text.as_bytes());
        tx.insert_blob(&hash, text)?;
        let patch = PatchRecord {
            target,
            asset: asset.clone(),
            run: Some(run_id),
            base_seq: build_seq(tx.as_mut(), &run)?,
            base_fingerprint: output.fingerprint.clone(),
            content_hash: hash,
            note,
            stale: false,
            updated_at: self.ports.clock.now(),
        };
        tx.put_patch(&patch)?;
        Self::patch_output(tx.as_mut(), &mut run, output, &patch)?;
        // 产物改指新的文本之后才回收旧的（写入修补记录时旧文本仍被这个产物引用，评审第 1 条）
        if let Some(old) = old_hash.filter(|h| *h != patch.content_hash) {
            tx.delete_unreferenced_blob(&old)?;
        }
        self.finish_patch_change(tx, dataset, target, asset, vec![run.build])
    }

    /// 沿用修补：base_fingerprint 改为 `run_id` 中该资源的指纹，该运行中的产物改为 patched。修补不存在时 404。
    pub fn rebase_patch(&self, target: TargetId, asset: &AssetId, run_id: RunId) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        let dataset = Self::target_dataset(tx.as_mut(), target)?;
        let mut patch = tx.patch(target, asset)?.ok_or_else(|| {
            AppError::NotFound(format!("target {target} has no patch for {asset}"))
        })?;
        let (mut run, output) = run_output(tx.as_mut(), target, asset, run_id)?;
        patch.base_fingerprint = output.fingerprint.clone();
        patch.run = Some(run_id);
        patch.base_seq = build_seq(tx.as_mut(), &run)?;
        patch.updated_at = self.ports.clock.now();
        tx.put_patch(&patch)?;
        Self::patch_output(tx.as_mut(), &mut run, output, &patch)?;
        self.finish_patch_change(tx, dataset, target, asset, vec![run.build])
    }

    /// 丢弃修补：最近一次的运行中的产物回到编译结果（ok、patch = none）；其它运行中已经应用了它的产物不变（历史：
    /// 仍为 patched、patch = applied）；修补在其中过期的产物改为 patch = none（统计随之更新）；该资源在这个目标上的
    /// patch_stale 问题随之自动解决。
    pub fn delete_patch(&self, target: TargetId, asset: &AssetId) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        let dataset = Self::target_dataset(tx.as_mut(), target)?;
        let patch = tx.patch(target, asset)?.ok_or_else(|| {
            AppError::NotFound(format!("target {target} has no patch for {asset}"))
        })?;
        let build = match patch.run {
            Some(r) => tx.run(r)?.map(|r| r.build),
            None => None,
        };
        let mut builds: Vec<BuildId> = build.into_iter().collect();
        // 最近一次的运行中的产物回到编译结果（§8.1 第 21 条）；修补在其中过期的产物改为 none；其它运行中应用过它的
        // 产物保持历史。先改产物、再删除修补：删除时回收不再被引用的修补文本
        let mut changed = tx.stale_outputs(target, asset)?;
        if let Some(latest) = tx.latest_output(target, asset)?
            && let Some(o) = tx.output(latest.run, asset)?
            && o.status == OutputStatus::Patched
        {
            changed.push(o);
        }
        for b in revert_outputs(tx.as_mut(), changed)? {
            if !builds.contains(&b) {
                builds.push(b);
            }
        }
        tx.delete_patch(target, asset)?;
        self.finish_patch_change(tx, dataset, target, asset, builds)
    }

    /// 重新判断 stale 与问题，提交并推送事件。
    fn finish_patch_change(
        &self,
        mut tx: Box<dyn Tx + '_>,
        dataset: DatasetId,
        target: TargetId,
        asset: &AssetId,
        builds: Vec<BuildId>,
    ) -> AppResult<()> {
        refresh_stale(tx.as_mut(), target, asset)?;
        let issues = self.sync_issues(
            tx.as_mut(),
            &IssueChanges::patches([(target, asset.clone())]),
        )?;
        tx.commit()?;
        for e in Event::builds_changed(dataset, builds) {
            self.publish(e);
        }
        self.publish_datasets([dataset]);
        if issues.changed {
            self.publish(Event::IssuesChanged);
        }
        Ok(())
    }
}
