//! 参考词库：列表、导入（multipart：文件 + 选项）、排序、详情、修改、删除；参考词条的补全建议与浏览。

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::multipart::MultipartError;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use descrit_app::{CsvOptions, ReferenceImport, ReferencePatch};
use descrit_domain::{
    CategoryPreset, REFERENCE_FILE_MAX_BYTES, ReferenceCategory, ReferenceFormat, TermCategory,
    VocabularyId,
};
use descrit_query::{
    REFERENCE_TERM_SUGGEST_MAX, ReferenceTermPage, ReferenceVocabularyList, ReferenceVocabularyView,
};
use serde::{Deserialize, Deserializer};

use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, ApiMultipart, PathParam, query_pairs, ulid};
use crate::{ApiState, blocking};

/// 导入请求中文件之外的 multipart 开销（边界、各部分的头、选项）。
pub(crate) const IMPORT_OVERHEAD: u64 = 1024 * 1024;
/// q 的长度上限（契约 `maxLength`）。
const MAX_Q_CHARS: usize = 200;

fn vocabulary_id(raw: &str) -> ApiResult<VocabularyId> {
    ulid(raw, VocabularyId::parse, "reference vocabulary")
}

fn view(s: &ApiState, id: VocabularyId) -> ApiResult<Json<ReferenceVocabularyView>> {
    s.queries
        .reference_vocabulary(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("reference vocabulary {id}")))
}

/// 区分「没有这个字段」（None）与「字段为 null」（Some(None)）。
fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct CsvBody {
    #[serde(default)]
    has_header: bool,
    #[serde(default)]
    name_column: Option<usize>,
    #[serde(default, deserialize_with = "double_option")]
    category_column: Option<Option<usize>>,
    #[serde(default, deserialize_with = "double_option")]
    count_column: Option<Option<usize>>,
}

/// 契约 `ReferenceVocabularyImport`。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportOptions {
    name: String,
    format: ReferenceFormat,
    #[serde(default)]
    csv: Option<CsvBody>,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    category_preset: CategoryPreset,
    #[serde(default)]
    note: Option<String>,
}

fn multipart_error(e: MultipartError) -> ApiError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::too_large(e.body_text())
    } else {
        ApiError::invalid(e.body_text())
    }
}

pub async fn list(State(s): State<ApiState>) -> ApiResult<Json<ReferenceVocabularyList>> {
    blocking(move || Ok(Json(s.queries.reference_vocabularies()?))).await
}

