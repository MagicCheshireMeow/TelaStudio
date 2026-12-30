//! 域 F MCP（架构 §4.3 / T03）：独立 tokio 常驻任务（绑 0.0.0.0:<port>）。
//!
//! P2-4 Core/Adapter 分离：
//! - `mcp_core`：JSON-RPC 帧/鉴权/Host-Origin/10 工具/产物路径防护（纯逻辑，框架无关）。
//! - `mcp_axum`（feature `mcp-axum`，默认）：axum 适配层。
//! - `mcp_hyper`（`not(feature="mcp-axum")`）：hyper 1.x 适配层。
//! 本文件保留配置 API（status/config/rotate-token/firewall）+ 服务启停 + start_from_config，
//! 与 lib.rs/router.rs 的调用契约完全不变；feature gate 翻转即秒级回滚到 axum。

use crate::app_state::AppState;
use crate::errors::{AppError, AppResult};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::mcp_core::{
    enumerate_lan_ipv4, generate_token, FIREWALL_RULE,
};

// 兼容旧调用点：把 core 的符号在原 mcp 命名空间重导出（测试/其它模块仍可 mcp::tool_schemas() 等）。
pub use crate::mcp_core::{
    is_safe_artifact_rel, mime_from_artifact_path, tool_schemas, validate_host_and_origin,
    verify_bearer,
};
#[cfg(test)]
pub(crate) use crate::mcp_core::{reject_unexpected, sanitize_output};

/// HTTP 适配层共享状态（AppState + 绑定端口）。仅 axum 适配层需要。
#[cfg(feature = "mcp-axum")]
#[derive(Clone)]
pub(crate) struct McpServerState {
    pub app: AppState,
    pub port: u16,
}

// ------------------------------------------------------------------ 配置 API（router 调用）

/// GET /api/mcp/status（AC-F1）：真实状态 + LAN URL + 客户端配置片段。
pub fn status(state: &AppState) -> AppResult<Value> {
    let cfg = state.config_snapshot();
    let mcp = state
        .mcp
        .read()
        .map_err(|_| AppError::Other("MCP 状态锁失败".into()))?;
    let mut out = mcp.status_json(cfg.mcp_lan_enabled);
    if let Value::Object(ref mut map) = out {
        let port = mcp.port;
        map.insert(
            "client_config".to_string(),
            json!({
                "mcpServers": {
                    "tela-studio": {
                        "url": format!("http://localhost:{}/mcp", port),
                        "headers": {"Authorization": "Bearer <token>"},
                    }
                }
            }),
        );
    }
    Ok(out)
}

/// POST /api/mcp/config（AC-F1）：启停/端口热启停，主程序不退出。
pub async fn config(state: &AppState, body: &Value) -> AppResult<Value> {
    let enabled = body.get("enabled").and_then(|v| v.as_bool());
    let port = body.get("port").and_then(|v| v.as_u64()).map(|n| n as u16);
    if let Some(p) = port {
        if !(1024..=65535).contains(&p) {
            return Err(AppError::invalid("MCP 端口必须在 1024-65535 之间"));
        }
    }

    {
        let mut cfg = state
            .config
            .write()
            .map_err(|_| AppError::Other("配置锁失败".into()))?;
        if let Some(e) = enabled {
            cfg.mcp_lan_enabled = e;
        }
        if let Some(p) = port {
            cfg.mcp_lan_port = p;
        }
        if cfg.mcp_lan_token.trim().is_empty() {
            cfg.mcp_lan_token = generate_token();
        }
        cfg.save_atomic(&state.paths.config_file)?;
    }
    let cfg = state.config_snapshot();
    {
        let mut mcp = state
            .mcp
            .write()
            .map_err(|_| AppError::Other("MCP 状态锁失败".into()))?;
        mcp.init_from_config(cfg.mcp_lan_port, &cfg.mcp_lan_token);
        mcp.firewall_enabled = cfg.mcp_firewall_enabled;
    }

    if cfg.mcp_lan_enabled {
        let running_before = state.mcp.read().map(|m| m.running).unwrap_or(false);
        let port_changed = state.mcp.read().map(|m| m.port != cfg.mcp_lan_port).unwrap_or(true);
        if !running_before || port_changed {
            start_service(state, cfg.mcp_lan_port).await?;
        }
    } else {
        stop_service(state);
    }
    let running = state.mcp.read().map(|m| m.running).unwrap_or(false);
    Ok(json!({
        "ok": true,
        "running": running,
        "port": cfg.mcp_lan_port,
        "message": if cfg.mcp_lan_enabled { "MCP 服务已启用" } else { "MCP 服务已停用" },
    }))
}

