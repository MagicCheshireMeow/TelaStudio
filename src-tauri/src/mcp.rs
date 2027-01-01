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

/// Q8：严格解析端口输入：必须是 u64 且位于 1024..=65535，禁止先 `as u16` 截断再校验。
pub(crate) fn parse_mcp_port(v: &Value) -> AppResult<u16> {
    let n = v
        .as_u64()
        .ok_or_else(|| AppError::invalid("MCP 端口必须是 1024~65535 之间的整数"))?;
    if !(1024..=65535).contains(&n) {
        return Err(AppError::invalid("MCP 端口必须在 1024-65535 之间"));
    }
    Ok(n as u16)
}

/// Q2：根据运行前状态与新旧端口计算 MCP 运行时动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum McpRuntimeAction {
    None,
    Start,
    Restart,
    Stop,
}

pub(crate) fn decide_runtime_action(
    enabled: bool,
    running_before: bool,
    port_before: u16,
    port_after: u16,
) -> McpRuntimeAction {
    if !enabled {
        return McpRuntimeAction::Stop;
    }
    match (running_before, port_before != port_after) {
        (true, false) => McpRuntimeAction::None,
        (true, true) => McpRuntimeAction::Restart,
        (false, _) => McpRuntimeAction::Start,
    }
}

/// 按当前配置同步 MCP 运行时（Q2/Q3）：先记录运行前 running/port，再同步 token/端口，
/// 最后执行 Start/Restart/Stop/None。`/api/mcp/config` 与 `/api/settings` 共用此入口，
/// 避免配置与运行态漂移。热切换失败时回滚端口配置并保持旧监听继续运行。
pub async fn apply_runtime_from_config(state: &AppState) -> AppResult<()> {
    let _op_guard = state.mcp_op_lock.lock().await;
    let cfg = state.config_snapshot();
    let (running_before, port_before) = {
        let mut mcp = state
            .mcp
            .write()
            .map_err(|_| AppError::Other("MCP 状态锁失败".into()))?;
        let before = (mcp.running, mcp.port);
        mcp.init_from_config(cfg.mcp_lan_port, &cfg.mcp_lan_token);
        mcp.firewall_enabled = cfg.mcp_firewall_enabled;
        before
    };

    match decide_runtime_action(cfg.mcp_lan_enabled, running_before, port_before, cfg.mcp_lan_port) {
        McpRuntimeAction::None => Ok(()),
        McpRuntimeAction::Stop => {
            stop_service(state);
            Ok(())
        }
        McpRuntimeAction::Start | McpRuntimeAction::Restart => {
            match start_service(state, cfg.mcp_lan_port).await {
                Ok(_) => Ok(()),
                Err(e) => {
                    // 热切换失败：旧服务仍在原端口监听；恢复运行态端口（及配置端口），
                    // 返回明确错误让用户更换端口，避免状态显示新端口但旧端口在跑。
                    if running_before && port_before != cfg.mcp_lan_port {
                        if let Ok(mut mcp) = state.mcp.write() {
                            mcp.port = port_before;
                        }
                        if let Ok(mut c) = state.config.write() {
                            if c.mcp_lan_port == cfg.mcp_lan_port {
                                c.mcp_lan_port = port_before;
                                let _ = c.save_atomic(&state.paths.config_file);
                            }
                        }
                    }
                    Err(e)
                }
            }
        }
    }
}

/// POST /api/mcp/config（AC-F1）：启停/端口热启停，主程序不退出。
pub async fn config(state: &AppState, body: &Value) -> AppResult<Value> {
    let enabled = body.get("enabled").and_then(|v| v.as_bool());
    let port = match body.get("port") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_mcp_port(v)?),
    };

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
    apply_runtime_from_config(state).await?;
    let cfg = state.config_snapshot();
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
        // 与运行态清理路径一致：锁中毒时仍取回内部值写入新 token，避免配置已轮换但监听端仍接受旧 token。
        let mut h = match holder.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *h = new_token.clone();
    }
    state.events.broadcast(crate::events::LogEvent::line("MCP token 已轮换（旧 token 立即失效）"));
    Ok(json!({"ok": true, "token": new_token}))
}

