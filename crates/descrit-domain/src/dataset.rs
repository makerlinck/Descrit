//! 数据集、目标、构建、运行与导出的值对象（plans/M3-datasets.md §3.4.3、§3.4.10；契约 `Dataset*`、`Target*`、
//! `Build*`、`CompileRun*`、`Output*`、`Export*`）。

use serde::{Deserialize, Serialize};

use crate::compile::{OutputWarning, SkipReason};
use crate::{DomainError, clean_file_stem};

/// 数据集的成员数上限（契约 `createDataset` / `addDatasetMembers`）。
pub const DATASET_MAX_MEMBERS: usize = 200_000;
pub const DATASET_NAME_MAX_CHARS: usize = 120;
pub const DATASET_DESCRIPTION_MAX_CHARS: usize = 2000;
pub const PROFILE_NAME_MAX_CHARS: usize = 120;
pub const TARGET_NAME_MAX_CHARS: usize = 120;
pub const BUILD_LABEL_MAX_CHARS: usize = 120;
pub const BUILD_NOTE_MAX_CHARS: usize = 2000;
pub const PATCH_NOTE_MAX_CHARS: usize = 2000;
/// 修补文本的字节上限（UTF-8，契约 `PatchWrite.text`）。
pub const PATCH_TEXT_MAX_BYTES: usize = 65_536;
/// 导出子目录名的字符上限（契约 `FolderExportParams.subdir`）。
pub const EXPORT_SUBDIR_MAX_CHARS: usize = 100;
/// 预览的样本数（契约 `DatasetPreviewRequest.sample_size`）。
pub const PREVIEW_DEFAULT_SAMPLES: u32 = 50;
pub const PREVIEW_MAX_SAMPLES: u32 = 200;
pub const PREVIEW_SEED_MAX_CHARS: usize = 64;

/// 名称：去掉首尾空白后 1..=max 个字符。
pub fn validate_name(raw: &str, max: usize, what: &str) -> Result<String, DomainError> {
    let name = raw.trim();
    let n = name.chars().count();
    if n == 0 || n > max {
        return Err(DomainError::Invalid(format!(
            "{what} must be 1..={max} characters after trimming"
        )));
    }
    Ok(name.to_string())
}

/// 可选的文字（说明、标签、备注）：至多 max 个字符。
pub fn validate_text(raw: Option<&str>, max: usize, what: &str) -> Result<(), DomainError> {
    if raw.is_some_and(|s| s.chars().count() > max) {
        return Err(DomainError::Invalid(format!(
            "{what} must be at most {max} characters"
        )));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatasetStatus {
    Active,
    Archived,
}

impl DatasetStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(Self::Active),
            "archived" => Some(Self::Archived),
            _ => None,
        }
    }
}

/// 编译运行与导出记录的状态（契约 `CompileRunStatus`、`ExportStatus`），随执行它的任务变化。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl RunStatus {
    pub const ALL: [RunStatus; 5] = [
        Self::Queued,
        Self::Running,
        Self::Done,
        Self::Failed,
        Self::Cancelled,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }

    /// 任务还没有结束（删除构建、目标与数据集时 409）。
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    /// 与任务状态对应。
    pub fn from_job(status: crate::JobStatus) -> Self {
        match status {
            crate::JobStatus::Queued => Self::Queued,
            crate::JobStatus::Running => Self::Running,
            crate::JobStatus::Done => Self::Done,
            crate::JobStatus::Failed => Self::Failed,
            crate::JobStatus::Cancelled => Self::Cancelled,
        }
    }
}

/// 产物的状态（契约 `OutputStatus`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStatus {
    Ok,
    Skipped,
    /// 产物使用了修补的文本
    Patched,
}

impl OutputStatus {
    pub const ALL: [OutputStatus; 3] = [Self::Ok, Self::Skipped, Self::Patched];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Skipped => "skipped",
            Self::Patched => "patched",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// 产物与修补的关系（契约 `PatchState`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchState {
    None,
    Applied,
    Stale,
}

impl PatchState {
    pub const ALL: [PatchState; 3] = [Self::None, Self::Applied, Self::Stale];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Applied => "applied",
            Self::Stale => "stale",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// 按跳过原因的计数（契约 `SkipCounts`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkipCounts {
    pub review_state: u64,
    pub rating: u64,
    pub missing_tags: u64,
    pub missing_nl: u64,
    pub missing_items: u64,
    pub empty_output: u64,
}

impl SkipCounts {
    pub fn slot(&mut self, reason: SkipReason) -> &mut u64 {
        match reason {
            SkipReason::ReviewState => &mut self.review_state,
            SkipReason::Rating => &mut self.rating,
            SkipReason::MissingTags => &mut self.missing_tags,
            SkipReason::MissingNl => &mut self.missing_nl,
            SkipReason::MissingItems => &mut self.missing_items,
            SkipReason::EmptyOutput => &mut self.empty_output,
        }
    }

    pub fn total(&self) -> u64 {
        self.review_state
            + self.rating
            + self.missing_tags
            + self.missing_nl
            + self.missing_items
            + self.empty_output
    }
}

/// 按警告的计数（契约 `WarningCounts`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WarningCounts {
    pub unannotated: u64,
    pub unreviewed: u64,
    pub empty_content: u64,
}

impl WarningCounts {
    pub fn slot(&mut self, warning: OutputWarning) -> &mut u64 {
        match warning {
            OutputWarning::Unannotated => &mut self.unannotated,
            OutputWarning::Unreviewed => &mut self.unreviewed,
            OutputWarning::EmptyContent => &mut self.empty_content,
        }
    }
}

