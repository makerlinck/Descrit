//! HTTP / WebSocket 传输层：路由、鉴权、请求与响应结构。写经过 `descrit-app` 的用例，读经过 `descrit-query`。

mod annotate;
mod assets;
mod auth;
mod baselines;
mod collections;
mod error;
mod events;
mod extract;
mod imports;
mod jobs;
mod media;
mod system;
mod terms;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn_with_state;
use axum::routing::{any, delete, get, patch, post};
use descrit_app::{App, Event};
use descrit_query::Queries;
use tokio::sync::broadcast;
use tower_http::services::{ServeDir, ServeFile};

pub use auth::{SESSION_COOKIE, random_token};
pub use error::{ApiError, ApiResult};

/// 传输层配置。
#[derive(Clone, Debug)]
pub struct ApiConfig {
    pub version: String,
    /// 数据目录的绝对路径（`Meta.library_path`）
    pub library_path: String,
    /// 访问 token
    pub token: String,
    /// 除 loopback 名称以外允许的 Host
    pub allowed_hosts: Vec<String>,
    /// 前端构建产物目录；提供时托管单页应用
    pub web_dir: Option<PathBuf>,
    /// 单次 files 请求中文件字节数的上限（`Meta.limits.max_upload_batch_bytes`）
    pub max_upload_batch_bytes: u64,
    /// 会话空闲多久后失效（`session_idle_minutes`）
    pub session_idle: Duration,
    /// 多久检查一次 WebSocket 连接的会话是否已过期（契约：失效后 60 秒内关闭）
    pub session_sweep: Duration,
}

/// 默认的会话空闲期限：12 小时。
pub const DEFAULT_SESSION_IDLE: Duration = Duration::from_secs(720 * 60);
/// 默认的会话过期检查间隔。
pub const DEFAULT_SESSION_SWEEP: Duration = Duration::from_secs(60);

/// 单次 files 请求在文件字节数之外允许的 multipart 开销（边界、各部分的头）。
const MULTIPART_OVERHEAD: u64 = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct ApiState {
    app: Arc<App>,
    queries: Arc<Queries>,
    events: broadcast::Sender<Event>,
    config: Arc<ApiConfig>,
    sessions: auth::Sessions,
    hosts: auth::HostAllowList,
}

impl ApiState {
    pub fn new(
        app: Arc<App>,
        queries: Arc<Queries>,
        events: broadcast::Sender<Event>,
        config: ApiConfig,
    ) -> Self {
        let hosts = auth::HostAllowList::new(&config.allowed_hosts);
        let sessions = auth::Sessions::new(config.session_idle);
        Self {
            app,
            queries,
            events,
            config: Arc::new(config),
            sessions,
            hosts,
        }
    }
}

/// 在阻塞线程中执行同步的用例或查询。
async fn blocking<T, F>(f: F) -> ApiResult<T>
where
    F: FnOnce() -> ApiResult<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

async fn not_found() -> ApiError {
    ApiError::not_found("no such route")
}

pub fn router(state: ApiState) -> Router {
    let upload_limit = usize::try_from(state.config.max_upload_batch_bytes + MULTIPART_OVERHEAD)
        .unwrap_or(usize::MAX);

    let public = Router::new()
        .route("/api/health", get(system::health))
        .route(
            "/api/session",
            post(system::create_session).delete(system::delete_session),
        );

    let protected = Router::new()
        .route("/api/meta", get(system::meta))
        .route("/api/library/stats", get(assets::stats))
        .route("/api/assets/query", post(assets::query))
        .route("/api/assets/trash", post(assets::trash))
        .route("/api/assets/restore", post(assets::restore))
        .route(
            "/api/assets/{asset_id}",
            get(assets::get_one).patch(assets::patch_one),
        )
        .route("/api/trash/empty", post(assets::empty_trash))
        .route(
            "/api/collections",
            get(collections::list).post(collections::create),
        )
        .route(
            "/api/collections/{collection_id}",
            patch(collections::update).delete(collections::remove),
        )
        .route(
            "/api/collections/{collection_id}/members/add",
            post(collections::add_members),
        )
        .route(
            "/api/collections/{collection_id}/members/remove",
            post(collections::remove_members),
        )
        .route("/api/imports/roots", get(imports::roots))
        .route("/api/imports/paths", post(imports::import_paths))
        .route("/api/imports/uploads", post(imports::create_upload))
        .route(
            "/api/imports/uploads/{session_id}/files",
            post(imports::upload_files).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route(
            "/api/imports/uploads/{session_id}/finish",
            post(imports::finish_upload),
        )
        .route("/api/jobs", get(jobs::list))
        .route("/api/jobs/finished", delete(jobs::clear_finished))
        .route(
            "/api/jobs/{job_id}",
            get(jobs::get_one).delete(jobs::remove),
        )
        .route("/api/jobs/{job_id}/items", get(jobs::items))
        .route("/api/jobs/{job_id}/cancel", post(jobs::cancel))
        .route("/api/jobs/{job_id}/retry", post(jobs::retry))
        .route("/api/terms", get(terms::list).post(terms::create))
        .route("/api/terms/resolve", post(terms::resolve))
        .route(
            "/api/terms/{term_id}",
            get(terms::get_one).patch(terms::patch_one),
        )
        .route(
            "/api/assets/{asset_id}/baseline",
            get(baselines::get_baseline).post(baselines::commit),
        )
        .route(
            "/api/assets/{asset_id}/baseline/revisions",
            get(baselines::revisions),
        )
        .route(
            "/api/assets/{asset_id}/baseline/revisions/{revision}",
            get(baselines::revision_detail),
        )
        .route("/api/nl/language", post(baselines::nl))
        .route(
            "/api/assets/{asset_id}/proposals",
            get(baselines::proposals),
        )
        .route(
            "/api/proposals/{proposal_id}/reject",
            post(baselines::reject),
        )
        .route("/api/annotators", get(annotate::annotators))
        .route("/api/annotate", post(annotate::annotate))
        .route("/api/models", get(annotate::models))
        .route("/api/models/rescan", post(annotate::rescan))
        .route("/api/models/{model_id}/test", post(annotate::test_model))
        .route(
            "/api/settings",
            get(annotate::get_settings).patch(annotate::patch_settings),
        )
        .route("/api/events", get(events::subscribe))
        .route("/media/thumbs/{asset_id}", get(media::thumbnail))
        .route("/media/originals/{asset_id}", get(media::original))
        .route_layer(from_fn_with_state(state.clone(), auth::require_auth));

    let mut app = public
        .merge(protected)
        .route("/api", any(not_found))
        .route("/api/{*rest}", any(not_found))
        .route("/media/{*rest}", any(not_found));
    app = match &state.config.web_dir {
        // 单页应用：非 /api、/media 路径找不到文件时回落到 index.html
        Some(dir) => app
            .fallback_service(ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")))),
        None => app.fallback(not_found),
    };
    // 外层先执行：Host 校验 → 写请求来源校验 → 路由（受保护的路由再鉴权）
    app.layer(from_fn_with_state(
        state.hosts.clone(),
        auth::check_write_origin,
    ))
    .layer(from_fn_with_state(state.hosts.clone(), auth::check_host))
    .layer(axum::middleware::from_fn(error::json_errors))
    .with_state(state)
}