/// POST /api/mcp/rotate-token（AC-F5）：生成新 token，热更新 holder + 落盘，仅此一次返回明文。
pub fn rotate_token(state: &AppState) -> AppResult<Value> {
    let new_token = generate_token();
    {
        let mut cfg = state
            .config
            .write()
            .map_err(|_| AppError::Other("配置锁失败".into()))?;
        cfg.mcp_lan_token = new_token.clone();
        cfg.save_atomic(&state.paths.config_file)?;
    }
    {
        let holder = {
            let mcp_guard = state
                .mcp
                .read()
                .map_err(|_| AppError::Other("MCP 状态锁失败".into()))?;
            Arc::clone(&mcp_guard.token_holder)
        };
        let write_result = holder.write();
        if let Ok(mut h) = write_result {
            *h = new_token.clone();
        }
    }
    state.events.broadcast(crate::events::LogEvent::line("MCP token 已轮换（旧 token 立即失效）"));
    Ok(json!({"ok": true, "token": new_token}))
}

/// POST /api/mcp/firewall（AC-F6）：netsh 入站规则；非管理员返回 ELEVATION_REQUIRED + 可复制命令。
pub fn firewall(state: &AppState, body: &Value) -> AppResult<Value> {
    let enable = body.get("enable").and_then(|v| v.as_bool()).unwrap_or(true);
    let port = body
        .get("port")
        .and_then(|v| v.as_u64())
        .map(|n| n as u16)
        .unwrap_or_else(|| state.config_snapshot().mcp_lan_port);
    if !(1024..=65535).contains(&port) {
        return Err(AppError::invalid("MCP 端口必须在 1024-65535 之间"));
    }

    let netsh_cmd = if enable {
        format!(
            "netsh advfirewall firewall add rule name=\"{}\" dir=in action=allow protocol=TCP localport={} remoteip=LocalSubnet",
            FIREWALL_RULE, port
        )
    } else {
        format!("netsh advfirewall firewall delete rule name=\"{}\"", FIREWALL_RULE)
    };

    #[cfg(windows)]
    let is_admin = unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 };
    #[cfg(not(windows))]
    let is_admin = false;

    if !is_admin {
        return Err(AppError::elevation_required(
            "配置 Windows 防火墙入站规则需要管理员权限",
            &netsh_cmd,
        ));
    }

    let args: Vec<String> = netsh_cmd
        .trim_start_matches("netsh ")
        .split_whitespace()
        .map(|s| s.trim_matches('"').to_string())
        .collect();
    match crate::process::run_capture("netsh", &args, &std::collections::HashMap::new()) {
        Ok((0, _, _)) => {
            {
                let mut cfg = state
                    .config
                    .write()
                    .map_err(|_| AppError::Other("配置锁失败".into()))?;
                cfg.mcp_firewall_enabled = enable;
                cfg.save_atomic(&state.paths.config_file)?;
            }
            if let Ok(mut mcp) = state.mcp.write() {
                mcp.firewall_enabled = enable;
            }
            Ok(json!({"ok": true, "applied": true, "command": netsh_cmd, "message": "防火墙规则已配置"}))
        }
        Ok((code, _, stderr)) => Ok(json!({
            "ok": false, "applied": false, "command": netsh_cmd,
            "message": format!("netsh 退出码 {}: {}", code, stderr.trim()),
        })),
        Err(e) => Ok(json!({"ok": false, "applied": false, "command": netsh_cmd, "message": e.detail()})),
    }
}

// ------------------------------------------------------------------ 服务启停（adapter 分派）

/// 启动独立 MCP 服务（绑 0.0.0.0:<port>，tokio::spawn，不阻塞首屏）。
/// 按 feature gate 选择 axum（默认）或 hyper 适配层；两者共享 mcp_core 与启停契约。
pub async fn start_service(state: &AppState, port: u16) -> AppResult<Value> {
    stop_service(state);

    let listener = TcpListener::bind(("0.0.0.0", port))
        .await
        .map_err(|e| AppError::invalid(format!("MCP 端口 {} 被占用或无法绑定：{}", port, e)))?;
    let (tx, rx) = oneshot::channel::<()>();
    let lan_ips = enumerate_lan_ipv4();

    {
        let mut mcp = state
            .mcp
            .write()
            .map_err(|_| AppError::Other("MCP 状态锁失败".into()))?;
        mcp.running = true;
        mcp.port = port;
        mcp.shutdown_tx = Some(tx);
        mcp.lan_ips = lan_ips.clone();
    }

    let cleanup = state.clone();

    #[cfg(feature = "mcp-axum")]
    {
        let server_state = McpServerState { app: state.clone(), port };
        let router = crate::mcp_axum::build_router(server_state);
        tokio::spawn(crate::mcp_axum::serve(listener, router, cleanup, rx));
    }
    #[cfg(not(feature = "mcp-axum"))]
    {
        tokio::spawn(crate::mcp_hyper::serve(
            listener,
            state.clone(),
            port,
            rx,
            cleanup,
        ));
    }

    let lan_url = lan_ips
        .first()
        .map(|ip| format!("http://{}:{}/mcp", ip, port))
        .unwrap_or_else(|| format!("http://localhost:{}/mcp", port));
    state.events.broadcast(crate::events::LogEvent::line(format!("MCP 服务已启动（端口 {}）", port)));
    Ok(json!({"ok": true, "running": true, "port": port, "lan_url": lan_url, "lan_ips": lan_ips}))
}

