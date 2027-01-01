//! P2-4 hyper 1.x 适配层：极简 http1 路由，把 mcp_core 的 HttpReply 转成 hyper Response。
//!
//! 通过 `#[cfg(not(feature="mcp-axum"))]` 启用（feature gate 翻转即切换）。
//! 保持语义：POST/DELETE /mcp、GET /health、GET /artifacts/*、请求体 MAX_JSON_BODY 限位(413)、
//! Bearer/Host-Origin（core）、优雅关闭释放端口（watch 广播 + Connection::graceful_shutdown）。
//! 安全/性能：鉴权先于读取请求体（防未鉴权 OOM）；请求体边读边计数上限；
//! artifacts 支持 Range + 流式输出；原始路径 percent-decode。

use crate::app_state::AppState;
use crate::mcp_core::{
    artifacts_core, enforce_guard, health_core, mcp_delete_core, mcp_post_core,
    percent_decode_artifact_rest, ArtifactFile, HttpReply, McpHeaders, MAX_JSON_BODY,
};
use futures_util::TryStreamExt;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinSet;
use tokio_util::io::ReaderStream;

type HyperReply = Response<BoxBody<Bytes, std::io::Error>>;
/// 连接数上限与头读取/请求体读取超时，避免慢连接占满任务。
const MAX_CONNECTIONS: usize = 128;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
const BODY_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// 启动 hyper 服务（绑 listener，返回时端口已释放）。
pub(crate) async fn serve(
    listener: TcpListener,
    app: AppState,
    port: u16,
    mut rx: oneshot::Receiver<()>,
    cleanup: AppState,
    generation: u64,
) {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut tasks: JoinSet<()> = JoinSet::new();

    loop {
        // 回收已结束连接，保证 tasks.len() 反映在途连接数。
        while tasks.try_join_next().is_some() {}
        tokio::select! {
            _ = &mut rx => break,
            accepted = listener.accept() => {
                let (stream, _peer): (tokio::net::TcpStream, SocketAddr) = match accepted {
                    Ok(v) => v,
                    Err(_) => {
                        // 避免 accept 持续失败（如句柄耗尽）时忙等烧 CPU，同时保持对 shutdown 的响应。
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                if tasks.len() >= MAX_CONNECTIONS {
                    drop(stream);
                    continue;
                }
                let app_c = app.clone();
                let mut conn_shutdown = shutdown_rx.clone();
                tasks.spawn(async move {
                    let service = service_fn(move |req: Request<Incoming>| {
                        let app_h = app_c.clone();
                        async move { Ok::<HyperReply, Infallible>(dispatch(&app_h, port, req).await) }
                    });
                    let mut conn = http1::Builder::new()
                        // hyper 1.x 配置 header_read_timeout 时必须显式提供 Timer；
                        // 否则首次读取连接头会 panic（"timeout set, but no timer set"），任务被终止、MCP 所有请求失败。
                        .timer(TokioTimer::new())
                        .header_read_timeout(HEADER_READ_TIMEOUT)
                        .serve_connection(TokioIo::new(stream), service);
                    tokio::select! {
                        res = &mut conn => { let _ = res; }
                        _ = conn_shutdown.changed() => {
                            // hyper 1.x：Connection::graceful_shutdown(self: Pin<&mut Self>) 就地标记，继续 drive 至完成。
                            std::pin::Pin::new(&mut conn).graceful_shutdown();
                            let _ = conn.await;
                        }
                    }
                });
            }
        }
    }

    // 先释放监听 socket：避免在途连接迟滞关闭时仍占着端口，导致同端口热重启在 bind 阶段失败。
    drop(listener);
    let _ = shutdown_tx.send(true);
    // 给在途连接短暂优雅关闭窗口；超时则中止，防止慢请求体/大产物下载把停止或同端口热重启拖死
    // （旧实现无限 await tasks，而 start_service 同端口重启仅重试 bind 约 1 秒）。
    let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
    loop {
        tokio::select! {
            joined = tasks.join_next() => {
                if joined.is_none() { break; }
            }
            _ = tokio::time::sleep_until(deadline) => {
                tasks.abort_all();
                while tasks.join_next().await.is_some() {}
                break;
            }
        }
    }
    let mut mcp = cleanup.mcp.write().unwrap_or_else(|p| p.into_inner());
    // 同 axum 适配器：仅当前代际的 serve 才允许复位运行态，避免热切换清理竞态。
    mcp.clear_running_if_generation(generation);
}

/// 单请求分派：路由 + 头投影 + 调用 core + HttpReply 转换。
async fn dispatch(app: &AppState, port: u16, req: Request<Incoming>) -> HyperReply {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let headers = project_headers(req.headers());

    // GET /health（无鉴权，与原 axum 一致）。
    if method == Method::GET && path == "/health" {
        return to_hyper(health_core()).await;
    }
    // POST /mcp：鉴权先于读取 body，避免未鉴权连接耗尽内存。
    if method == Method::POST && path == "/mcp" {
        if let Some(denied) = enforce_guard(app, port, &headers) {
            return to_hyper(denied).await;
        }
        if let Some(len) = req
            .headers()
            .get(hyper::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<usize>().ok())
        {
            if len > MAX_JSON_BODY {
                return to_hyper(HttpReply::json(
                    413,
                    &serde_json::json!({"detail": "Request body too large"}),
                ))
                .await;
            }
        }
        let body = match tokio::time::timeout(BODY_READ_TIMEOUT, collect_limited(req.into_body())).await {
            Ok(Ok(b)) => b,
            Ok(Err(reply)) => return to_hyper(reply).await,
            Err(_) => {
                return to_hyper(HttpReply::json(
                    408,
                    &serde_json::json!({"detail": "Request body timeout"}),
                ))
                .await;
            }
        };
        return to_hyper(mcp_post_core(app, port, &headers, &body).await).await;
    }
    // DELETE /mcp。
    if method == Method::DELETE && path == "/mcp" {
        return to_hyper(mcp_delete_core(app, port, &headers)).await;
    }
    // GET /artifacts/{*rest}。
    if method == Method::GET && path.starts_with("/artifacts/") {
        let raw_rest = path.trim_start_matches("/artifacts/");
        let Some(rest) = percent_decode_artifact_rest(raw_rest) else {
            return to_hyper(HttpReply::json(
                400,
                &serde_json::json!({"detail": "invalid percent-encoding in artifact path"}),
            ))
            .await;
        };
        return to_hyper(artifacts_core(app, port, &headers, &rest).await).await;
    }
    to_hyper(HttpReply::json(404, &serde_json::json!({"detail": "Not Found"}))).await
}

/// 边读边计数收集请求体；超过 MAX_JSON_BODY 立即停止并返回 413。
async fn collect_limited(mut body: Incoming) -> Result<Vec<u8>, HttpReply> {
    let mut out: Vec<u8> = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = match frame {
            Ok(f) => f,
            Err(_) => {
                return Err(HttpReply::json(
                    400,
                    &serde_json::json!({"detail": "failed to read request body"}),
                ));
            }
        };
        if let Ok(chunk) = frame.into_data() {
            if out.len().saturating_add(chunk.len()) > MAX_JSON_BODY {
                return Err(HttpReply::json(
                    413,
                    &serde_json::json!({"detail": "Request body too large"}),
                ));
            }
            out.extend_from_slice(&chunk);
        }
    }
    Ok(out)
}

fn project_headers(headers: &hyper::HeaderMap) -> McpHeaders {
    let get = |name: &str| -> String {
        headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
    };
    McpHeaders {
        host: get("host"),
        origin: get("origin"),
        authorization: get("authorization"),
        range: get("range"),
    }
}

fn full_body(bytes: Vec<u8>) -> BoxBody<Bytes, std::io::Error> {
    Full::new(Bytes::from(bytes))
        .map_err(|never: Infallible| match never {})
        .boxed()
}

async fn open_artifact_stream(
    spec: ArtifactFile,
) -> std::io::Result<impl futures_util::Stream<Item = std::io::Result<Bytes>> + Send + 'static> {
    let mut file = tokio::fs::File::open(&spec.path).await?;
    if spec.offset > 0 {
        file.seek(std::io::SeekFrom::Start(spec.offset)).await?;
    }
    let limited = file.take(spec.len);
    Ok(ReaderStream::with_capacity(limited, 64 * 1024))
}

/// HttpReply -> hyper Response（字节体或 Range 文件流）。
async fn to_hyper(reply: HttpReply) -> HyperReply {
    let builder = Response::builder().status(reply.status);
    let mut builder = builder;
    for (name, value) in &reply.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let body: BoxBody<Bytes, std::io::Error> = if let Some(spec) = reply.file {
        match open_artifact_stream(spec).await {
            Ok(stream) => StreamBody::new(stream.map_ok(Frame::data)).boxed(),
            Err(_) => {
                return Response::builder()
                    .status(404)
                    .header("content-type", "application/json")
                    .body(full_body(
                        serde_json::to_vec(&serde_json::json!({"detail": "artifact not found"}))
                            .unwrap_or_default(),
                    ))
                    .unwrap_or_else(|_| {
                        Response::builder()
                            .status(500)
                            .body(full_body(Vec::new()))
                            .unwrap()
                    });
            }
        }
    } else {
        full_body(reply.body)
    };
    builder.body(body).unwrap_or_else(|_| {
        Response::builder()
            .status(500)
            .body(full_body(Vec::new()))
            .unwrap()
    })
}