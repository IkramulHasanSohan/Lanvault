use crate::discovery::current_platform;
use crate::vfs::{FileEntry, VfsError, VirtualFs};
use crate::ServerState;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Multipart, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_util::io::ReaderStream;
use tower_http::cors::CorsLayer;

const WEBUI_HTML: &str = include_str!("webui.html");

#[derive(Debug, Serialize, Deserialize)]
pub struct ServerInfo {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub version: String,
    pub primary_ip: String,
    pub lan_ips: Vec<String>,
    pub ftp_port: u16,
    pub http_port: u16,
    pub auth_required: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ListResponse {
    pub path: String,
    pub can_read: bool,
    pub can_write: bool,
    pub entries: Vec<FileEntry>,
}

#[derive(Debug, Deserialize)]
struct PathQuery {
    path: Option<String>,
    inline: Option<u8>,
}

#[derive(Debug, Deserialize)]
struct PathPayload {
    path: String,
}

#[derive(Debug, Deserialize)]
struct RenamePayload {
    from: String,
    to: String,
}

pub async fn run_http_server(
    state: Arc<ServerState>,
    port: u16,
    mut shutdown_rx: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let app = Router::new()
        .route("/", get(serve_ui))
        .route("/api/info", get(api_info))
        .route("/api/list", get(api_list))
        .route("/api/download", get(api_download))
        .route("/api/upload", post(api_upload))
        .route("/api/mkdir", post(api_mkdir))
        .route("/api/rename", post(api_rename))
        .route("/api/delete", post(api_delete))
        // Allow large file uploads (up to 4 GiB streamed to disk)
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024 * 1024))
        .layer(CorsLayer::permissive())
        .with_state(Arc::clone(&state));

    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = TcpListener::bind(addr).await?;
    state.log(format!("HTTP WebUI server listening on 0.0.0.0:{}", port));

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.wait_for(|v| *v).await;
        })
        .await?;

    state.log("HTTP WebUI server stopped".to_string());
    Ok(())
}

fn check_auth(state: &ServerState, headers: &HeaderMap) -> Result<(), Response> {
    let cfg = state.config();
    if !cfg.auth.requires_auth() {
        return Ok(());
    }
    if let Some(auth_val) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(b64) = auth_val.strip_prefix("Basic ") {
            if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) {
                if let Ok(pair) = String::from_utf8(decoded) {
                    if let Some((u, p)) = pair.split_once(':') {
                        if cfg.auth.verify(u, p) {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }
    Err((
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Basic realm=\"Lanvault\"")],
        "Authentication required",
    )
        .into_response())
}

fn map_vfs_err(err: VfsError) -> Response {
    let status = match &err {
        VfsError::PermissionDenied(_) => StatusCode::FORBIDDEN,
        VfsError::NotFound(_) => StatusCode::NOT_FOUND,
        VfsError::AlreadyExists(_) => StatusCode::CONFLICT,
        VfsError::InvalidPath(_) => StatusCode::BAD_REQUEST,
        VfsError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, err.to_string()).into_response()
}

async fn serve_ui() -> Html<&'static str> {
    Html(WEBUI_HTML)
}

async fn api_info(State(state): State<Arc<ServerState>>) -> Json<ServerInfo> {
    let cfg = state.config();
    let ips: Vec<String> = crate::net::detect_lan_ips()
        .into_iter()
        .map(|ip| ip.to_string())
        .collect();
    let primary_ip = ips.first().cloned().unwrap_or_else(|| "127.0.0.1".to_string());
    Json(ServerInfo {
        device_id: cfg.device_id,
        device_name: cfg.device_name,
        platform: current_platform().to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        primary_ip,
        lan_ips: ips,
        ftp_port: cfg.ftp_port,
        http_port: cfg.http_port,
        auth_required: cfg.auth.requires_auth(),
    })
}