/// 停止 MCP 服务（触发 graceful_shutdown，释放端口）。
pub fn stop_service(state: &AppState) {
    let tx = state.mcp.write().ok().and_then(|mut m| {
        m.running = false;
        m.shutdown_tx.take()
    });
    if let Some(tx) = tx {
        let _ = tx.send(());
    }
}

/// 供 lib.rs setup 使用：按配置拉起 MCP（默认关闭，不影响首屏）。
pub async fn start_from_config(state: &AppState) -> AppResult<()> {
    let cfg = state.config_snapshot();
    if cfg.mcp_lan_enabled {
        let _ = start_service(state, cfg.mcp_lan_port).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    #[test]
    fn tool_schema_count_and_names() {
        let schemas = tool_schemas();
        let arr = schemas.as_array().unwrap();
        assert_eq!(arr.len(), 10, "MCP 工具数必须为源码的 10 个");
        let names: Vec<&str> = arr.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            vec![
                "get_capabilities", "upload_media", "submit_image", "submit_video", "submit_swap",
                "extract_last_frame", "list_queue", "get_task_status", "cancel_task", "list_history",
            ]
        );
        for t in arr {
            assert_eq!(t["inputSchema"]["type"], "object");
            assert_eq!(t["inputSchema"]["additionalProperties"], false);
        }
    }

    #[tokio::test]
    async fn cancel_pending_removes_only_target_task() {
        use crate::queue::{BatchQueueController, TaskKind};
        let dir = std::env::temp_dir().join(format!("tela_mcp_cancel_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let q = BatchQueueController::new(dir.join("h.json"));
        let id_a = q.enqueue_one(TaskKind::Image, "A".into(), json!({})).unwrap();
        let id_b = q.enqueue_one(TaskKind::Video, "B".into(), json!({})).unwrap();
        assert!(q.remove_pending(&id_a).is_some());
        let snap = q.snapshot();
        let pending = snap["pending"].as_array().unwrap();
        assert_eq!(pending.len(), 1, "只应剩 B");
        assert_eq!(pending[0]["id"], id_b);
        assert!(!q.is_system_busy(), "取消 pending 不应触碰运行任务/系统标志");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bearer_constant_time_compare() {
        assert!(verify_bearer("Bearer abc123", "abc123"));
        assert!(verify_bearer("bearer abc123", "abc123"));
        assert!(!verify_bearer("Bearer wrong", "abc123"));
        assert!(!verify_bearer("Bearer abc123", ""));
        assert!(!verify_bearer("Basic abc123", "abc123"));
    }

    #[test]
    fn host_origin_validation() {
        assert!(validate_host_and_origin("localhost:17890", "", 17890).is_ok());
        assert!(validate_host_and_origin("127.0.0.1:17890", "", 17890).is_ok());
        assert!(validate_host_and_origin("192.168.1.5:17890", "", 17890).is_ok());
        assert!(validate_host_and_origin("127.0.0.1:17890", "http://evil.com", 17890).is_err());
        assert!(validate_host_and_origin("evil.com:17890", "", 17890).is_err());
        assert!(validate_host_and_origin("localhost:9999", "", 17890).is_err());
    }

    #[test]
    fn sanitize_removes_secrets() {
        let raw = json!({"ok": true, "path": "C:/secret", "api_key": "sk-xxx", "nested": {"token": "t", "id": "1"}});
        let clean = sanitize_output(&raw);
        assert!(clean.get("path").is_none());
        assert!(clean.get("api_key").is_none());
        assert!(clean["nested"].get("token").is_none());
        assert_eq!(clean["nested"]["id"], "1");
    }

    #[test]
    fn reject_extra_args() {
        let mut map = Map::new();
        map.insert("extra_args".to_string(), json!("--evil"));
        assert!(reject_unexpected(&map, "submit_image").is_err());
    }

    #[test]
    fn token_is_urlsafe_32bytes() {
        let t = generate_token();
        assert!(t.len() >= 40, "token 长度应足够: {}", t.len());
        assert!(!t.contains(['+', '/', '=']), "token 须 URL-safe");
    }
}
