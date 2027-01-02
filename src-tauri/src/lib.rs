//! Tela Studio Tauri 2 后端库入口：模块声明 + 命令注册 + 自定义协议。
// doctor/status 聚合对象字段较多，json! 宏展开需要放宽递归深度。
#![recursion_limit = "512"]

pub mod app_state;
pub mod assets;
pub mod argv;
pub mod build_version;
pub mod config;
pub mod download;
pub mod engine;
pub mod engine_manager;
pub mod fastdl;
pub mod hud;
pub mod env_fix;
pub mod errors;
pub mod events;
pub mod fsutil;
pub mod gallery;
pub mod hw;
pub mod hw_probe;
pub mod i18n;
pub mod integrity;
pub mod ipc;
pub mod llm;
pub mod mcp;
pub mod mcp_core;
#[cfg(feature = "mcp-axum")]
pub mod mcp_axum;
#[cfg(not(feature = "mcp-axum"))]
pub mod mcp_hyper;
pub mod media;
pub mod model_registry;
pub mod models;
pub mod notify;
pub mod paths;
pub mod process;
pub mod prompt;
pub mod prompt_stage;
pub mod queue;
pub mod router;
pub mod self_update;
pub mod source_probe;
pub mod storage;
pub mod task;
pub mod updater;
pub mod upload_spool;
pub mod webview2_guard;

use app_state::AppState;
use paths::AppPaths;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path};
use tauri::http::{Request, Response};
use tauri::{Emitter, Listener, Manager, UriSchemeContext, Wry};

/// 把队列进度映射为 Windows 原生任务栏进度条状态（Tauri `set_progress_bar` → Shell COM
/// `ITaskbarList3::SetProgressState` + `SetProgressValue`）：任务栏按钮本身由系统绘制在图标上，
/// 窗口图标保持原样，不再自绘或替换图标位图。
/// - Hidden → None（`TBPF_NOPROGRESS`，清除进度指示）
/// - Normal → Normal（`TBPF_NORMAL` 确定进度；Windows 11 跟随系统强调色）
/// - Paused → Paused（`TBPF_PAUSED` 黄色，按已完成/总数百分比填充）
/// - Error  → Error（`TBPF_ERROR` 红色满条）
fn native_progress_bar_state(
    progress: crate::queue::TaskbarProgress,
) -> tauri::window::ProgressBarState {
    use crate::queue::TaskbarProgressStatus as S;
    use tauri::window::{ProgressBarState, ProgressBarStatus as P};
    match progress.status {
        S::Hidden => ProgressBarState { status: Some(P::None), progress: None },
        S::Normal => ProgressBarState {
            status: Some(P::Normal),
            progress: Some(progress.percent.unwrap_or(100).min(100)),
        },
        S::Paused => ProgressBarState {
            status: Some(P::Paused),
            progress: Some(progress.percent.unwrap_or(0).min(100)),
        },
        S::Error => ProgressBarState { status: Some(P::Error), progress: Some(100) },
    }
}

/// 排查用开关：设置 TELA_TASKBAR_TRACE=1 时把任务栏进度同步结果输出到 stderr（默认静默）。
fn taskbar_trace(msg: &str) {
    if std::env::var_os("TELA_TASKBAR_TRACE").is_some() {
        eprintln!("[taskbar-trace] {msg}");
    }
}