/// POST /api/mcp/firewall（AC-F6）：netsh 入站规则；非管理员返回 ELEVATION_REQUIRED + 可复制命令。
/// Q5：直接构造 netsh 参数数组（不按空白反拆命令字符串），规则名含空格时仍作为单个参数传递。
/// 返回 `(展示用命令行, 参数数组)`。
pub(crate) fn build_firewall_command(enable: bool, port: u16) -> (String, Vec<String>) {
    if enable {
        let cmd = format!(
            "netsh advfirewall firewall add rule name=\"{}\" dir=in action=allow protocol=TCP localport={} remoteip=LocalSubnet",
            FIREWALL_RULE, port
        );
        let args = vec![
            "advfirewall".to_string(),
            "firewall".to_string(),
            "add".to_string(),
            "rule".to_string(),
            format!("name={}", FIREWALL_RULE),
            "dir=in".to_string(),
            "action=allow".to_string(),
            "protocol=TCP".to_string(),
            format!("localport={}", port),
            "remoteip=LocalSubnet".to_string(),
        ];
        (cmd, args)
    } else {
        let cmd = format!("netsh advfirewall firewall delete rule name=\"{}\"", FIREWALL_RULE);
        let args = vec![
            "advfirewall".to_string(),
            "firewall".to_string(),
            "delete".to_string(),
            "rule".to_string(),
            format!("name={}", FIREWALL_RULE),
        ];
        (cmd, args)
    }
}

