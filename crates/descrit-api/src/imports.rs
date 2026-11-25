//! 导入：导入根目录、路径导入、浏览器上传（上传会话 + 分批 multipart）。

use std::io::{self, Read};

use axum::Json;
use axum::body::Bytes;
use axum::extract::multipart::MultipartError;
use axum::extract::{Multipart, State};
use axum::http::StatusCode;
use descrit_app::UploadBatch;
use descrit_domain::{CollectionId, JobId, UploadSessionId};
use descrit_query::JobView;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, ApiMultipart, PathParam, ulid};
use crate::{ApiState, blocking};

#[derive(Serialize)]
pub struct ImportRoots {
    roots: Vec<RootView>,
}

#[derive(Serialize)]
struct RootView {
    path: String,
    label: String,
}

pub async fn roots(State(s): State<ApiState>) -> Json<ImportRoots> {
    let roots = s
        .app
        .import_roots()
        .iter()
        .map(|r| RootView {
            path: r.path.to_string_lossy().into_owned(),
            label: r.label.clone(),
        })
        .collect();
    Json(ImportRoots { roots })
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathImportRequest {
    paths: Vec<String>,
    #[serde(default = "default_true")]
    recursive: bool,
    #[serde(default)]
    collection_id: Option<CollectionId>,
}

pub async fn import_paths(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<PathImportRequest>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    if body.paths.is_empty() || body.paths.iter().any(String::is_empty) {
        return Err(ApiError::invalid(
            "paths must be a non-empty list of non-empty strings",
        ));
    }
    blocking(move || {
        let id = s
            .app
            .import_paths(&body.paths, body.recursive, body.collection_id)?;
        Ok((StatusCode::ACCEPTED, crate::jobs::view(&s, id)?))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadSessionCreate {
    #[serde(default)]
    collection_id: Option<CollectionId>,
    #[serde(default)]
    expected_files: Option<u64>,
}

#[derive(Serialize)]
pub struct UploadSessionView {
    session_id: UploadSessionId,
    job: JobView,
}

pub async fn create_upload(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<UploadSessionCreate>,
) -> ApiResult<(StatusCode, Json<UploadSessionView>)> {
    blocking(move || {
        let (session_id, job_id) = s
            .app
            .create_upload_session(body.collection_id, body.expected_files)?;
        let Json(job) = crate::jobs::view(&s, job_id)?;
        Ok((
            StatusCode::CREATED,
            Json(UploadSessionView { session_id, job }),
        ))
    })
    .await
}

fn session_id(raw: &str) -> ApiResult<UploadSessionId> {
    ulid(raw, UploadSessionId::parse, "upload session")
}

#[derive(Serialize)]
pub struct UploadBatchResult {
    received: u64,
}

/// 把异步收到的分块交给阻塞线程中的 `Read`。
struct ChannelReader {
    rx: mpsc::Receiver<Bytes>,
    chunk: Bytes,
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.chunk.is_empty() {
            match self.rx.blocking_recv() {
                Some(chunk) => self.chunk = chunk,
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.chunk.len());
        buf[..n].copy_from_slice(&self.chunk.split_to(n));
        Ok(n)
    }
}

fn multipart_error(e: MultipartError) -> ApiError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::too_large(e.body_text())
    } else {
        ApiError::invalid(e.body_text())
    }
}

/// 接收 multipart 中名为 `file` 的各部分，写入暂存区。出错时由调用方丢弃整批。
async fn receive(
    s: &ApiState,
    batch: &mut Option<UploadBatch>,
    multipart: &mut Multipart,
) -> ApiResult<()> {
    let max = s.config.max_upload_batch_bytes;
    let mut total = 0u64;
    while let Some(mut field) = multipart.next_field().await.map_err(multipart_error)? {
        if field.name() != Some("file") {
            return Err(ApiError::invalid("multipart parts must be named `file`"));
        }
        let name = field
            .file_name()
            .filter(|n| !n.is_empty())
            .ok_or_else(|| ApiError::invalid("file part must have a filename"))?
            .to_string();
        let (tx, rx) = mpsc::channel::<Bytes>(8);
        let app = s.app.clone();
        let mut owned = batch.take().expect("batch present");
        let writer = tokio::task::spawn_blocking(move || {
            let mut reader = ChannelReader {
                rx,
                chunk: Bytes::new(),
            };
            let result = app.stage_upload_file(&mut owned, &name, &mut reader);
            (owned, result)
        });
        let mut streamed: ApiResult<()> = Ok(());
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    total += chunk.len() as u64;
                    if total > max {
                        streamed = Err(ApiError::too_large(format!("batch exceeds {max} bytes")));
                        break;
                    }
                    if tx.send(chunk).await.is_err() {
                        break; // 写入端出错，错误从下面的 result 返回
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    streamed = Err(multipart_error(e));
                    break;
                }
            }
        }
        drop(tx);
        let (owned, result) = writer
            .await
            .map_err(|e| ApiError::internal(format!("staging task failed: {e}")))?;
        *batch = Some(owned);
        streamed?;
        result?;
    }
    Ok(())
}

pub async fn upload_files(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiMultipart(mut multipart): ApiMultipart,
) -> ApiResult<Json<UploadBatchResult>> {
    let session = session_id(&raw)?;
    let app = s.app.clone();
    let batch = blocking(move || Ok(app.begin_upload_batch(session)?)).await?;
    let mut batch = Some(batch);
    let received = receive(&s, &mut batch, &mut multipart).await;
    let batch = batch.expect("batch returned");
    let app = s.app.clone();
    match received {
        Ok(()) if batch.is_empty() => {
            blocking(move || {
                app.abort_upload_batch(batch);
                Ok(())
            })
            .await?;
            Err(ApiError::invalid(
                "request must contain at least one `file` part",
            ))
        }
        Ok(()) => {
            blocking(move || {
                Ok(Json(UploadBatchResult {
                    received: app.commit_upload_batch(batch)?,
                }))
            })
            .await
        }
        Err(e) => {
            blocking(move || {
                app.abort_upload_batch(batch);
                Ok(())
            })
            .await?;
            Err(e)
        }
    }
}

pub async fn finish_upload(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<JobView>> {
    let session = session_id(&raw)?;
    blocking(move || {
        let id: JobId = s.app.finish_upload(session)?;
        crate::jobs::view(&s, id)
    })
    .await
}
