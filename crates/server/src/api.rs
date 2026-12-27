use crate::joblog::{self, LogEvent};
use crate::nix;
use crate::service::BuildService;
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, Method, StatusCode},
    response::{sse::Event, IntoResponse, Sse},
    routing::{get, post},
    Json, Router,
};
use futures::StreamExt;
use nix_local_cache_common::{BuildRequest, BuildTarget, JobStatus, PaginatedJobs};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::convert::Infallible;
use std::fs;
use std::sync::Arc;
use std::time::Duration;
use tower_http::cors::{Any, CorsLayer};
use uuid::Uuid;

pub struct AppState {
    pub service: Arc<BuildService>,
}

pub fn app(state: Arc<AppState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::POST])
        .allow_headers(Any);

    Router::new()
        .route("/health", get(health))
        .route("/build", post(trigger_build))
        .route("/flake/hosts", get(get_flake_hosts))
        .route("/jobs", get(list_jobs))
        .route("/jobs/:id", get(get_job_status))
        .route("/jobs/:id/cancel", post(cancel_job))
        .route("/jobs/:id/restart", post(restart_job))
        .route("/jobs/:id/logs", get(stream_job_logs))
        .route("/jobs/:id/logs/range", get(get_job_logs_range))
        .route("/gc/plan", get(gc_plan))
        .route("/logs", get(list_logs))
        .route("/logs/:name", get(get_log))
        .layer(cors)
        .with_state(state)
}

async fn health() -> impl IntoResponse {
    Json(json!({ "status": "ok" }))
}

#[derive(Deserialize)]
struct GetHostsQuery {
    flake_url: Option<String>,
    branch: Option<String>,
    target_type: Option<BuildTarget>,
}