pub fn firewall(state: &AppState, body: &Value) -> AppResult<Value> {
    let enable = body.get("enable").and_then(|v| v.as_bool()).unwrap_or(true);
    let port = match body.get("port") {
        None | Some(Value::Null) => state.config_snapshot().mcp_lan_port,
        Some(v) => parse_mcp_port(v)?,
    };

    let (netsh_cmd, args) = build_firewall_command(enable, port);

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
    let (was_running, was_port) = state
        .mcp
        .read()
        .map(|m| (m.running, m.port))
        .unwrap_or((false, 0));
    // 同端口重启：必须先停旧监听再等待端口释放；换端口重启：先绑定新端口成功后再停旧监听，
    // 绑定失败时旧监听保持运行（Q2：失败保持原状态）。
    if was_running && was_port == port {
        stop_service(state);
    }
    let mut last_err: Option<std::io::Error> = None;
    let mut listener_opt = None;
    for attempt in 0..20 {
        match TcpListener::bind(("0.0.0.0", port)).await {
            Ok(l) => {
                listener_opt = Some(l);
                break;
            }
            Err(e) => {
                last_err = Some(e);
                if attempt < 19 {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        }
    }
    let listener = match listener_opt {
        Some(l) => l,
        None => {
            let e = last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "未知错误".to_string());
            return Err(AppError::invalid(format!(
                "MCP 端口 {} 被占用或无法绑定：{}",
                port, e
            )));
        }
    };
    if was_running && was_port != port {
        stop_service(state);
    }
    let (tx, rx) = oneshot::channel::<()>();
    let lan_ips = enumerate_lan_ipv4();

    let generation = {
        let mut mcp = state
            .mcp
            .write()
            .map_err(|_| AppError::Other("MCP 状态锁失败".into()))?;
        mcp.generation = mcp.generation.wrapping_add(1);
        mcp.running = true;
        mcp.port = port;
        mcp.shutdown_tx = Some(tx);
        mcp.lan_ips = lan_ips.clone();
        mcp.generation
    };

    let cleanup = state.clone();

    #[cfg(feature = "mcp-axum")]
    {
        let server_state = McpServerState { app: state.clone(), port };
        let router = crate::mcp_axum::build_router(server_state);
        tokio::spawn(crate::mcp_axum::serve(listener, router, cleanup, rx, generation));
    }
    #[cfg(not(feature = "mcp-axum"))]
    {
        tokio::spawn(crate::mcp_hyper::serve(
            listener,
            state.clone(),
            port,
            rx,
            cleanup,
            generation,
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
    use crate::app_state::McpState;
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
    fn q8_parse_mcp_port_rejects_truncation_and_out_of_range() {
        assert_eq!(parse_mcp_port(&json!(1024)).unwrap(), 1024);
        assert_eq!(parse_mcp_port(&json!(65535)).unwrap(), 65535);
        for bad in [json!(1023), json!(65536), json!(70000), json!(131072), json!(-1), json!(17890.5), json!("17890"), json!(null)] {
            assert!(parse_mcp_port(&bad).is_err(), "非法端口必须拒绝: {}", bad);
        }
    }

    #[test]
    fn q2_decide_runtime_action_covers_hot_switch() {
        assert_eq!(decide_runtime_action(false, true, 17890, 17890), McpRuntimeAction::Stop);
        assert_eq!(decide_runtime_action(false, false, 17890, 17891), McpRuntimeAction::Stop);
        assert_eq!(decide_runtime_action(true, false, 17890, 17890), McpRuntimeAction::Start);
        assert_eq!(decide_runtime_action(true, false, 17890, 18000), McpRuntimeAction::Start);
        // 正在运行且端口未变：不重启（即使 init_from_config 已写入同值）。
        assert_eq!(decide_runtime_action(true, true, 17890, 17890), McpRuntimeAction::None);
        // 正在运行且端口变化：必须重启监听。
        assert_eq!(decide_runtime_action(true, true, 17890, 18000), McpRuntimeAction::Restart);
    }

    #[test]
    fn rotate_token_recovers_poisoned_token_holder() {
        let root = std::env::temp_dir().join(format!(
            "tela_mcp_rotate_poison_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        let holder = {
            let mcp = state.mcp.read().unwrap();
            std::sync::Arc::clone(&mcp.token_holder)
        };
        let holder_for_panic = std::sync::Arc::clone(&holder);
        let _ = std::thread::spawn(move || {
            let _guard = holder_for_panic.write().unwrap();
            panic!("poison token holder for test");
        })
        .join();
        assert!(holder.read().is_err(), "前置条件：token holder 必须处于中毒状态");
        let res = rotate_token(&state).unwrap();
        let new_token = res["token"].as_str().unwrap().to_string();
        assert_eq!(state.mcp.read().unwrap().token_snapshot(), new_token);
        assert_eq!(state.config_snapshot().mcp_lan_token, new_token);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn q2_config_disabled_port_change_updates_runtime_port() {
        let root = std::env::temp_dir().join(format!(
            "tela_mcp_cfg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        let res = config(&state, &json!({"enabled": false, "port": 18080})).await.unwrap();
        assert_eq!(res["port"], 18080);
        assert_eq!(res["running"], false);
        assert_eq!(state.mcp.read().unwrap().port, 18080, "运行态端口必须与配置同步");
        assert_eq!(state.config_snapshot().mcp_lan_port, 18080);
        assert!(config(&state, &json!({"port": 70000})).await.is_err(), "超范围端口不能被截断接受");
        assert_eq!(state.config_snapshot().mcp_lan_port, 18080, "非法端口不得写入配置");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn q5_firewall_args_keep_rule_name_as_single_argument() {
        let (_cmd, add) = build_firewall_command(true, 17890);
        assert!(add.contains(&format!("name={}", FIREWALL_RULE)), "规则名必须是单个参数: {:?}", add);
        assert!(add.contains(&"localport=17890".to_string()));
        assert!(!add.iter().any(|a| a == "Studio" || a == "MCP" || a == "(LAN)"), "规则名不得被空白拆散: {:?}", add);
        let (_cmd, del) = build_firewall_command(false, 17890);
        assert_eq!(del.len(), 5);
        assert_eq!(del[4], format!("name={}", FIREWALL_RULE));
    }

    #[cfg(not(feature = "mcp-axum"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hyper_mcp_health_and_post_initialize_respond() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let root = std::env::temp_dir().join(format!(
            "tela_mcp_live_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&root);
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        {
            let mcp = state.mcp.read().unwrap();
            *mcp.token_holder.write().unwrap() = "live-test-token".to_string();
        }
        let tmp = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = tmp.local_addr().unwrap().port();
        drop(tmp);
        start_service(&state, port).await.expect("启动应成功");

        // 1) 未鉴权 GET /health 必须真实返回 200（此前缺 Timer 导致连接任务 panic，无响应）。
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            port
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(2), s.read_to_end(&mut resp))
            .await
            .expect("health 响应超时（连接任务可能 panic）")
            .unwrap();
        let health_text = String::from_utf8_lossy(&resp);
        assert!(health_text.starts_with("HTTP/1.1 200"), "unexpected health response: {}", health_text);
        assert!(health_text.contains("ok"), "health body: {}", health_text);

        // 2) 带 Bearer 的 POST /mcp initialize 应返回 JSON-RPC result。
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"qa","version":"1"}}}"#;
        let mut s2 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req2 = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer live-test-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            port, body.len(), body
        );
        s2.write_all(req2.as_bytes()).await.unwrap();
        let mut resp2 = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(3), s2.read_to_end(&mut resp2))
            .await
            .expect("initialize 响应超时")
            .unwrap();
        let init_text = String::from_utf8_lossy(&resp2);
        assert!(init_text.starts_with("HTTP/1.1 200"), "unexpected initialize response: {}", init_text);
        assert!(init_text.contains("\"result\""), "initialize body: {}", init_text);

        stop_service(&state);
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(feature = "mcp-axum"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn same_port_restart_succeeds_with_slow_inflight_connection() {
        use tokio::io::AsyncWriteExt;
        let root = std::env::temp_dir().join(format!(
            "tela_mcp_restart_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&root);
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        {
            let mcp = state.mcp.read().unwrap();
            *mcp.token_holder.write().unwrap() = "restart-test-token".to_string();
        }
        // 取一个当前空闲的本地端口。
        let tmp = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = tmp.local_addr().unwrap().port();
        drop(tmp);

        start_service(&state, port).await.expect("首次启动应成功");
        // 建立慢请求：带合法 Bearer 但只发送一半 body，服务端会停在读 body（30s 上限）。
        let mut slow = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let partial = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer restart-test-token\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{{",
            port
        );
        slow.write_all(partial.as_bytes()).await.unwrap();
        slow.flush().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;

        // 同端口热重启：旧实现会在旧连接上无限等待且不释放 listener，导致 bind 失败返回 Err。
        let restarted = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            start_service(&state, port),
        )
        .await
        .expect("同端口热重启不应无限阻塞")
        .expect("同端口热重启在慢连接存在时仍应成功");
        assert_eq!(restarted["running"], true);
        assert!(state.mcp.read().unwrap().running);
        assert_eq!(state.mcp.read().unwrap().port, port);

        drop(slow);
        stop_service(&state);
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_mcp_serve_cleanup_does_not_clobber_new_generation() {
        let mut mcp = McpState::new();
        let (old_tx, _old_rx) = oneshot::channel::<()>();
        mcp.running = true;
        mcp.port = 17891;
        mcp.generation = 1;
        mcp.shutdown_tx = Some(old_tx);
        // 模拟热切换：新服务启动后代际变为 2。
        let (new_tx, _new_rx) = oneshot::channel::<()>();
        mcp.generation = 2;
        mcp.port = 17892;
        mcp.shutdown_tx = Some(new_tx);
        assert!(!mcp.clear_running_if_generation(1), "旧代际清理必须被忽略");
        assert!(mcp.running, "新服务 running 不得被旧清理复位");
        assert!(mcp.shutdown_tx.is_some(), "新服务 shutdown_tx 不得被旧清理丢弃");
        assert_eq!(mcp.port, 17892);
        assert!(mcp.clear_running_if_generation(2));
        assert!(!mcp.running);
        assert!(mcp.shutdown_tx.is_none());
    }

    #[test]
    fn token_is_urlsafe_32bytes() {
        let t = generate_token();
        assert!(t.len() >= 40, "token 长度应足够: {}", t.len());
        assert!(!t.contains(['+', '/', '=']), "token 须 URL-safe");
    }
}
