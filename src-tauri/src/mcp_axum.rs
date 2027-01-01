//! P2-4 axum 适配层（保底，`#[cfg(feature="mcp-axum")]`）：把 mcp_core 的 HttpReply
//! 转成 axum Response，路由/请求体限位/优雅关闭与原 mcp.rs 逐字节等价。
//! feature gate 翻转即秒级回滚到本适配器（默认即本适配器，闸门未通过前不启用 hyper）。

use crate::app_state::AppState;
use crate::mcp::McpServerState;
use crate::mcp_core::{
    artifacts_core, enforce_guard, health_core, mcp_delete_core, mcp_post_core, HttpReply,
    McpHeaders, MAX_JSON_BODY,
};
use axum::extract::{DefaultBodyLimit, Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_util::io::ReaderStream;

/// 构建 axum Router（供 start_service 使用）。
pub(crate) fn build_router(server_state: McpServerState) -> Router {
    Router::new()
        .route("/mcp", post(mcp_post).delete(mcp_delete))
        .route("/health", get(mcp_health))
        .route("/artifacts/*rest", get(artifacts_get))
        .with_state(server_state)
        .layer(DefaultBodyLimit::max(MAX_JSON_BODY))
}

/// 启动 axum 服务（绑 listener，graceful_shutdown 由 rx 触发，释放端口）。
pub(crate) async fn serve(
    listener: TcpListener,
    router: Router,
    cleanup: AppState,
    rx: oneshot::Receiver<()>,
    generation: u64,
) {
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = rx.await;
        })
        .await
        .ok();
    if let Ok(mut mcp) = cleanup.mcp.write() {
        // 热切换后旧 serve 可能晚于新服务完成清理；仅当仍是当前代际才复位，
        // 否则会把 running 置 false 并丢弃新服务的 shutdown_tx（触发新服务退出）。
        mcp.clear_running_if_generation(generation);
    }
}

fn from_headers(headers: &HeaderMap) -> McpHeaders {
    McpHeaders {
        host: headers.get("host").and_then(|v| v.to_str().ok()).unwrap_or("").to_string(),
        origin: headers.get("origin").and_then(|v| v.to_str().ok()).unwrap_or("").to_string(),
        authorization: headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string(),
        range: headers.get("range").and_then(|v| v.to_str().ok()).unwrap_or("").to_string(),
    }
}

/// HttpReply -> axum Response（含自定义头如 WWW-Authenticate、MIME；文件响应流式输出）。
async fn to_response(reply: HttpReply) -> Response {
    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::OK);
    let mut resp = if let Some(spec) = reply.file {
        match tokio::fs::File::open(&spec.path).await {
            Ok(mut file) => {
                if spec.offset > 0 {
                    if file.seek(std::io::SeekFrom::Start(spec.offset)).await.is_err() {
                        return (StatusCode::NOT_FOUND, "artifact not found").into_response();
                    }
                }
                let limited = file.take(spec.len);
                axum::body::Body::from_stream(ReaderStream::with_capacity(limited, 64 * 1024))
                    .into_response()
            }
            Err(_) => return (StatusCode::NOT_FOUND, "artifact not found").into_response(),
        }
    } else {
        reply.body.into_response()
    };
    *resp.status_mut() = status;
    for (name, value) in reply.headers {
        if let (Ok(n), Ok(v)) = (
            axum::http::HeaderName::from_bytes(name.as_bytes()),
            axum::http::HeaderValue::from_str(&value),
        ) {
            resp.headers_mut().insert(n, v);
        }
    }
    resp
}

async fn mcp_health() -> Response {
    to_response(health_core()).await
}

async fn mcp_post(State(st): State<McpServerState>, req: axum::extract::Request) -> Response {
    let (parts, body) = req.into_parts();
    let headers = from_headers(&parts.headers);
    // 先鉴权再读请求体，避免未鉴权大请求占用内存。
    if let Some(denied) = enforce_guard(&st.app, st.port, &headers) {
        return to_response(denied).await;
    }
    let body = match axum::body::to_bytes(body, MAX_JSON_BODY).await {
        Ok(b) => b,
        Err(_) => {
            return to_response(HttpReply::json(
                413,
                &serde_json::json!({"detail": "Request body too large"}),
            ))
            .await;
        }
    };
    to_response(mcp_post_core(&st.app, st.port, &headers, &body).await).await
}

async fn mcp_delete(State(st): State<McpServerState>, headers: HeaderMap) -> Response {
    to_response(mcp_delete_core(&st.app, st.port, &from_headers(&headers))).await
}

async fn artifacts_get(
    State(st): State<McpServerState>,
    headers: HeaderMap,
    AxumPath(rest): AxumPath<String>,
) -> Response {
    to_response(artifacts_core(&st.app, st.port, &from_headers(&headers), &rest).await).await
}