/// 后台轮询队列进度，仅在状态变化时调用一次原生 `set_progress_bar` 更新主窗口任务栏按钮。
/// 隐藏到托盘后任务栏按钮由系统收起，重新显示时强制补发一次当前状态（避免恢复后不显示）。
fn spawn_taskbar_progress(app: tauri::AppHandle, state: AppState) {
    tauri::async_runtime::spawn(async move {
        taskbar_trace("spawned");
        let mut last: Option<crate::queue::TaskbarProgress> = None;
        let mut was_visible = false;
        loop {
            let cur = state.queue.taskbar_progress();
            let win = app.get_webview_window("main");
            let visible = win
                .as_ref()
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false);
            if visible && !was_visible {
                // 隐藏到托盘后重新显示：系统会重建任务栏按钮，强制补发当前状态。
                last = None;
                taskbar_trace("window shown, force reapply");
            }
            was_visible = visible;
            if visible && last != Some(cur) {
                if let Some(win) = win {
                    match win.set_progress_bar(native_progress_bar_state(cur)) {
                        Ok(()) => {
                            last = Some(cur);
                            taskbar_trace(&format!("native apply {:?} ok", cur));
                        }
                        Err(e) => {
                            taskbar_trace(&format!("native apply {:?} failed: {e}", cur));
                        }
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    });
}

/// 窗口关闭守卫：为 true 时放行 CloseRequested（前端确认退出后由命令置位）。
#[derive(Default)]
pub struct CloseGuard(pub std::sync::atomic::AtomicBool);

/// 恢复并聚焦主窗口（托盘单击 / 菜单「显示主窗口」/ 二次启动单实例唤醒）。
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

/// 创建系统托盘图标：左键恢复主窗口，右键菜单可显示主窗口或直接退出。
fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let show_item = MenuItem::with_id(app, "tray_show", "显示主窗口", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "tray_quit", "退出 Tela Studio", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_item, &quit_item])?;
    let mut builder = TrayIconBuilder::with_id("tela-main-tray")
        .tooltip("Tela Studio")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "tray_show" => show_main_window(app),
            "tray_quit" => {
                // 托盘菜单退出同样先回到窗口确认，避免误触直接中断运行中任务。
                show_main_window(app);
                let _ = app.emit("tela://close-requested", ());
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    Ok(())
}

/// 注册全部 Tauri 命令与启动时异步预热。
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .invoke_handler(tauri::generate_handler![
            ipc::api_json,
            ipc::api_upload,
            ipc::api_pick_file,
            ipc::api_upload_bytes,
            ipc::api_pick_folder,
            ipc::api_open_folder,
            ipc::api_probe_sources,
            ipc::api_config,
            ipc::api_open_external,
            ipc::api_hide_to_tray,
            ipc::api_confirm_close,
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() != "main" {
                    return;
                }
                let forced = window
                    .try_state::<CloseGuard>()
                    .map(|guard| guard.0.load(std::sync::atomic::Ordering::SeqCst))
                    .unwrap_or(false);
                if !forced {
                    api.prevent_close();
                    let _ = window.emit("tela://close-requested", ());
                }
            }
        })
        .register_uri_scheme_protocol("tela-output", |app, request| {
            serve_output_protocol(app, request)
        })
        .setup(|app| {
            let paths = AppPaths::resolve_exe_root();
            // 目录布局升级：旧版根目录引擎/FFmpeg 自动迁移到 tela/ 与 ffmpeg/（严格仅旧布局存在时）。
            let _ = paths::migrate_legacy_layout(&paths);
            // Bug H / T02：启动清理超过 24h 的拖拽分块残留，避免异常退出长期占盘。
            upload_spool::UploadSpool::new(&paths.upload_dir).cleanup_stale();
            let state = AppState::new(paths);
            state.events.bind(app.handle().clone());
            app.manage(state.clone());
            app.manage(CloseGuard::default());
            if let Err(e) = setup_tray(app) {
                eprintln!("Tela Studio 系统托盘初始化失败: {e}");
            }
            spawn_taskbar_progress(app.handle().clone(), state.clone());

            // 启动时在线拉取模型清单（GitHub 优先，失败/超时/无效时 CNB 托底；不阻塞首屏）。
            tauri::async_runtime::spawn({
                let s = state.clone();
                async move {
                    let _ = model_registry::refresh_catalog_for_state(&s).await;
                }
            });

            // 异步预热硬件/状态（不阻塞首屏）。
            tauri::async_runtime::spawn({
                let s = state.clone();
                async move {
                    hw::warm_async(&s).await;
                }
            });

            // P1/P2：按配置拉起 MCP 服务（默认关闭，tokio::spawn 不阻塞首屏）。
            tauri::async_runtime::spawn({
                let s = state.clone();
                async move {
                    if let Err(e) = mcp::start_from_config(&s).await {
                        s.events.broadcast(crate::events::LogEvent::line(format!("MCP 启动失败: {}", e.detail())));
                    }
                }
            });

            // 退出时优雅关闭 MCP 服务（AC-F7：释放端口）。
            let exit_state = state.clone();
            app.listen("tauri://destroyed", move |_| {
                mcp::stop_service(&exit_state);
            });

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("Tela Studio 启动失败");
}

/// `tela-output://localhost/<rel>` 协议：映射 exe 同级 outputs/，含路径穿越防护。
fn serve_output_protocol(
    context: UriSchemeContext<'_, Wry>,
    request: Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    let app = context.app_handle();
    let fallback = |status: u16, body: &[u8]| {
        Response::builder()
            .status(status)
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(body.to_vec())
            .unwrap_or_else(|_| Response::new(body.to_vec()))
    };

    let uri = request.uri();
    let raw_path = uri.path();
    // 去掉前导 `/`，允许 localhost 形式。
    let rel = raw_path.trim_start_matches('/');
    if rel.is_empty() {
        return fallback(404, b"Not Found");
    }

    // 路径穿越防护：拒绝 `..`、绝对路径、盘符（外部输出白名单分支单独处理）。
    let rel_decoded = percent_decode(rel);
    if rel_decoded.contains('\0') {
        return fallback(400, b"Bad Request");
    }

    let state = app.try_state::<AppState>();
    let output_dir = state
        .as_ref()
        .map(|s| s.paths.output_dir.clone())
        .unwrap_or_else(|| AppPaths::resolve_exe_root().output_dir);
    let external_prefix = "__external__/";
    let (target_path, is_external) = if let Some(ext_rel) = rel_decoded.strip_prefix(external_prefix) {
        if ext_rel.is_empty() {
            return fallback(400, b"Bad Request");
        }
        // 剥离 Windows verbatim 前缀；兼容旧版损坏 URL 解码后残留的 `?/D:/...` 形式。
        let raw_p = std::path::PathBuf::from(ext_rel);
        let mut p = paths::strip_verbatim_prefix(&raw_p);
        if !p.is_absolute() {
            if let Some(rest) = ext_rel.strip_prefix("?/") {
                p = std::path::PathBuf::from(rest);
            }
        }
        if !p.is_absolute() {
            return fallback(400, b"Bad Request");
        }
        (p, true)
    } else {
        let rel_path = Path::new(&rel_decoded);
        if !is_safe_rel(rel_path) {
            return fallback(403, b"Forbidden: path traversal");
        }
        (output_dir.join(rel_path), false)
    };
    // canonicalize 防 symlink/junction 逃逸；同时确认是普通文件。
    let file_canon = match std::fs::canonicalize(&target_path) {
        Ok(p) if p.is_file() => p,
        _ => return fallback(404, b"Not Found"),
    };
    if is_external {
        let Some(s) = state.as_ref() else {
            return fallback(403, b"Forbidden");
        };
        if !crate::gallery::is_external_output_allowed(&s.paths, &file_canon) {
            return fallback(403, b"Forbidden: external output dir not allowed");
        }
    } else if !paths::is_within_dir(&file_canon, &output_dir) {
        return fallback(403, b"Forbidden: path traversal");
    }
    let total = std::fs::metadata(&file_canon).map(|m| m.len()).unwrap_or(0);
    let range_header = request
        .headers()
        .get("range")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let parsed_range = match mcp_core::parse_http_range(range_header, total) {
        Ok(r) => r,
        Err(()) => {
            return Response::builder()
                .status(416)
                .header("Content-Type", "text/plain; charset=utf-8")
                .header("Content-Range", format!("bytes */{}", total))
                .body(b"Range Not Satisfiable".to_vec())
                .unwrap_or_else(|_| fallback(416, b"Range Not Satisfiable"));
        }
    };
    // Tauri/Wry 自定义协议响应体是一次性 Cow<[u8]>，无法真正流式；
    // 因此把单次读取硬上限固定在 8MiB：无 Range 的小文件仍走 200 整文件，
    // 超过上限的无 Range 请求按合法的首块 206（bytes 0-<end>/total）返回，避免整文件读入内存。
    const MAX_PROTOCOL_CHUNK: u64 = 8 * 1024 * 1024;
    let (status, start, len, content_range) = match parsed_range {
        // 单次响应最多 8MB，开放式 Range（bytes=0-）按块返回 206，视频拖动/起播不必整片读入内存。
        Some((start, end)) => {
            let max_end = start.saturating_add(MAX_PROTOCOL_CHUNK - 1);
            let end = end.min(max_end);
            let len = end.saturating_sub(start) + 1;
            (206u16, start, len, Some((start, end)))
        }
        None if total > MAX_PROTOCOL_CHUNK => {
            let end = MAX_PROTOCOL_CHUNK - 1;
            (206u16, 0u64, MAX_PROTOCOL_CHUNK, Some((0, end)))
        }
        None => (200u16, 0u64, total, None),
    };
    let mime = mime_from_path(&file_canon);
    let mut file = match std::fs::File::open(&file_canon) {
        Ok(f) => f,
        Err(_) => return fallback(404, b"Not Found"),
    };
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return fallback(500, b"Internal Error");
    }
    let mut bytes = Vec::with_capacity(len as usize);
    if file.take(len).read_to_end(&mut bytes).is_err() {
        return fallback(500, b"Internal Error");
    }
    let mut builder = Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Content-Length", len.to_string())
        .header("Accept-Ranges", "bytes")
        .header("Cache-Control", "no-cache");
    if status == 206 {
        let (range_start, range_end) = content_range.unwrap_or((start, start.saturating_add(len.saturating_sub(1))));
        builder = builder.header(
            "Content-Range",
            format!("bytes {}-{}/{}", range_start, range_end, total),
        );
    }
    builder
        .body(bytes)
        .unwrap_or_else(|_| fallback(500, b"Internal Error"))
}

/// URL 解码（%XX），仅一次。按字节解析，避免 `%` 后跟多字节 UTF-8 时字符串切片 panic。
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_safe_rel(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    for comp in path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod output_protocol_tests {
    use super::*;

    #[test]
    fn percent_decode_handles_multibyte_and_encoded_roundtrip() {
        // `%` 后跟多字节 UTF-8 不得 panic，非法转义按字面保留。
        assert_eq!(percent_decode("%中abc"), "%中abc");
        assert_eq!(percent_decode("a%2"), "a%2");
        // 与 gallery::outputs_url 的编码往返一致。
        let rel = "videos/a#b?c 中文%.mp4";
        let url = crate::gallery::outputs_url(rel);
        let raw_enc = url.split("localhost/").nth(1).unwrap_or("");
        assert_eq!(percent_decode(raw_enc), rel);
        assert!(percent_decode("%E4%B8%AD%20x").contains("中"));
    }

    #[test]
    fn is_safe_rel_rejects_traversal_and_absolute() {
        assert!(is_safe_rel(Path::new("videos/a.mp4")));
        assert!(is_safe_rel(Path::new("./videos/a..b.mp4")));
        assert!(!is_safe_rel(Path::new("../a.mp4")));
        assert!(!is_safe_rel(Path::new("videos/../../a.mp4")));
        assert!(!is_safe_rel(Path::new("")));
    }
}

#[cfg(test)]
mod taskbar_progress_tests {
    use super::native_progress_bar_state;
    use crate::queue::{TaskbarProgress, TaskbarProgressStatus};
    use tauri::window::ProgressBarStatus;

    fn sample(status: TaskbarProgressStatus, percent: Option<u64>) -> TaskbarProgress {
        TaskbarProgress { status, percent, completed: 0, total: 0 }
    }

    fn status_tag(status: Option<ProgressBarStatus>) -> &'static str {
        match status {
            Some(ProgressBarStatus::None) => "none",
            Some(ProgressBarStatus::Normal) => "normal",
            Some(ProgressBarStatus::Indeterminate) => "indeterminate",
            Some(ProgressBarStatus::Paused) => "paused",
            Some(ProgressBarStatus::Error) => "error",
            None => "unset",
        }
    }

    #[test]
    fn maps_queue_states_to_native_taskbar_progress_bar() {
        // 空闲 → 清除原生进度条（TBPF_NOPROGRESS），不传进度值。
        let hidden = native_progress_bar_state(sample(TaskbarProgressStatus::Hidden, None));
        assert_eq!(status_tag(hidden.status), "none");
        assert_eq!(hidden.progress, None);

        // 本批全部成功 → 原生确定进度满条（TBPF_NORMAL 100%；Win11 跟随系统强调色）。
        let done = native_progress_bar_state(sample(TaskbarProgressStatus::Normal, Some(100)));
        assert_eq!(status_tag(done.status), "normal");
        assert_eq!(done.progress, Some(100));

        // 进行中 → 原生黄色确定进度（TBPF_PAUSED），按百分比填充。
        let half = native_progress_bar_state(sample(TaskbarProgressStatus::Paused, Some(50)));
        assert_eq!(status_tag(half.status), "paused");
        assert_eq!(half.progress, Some(50));
        let zero = native_progress_bar_state(sample(TaskbarProgressStatus::Paused, Some(0)));
        assert_eq!(status_tag(zero.status), "paused");
        assert_eq!(zero.progress, Some(0));

        // 越界百分比钳制到 0..=100；缺省按 0% 处理。
        let clamped = native_progress_bar_state(sample(TaskbarProgressStatus::Paused, Some(250)));
        assert_eq!(clamped.progress, Some(100));
        let no_pct = native_progress_bar_state(sample(TaskbarProgressStatus::Paused, None));
        assert_eq!(status_tag(no_pct.status), "paused");
        assert_eq!(no_pct.progress, Some(0));

        // 失败/取消 → 原生红色满条（TBPF_ERROR 100%）。
        let err = native_progress_bar_state(sample(TaskbarProgressStatus::Error, Some(100)));
        assert_eq!(status_tag(err.status), "error");
        assert_eq!(err.progress, Some(100));
    }
}

fn mime_from_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "m4v" => "video/x-m4v",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "json" => "application/json",
        "txt" | "log" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
#[cfg(test)]
mod mime_tests {
    use super::*;

    #[test]
    fn mime_from_path_covers_all_supported_upload_media() {
        assert_eq!(mime_from_path(Path::new("a.mkv")), "video/x-matroska");
        assert_eq!(mime_from_path(Path::new("a.webm")), "video/webm");
        assert_eq!(mime_from_path(Path::new("a.flac")), "audio/flac");
        assert_eq!(mime_from_path(Path::new("a.m4a")), "audio/mp4");
        assert_eq!(mime_from_path(Path::new("a.ogg")), "audio/ogg");
        assert_eq!(mime_from_path(Path::new("a.avif")), "image/avif");
        assert_eq!(mime_from_path(Path::new("a.bin")), "application/octet-stream");
    }
}