/// 导入：multipart 的 `file`（至多 64 MiB，超出时 413）与 `options`（JSON）。
pub async fn import(
    State(s): State<ApiState>,
    ApiMultipart(mut multipart): ApiMultipart,
) -> ApiResult<(StatusCode, Json<ReferenceVocabularyView>)> {
    let mut file: Option<(Option<String>, Vec<u8>)> = None;
    let mut options: Option<ImportOptions> = None;
    while let Some(mut field) = multipart.next_field().await.map_err(multipart_error)? {
        match field.name() {
            Some("file") => {
                if file.is_some() {
                    return Err(ApiError::invalid("only one `file` part is allowed"));
                }
                let name = field.file_name().map(str::to_string);
                let mut bytes = Vec::new();
                while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
                    if (bytes.len() + chunk.len()) as u64 > REFERENCE_FILE_MAX_BYTES {
                        return Err(ApiError::too_large(format!(
                            "the file must be at most {REFERENCE_FILE_MAX_BYTES} bytes"
                        )));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                file = Some((name, bytes));
            }
            Some("options") => {
                if options.is_some() {
                    return Err(ApiError::invalid("only one `options` part is allowed"));
                }
                let text = field.bytes().await.map_err(multipart_error)?;
                options = Some(
                    serde_json::from_slice(&text)
                        .map_err(|e| ApiError::invalid_at("options", e.to_string()))?,
                );
            }
            other => {
                return Err(ApiError::invalid(format!(
                    "unexpected multipart part {other:?} (expected `file` and `options`)"
                )));
            }
        }
    }
    let (file_name, bytes) = file.ok_or_else(|| ApiError::invalid("missing the `file` part"))?;
    let options = options.ok_or_else(|| ApiError::invalid("missing the `options` part"))?;
    let defaults = CsvOptions::default();
    let csv = options.csv.unwrap_or_default();
    let req = ReferenceImport {
        name: options.name,
        format: options.format,
        csv: CsvOptions {
            has_header: csv.has_header,
            name_column: csv.name_column.unwrap_or(defaults.name_column),
            category_column: csv.category_column.unwrap_or(defaults.category_column),
            count_column: csv.count_column.unwrap_or(defaults.count_column),
        },
        enabled: options.enabled,
        category_preset: options.category_preset,
        note: options.note,
        file_name,
        bytes,
    };
    blocking(move || {
        let id = s.app.import_reference_vocabulary(req)?;
        Ok((StatusCode::CREATED, view(&s, id)?))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderBody {
    vocabulary_ids: Vec<VocabularyId>,
}

pub async fn order(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<OrderBody>,
) -> ApiResult<Json<ReferenceVocabularyList>> {
    crate::terms::unique(&body.vocabulary_ids, "vocabulary_ids")?;
    blocking(move || {
        s.app.order_reference_vocabularies(&body.vocabulary_ids)?;
        Ok(Json(s.queries.reference_vocabularies()?))
    })
    .await
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<ReferenceVocabularyView>> {
    let id = vocabulary_id(&raw)?;
    blocking(move || view(&s, id)).await
}

/// 契约 `ReferenceVocabularyPatch`。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    category_map: Option<BTreeMap<String, ReferenceCategory>>,
    #[serde(default, deserialize_with = "double_option")]
    note: Option<Option<String>>,
}

pub async fn patch_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<PatchBody>,
) -> ApiResult<Json<ReferenceVocabularyView>> {
    let id = vocabulary_id(&raw)?;
    if body.name.is_none()
        && body.enabled.is_none()
        && body.category_map.is_none()
        && body.note.is_none()
    {
        return Err(ApiError::invalid("patch must contain at least one field"));
    }
    blocking(move || {
        s.app.patch_reference_vocabulary(
            id,
            ReferencePatch {
                name: body.name,
                enabled: body.enabled,
                category_map: body.category_map,
                note: body.note,
            },
        )?;
        view(&s, id)
    })
    .await
}

pub async fn delete_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<StatusCode> {
    let id = vocabulary_id(&raw)?;
    blocking(move || {
        s.app.delete_reference_vocabulary(id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

/// `GET /api/reference-terms`：提供 q 时为补全建议，否则为浏览（必须且只能有一个 vocabulary_id）。
pub async fn terms(
    State(s): State<ApiState>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Json<ReferenceTermPage>> {
    let mut q = None;
    let mut vocabularies = Vec::new();
    let mut categories = Vec::new();
    let mut limit = None;
    let mut cursor = None;
    for (k, v) in query_pairs(raw.as_deref())? {
        match k.as_str() {
            "q" => {
                let n = v.chars().count();
                if n == 0 || n > MAX_Q_CHARS {
                    return Err(ApiError::invalid(format!(
                        "q must be 1..={MAX_Q_CHARS} characters"
                    )));
                }
                q = Some(v);
            }
            "vocabulary_id" => vocabularies.push(
                VocabularyId::parse(&v)
                    .map_err(|_| ApiError::invalid(format!("invalid vocabulary_id {v}")))?,
            ),
            "category" => categories.push(
                TermCategory::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid category {v}")))?,
            ),
            "limit" => {
                limit = Some(
                    v.parse::<u32>()
                        .map_err(|_| ApiError::invalid(format!("invalid limit {v}")))?,
                )
            }
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    if q.is_some() && limit.is_some_and(|l| l > REFERENCE_TERM_SUGGEST_MAX) {
        return Err(ApiError::invalid(format!(
            "limit must be at most {REFERENCE_TERM_SUGGEST_MAX} when q is given"
        )));
    }
    blocking(move || {
        Ok(Json(s.queries.reference_terms(
            q.as_deref(),
            &vocabularies,
            &categories,
            limit,
            cursor.as_deref(),
        )?))
    })
    .await
}