async fn api_list(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Query(q): Query<PathQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers) {
        return resp;
    }
    let path = VirtualFs::normalize_virtual_path("/", q.path.as_deref().unwrap_or("/"));
    let vfs = state.vfs();
    match vfs.list_dir(&path) {
        Ok((entries, can_read, can_write)) => Json(ListResponse {
            path,
            can_read,
            can_write,
            entries,
        })
        .into_response(),
        Err(e) => map_vfs_err(e),
    }
}

async fn api_download(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Query(q): Query<PathQuery>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers) {
        return resp;
    }
    let vpath = q.path.unwrap_or_default();
    let vfs = state.vfs();
    let real_path = match vfs.resolve_for_read(&vpath) {
        Ok(p) => p,
        Err(e) => return map_vfs_err(e),
    };

    let file = match tokio::fs::File::open(&real_path).await {
        Ok(f) => f,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let file_name = real_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "download".to_string());
    let mime = mime_guess::from_path(&real_path)
        .first_or_octet_stream()
        .essence_str()
        .to_string();
    let disp_type = if q.inline.unwrap_or(0) == 1 {
        "inline"
    } else {
        "attachment"
    };
    let disp = format!(
        "{}; filename=\"{}\"",
        disp_type,
        file_name.replace('"', "_")
    );

    let stream = ReaderStream::new(file);
    let body = Body::from_stream(stream);
    state.log(format!("HTTP download: {}", vpath));

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_DISPOSITION, disp)
        .body(body)
        .unwrap_or_else(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())
}

async fn api_upload(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Query(q): Query<PathQuery>,
    mut multipart: Multipart,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers) {
        return resp;
    }
    let dir_vpath = VirtualFs::normalize_virtual_path("/", q.path.as_deref().unwrap_or("/"));
    let vfs = state.vfs();

    let mut uploaded_count = 0usize;
    while let Ok(Some(mut field)) = multipart.next_field().await {
        let Some(raw_filename) = field.file_name().map(|s| s.to_string()) else {
            continue;
        };
        let safe_name = std::path::Path::new(&raw_filename)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "upload.bin".to_string());
        let target_vpath = if dir_vpath == "/" {
            format!("/{}", safe_name)
        } else {
            format!("{}/{}", dir_vpath.trim_end_matches('/'), safe_name)
        };

        let real_path = match vfs.resolve_for_write(&target_vpath) {
            Ok(p) => p,
            Err(e) => return map_vfs_err(e),
        };

        let mut file = match tokio::fs::File::create(&real_path).await {
            Ok(f) => f,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        };

        let mut total_bytes: u64 = 0;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    if let Err(e) = file.write_all(&chunk).await {
                        return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
                    }
                    total_bytes += chunk.len() as u64;
                }
                Ok(None) => break,
                Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
            }
        }
        let _ = file.flush().await;
        uploaded_count += 1;
        state.log(format!("HTTP upload: {} ({} bytes)", target_vpath, total_bytes));
    }

    Json(serde_json::json!({ "uploaded": uploaded_count })).into_response()
}

async fn api_mkdir(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Json(payload): Json<PathPayload>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers) {
        return resp;
    }
    let vfs = state.vfs();
    match vfs.create_dir(&payload.path) {
        Ok(()) => {
            state.log(format!("HTTP mkdir: {}", payload.path));
            StatusCode::OK.into_response()
        }
        Err(e) => map_vfs_err(e),
    }
}

async fn api_rename(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Json(payload): Json<RenamePayload>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers) {
        return resp;
    }
    let vfs = state.vfs();
    match vfs.rename(&payload.from, &payload.to) {
        Ok(()) => {
            state.log(format!("HTTP rename: {} -> {}", payload.from, payload.to));
            StatusCode::OK.into_response()
        }
        Err(e) => map_vfs_err(e),
    }
}

async fn api_delete(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    Json(payload): Json<PathPayload>,
) -> Response {
    if let Err(resp) = check_auth(&state, &headers) {
        return resp;
    }
    let vfs = state.vfs();
    match vfs.delete(&payload.path) {
        Ok(()) => {
            state.log(format!("HTTP delete: {}", payload.path));
            StatusCode::OK.into_response()
        }
        Err(e) => map_vfs_err(e),
    }
}