async fn get_flake_hosts(
    State(state): State<Arc<AppState>>,
    Query(query): Query<GetHostsQuery>,
) -> impl IntoResponse {
    let flake_ref = nix::resolve_flake_ref(
        query.flake_url,
        query.branch,
        &state.service.settings.flake_path,
    );

    let target_type = query.target_type.unwrap_or(BuildTarget::Nixos);

    match state.service.get_hosts(&flake_ref, &target_type).await {
        Ok(hosts) => Json::<Vec<String>>(hosts).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct PaginationQuery {
    #[serde(default = "default_page")]
    page: usize,
    #[serde(default = "default_page_size")]
    page_size: usize,
}

fn default_page() -> usize {
    1
}
fn default_page_size() -> usize {
    10
}

async fn list_jobs(
    State(state): State<Arc<AppState>>,
    Query(query): Query<PaginationQuery>,
) -> impl IntoResponse {
    let page = if query.page < 1 { 1 } else { query.page };
    let page_size = match query.page_size {
        10 | 25 | 50 => query.page_size,
        _ => 10,
    };

    let limit = page_size as i64;
    let offset = ((page - 1) * page_size) as i64;

    match state.service.get_jobs(limit, offset).await {
        Ok((jobs, total)) => {
            let total_pages = (total as f64 / page_size as f64).ceil() as usize;
            Json(PaginatedJobs {
                jobs,
                total,
                page,
                page_size,
                total_pages,
            })
            .into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn trigger_build(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<BuildRequest>,
) -> impl IntoResponse {
    match state.service.submit_build(payload).await {
        Ok(id) => {
            metrics::counter!("build_requests_total").increment(1);
            (StatusCode::ACCEPTED, Json(json!({ "job_id": id }))).into_response()
        }
        Err(e) => {
            tracing::error!("Failed to submit build: {}", e);
            (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
        }
    }
}

async fn get_job_status(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> impl IntoResponse {
    if let Some(job) = state.service.jobs.get(&id) {
        Json(job.clone()).into_response()
    } else {
        (StatusCode::NOT_FOUND, "Job not found").into_response()
    }
}

async fn cancel_job(State(state): State<Arc<AppState>>, Path(id): Path<Uuid>) -> impl IntoResponse {
    match state.service.cancel_job(id).await {
        Ok(_) => (StatusCode::OK, "Job cancelled").into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

async fn restart_job(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
) -> impl IntoResponse {
    match state.service.restart_job(id).await {
        Ok(_) => (StatusCode::OK, "Job restarted").into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct LogRangeQuery {
    #[serde(default)]
    from_line: usize,
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default)]
    tail: bool,
}

fn default_limit() -> usize {
    200
}

#[derive(Debug, Serialize)]
struct LogRangeResponse {
    lines: Vec<String>,
    total_lines: usize,
    from_line: usize,
    returned_lines: usize,
    /// Pass this as `from` to the log stream to continue after these lines.
    end_offset: u64,
}

async fn get_job_logs_range(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(params): Query<LogRangeQuery>,
) -> impl IntoResponse {
    let job = match state.service.jobs.get(&id) {
        Some(j) => j.clone(),
        None => return (StatusCode::NOT_FOUND, "Job not found").into_response(),
    };

    let log_path = std::path::Path::new(&state.service.settings.log_dir).join(&job.log_path);

    // Limit to max 500 lines per request
    let limit = params.limit.min(500);
    // A log that cannot be read is shown as empty.
    let range =
        joblog::read_range(&log_path, params.from_line, limit, params.tail).unwrap_or_default();

    Json(LogRangeResponse {
        returned_lines: range.lines.len(),
        lines: range.lines,
        total_lines: range.total_lines,
        from_line: range.from_line,
        end_offset: range.end_offset,
    })
    .into_response()
}

#[derive(Debug, Deserialize)]
struct LogStreamQuery {
    from: Option<u64>,
}

/// Streams new log output as server-sent events. An event's id is the log
/// offset after it, so a browser that reconnects continues where it was.
/// A `done` event ends the stream.
async fn stream_job_logs(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    Query(params): Query<LogStreamQuery>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let job = match state.service.jobs.get(&id) {
        Some(j) => j.clone(),
        None => return (StatusCode::NOT_FOUND, "Job not found").into_response(),
    };

    let log_path = std::path::Path::new(&state.service.settings.log_dir).join(&job.log_path);

    // On a reconnect the URL still has the first `from`, so the header goes first.
    let from = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok()?.parse().ok())
        .or(params.from);

    let is_finished = move || {
        state.service.jobs.get(&id).is_none_or(|job| {
            matches!(job.status, JobStatus::Completed | JobStatus::Failed)
        })
    };
    let stream = joblog::follow(log_path, from, Duration::from_secs(1), is_finished).map(|event| {
        Ok::<_, Infallible>(match event {
            LogEvent::Lines { text, offset } => Event::default().id(offset.to_string()).data(text),
            LogEvent::Done => Event::default().event("done").data("done"),
        })
    });

    Sse::new(stream)
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}

#[derive(Deserialize)]
struct GcPlanQuery {
    days: Option<u32>,
}

/// Reports what the cache garbage collector would delete. Deletes nothing.
async fn gc_plan(
    State(state): State<Arc<AppState>>,
    Query(query): Query<GcPlanQuery>,
) -> impl IntoResponse {
    let Some(days) = query.days.or(state.service.settings.gc_retention_days) else {
        return (
            StatusCode::BAD_REQUEST,
            "gc_retention_days is not configured; pass ?days=N",
        )
            .into_response();
    };
    match state.service.gc(days, None).await {
        Ok(report) => Json(report).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{:#}", e)).into_response(),
    }
}

async fn list_logs(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let log_dir = &state.service.settings.log_dir;
    match fs::read_dir(log_dir) {
        Ok(entries) => {
            let files: Vec<String> = entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            Json(files).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn get_log(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
) -> impl IntoResponse {
    let log_path = std::path::Path::new(&state.service.settings.log_dir).join(&name);

    // Security check: prevent traversal
    if name.contains("..") || name.contains('/') || name.contains('\\') {
        return (StatusCode::BAD_REQUEST, "Invalid filename").into_response();
    }

    match fs::read_to_string(log_path) {
        Ok(content) => content.into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Log not found").into_response(),
    }
}

impl AppState {
    pub fn new(service: Arc<BuildService>) -> Self {
        Self { service }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use chrono::Local;
    use nix_local_cache_common::Job;
    use tempfile::TempDir;
    use tower::Service;

    /// The API with one finished job that has this log.
    async fn app_with_log(log: &str) -> (TempDir, Router, Uuid) {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        fs::write(path("job.log"), log).unwrap();
        let settings = Settings {
            flake_path: String::new(),
            cache_dir: path("cache"),
            log_dir: path(""),
            port: 0,
            hosts: None,
            worker_threads: 1,
            retry_count: 1,
            retry_delay_secs: 0,
            arch_cores: Default::default(),
            secret_key_file: None,
            sqlite_db_path: path("jobs.sqlite"),
            builders: None,
            manifest_dir: path("manifests"),
            gc_retention_days: None,
        };
        let (service, _) = BuildService::new(settings, Arc::new(nix::NixOps))
            .await
            .unwrap();
        let id = Uuid::new_v4();
        service.jobs.insert(
            id,
            Job {
                id,
                hosts: vec![],
                status: JobStatus::Failed,
                status_message: None,
                created_at: Local::now(),
                started_at: None,
                finished_at: None,
                log_path: "job.log".into(),
                flake_ref: String::new(),
                target_type: BuildTarget::Nixos,
                timeout_seconds: 1,
                results: None,
                current_host: None,
            },
        );
        (dir, app(Arc::new(AppState::new(Arc::new(service)))), id)
    }

    async fn get_body(app: &mut Router, uri: String, last_event_id: Option<&str>) -> String {
        let mut request = Request::get(uri);
        if let Some(id) = last_event_id {
            request = request.header("Last-Event-ID", id);
        }
        let request = request.body(Body::empty()).unwrap();
        let response = Service::call(app, request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(body.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn log_stream_continues_after_the_loaded_lines() {
        let (dir, mut app, id) = app_with_log("one\ntwo\n").await;
        let range = get_body(&mut app, format!("/jobs/{id}/logs/range?tail=true"), None).await;
        let range: serde_json::Value = serde_json::from_str(&range).unwrap();
        assert_eq!(range["lines"], json!(["one", "two"]));
        assert_eq!(range["end_offset"], 8);

        fs::write(dir.path().join("job.log"), "one\ntwo\n10%\r20%\nlast\n").unwrap();
        let end = "event: done\ndata: done\n\n";
        assert_eq!(
            get_body(&mut app, format!("/jobs/{id}/logs?from=8"), None).await,
            format!("id: 21\ndata: 10%\ndata: 20%\ndata: last\n\n{end}")
        );
        // A reconnect repeats the URL and adds the last id.
        assert_eq!(
            get_body(&mut app, format!("/jobs/{id}/logs?from=8"), Some("16")).await,
            format!("id: 21\ndata: last\n\n{end}")
        );
    }
}
