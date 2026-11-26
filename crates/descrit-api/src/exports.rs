//! 导出（契约 `/api/exports*`、`/api/runs/{run_id}/exports`、`/api/runs/{run_id}/export.zip`）。
//!
//! zip 下载：用例同步地把 zip 写进一个 `Write`，这里把它接到响应体（有界通道，用例在阻塞线程中执行）；先完成
//! 全部检查（运行不存在 404、不是 done 409、参数不合法 400）再开始发送。

use std::io::{self, Write};
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::Json;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{RawQuery, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use descrit_app::ZipParams;
use descrit_domain::{CaptionExtension, DatasetId, ExportId, ExportSpec, content_disposition};
use descrit_query::{ExportPage, ExportRecordView};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::builds::run_id;
use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, query_pairs, ulid};
use crate::profiles::limit;
use crate::{ApiState, blocking};

#[derive(Serialize)]
pub struct Root {
    path: String,
    label: String,
}

#[derive(Serialize)]
pub struct Roots {
    roots: Vec<Root>,
}

pub async fn roots(State(s): State<ApiState>) -> Json<Roots> {
    Json(Roots {
        roots: s
            .app
            .export_roots()
            .iter()
            .map(|r| Root {
                path: r.path.to_string_lossy().into_owned(),
                label: r.label.clone(),
            })
            .collect(),
    })
}

fn view(s: &ApiState, id: ExportId) -> ApiResult<Json<ExportRecordView>> {
    s.queries
        .export(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("export {id}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    path: String,
    #[serde(default)]
    export: Option<ExportSpec>,
}

pub async fn create(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<CreateBody>,
) -> ApiResult<(StatusCode, Json<ExportRecordView>)> {
    let run = run_id(&raw)?;
    if body.path.is_empty() || body.path.chars().count() > 4096 {
        return Err(ApiError::invalid("path must be 1..=4096 characters"));
    }
    blocking(move || {
        let id = s.app.create_export(run, body.export, &body.path)?;
        Ok((StatusCode::ACCEPTED, view(&s, id)?))
    })
    .await
}

pub async fn list(
    State(s): State<ApiState>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ExportPage>> {
    let mut dataset = None;
    let mut lim = None;
    let mut cursor = None;
    for (k, v) in query_pairs(query.as_deref())? {
        match k.as_str() {
            "dataset_id" => {
                dataset = Some(
                    DatasetId::parse(&v)
                        .map_err(|_| ApiError::invalid(format!("invalid dataset_id {v}")))?,
                )
            }
            "limit" => lim = Some(limit(&v)?),
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    blocking(move || Ok(Json(s.queries.exports(dataset, lim, cursor.as_deref())?))).await
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<ExportRecordView>> {
    let id = ulid(&raw, ExportId::parse, "export")?;
    blocking(move || view(&s, id)).await
}

/// 每次发送的块大小。
const CHUNK: usize = 256 * 1024;

/// 同步的写入端：攒够一块后经有界通道发给响应体；客户端断开时写入失败，用例随之停止。
struct ChannelWriter {
    tx: mpsc::Sender<io::Result<Bytes>>,
    buf: Vec<u8>,
}

impl ChannelWriter {
    fn send(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = Bytes::from(std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK)));
        self.tx
            .blocking_send(Ok(chunk))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "client went away"))
    }
}

impl Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        if self.buf.len() >= CHUNK {
            self.send()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send()
    }
}

/// 从通道读出的响应体。
struct ZipBody(mpsc::Receiver<io::Result<Bytes>>);

impl HttpBody for ZipBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, io::Error>>> {
        match self.0.poll_recv(cx) {
            Poll::Ready(Some(Ok(b))) => Poll::Ready(Some(Ok(http_body::Frame::data(b)))),
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

pub async fn download_zip(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Response> {
    let run = run_id(&raw)?;
    let mut params = ZipParams::default();
    for (k, v) in query_pairs(query.as_deref())? {
        match k.as_str() {
            "exporter" => {
                if ExportSpec::default_for(&v).is_none() {
                    return Err(ApiError::invalid(format!("invalid exporter {v}")));
                }
                params.exporter = Some(v);
            }
            "subdir" => {
                let n = v.chars().count();
                if n == 0 || n > 100 {
                    return Err(ApiError::invalid("subdir must be 1..=100 characters"));
                }
                params.subdir = Some(v);
            }
            "caption_extension" => {
                params.caption_extension =
                    Some(CaptionExtension::parse(&v).ok_or_else(|| {
                        ApiError::invalid(format!("invalid caption_extension {v}"))
                    })?)
            }
            "include_images" => {
                params.include_images = Some(match v.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(ApiError::invalid(format!("invalid include_images {v}"))),
                })
            }
            _ => {}
        }
    }
    let s2 = s.clone();
    let plan = blocking(move || Ok(s2.app.prepare_export_zip(run, params)?)).await?;
    let disposition = HeaderValue::from_str(&content_disposition(&plan.file_name))
        .map_err(|e| ApiError::internal(format!("content-disposition: {e}")))?;
    let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(4);
    let errors = tx.clone();
    let app = s.app.clone();
    tokio::task::spawn_blocking(move || {
        let writer = ChannelWriter {
            tx,
            buf: Vec::with_capacity(CHUNK),
        };
        if let Err(e) = app.write_export_zip(&plan, Box::new(writer)) {
            // 客户端断开（写不进响应体）是正常的结束，不作为错误记录
            let disconnected = matches!(&e, descrit_app::AppError::Io(err) if err.kind() == io::ErrorKind::BrokenPipe);
            if disconnected {
                tracing::debug!("zip download stopped: the client went away");
            } else {
                tracing::warn!(error = %e, "zip download stopped");
            }
            let _ = errors.blocking_send(Err(io::Error::other(e.to_string())));
        }
    });
    let mut res = Body::new(ZipBody(rx)).into_response();
    let headers = res.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    Ok(res)
}
