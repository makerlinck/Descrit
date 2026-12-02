//! HTTP / WebSocket 传输层：路由、鉴权、请求与响应结构。写经过 `descrit-app` 的用例，读经过 `descrit-query`。

mod annotate;
mod assets;
mod auth;
mod baselines;
mod builds;
mod calls;
mod collections;
mod datasets;
mod entities;
mod error;
mod events;
mod exports;
mod extract;
mod imports;
mod issues;
mod jobs;
mod media;
mod profiles;
mod prompts;
mod providers;
mod references;
mod review_batches;
mod system;
mod terms;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn_with_state;
use axum::routing::{any, delete, get, patch, post, put};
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
    let reference_limit =
        usize::try_from(descrit_domain::REFERENCE_FILE_MAX_BYTES + references::IMPORT_OVERHEAD)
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
        .route(
            "/api/jobs/{job_id}/items/{item_key}/calls",
            get(calls::job_item),
        )
        .route("/api/jobs/{job_id}/cancel", post(jobs::cancel))
        .route("/api/jobs/{job_id}/retry", post(jobs::retry))
        .route("/api/terms", get(terms::list).post(terms::create))
        .route("/api/terms/resolve", post(terms::resolve))
        .route("/api/equivalences", post(terms::add_equivalence))
        .route("/api/equivalences/remove", post(terms::remove_equivalence))
        .route("/api/equivalences/{group_id}", get(terms::get_equivalence))
        .route(
            "/api/equivalences/{group_id}/unify/preview",
            post(terms::preview_unify),
        )
        .route("/api/equivalences/{group_id}/unify", post(terms::unify))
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
        .route("/api/models/catalog/{item_id}/fetch", post(annotate::fetch))
        .route("/api/models/{model_id}/test", post(annotate::test_model))
        .route(
            "/api/settings",
            get(annotate::get_settings).patch(annotate::patch_settings),
        )
        .route("/api/llm/providers", get(providers::list_llm))
        .route(
            "/api/llm/providers/models",
            post(providers::list_models)
                .put(providers::put_reserved)
                .delete(providers::delete_reserved),
        )
        .route(
            "/api/llm/providers/test",
            post(providers::test_llm)
                .put(providers::put_reserved)
                .delete(providers::delete_reserved),
        )
        .route(
            "/api/llm/providers/{name}",
            put(providers::put_llm).delete(providers::delete_llm),
        )
        .route("/api/region/providers", get(providers::list_region))
        .route(
            "/api/region/providers/test",
            post(providers::test_region)
                .put(providers::put_reserved)
                .delete(providers::delete_reserved),
        )
        .route(
            "/api/region/providers/{name}",
            put(providers::put_region).delete(providers::delete_region),
        )
        .route(
            "/api/prompts/purposes",
            get(prompts::purposes)
                .patch(prompts::not_a_preset)
                .delete(prompts::not_a_preset),
        )
        .route("/api/prompts", get(prompts::list).post(prompts::create))
        .route(
            "/api/prompts/{preset_id}",
            get(prompts::get_one)
                .patch(prompts::patch_one)
                .delete(prompts::delete_one),
        )
        .route(
            "/api/prompts/{preset_id}/versions",
            post(prompts::save_version),
        )
        .route("/api/assets/{asset_id}/calls", get(calls::asset))
        .route("/api/calls/{call_id}", get(calls::get_one))
        .route("/api/calls/{call_id}/images/{index}", get(calls::image))
        .route("/api/credentials", get(providers::list_credentials))
        .route(
            "/api/credentials/{name}",
            put(providers::put_credential).delete(providers::delete_credential),
        )
        .route(
            "/api/reference-vocabularies",
            get(references::list)
                .post(references::import)
                .layer(DefaultBodyLimit::max(reference_limit)),
        )
        .route("/api/reference-vocabularies/order", post(references::order))
        .route(
            "/api/reference-vocabularies/{vocabulary_id}",
            get(references::get_one)
                .patch(references::patch_one)
                .delete(references::delete_one),
        )
        .route("/api/reference-terms", get(references::terms))
        .route("/api/entities", get(entities::list).post(entities::create))
        .route(
            "/api/entities/{entity_id}",
            get(entities::get_one)
                .patch(entities::patch_one)
                .delete(entities::delete_one),
        )
        .route(
            "/api/review-batches",
            get(review_batches::list).post(review_batches::create),
        )
        .route("/api/review-batches/preview", post(review_batches::preview))
        .route(
            "/api/review-batches/{batch_id}",
            get(review_batches::get_one),
        )
        .route(
            "/api/review-batches/{batch_id}/members",
            get(review_batches::members),
        )
        .route(
            "/api/review-batches/{batch_id}/decide",
            post(review_batches::decide),
        )
        .route(
            "/api/review-batches/{batch_id}/cancel",
            post(review_batches::cancel),
        )
        .route(
            "/api/review-batches/{batch_id}/revoke",
            post(review_batches::revoke),
        )
        .route("/api/issues", get(issues::list))
        .route("/api/issues/stats", get(issues::stats))
        .route("/api/issues/dismiss", post(issues::dismiss))
        .route("/api/issues/resolve", post(issues::resolve))
        .route("/api/issues/reopen", post(issues::reopen))
        .route("/api/profiles", get(profiles::list).post(profiles::create))
        .route("/api/profiles/presets", get(profiles::presets))
        .route(
            "/api/profiles/{profile_id}",
            get(profiles::get_one)
                .patch(profiles::patch_one)
                .delete(profiles::delete_one),
        )
        .route(
            "/api/profiles/{profile_id}/versions",
            get(profiles::versions).post(profiles::save_version),
        )
        .route(
            "/api/profiles/{profile_id}/versions/{version}",
            get(profiles::version),
        )
        .route("/api/datasets", get(datasets::list).post(datasets::create))
        .route(
            "/api/datasets/{dataset_id}",
            get(datasets::get_one)
                .patch(datasets::patch_one)
                .delete(datasets::delete_one),
        )
        .route(
            "/api/datasets/{dataset_id}/members/add",
            post(datasets::add_members),
        )
        .route(
            "/api/datasets/{dataset_id}/members/remove",
            post(datasets::remove_members),
        )
        .route("/api/datasets/{dataset_id}/funnel", get(datasets::funnel))
        .route(
            "/api/datasets/{dataset_id}/targets",
            post(datasets::create_target),
        )
        .route(
            "/api/targets/{target_id}",
            patch(datasets::patch_target).delete(datasets::delete_target),
        )
        .route(
            "/api/datasets/{dataset_id}/preview",
            post(datasets::preview),
        )
        .route(
            "/api/datasets/{dataset_id}/builds",
            get(builds::list).post(builds::create),
        )
        .route(
            "/api/builds/{build_id}",
            get(builds::get_one)
                .patch(builds::patch_one)
                .delete(builds::delete_one),
        )
        .route("/api/builds/{build_id}/runs", post(builds::create_run))
        .route("/api/runs/{run_id}/outputs", get(builds::outputs))
        .route("/api/runs/{run_id}/outputs/{asset_id}", get(builds::output))
        .route("/api/builds/{build_id}/compare", get(builds::compare))
        .route(
            "/api/builds/{build_id}/compare/members",
            get(builds::compare_members),
        )
        .route("/api/runs/{run_id}/compare", get(builds::compare_runs))
        .route("/api/targets/{target_id}/patches", get(builds::patches))
        .route(
            "/api/targets/{target_id}/patches/{asset_id}",
            put(builds::put_patch).delete(builds::delete_patch),
        )
        .route(
            "/api/targets/{target_id}/patches/{asset_id}/rebase",
            post(builds::rebase_patch),
        )
        .route("/api/exports/roots", get(exports::roots))
        .route("/api/runs/{run_id}/exports", post(exports::create))
        .route("/api/runs/{run_id}/export.zip", get(exports::download_zip))
        .route("/api/exports", get(exports::list))
        .route("/api/exports/{export_id}", get(exports::get_one))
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
