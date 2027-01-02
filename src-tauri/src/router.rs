//! 路由分派（T01 / 架构 §3.4）：74 访问点按 (method, path) → handler。
//! P1/P2 全部接通；已实现臂（reorder/clear/history/probe/gallery 等）保持原样零回归。
//! fix-* 通配收窄为精确 POST（N-01），未知路径落通用 404。

use crate::app_state::AppState;
use crate::errors::{AppError, AppResult};
use serde_json::{json, Value};
use std::collections::HashMap;

/// P0-2：把同步/阻塞 handler 放到阻塞线程池，避免 GPU 探测、doctor、FFmpeg、
/// 文件哈希/扫描等长阻塞占用 Tauri/Tokio async worker。无运行时环境（单测直调）时同步执行。
async fn blocking<F>(f: F) -> AppResult<Value>
where
    F: FnOnce() -> AppResult<Value> + Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle
            .spawn_blocking(f)
            .await
            .map_err(|e| AppError::Other(format!("后台线程执行失败: {}", e)))?,
        Err(_) => f(),
    }
}

/// 主分派入口。
pub async fn dispatch(
    state: &AppState,
    path: &str,
    method: &str,
    query: Option<&HashMap<String, String>>,
    body: Option<&Value>,
    lang: Option<&str>,
) -> AppResult<Value> {
    let method = method.trim().to_ascii_uppercase();
    let path = path.trim();
    let empty = json!({});
    let body = body.unwrap_or(&empty);
    let q = query.cloned().unwrap_or_default();
    // I18N-04：本请求语言（来自 Accept-Language）；无头/系统任务回落到用户设置语言。
    let lang_owned = lang
        .map(|s| s.to_string())
        .unwrap_or_else(|| state.language());
    let lang = lang_owned.as_str();

    // 规范化 path：去掉尾部斜杠（根路径除外）。
    let path = if path.len() > 1 && path.ends_with('/') {
        path.trim_end_matches('/')
    } else {
        path
    };

    match (method.as_str(), path) {
        // ---------- A. 页面 / 硬件 / 状态（P0） ----------
        ("GET", "/") => {
            Ok(json!({"ok": true, "app": "tela-studio", "version": crate::build_version::BUILD_VERSION}))
        }
        // 需求 A：列可用语言（下拉菜单数据源）——必须先于通用 /api/i18n/ 前缀匹配。
        // zh-CN 恒在（embedded），en/zh-TW 仅当 exe 同级 locales/ 存在外挂文件时列出。
        ("GET", "/api/i18n/available") => {
            Ok(json!({"code": 0, "data": crate::i18n::available_locales(), "message": ""}))
        }
        // I18N-01 / WP4.4 + 需求 A：字典经通用 api_json 转发提供（非 /static/ 路径）。
        // zh-CN 走内嵌 br 解压；en/zh-TW 走磁盘外挂文件；契约 {code,data,message} 不变。
        (_, p) if p.starts_with("/api/i18n/") => {
            let locale = p.trim_start_matches("/api/i18n/").trim();
            if !crate::i18n::is_supported_locale(locale) {
                return Err(AppError::invalid("unsupported locale"));
            }
            match crate::i18n::locale_json(locale) {
                Some(dict) => Ok(json!({"code": 0, "data": dict, "message": ""})),
                None => Err(AppError::invalid("unsupported locale")),
            }
        }
        ("GET", "/api/hw") => crate::hw::get_hw_async(state).await,
        ("GET", "/api/status") => crate::hw::get_status_async(state).await,
        // v0.5.26：Tela 引擎自动检测 / 硬件匹配 / 下载更新
        ("GET", "/api/engine/status") => {
            let force = q
                .get("force")
                .or_else(|| q.get("refresh"))
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            crate::engine_manager::status_async(state, force).await
        }
        ("POST", "/api/engine/install") => {
            crate::engine_manager::start_install(state, body).await
        }
        ("POST", "/api/engine/cancel") => {
            crate::engine_manager::cancel_install(state, body)
        }
        // 应用自更新（基于本仓库 GitHub Releases，资产名固定为 TelaStudio.exe）
        ("GET", "/api/app-update/status") => Ok(crate::self_update::snapshot(state)),
        ("POST", "/api/app-update/check") => {
            let force = body
                .get("force")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(crate::self_update::check_async(state, force).await)
        }
        ("POST", "/api/app-update/download") => {
            crate::self_update::start_download(state).await
        }
        ("POST", "/api/app-update/apply") => crate::self_update::apply_update(state).await,
        // 在线模型清单：启动自动拉取（GitHub 优先 / CNB 托底），并提供状态查询与手动刷新。
        ("GET", "/api/model-catalog/status") => Ok(json!({
            "ok": true,
            "catalog": crate::model_registry::catalog_meta_json(),
        })),
        ("POST", "/api/model-catalog/refresh") => {
            let res = crate::model_registry::refresh_catalog_for_state(state).await;
            Ok(json!({
                "ok": true,
                "updated": res.updated,
                "error": res.error,
                "catalog": crate::model_registry::catalog_meta_json(),
            }))
        }
        ("POST", "/api/preview-cmd") => {
            let task = body
                .get("task")
                .and_then(|v| v.as_str())
                .unwrap_or("video")
                .to_string();
            let params = body.get("params").cloned().unwrap_or_else(|| body.clone());
            let s = state.clone();
            blocking(move || crate::engine::preview_cmd(&s, &task, &params)).await
        }
        ("GET", "/api/task") => Ok(task_state_with_extras(state)),
        ("GET", "/api/queue/auto-shutdown") => Ok(state.auto_shutdown.snapshot()),
        ("POST", "/api/queue/auto-shutdown") => {
            let enabled = body.get("enabled").and_then(|v| v.as_bool());
            let delay_sec = body
                .get("delay_sec")
                .or_else(|| body.get("delay"))
                .and_then(|v| v.as_i64());
            let snap = state.auto_shutdown.arm(enabled, delay_sec);
            Ok(json!({"ok": true, "auto_shutdown": snap}))
        }
        ("POST", "/api/queue/auto-shutdown/cancel") => {
            let disable = body.get("disable").and_then(|v| v.as_bool()).unwrap_or(true);
            let snap = state.auto_shutdown.cancel(disable, "user");
            Ok(json!({"ok": true, "auto_shutdown": snap}))
        }
        ("POST", "/api/notify/test") => {
            let kind = body
                .get("kind")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| q.get("kind").cloned())
                .unwrap_or_else(|| "both".to_string());
            let cfg = state.config_snapshot();
            state.notify.send_test(&kind, &cfg)
        }
        ("GET", "/api/integrity/status") => Ok(crate::integrity::status_payload()),
        ("POST", "/api/integrity/verify") => {
            let force_remote = body.get("force_remote").and_then(|v| v.as_bool()).unwrap_or(false);
            Ok(crate::integrity::verify(force_remote))
        }
        // Q7：新增可选 task_id → 只取消指定系统任务；无 task_id 仍走旧全局标志（渲染任务）。
        ("POST", "/api/task/cancel") => {
            let task_id = body
                .get("task_id")
                .or_else(|| body.get("id"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            crate::task::cancel_task_with_id(state, task_id)
        }

        // ---------- B. 队列 / 历史（P0 + P1，已实现臂零回归） ----------
        ("GET", "/api/queue") => Ok(queue_snapshot_with_extras(state)),
        ("POST", "/api/queue/pause") => {
            let paused = body
                .get("paused")
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| {
                    body.get("value")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(!state.queue.paused())
                });
            let paused = state.queue.set_paused(paused);
            if !paused
                && state.queue.has_pending()
                && !state.queue.has_active()
                && !state.queue.is_system_busy()
            {
                crate::task::spawn_worker_if_idle(state);
            }
            Ok(state.queue.snapshot())
        }
        ("DELETE", p) if p.starts_with("/api/queue/") && !p.ends_with("/reorder") && !p.ends_with("/retry") => {
            let id = p.trim_start_matches("/api/queue/");
            let active_id = state
                .queue
                .active_public()
                .and_then(|t| t.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()));
            if active_id.as_deref() == Some(id) {
                // 停止当前任务：只取消 active，worker 结束后会继续处理后续 pending。
                if let Ok(mut flag) = state.cancel_flag.lock() {
                    *flag = true;
                }
                state.queue.set_cancel_flag(true);
                let snap = state.queue.snapshot();
                state.events.broadcast(crate::events::LogEvent {
                    queue_updated: true,
                    queue: Some(snap.clone()),
                    ..Default::default()
                });
                return Ok(json!({"ok": true, "action": "canceling_active", "queue": snap}));
            }
            if let Some(_) = state.queue.remove_pending(id) {
                let snap = state.queue.snapshot();
                state.events.broadcast(crate::events::LogEvent {
                    queue_updated: true,
                    queue: Some(snap.clone()),
                    ..Default::default()
                });
                return Ok(snap);
            }
            if let Some(_) = state.queue.remove_failed(id) {
                let snap = state.queue.snapshot();
                state.events.broadcast(crate::events::LogEvent {
                    queue_updated: true,
                    queue: Some(snap.clone()),
                    ..Default::default()
                });
                return Ok(json!({"ok": true, "action": "deleted_failed", "queue": snap}));
            }
            Err(AppError::NotFound("队列项不存在".to_string()))
        }
        ("POST", p) if p.starts_with("/api/queue/") && p.ends_with("/retry") => {
            let id = p
                .trim_start_matches("/api/queue/")
                .trim_end_matches("/retry");
            match state.queue.retry_failed(id) {
                Some(item) => {
                    let snap = state.queue.snapshot();
                    state.events.broadcast(crate::events::LogEvent {
                        queue_updated: true,
                        queue: Some(snap.clone()),
                        ..Default::default()
                    });
                    crate::task::wake_worker_after_system_task(state);
                    Ok(json!({
                        "ok": true,
                        "action": "retried",
                        "task_id": item.get("id").cloned().unwrap_or(json!("")),
                        "queue": snap,
                    }))
                }
                None => Err(AppError::NotFound("失败队列项不存在".to_string())),
            }
        }
        ("POST", p) if p.starts_with("/api/queue/") && p.ends_with("/reorder") => {
            let seg = p
                .trim_start_matches("/api/queue/")
                .trim_end_matches("/reorder");
            let direction = body
                .get("direction")
                .and_then(|v| v.as_str())
                .unwrap_or("up");
            if state.queue.reorder_pending(seg, direction) {
                Ok(state.queue.snapshot())
            } else {
                Err(AppError::NotFound("队列项不存在".to_string()))
            }
        }
        ("POST", "/api/queue/clear") => {
            let cleared = state.queue.clear_pending();
            let snap = state.queue.snapshot();
            let cfg = state.config_snapshot();
            state.auto_shutdown.on_queue_cleared();
            state.notify.on_queue_cleared(cleared as u64, &snap, &cfg);
            let mut out = queue_snapshot_with_extras(state);
            if let Value::Object(ref mut m) = out {
                m.insert("cleared".to_string(), json!(cleared));
            }
            Ok(out)
        }
        ("GET", "/api/history") => {
            let kind = q.get("kind").map(|s| s.as_str());
            Ok(crate::task::list_history(state, kind))
        }
        ("GET", p) if p.starts_with("/api/history/") && !p.ends_with("/rerun") => {
            let id = p.trim_start_matches("/api/history/");
            state
                .queue
                .history()
                .get(id)
                .ok_or_else(|| AppError::NotFound("历史记录不存在".to_string()))
        }
        ("POST", p) if p.starts_with("/api/history/") && p.ends_with("/rerun") => {
            let id = p
                .trim_start_matches("/api/history/")
                .trim_end_matches("/rerun");
            crate::task::rerun_history(state, id).await
        }
        ("DELETE", p) if p.starts_with("/api/history/") => {
            let id = p.trim_start_matches("/api/history/");
            Ok(json!({"ok": state.queue.history().delete_one(id), "deleted": [id]}))
        }
        ("POST", "/api/history/delete-many") => {
            let ids: Vec<String> = body
                .get("ids")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let n = state.queue.history().delete_many(&ids);
            Ok(json!({"ok": true, "deleted": n}))
        }
        ("POST", "/api/history/clear") => {
            let n = state.queue.history().clear();
            Ok(json!({"ok": true, "deleted": n}))
        }
        ("GET", "/api/logs/full") => Ok(state
            .events
            .full_logs(&state.paths.debug_log.to_string_lossy())),
        ("GET", "/api/logs/stream") => {
            let events = state.events.replay_payload();
            Ok(json!({"ok": true, "replay": events}))
        }

        // ---------- D. 提示词 / 配方（P1，T05） ----------
        ("GET", "/api/prompts") => {
            let kind = q.get("kind").map(|s| s.as_str());
            crate::prompt::list_prompts(&state.paths, kind)
        }
        ("POST", "/api/prompts/temp") => crate::prompt::record_temp(&state.paths, body),
        ("POST", "/api/prompts/saved") => crate::prompt::save_prompt(&state.paths, body),
        ("POST", "/api/prompts/delete-batch") => {
            let items: Vec<serde_json::Value> = body
                .get("items")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let paths = state.paths.clone();
            blocking(move || crate::prompt::delete_prompts_many(&paths, &items)).await
        }
        ("POST", "/api/prompts/clear") => {
            let scope = body.get("scope").and_then(|v| v.as_str()).unwrap_or("all").to_string();
            let paths = state.paths.clone();
            blocking(move || crate::prompt::clear_prompts(&paths, &scope)).await
        }
        ("DELETE", p) if p.starts_with("/api/prompts/temp/") => {
            let id = p.trim_start_matches("/api/prompts/temp/");
            crate::prompt::delete_temp(&state.paths, id)
        }
        ("DELETE", p) if p.starts_with("/api/prompts/saved/") => {
            let id = p.trim_start_matches("/api/prompts/saved/");
            crate::prompt::delete_saved(&state.paths, id)
        }
        ("GET", "/api/recipes") => crate::prompt::list_recipes(&state.paths),
        ("POST", "/api/recipes") => crate::prompt::save_recipe(&state.paths, body),
        ("POST", "/api/recipes/parse-comfy") => crate::prompt::parse_comfy(body),
        ("DELETE", p) if p.starts_with("/api/recipes/") => {
            let id = p.trim_start_matches("/api/recipes/");
            crate::prompt::delete_recipe(&state.paths, id)
        }

        // ---------- E. 模型与存储 ----------
        ("POST", "/api/pick-folder") => Ok(json!({"ok": true})), // 前端走 api_pick_folder 命令
        ("POST", "/api/scan-model-directory") => {
            let p = body.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let s = state.clone();
            let result = blocking(move || crate::models::scan_directory(&s, &p)).await;
            if result.is_ok() { state.invalidate_models_scan(); }
            result
        }
        ("POST", "/api/setup-comfyui") => {
            let p = body.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let s = state.clone();
            let result = blocking(move || crate::models::setup_comfyui(&s, &p)).await;
            if result.is_ok() { state.invalidate_models_scan(); }
            result
        }
        ("POST", "/api/setup-newbie") => {
            let p = body.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let s = state.clone();
            let result = blocking(move || crate::models::setup_newbie(&s, &p)).await;
            if result.is_ok() { state.invalidate_models_scan(); }
            result
        }
        ("POST", "/api/settings") => {
            {
                let mut cfg = state
                    .config
                    .write()
                    .map_err(|_| AppError::Other("配置锁失败".into()))?;
                cfg.apply_patch(body)?;
                cfg.save_atomic(&state.paths.config_file)?;
            }
            // I18N-04④：前端切语言时随设置落一份到请求上下文，供无头/系统任务兜底。
            if let Some(v) = body.get("language").and_then(|v| v.as_str()) {
                state.set_language(v);
            }
            // P3-04：可选开关写用户级 TELA_MODELS（默认关，仅显式开启时写）。
            let snap = state.config_snapshot();
            if snap.tela_models_persist {
                let _ = crate::env_fix::set_persistent_models(Some(&snap.models_dir));
            }
            // Q3：若通用设置携带 MCP 字段（mcp_lan_port/enabled/token/firewall），
            // 立即复用 mcp::apply_runtime_from_config 热同步运行时，避免配置与真实监听漂移。
            let touched_mcp = ["mcp_lan_port", "mcp_lan_enabled", "mcp_lan_token", "mcp_firewall_enabled"]
                .iter()
                .any(|k| body.get(*k).map(|v| !v.is_null()).unwrap_or(false));
            if touched_mcp {
                crate::mcp::apply_runtime_from_config(&state).await?;
            }
            // P1-3：配置变更（尤其 models_dir/extra dirs）使模型扫描与稳定子对象缓存失效。
            state.invalidate_models_scan();
            if let Ok(mut g) = state.status_static_cache.write() { *g = None; }
            Ok(json!({"ok": true, "config": state.config_snapshot().public_view()}))
        }
        ("POST", "/api/download-models") => {
            let ids: Vec<String> = body
                .get("model_ids")
                .or_else(|| body.get("ids"))
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let cfg = state.config_snapshot();
            if let Some(requested) = body
                .get("models_dir")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let req_key = crate::paths::path_key(std::path::Path::new(requested));
                let cfg_key = crate::paths::path_key(std::path::Path::new(&cfg.models_dir));
                if cfg_key.is_empty() || req_key != cfg_key {
                    return Err(AppError::invalid(
                        "不允许通过下载接口指定任意模型目录，请先在设置中修改模型目录",
                    ));
                }
            }
            let models_dir = std::path::PathBuf::from(&cfg.models_dir);
            // BASE-02：本次请求的 download_source 覆盖配置（仅本次生效）。
            let mut req_cfg = cfg;
            if let Some(src) = body
                .get("download_source")
                .or_else(|| body.get("model_download_source"))
                .and_then(|v| v.as_str())
            {
                if let Some(parsed) = crate::config::ModelSource::try_parse(src) {
                    req_cfg.model_source = parsed;
                } else {
                    return Err(AppError::invalid(format!("非法的下载源路由：{}", src)));
                }
            }
            // Bug I / T05：下载只写 models/，与 FFmpeg/cuBLAS 写 bin/ 无冲突，可并行。
            // 资源被占用（已有下载 / 渲染运行）时不报错，转为入队等待并依次执行。
            let handle = match state.queue.acquire_task(
                "下载模型",
                crate::queue::SystemTaskKind::Download,
                &[crate::queue::ResourceKey::Models],
            ) {
                Ok(h) => h,
                Err(AppError::Busy(_)) | Err(AppError::Engine(_)) => {
                    let title = if ids.is_empty() {
                        "下载模型".to_string()
                    } else {
                        format!("下载模型（{} 项）", ids.len())
                    };
                    let info = crate::download::enqueue_download_job(
                        state,
                        title,
                        ids.clone(),
                        req_cfg.clone(),
                        models_dir.clone(),
                        lang.to_string(),
                    );
                    return Ok(json!({
                        "ok": true,
                        "queued": true,
                        "queued_models": ids.len(),
                        "model_ids": ids,
                        "queue_id": info["id"],
                        "queue_position": info["position"],
                    }));
                }
                Err(e) => return Err(e),
            };
            state.register_cancel_token(&handle.id, handle.cancel_token.clone());
            let result = crate::download::download_models(
                &ids,
                &req_cfg,
                &models_dir,
                state,
                lang,
                Some(handle.cancel_token.clone()),
            )
            .await;
            state.unregister_cancel_token(&handle.id);
            state.queue.release_task(&handle.id);
            crate::task::wake_worker_after_system_task(state);
            // P1-3：下载落盘后模型清单可能变化，主动失效扫描缓存。
            state.invalidate_models_scan();
            result
        }
        ("POST", "/api/download-bundle") => {
            let path = body
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let precision = body
                .get("precision")
                .and_then(|v| v.as_str())
                .unwrap_or("auto")
                .to_string();
            let styles: Vec<String> = body
                .get("playstyles")
                .or_else(|| body.get("styles"))
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            // 完整链路（建目录/存配置/探测/缺失过滤/后台下载）在 models 层，
            // P0-2：放到阻塞池执行，避免磁盘扫描/探测占用 async worker。
            let s = state.clone();
            let result =
                blocking(move || crate::models::download_bundle(&s, &path, &precision, &styles))
                    .await;
            if result.is_ok() { state.invalidate_models_scan(); }
            result
        }

        // ---------- 域 H：量化 / RefMod / 存储（P1，T05） ----------
        ("POST", "/api/quantize") => {
            let s = state.clone();
            let b = body.clone();
            blocking(move || crate::engine::quantize(&s, &b, false)).await
        }
        ("POST", "/api/quantize-int4") => {
            let s = state.clone();
            let b = body.clone();
            blocking(move || crate::engine::quantize(&s, &b, true)).await
        }
        ("POST", "/api/refmod") => {
            let s = state.clone();
            let b = body.clone();
            blocking(move || crate::engine::build_refmod(&s, &b)).await
        }
        ("POST", "/api/refmods/delete") => {
            let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("");
            crate::engine::delete_refmod(state, name)
        }
        ("DELETE", p) if p.starts_with("/api/refmods/") => {
            let name = p.trim_start_matches("/api/refmods/");
            crate::engine::delete_refmod(state, name)
        }
        ("GET", "/api/storage/duplicates") => {
            let scope = q
                .get("scope")
                .map(|s| s.as_str())
                .unwrap_or("uploads")
                .to_string();
            let s = state.clone();
            blocking(move || crate::storage::scan(&s, &scope)).await
        }
        ("POST", "/api/storage/deduplicate") => {
            let s = state.clone();
            let b = body.clone();
            blocking(move || crate::storage::deduplicate(&s, &b)).await
        }

        // ---------- 域 C：环境修复（P1，T02；精确 POST，先于通配） ----------
        ("POST", "/api/fix-ffmpeg") => {
            let force = body.get("force").and_then(|v| v.as_bool())
                .unwrap_or_else(|| q.get("force").map(|v| v == "1" || v.eq_ignore_ascii_case("true")).unwrap_or(false));
            crate::env_fix::fix_ffmpeg(state, force).await
        }
        ("POST", "/api/fix-cublas") => crate::env_fix::fix_cublas(state).await,
        ("POST", "/api/fix-all-env") => crate::env_fix::fix_all_env(state).await,

        // 旧版上游更新端点保持 404；应用自更新使用独立的 /api/app-update/* 路由。
        ("GET", p) | ("POST", p)
            if p.starts_with("/api/fix-") || p.starts_with("/api/update/") =>
        {
            Err(AppError::NotFound(format!("未知的维护路由 {} {}", method, p)))
        }

        // ---------- 域 E：LLM / AI（P1，T04） ----------
        ("POST", "/api/llm/test") => crate::llm::test(state, body).await,
        ("POST", "/api/llm/models") => crate::llm::models(state, body).await,
        ("POST", "/api/analyze-media") => crate::llm::analyze_media(state, body).await,
        ("POST", "/api/ai-write-prompt") => crate::llm::ai_write_prompt(state, body).await,
        ("POST", "/api/polish-prompt") => crate::llm::polish_prompt(state, body).await,
        ("POST", "/api/swap/watch-prompt") => crate::llm::watch_prompt(state, body).await,

        // ---------- I. 生成任务（P0，T04a） ----------
        ("POST", "/api/generate/image") => {
            crate::task::enqueue_generate(state, "image", body).await
        }
        ("POST", "/api/generate/video") => {
            crate::task::enqueue_generate(state, "video", body).await
        }
        ("POST", "/api/generate/swap") => crate::task::enqueue_generate(state, "swap", body).await,
        ("POST", "/api/generate/upscale") => {
            crate::task::enqueue_generate(state, "upscale", body).await
        }

        // ---------- J. 媒体 / 画廊（P0 + P1） ----------
        ("POST", "/api/upload") => {
            let paths = state.paths.clone();
            let b = body.clone();
            blocking(move || crate::media::bridge_upload(&paths, &b)).await
        }
        ("GET", "/api/gallery") => {
            let kind = q
                .get("kind")
                .map(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let page = q.get("page").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            let page_size = q.get("page_size").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
            let starred_only = q
                .get("starred_only")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            let paths = state.paths.clone();
            let events = state.events.clone();
            blocking(move || {
                crate::gallery::list_gallery_ex_with_events(
                    &paths,
                    &kind,
                    page,
                    page_size,
                    starred_only,
                    Some(events),
                )
            })
            .await
        }
        ("GET", "/api/gallery/meta") => {
            let kind = q.get("kind").cloned().unwrap_or_default();
            let rel = q.get("rel").cloned().unwrap_or_default();
            let paths = state.paths.clone();
            blocking(move || crate::gallery::gallery_full_meta(&paths, &kind, &rel)).await
        }
        ("POST", "/api/gallery/star") => {
            let kind = body.get("kind").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let rel = body
                .get("rel")
                .or_else(|| body.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let starred = body.get("starred").and_then(|v| v.as_bool());
            let paths = state.paths.clone();
            blocking(move || crate::gallery::gallery_toggle_star(&paths, &kind, &rel, starred)).await
        }
        ("GET", "/api/thumb") => {
            let src = q.get("src").cloned().unwrap_or_default();
            let paths = state.paths.clone();
            blocking(move || crate::gallery::thumb_route(&paths, &src)).await
        }
        ("GET", "/api/upscale-source") => {
            let rel = q.get("rel").cloned().unwrap_or_default();
            let paths = state.paths.clone();
            blocking(move || crate::gallery::upscale_source_route(&paths, &rel)).await
        }
        ("POST", "/api/gallery/delete") => {
            let kind = body
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let rel = body
                .get("rel")
                .or_else(|| body.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let paths = state.paths.clone();
            blocking(move || crate::gallery::gallery_delete(&paths, &kind, &rel)).await
        }
        ("POST", "/api/gallery/delete-batch") => {
            let items: Vec<serde_json::Value> = body
                .get("items")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let paths = state.paths.clone();
            blocking(move || crate::gallery::gallery_delete_many(&paths, &items)).await
        }
        ("POST", "/api/gallery/clear") => {
            let kind = body.get("kind").and_then(|v| v.as_str()).map(|s| s.to_string());
            let paths = state.paths.clone();
            blocking(move || crate::gallery::gallery_clear(&paths, kind.as_deref())).await
        }
        ("POST", "/api/open-folder") => {
            let p = body.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let target = crate::ipc::resolve_open_target(state, p)?;
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let mut cmd = std::process::Command::new("explorer");
                cmd.arg(&target).creation_flags(0x0800_0000);
                let _ = cmd.spawn();
            }
            #[cfg(not(windows))]
            {
                let _ = std::process::Command::new("xdg-open").arg(&target).spawn();
            }
            Ok(json!({"ok": true}))
        }
        ("POST", "/api/video/detect-cuts") => {
            let paths = state.paths.clone();
            let b = body.clone();
            blocking(move || crate::media::detect_cuts(&paths, &b)).await
        }
        ("POST", "/api/extract-last-frame") => {
            let kind = body
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let rel = body
                .get("rel")
                .or_else(|| body.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            // 自定义/外部输出目录作品不在 outputs 桶内，前端可传绝对 path 直接定位。
            let path = body
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let target = match path {
                Some(p) => p,
                None => rel,
            };
            let paths = state.paths.clone();
            blocking(move || crate::media::extract_last_frame(&paths, &kind, &target)).await
        }
        ("POST", "/api/storyboard/concat") => {
            let st = state.clone();
            let b = body.clone();
            blocking(move || crate::media::concat(&st, &b)).await
        }

        // ---------- K. MCP 配置 API（P1，T03） ----------
        ("GET", "/api/mcp/status") => crate::mcp::status(state),
        ("POST", "/api/mcp/config") => crate::mcp::config(state, body).await,
        ("POST", "/api/mcp/rotate-token") => crate::mcp::rotate_token(state),
        ("POST", "/api/mcp/firewall") => crate::mcp::firewall(state, body),

        // ---------- 探测（模型源 UI 手动刷新，增量） ----------
        ("GET", "/api/probe") | ("POST", "/api/probe") => {
            let force = q
                .get("force")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            let probe = crate::source_probe::get_or_probe_shared(&state.probe_cache, force).await;
            Ok(crate::source_probe::results_json(&probe))
        }

        // ---------- 兜底 ----------
        _ => Err(AppError::unimplemented(&format!("{} {}", method, path))),
    }
}

/// 队列快照 + v0.5.2 auto_shutdown/notify 附加字段（与上游 _queue_with_auto 对齐）。
fn attach_pending_downloads(state: &AppState, snap: &mut Value) {
    if let Value::Object(ref mut m) = snap {
        let pending = state.download_queue.snapshot();
        let count = pending.as_array().map(|a| a.len()).unwrap_or(0);
        m.insert("pending_downloads".to_string(), pending);
        m.insert("pending_download_count".to_string(), json!(count));
    }
}

fn queue_snapshot_with_extras(state: &AppState) -> Value {
    let mut snap = state.queue.snapshot();
    if let Value::Object(ref mut m) = snap {
        m.insert("auto_shutdown".to_string(), state.auto_shutdown.snapshot());
        m.insert("notify".to_string(), state.notify.snapshot());
    }
    attach_pending_downloads(state, &mut snap);
    snap
}

fn task_state_with_extras(state: &AppState) -> Value {
    let mut snap = state.queue.task_state();
    if let Value::Object(ref mut m) = snap {
        m.insert("auto_shutdown".to_string(), state.auto_shutdown.snapshot());
        m.insert("notify".to_string(), state.notify.snapshot());
        if let Some(q) = m.get_mut("queue") {
            attach_pending_downloads(state, q);
        }
    }
    attach_pending_downloads(state, &mut snap);
    snap
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::AppPaths;

    #[tokio::test]
    async fn download_models_route_queues_instead_of_busy_error() {
        use crate::paths::AppPaths;
        let root = std::env::temp_dir().join(format!("tela_router_dlq_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = AppState::new(AppPaths::from_root(root.clone()));
        let blocker = state
            .queue
            .acquire_task("进行中下载", crate::queue::SystemTaskKind::Download, &[crate::queue::ResourceKey::Models])
            .expect("占用 models 锁");
        let res = dispatch(
            &state,
            "/api/download-models",
            "POST",
            None,
            Some(&json!({"model_ids": []})),
            Some("zh-CN"),
        )
        .await
        .expect("已有下载时可入队而非返回 busy 错误");
        assert_eq!(res["ok"], true);
        assert_eq!(res["queued"], true);
        assert_eq!(res["queue_position"], 1);
        let task = dispatch(&state, "/api/task", "GET", None, None, None).await.unwrap();
        assert_eq!(task["pending_downloads"][0]["title"], "下载模型");
        assert_eq!(task["queue"]["pending_downloads"][0]["state"], "queued");
        state.queue.release_task(&blocker.id);
        let mut drained = false;
        for _ in 0..150 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            if state.download_queue.is_empty() && !state.queue.is_system_busy() {
                drained = true;
                break;
            }
        }
        assert!(drained, "释放锁后入队下载应自动执行完");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn blocking_routes_run_inside_tokio_runtime() {
        // P0-2 回归：在 tokio 运行时内走 spawn_blocking 的同步路由仍正常返回。
        let root = std::env::temp_dir().join(format!("tela_router_blocking_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let state = AppState::new(AppPaths::from_root(root.clone()));
        let storage = dispatch(&state, "/api/storage/duplicates", "GET", None, None, None).await;
        assert!(storage.is_ok(), "storage route via blocking failed: {:?}", storage.err());
        let gallery = dispatch(&state, "/api/gallery", "GET", None, None, None).await;
        assert!(gallery.is_ok(), "gallery route via blocking failed: {:?}", gallery.err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn v052_routes_contract() {
        use crate::paths::AppPaths;
        let root = std::env::temp_dir().join(format!("tela_router_v052_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = AppState::new(AppPaths::from_root(root.clone()));
        let status = crate::hw::get_status(&state).expect("status ok");
        assert!(status.get("boot_id").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false));
        assert!(status.get("official_notice").is_none(), "独立项目不再下发上游作者/公告信息");
        assert_eq!(status["integrity"]["ok"], true);
        assert!(status["update"]["tela_compat"].is_object());
        assert!(status.get("auto_shutdown").is_some());
        assert!(status.get("notify").is_some());

        let ist = dispatch(&state, "/api/integrity/status", "GET", None, None, None).await.unwrap();
        assert_eq!(ist["ok"], true);
        let ver = dispatch(&state, "/api/integrity/verify", "POST", None, Some(&json!({"force_remote": false})), None).await.unwrap();
        assert_eq!(ver["stage"], "local");

        // 自动关机端点（测试环境禁用真实 OS 命令）
        let arm = dispatch(&state, "/api/queue/auto-shutdown", "POST", None, Some(&json!({"enabled": false, "delay_sec": 60})), None).await.unwrap();
        assert_eq!(arm["ok"], true);
        assert_eq!(arm["auto_shutdown"]["delay_sec"], 60);
        assert_eq!(arm["auto_shutdown"]["enabled"], false);
        let canc = dispatch(&state, "/api/queue/auto-shutdown/cancel", "POST", None, Some(&json!({})), None).await.unwrap();
        assert_eq!(canc["ok"], true);
        let q = dispatch(&state, "/api/queue/auto-shutdown", "GET", None, None, None).await.unwrap();
        assert!(q.get("delay_options").is_some());

        // 通知测试端点
        let t = dispatch(&state, "/api/notify/test", "POST", None, Some(&json!({"kind": "sound"})), None).await.unwrap();
        assert_eq!(t["ok"], true);
        assert_eq!(t["kind"], "sound");
        let bad = dispatch(&state, "/api/notify/test", "POST", None, Some(&json!({"kind": "bogus"})), None).await;
        assert!(bad.is_err());

        // 任务/队列快照带 auto_shutdown 字段
        let task = dispatch(&state, "/api/task", "GET", None, None, None).await.unwrap();
        assert!(task.get("auto_shutdown").is_some());
        let queue = dispatch(&state, "/api/queue", "GET", None, None, None).await.unwrap();
        assert!(queue.get("auto_shutdown").is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn engine_update_routes_contract_and_update_route_stays_404() {
        use crate::paths::AppPaths;
        let root = std::env::temp_dir().join(format!("tela_router_engine_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = AppState::new(AppPaths::from_root(root.clone()));
        // 预置缓存，避免单测触发 GitHub / nvidia-smi 外呼。
        let hw = crate::engine_manager::hardware_recommendation(true, "RTX 4090", 89, "580.0", Some("13.0"));
        *state.engine_hw_cache.write().unwrap() = Some((std::time::Instant::now(), hw));
        let release = json!({
            "version": "0.5.26", "tag": "v0.5.26",
            "release_url": "https://github.com/sfumato-ai/tela/releases/tag/v0.5.26",
            "releases_url": "https://github.com/sfumato-ai/tela/releases",
            "assets": { "cu134": "https://example.test/tela-cu134.zip" },
            "published_at": "2026-12-20T00:00:00Z"
        });
        *state.engine_release_cache.write().unwrap() = Some((std::time::Instant::now(), release));

        let st = dispatch(&state, "/api/engine/status", "GET", None, None, Some("zh-CN"))
            .await
            .unwrap();
        assert_eq!(st["ok"], true);
        assert_eq!(st["status"], "missing");
        assert_eq!(st["exists"], false);
        assert_eq!(st["latest_version"], "0.5.26");
        assert_eq!(st["hardware"]["recommended_variant"], "cu134");
        assert_eq!(st["asset"]["name"], "tela-windows-x86_64-cu134.zip");
        assert!(st["install"].is_object());
        assert_eq!(st["best_version"], crate::build_version::SEMVER_VERSION);

        let bad_ver = dispatch(
            &state,
            "/api/engine/install",
            "POST",
            None,
            Some(&json!({"version": "../0.5.26", "variant": "cu134"})),
            Some("zh-CN"),
        )
        .await;
        assert!(bad_ver.is_err(), "非法版本号必须拒绝");

        let bad_variant = dispatch(
            &state,
            "/api/engine/install",
            "POST",
            None,
            Some(&json!({"version": "0.5.26", "variant": "cu121"})),
            Some("zh-CN"),
        )
        .await;
        assert!(bad_variant.is_err(), "非法 CUDA 变体必须拒绝");

        // 独立项目裁定：/api/update/* 仍必须 404。
        let upd = dispatch(&state, "/api/update/check", "POST", None, Some(&json!({})), None).await;
        assert!(upd.is_err());
        assert_eq!(upd.unwrap_err().code_name(), "NOT_FOUND");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn model_catalog_status_route_contract() {
        use crate::paths::AppPaths;
        let root = std::env::temp_dir().join(format!("tela_router_model_catalog_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = AppState::new(AppPaths::from_root(root.clone()));
        let r = dispatch(&state, "/api/model-catalog/status", "GET", None, None, Some("zh-CN"))
            .await
            .unwrap();
        assert_eq!(r["ok"], true);
        let meta = &r["catalog"];
        assert_eq!(meta["github_url"], crate::model_registry::CATALOG_GITHUB_URL);
        assert_eq!(meta["cnb_url"], crate::model_registry::CATALOG_CNB_URL);
        assert!(meta["status"].is_string());
        assert!(meta["source"].is_string());
        assert!(meta["count"].as_u64().unwrap_or(0) >= 45);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn app_update_routes_contract_and_apply_requires_ready() {
        use crate::paths::AppPaths;
        let root = std::env::temp_dir().join(format!("tela_router_app_update_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = AppState::new(AppPaths::from_root(root.clone()));

        let snap = dispatch(&state, "/api/app-update/status", "GET", None, None, Some("zh-CN"))
            .await
            .unwrap();
        assert_eq!(snap["ok"], true);
        assert_eq!(snap["asset_name"], "TelaStudio.exe");
        assert_eq!(snap["repo"], "MagicCheshireMeow/TelaStudio");
        assert_eq!(snap["checked"], false);
        assert_eq!(snap["update_available"], false);
        assert_eq!(snap["download"]["ready"], false);

        let not_ready = dispatch(&state, "/api/app-update/apply", "POST", None, Some(&json!({})), None).await;
        assert!(not_ready.is_err());
        assert_eq!(not_ready.unwrap_err().code_name(), "INVALID_INPUT");

        // 预置“已检查且无更新”的缓存，避免 POST /download 触发网络。
        {
            let mut g = state.app_update.lock().unwrap();
            g.latest = Some(json!({
                "latest_tag": "v0.6.2-build-2612300000",
                "latest_version": "v0.6.2 build 2612300000",
                "update_available": false,
                "total_size": 0
            }));
            g.checked_at = Some(std::time::Instant::now());
            g.remote_checked = true;
        }
        let dl = dispatch(&state, "/api/app-update/download", "POST", None, Some(&json!({})), None)
            .await
            .unwrap();
        assert_eq!(dl["ok"], true);
        assert_eq!(dl["download"]["active"], false);
        assert_eq!(dl["download"]["ready"], false);
        let _ = std::fs::remove_dir_all(&root);
    }
}