/// 一个产物对运行统计的贡献。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputTally {
    pub status: OutputStatus,
    pub skip_reason: Option<SkipReason>,
    pub patch: PatchState,
    pub cache_hit: bool,
    pub warnings: u8,
}

/// 运行的统计（契约 `RunStats`，存在 `compile_runs.stats_json`，在每一步的同一事务内增量维护）。`patch_rate` 在
/// 输出时计算。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunStats {
    pub members: u64,
    pub processed: u64,
    pub ok: u64,
    pub patched: u64,
    pub skipped: SkipCounts,
    pub failed: u64,
    pub cache_hits: u64,
    pub patch_stale: u64,
    pub warnings: WarningCounts,
}

impl RunStats {
    pub fn new(members: u64) -> Self {
        Self {
            members,
            ..Self::default()
        }
    }

    /// 修补率：patched / (ok + patched)；没有产物时为 None（docs/03 §9）。
    pub fn patch_rate(&self) -> Option<f64> {
        let n = self.ok + self.patched;
        (n > 0).then(|| self.patched as f64 / n as f64)
    }

    /// 加上（`sign = 1`）或减去（`sign = -1`）一个产物。
    pub fn tally(&mut self, t: &OutputTally, sign: i8) {
        self.each_slot(t, |v| {
            if sign >= 0 {
                *v += 1;
            } else {
                *v = v.saturating_sub(1);
            }
        });
    }

    /// 计入 `n` 个相同的产物（启动检查按分组计数）。
    pub fn tally_n(&mut self, t: &OutputTally, n: u64) {
        self.each_slot(t, |v| *v += n);
    }

    /// 一个产物计入的每个计数。
    fn each_slot(&mut self, t: &OutputTally, mut f: impl FnMut(&mut u64)) {
        match t.status {
            OutputStatus::Ok => f(&mut self.ok),
            OutputStatus::Patched => f(&mut self.patched),
            OutputStatus::Skipped => {
                if let Some(r) = t.skip_reason {
                    f(self.skipped.slot(r));
                }
            }
        }
        if t.cache_hit {
            f(&mut self.cache_hits);
        }
        if t.patch == PatchState::Stale {
            f(&mut self.patch_stale);
        }
        if t.status != OutputStatus::Skipped {
            for w in OutputWarning::from_bits(t.warnings) {
                f(self.warnings.slot(w));
            }
        }
    }
}

/// caption 文件的扩展名（契约 `FolderExportParams.caption_extension`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub enum CaptionExtension {
    #[default]
    #[serde(rename = ".txt")]
    Txt,
    #[serde(rename = ".caption")]
    Caption,
}

impl CaptionExtension {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Txt => ".txt",
            Self::Caption => ".caption",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            ".txt" => Some(Self::Txt),
            ".caption" => Some(Self::Caption),
            _ => None,
        }
    }
}

fn default_true() -> bool {
    true
}

/// 导出器与参数（契约 `ExportSpec`）。返回时总是补全默认值；`subdir` 保存前清理（[`ExportSpec::normalize`]）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "exporter", deny_unknown_fields)]
pub enum ExportSpec {
    #[serde(rename = "builtin:folder")]
    Folder {
        #[serde(default)]
        subdir: Option<String>,
        #[serde(default)]
        caption_extension: CaptionExtension,
        #[serde(default = "default_true")]
        include_images: bool,
    },
    #[serde(rename = "builtin:jsonl")]
    Jsonl {
        #[serde(default = "default_true")]
        include_images: bool,
    },
}

impl Default for ExportSpec {
    fn default() -> Self {
        Self::Folder {
            subdir: None,
            caption_extension: CaptionExtension::Txt,
            include_images: true,
        }
    }
}

impl ExportSpec {
    pub fn exporter(&self) -> &'static str {
        match self {
            Self::Folder { .. } => "builtin:folder",
            Self::Jsonl { .. } => "builtin:jsonl",
        }
    }

    /// 某个导出器的默认参数（`downloadExportZip` 中 exporter 与目标上的不同时，其余参数取默认值）。
    pub fn default_for(exporter: &str) -> Option<Self> {
        match exporter {
            "builtin:folder" => Some(Self::default()),
            "builtin:jsonl" => Some(Self::Jsonl {
                include_images: true,
            }),
            _ => None,
        }
    }

    pub fn include_images(&self) -> bool {
        match self {
            Self::Folder { include_images, .. } | Self::Jsonl { include_images } => *include_images,
        }
    }

    /// 清理 `subdir`（下载文件名规则的第 1–3、5 步）；长度超过 100 个字符或清理后为空时为 400。
    pub fn normalize(self) -> Result<Self, DomainError> {
        match self {
            Self::Folder {
                subdir,
                caption_extension,
                include_images,
            } => {
                let subdir = match subdir {
                    None => None,
                    Some(raw) => {
                        let n = raw.chars().count();
                        if n == 0 || n > EXPORT_SUBDIR_MAX_CHARS {
                            return Err(DomainError::InvalidAt {
                                path: "subdir".into(),
                                message: format!(
                                    "must be 1..={EXPORT_SUBDIR_MAX_CHARS} characters"
                                ),
                            });
                        }
                        Some(clean_file_stem(&raw).ok_or_else(|| {
                            DomainError::InvalidAt {
                                path: "subdir".into(),
                                message:
                                    "is empty after removing characters not allowed in file names"
                                        .into(),
                            }
                        })?)
                    }
                };
                Ok(Self::Folder {
                    subdir,
                    caption_extension,
                    include_images,
                })
            }
            other => Ok(other),
        }
    }
}
