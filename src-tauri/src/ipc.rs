//! IPC 命令（T01 / 架构 §3.3）：粗粒度 4 命令 + additive 的 api_pick_file / api_upload_bytes。
//! api_json 通用转发、api_upload、api_pick_folder、api_open_folder 签名与行为零改动。

use crate::app_state::AppState;
use crate::errors::{AppError, AppResult};
use crate::router;
use crate::upload_spool::{
    sanitize_upload_id, UploadSpool, MAX_CHUNKS, UPLOAD_DRAG_HARD_MAX, UPLOAD_INLINE_MAX,
};
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::State;

/// 经系统文件对话框选中的文件路径（30 分钟内有效）。`api_upload` 只接受此白名单，
/// 防止前端/任意调用者用 `file_path` 读取本机任意文件。
static PICKED_UPLOAD_PATHS: Mutex<Vec<(PathBuf, Instant)>> = Mutex::new(Vec::new());
const PICKED_PATH_TTL: Duration = Duration::from_secs(30 * 60);
const PICKED_PATH_MAX: usize = 64;

fn remember_picked_paths(raw_paths: &[String]) {
    let Ok(mut guard) = PICKED_UPLOAD_PATHS.lock() else {
        return;
    };
    let now = Instant::now();
    guard.retain(|(_, t)| now.duration_since(*t) < PICKED_PATH_TTL);
    for raw in raw_paths {
        if let Ok(canon) = std::fs::canonicalize(raw) {
            if !guard.iter().any(|(p, _)| p == &canon) {
                guard.push((canon, now));
            }
        }
    }
    if guard.len() > PICKED_PATH_MAX {
        let drop_n = guard.len() - PICKED_PATH_MAX;
        guard.drain(0..drop_n);
    }
}

fn is_picked_path(path: &Path) -> bool {
    let Ok(mut guard) = PICKED_UPLOAD_PATHS.lock() else {
        return false;
    };
    let now = Instant::now();
    guard.retain(|(_, t)| now.duration_since(*t) < PICKED_PATH_TTL);
    guard.iter().any(|(p, _)| p == path)
}

/// 校验 `open-folder` 等系统打开目标：必须是存在路径且位于应用目录/模型目录内。
pub(crate) fn resolve_open_target(state: &AppState, raw: &str) -> AppResult<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return std::fs::canonicalize(&state.paths.output_dir)
            .map(|p| crate::paths::strip_verbatim_prefix(&p))
            .map_err(|_| AppError::NotFound("输出目录不存在".to_string()));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(AppError::invalid("路径为空或包含非法字符"));
    }
    let candidate = PathBuf::from(raw);
    let canonical = std::fs::canonicalize(&candidate)
        .map_err(|_| AppError::NotFound(format!("路径不存在: {}", raw)))?;
    let cfg = state.config_snapshot();
    let mut roots: Vec<PathBuf> = vec![
        state.paths.root.clone(),
        state.paths.output_dir.clone(),
        state.paths.upload_dir.clone(),
        state.paths.ffmpeg_dir.clone(),
        state.paths.engine_dir.clone(),
    ];
    if !cfg.models_dir.trim().is_empty() {
        roots.push(PathBuf::from(&cfg.models_dir));
    }
    for extra in &cfg.extra_models_dirs {
        if !extra.trim().is_empty() {
            roots.push(PathBuf::from(extra));
        }
    }
    if roots.iter().any(|r| crate::paths::is_within_dir(&canonical, r))
        || crate::gallery::is_external_output_allowed(&state.paths, &canonical)
    {
        Ok(crate::paths::strip_verbatim_prefix(&canonical))
    } else {
        Err(AppError::invalid("仅允许打开应用输出目录、已设置的外部输出目录或模型目录内的路径"))
    }
}

/// 通用 JSON 转发：path + method + query + body -> router 分派。
#[tauri::command]
pub async fn api_json(
    state: State<'_, AppState>,
    path: String,
    method: String,
    query: Option<HashMap<String, String>>,
    body: Option<Value>,
    headers: Option<HashMap<String, String>>,
) -> AppResult<Value> {
    // I18N-04①：Accept-Language 透传。每请求解析一次语言并落到请求上下文，
    // 供消息产生点（错误/detail/下载 fallback/更新/MCP）使用。
    let accept = headers.as_ref().and_then(|h| {
        h.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("accept-language"))
            .map(|(_, v)| v.clone())
    });
    let lang = crate::i18n::request_language(accept.as_deref());
    router::dispatch(&state, &path, &method, query.as_ref(), body.as_ref(), Some(&lang)).await
}

/// 文件上传：Tauri 侧读文件 -> SHA-256 去重（等价于 /api/upload）。
#[tauri::command]
pub async fn api_upload(
    state: State<'_, AppState>,
    file_path: String,
    target_name: Option<String>,
) -> AppResult<Value> {
    let raw = file_path.trim();
    if raw.is_empty() {
        return Err(AppError::invalid("文件路径为空"));
    }
    let path = std::fs::canonicalize(PathBuf::from(raw))
        .map_err(|_| AppError::invalid(format!("文件不存在: {}", file_path)))?;
    if !path.is_file() {
        return Err(AppError::invalid(format!("文件不存在: {}", file_path)));
    }
    if !is_picked_path(&path) {
        return Err(AppError::invalid(
            "请通过「浏览」按钮选择文件后再上传（未授权的本地路径）",
        ));
    }
    let orig_name = target_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("upload.bin")
                .to_string()
        });
    let state_inner: &AppState = &state;
    // 流式复制 + 流式 SHA-256：大视频不整文件进内存。
    let result = tokio::task::spawn_blocking({
        let paths = state_inner.paths.as_ref().clone();
        move || crate::media::handle_upload_file(&paths, &path, &orig_name)
    })
    .await
    .map_err(|e| AppError::Other(format!("上传线程错误: {}", e)))??;
    Ok(result.to_json())
}

/// 原生文件选择对话框（Bug H / T01）：绕过 WebView 中为空的 `File.path`，
/// 直接拿到绝对路径后由前端复用 `api_upload` 走 Rust 侧读取，零内存、支持任意大小。
/// 用户取消时返回空数组；`multiple=false` 时最多返回一个路径。
#[tauri::command]
pub async fn api_pick_file(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    multiple: Option<bool>,
) -> AppResult<Vec<String>> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel::<Vec<String>>();
    if multiple.unwrap_or(false) {
        app.dialog().file().pick_files(move |picked| {
            let values = picked
                .unwrap_or_default()
                .iter()
                .filter_map(|p| p.as_path().map(|path| path.to_string_lossy().to_string()))
                .collect::<Vec<_>>();
            let _ = tx.send(values);
        });
    } else {
        app.dialog().file().pick_file(move |picked| {
            let values = picked
                .and_then(|p| p.as_path().map(|path| vec![path.to_string_lossy().to_string()]))
                .unwrap_or_default();
            let _ = tx.send(values);
        });
    }
    let values = rx.await.unwrap_or_default();
    remember_picked_paths(&values);
    let _ = &state;
    Ok(values)
}

/// base64 输入解码；错误文案面向用户且可三语定位（H-3/H-6）。
fn decode_upload_bytes(raw: &str) -> AppResult<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(raw.trim().as_bytes())
        .map_err(|_| AppError::invalid("文件内容解码失败，请重试"))
}

/// 校验分块三元组：全 None = 单次直传；全 Some = 分块会话；其余组合为非法调用。
fn validate_chunk_args(
    upload_id: Option<String>,
    chunk_index: Option<u32>,
    chunk_total: Option<u32>,
) -> AppResult<Option<(String, u32, u32)>> {
    match (upload_id, chunk_index, chunk_total) {
        (None, None, None) => Ok(None),
        (Some(id), Some(index), Some(total)) => {
            let safe = sanitize_upload_id(&id)
                .ok_or_else(|| AppError::invalid("上传会话 ID 非法，请重新拖入文件"))?;
            if total == 0 || total > MAX_CHUNKS || index >= total {
                return Err(AppError::invalid("分块参数非法，请重新拖入文件"));
            }
            Ok(Some((safe, index, total)))
        }
        _ => Err(AppError::invalid("分块参数不完整，请重新拖入文件")),
    }
}

/// 粗估 base64 文本解码后的字节数上界（仅用于解码前快速拒绝超大输入，不要求精确）。
fn base64_decoded_upper_bound(b64_len: usize) -> u64 {
    ((b64_len as u64 / 4) * 3).saturating_add(3)
}

/// 在解码前按 base64 文本长度做内存上限预检，避免超大字符串先解码放大占用数 GB。
fn precheck_upload_b64(bytes_b64: &str, max_decoded: u64, over_msg: &str) -> AppResult<()> {
    let trimmed_len = bytes_b64.trim().len();
    let max_b64_len = (max_decoded / 3 + 1) * 4 + 16;
    if trimmed_len as u64 > max_b64_len {
        return Err(AppError::invalid(over_msg));
    }
    if base64_decoded_upper_bound(trimmed_len) > max_decoded.saturating_add(3) {
        return Err(AppError::invalid(over_msg));
    }
    Ok(())
}

/// 拖拽内容通道上传（Bug H / T02）：base64 字节 → 单次直传（≤64MB）或 8 MiB 分块 spool，
/// 最终一律落到 `media::handle_upload_bytes`（唯一落盘实现），返回与 `api_upload` 同构结果。
#[tauri::command]
pub async fn api_upload_bytes(
    state: State<'_, AppState>,
    bytes_b64: String,
    target_name: String,
    upload_id: Option<String>,
    chunk_index: Option<u32>,
    chunk_total: Option<u32>,
) -> AppResult<Value> {
    // 先校验分块参数与 base64 长度上限，再解码，杜绝畸形超大输入在解码阶段放大内存。
    let chunk = validate_chunk_args(upload_id, chunk_index, chunk_total)?;
    match &chunk {
        None => precheck_upload_b64(&bytes_b64, UPLOAD_INLINE_MAX, "文件超过 64MB，请通过分块上传或「浏览」添加")?,
        Some(_) => precheck_upload_b64(&bytes_b64, 16 * 1024 * 1024, "单个分块超过 16MB，请重新拖入文件")?,
    }
    let bytes = decode_upload_bytes(&bytes_b64)?;
    let orig_name = Path::new(&target_name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("upload.bin")
        .to_string();
    let state_inner: &AppState = &state;

    match chunk {
        None => {
            if bytes.len() as u64 > UPLOAD_INLINE_MAX {
                return Err(AppError::invalid("文件超过 64MB，请通过分块上传或「浏览」添加"));
            }
            let paths = state_inner.paths.as_ref().clone();
            let name = orig_name.clone();
            let result = tokio::task::spawn_blocking(move || {
                crate::media::handle_upload_bytes(&paths, &bytes, &name)
            })
            .await
            .map_err(|e| AppError::Other(format!("上传线程错误: {}", e)))??;
            Ok(result.to_json())
        }
        Some((id, index, total)) => {
            // 单块上限 16 MiB（前端按 8 MiB 切片），防止畸形超大块冲击解码内存。
            if bytes.len() > 16 * 1024 * 1024 {
                return Err(AppError::invalid("单个分块超过 16MB，请重新拖入文件"));
            }
            let spool = UploadSpool::new(&state_inner.paths.upload_dir);
            if index == 0 {
                spool.begin(&id, total)?;
            }
            let received = spool.append_chunk(&id, index, &bytes)?;
            if index + 1 < total {
                return Ok(json!({
                    "ok": true,
                    "done": false,
                    "chunk_received": index,
                    "chunks_received": received,
                    "chunk_total": total,
                }));
            }
            let (assembled_path, assembled_size) = spool.assemble_temp_file(&id)?;
            if assembled_size > UPLOAD_DRAG_HARD_MAX {
                spool.finish(&id);
                return Err(AppError::invalid("文件超过 2GB，请通过「浏览」添加"));
            }
            let paths = state_inner.paths.as_ref().clone();
            let name = orig_name.clone();
            let upload_path = assembled_path.clone();
            let join_result = tokio::task::spawn_blocking(move || {
                crate::media::handle_upload_file(&paths, &upload_path, &name)
            })
            .await;
            // 分块已全部到齐并拼装完成：无论最终校验/落盘成功与否都清理 spool 会话。
            spool.finish(&id);
            let result = join_result
                .map_err(|e| AppError::Other(format!("上传线程错误: {}", e)))??;
            Ok(result.to_json())
        }
    }
}

/// 原生文件夹选择对话框。
#[tauri::command]
pub async fn api_pick_folder(
    _state: State<'_, AppState>,
    app: tauri::AppHandle,
) -> AppResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    // 回调式 API（tauri-plugin-dialog 2.x 稳定可用），用 oneshot 桥接到 async command。
    let (tx, rx) = tokio::sync::oneshot::channel::<Option<String>>();
    app.dialog().file().pick_folder(move |picked| {
        let value = picked.and_then(|p| p.as_path().map(|path| path.to_string_lossy().to_string()));
        let _ = tx.send(value);
    });
    Ok(rx.await.unwrap_or(None))
}

/// 在系统资源管理器打开目录/文件（仅允许应用目录/模型目录内路径）。
#[tauri::command]
pub fn api_open_folder(state: State<'_, AppState>, path: String) -> AppResult<()> {
    let target = resolve_open_target(&state, &path)?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("explorer");
        cmd.arg(&target).creation_flags(0x0800_0000);
        cmd.spawn()?;
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(&target).spawn()?;
    }
    Ok(())
}

/// 探测三源（UI 手动刷新按钮 / 徽标）。
#[tauri::command]
pub async fn api_probe_sources(
    state: State<'_, AppState>,
    force: Option<bool>,
) -> AppResult<Value> {
    let probe =
        crate::source_probe::get_or_probe_shared(&state.probe_cache, force.unwrap_or(false)).await;
    Ok(crate::source_probe::results_json(&probe))
}

/// 读取当前配置（含脱敏公开视图）的便捷命令（可选，前端主要走 /api/status）。
#[tauri::command]
pub fn api_config(state: State<'_, AppState>) -> AppResult<Value> {
    Ok(state.config_snapshot().public_view())
}

/// 允许交给系统默认程序处理的协议白名单（防止把任意字符串喂给 ShellExecute）。
/// 仅 http/https/mailto：浏览器链接与邮件地址；其余（file:、cmd: 等）一律拒绝。
pub fn is_allowed_external_url(url: &str) -> bool {
    let u = url.trim();
    if u.is_empty() || u.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let lower = u.to_ascii_lowercase();
    if lower.starts_with("mailto:") {
        let addr = &u["mailto:".len()..];
        return !addr.is_empty() && addr.contains('@') && !addr.starts_with("//");
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        // 使用完整 URL 解析，拒绝空 host / 非法端口 / 控制字符等前缀绕过。
        return match reqwest::Url::parse(u) {
            Ok(parsed) => {
                matches!(parsed.scheme(), "http" | "https")
                    && parsed
                        .host_str()
                        .map(|h| !h.trim().is_empty())
                        .unwrap_or(false)
            }
            Err(_) => false,
        };
    }
    false
}

/// 用系统默认程序打开外链（架构预批兜底 A）：不引入 tauri-plugin-shell，
/// 复用已启用的 windows-sys `Win32_UI_Shell::ShellExecuteW`；GitHub 链接走浏览器，mailto 走邮件客户端。
/// 隐藏主窗口到系统托盘（底部任务继续后台运行；可从托盘图标/菜单恢复）。
#[tauri::command]
pub fn api_hide_to_tray(window: tauri::WebviewWindow) -> AppResult<()> {
    window
        .hide()
        .map_err(|e| AppError::Other(format!("隐藏主窗口失败: {e}")))
}

/// 用户在关闭确认框选择退出：放行 CloseRequested 并关闭主窗口。
#[tauri::command]
pub fn api_confirm_close(
    window: tauri::WebviewWindow,
    guard: State<'_, crate::CloseGuard>,
) -> AppResult<()> {
    guard.0.store(true, std::sync::atomic::Ordering::SeqCst);
    window
        .close()
        .map_err(|e| AppError::Other(format!("关闭主窗口失败: {e}")))
}

#[tauri::command]
pub fn api_open_external(url: String) -> AppResult<()> {
    let target = url.trim();
    if !is_allowed_external_url(target) {
        return Err(AppError::invalid("仅允许 http/https/mailto 外链"));
    }
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;

        fn wide(value: &str) -> Vec<u16> {
            OsString::from(value).encode_wide().chain(std::iter::once(0)).collect()
        }
        let operation = wide("open");
        let file = wide(target);
        // SW_SHOWNORMAL = 1；返回值 <= 32 为 Windows 错误码。
        let result = unsafe {
            ShellExecuteW(
                0, // HWND = isize in windows-sys 0.52; 0 = no owner window
                operation.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        };
        if (result as isize) <= 32 {
            return Err(AppError::Other(format!("系统打开外链失败: {}", result as isize)));
        }
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open").arg(target).spawn()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{decode_upload_bytes, is_allowed_external_url, validate_chunk_args};
    use base64::Engine as _;

    #[test]
    fn upload_bytes_base64_decode_and_validation() {
        let raw = base64::engine::general_purpose::STANDARD.encode(b"hello-tela");
        assert_eq!(decode_upload_bytes(&raw).expect("合法 base64"), b"hello-tela");
        let err = decode_upload_bytes("!!!not-base64!!!").expect_err("非法 base64 必须报错");
        assert!(err.detail().contains("解码失败"), "文案需准确: {}", err.detail());
        assert!(validate_chunk_args(None, None, None).expect("直传").is_none());
        let chunk = validate_chunk_args(Some("u_abc".into()), Some(0), Some(3))
            .expect("合法分块")
            .expect("分块三元组");
        assert_eq!(chunk, ("u_abc".to_string(), 0, 3));
        assert!(validate_chunk_args(Some("u_abc".into()), Some(3), Some(3)).is_err());
        assert!(validate_chunk_args(Some("../evil".into()), Some(0), Some(1)).is_err());
        assert!(validate_chunk_args(Some("u".into()), None, Some(1)).is_err());
    }

    #[test]
    fn external_url_allowlist_only_http_https_mailto() {
        assert!(is_allowed_external_url("https://github.com/sfumato-ai/tela"));
        assert!(is_allowed_external_url(" http://example.com/a?b=1 "));
        assert!(is_allowed_external_url("mailto:i@codev5.net"));
        assert!(is_allowed_external_url("MAILTO:me@example.com"));
        assert!(!is_allowed_external_url("file:///C:/Windows/system32/cmd.exe"));
        assert!(!is_allowed_external_url("cmd.exe /c calc"));
        assert!(!is_allowed_external_url("javascript:alert(1)"));
        assert!(!is_allowed_external_url("   "));
    }
}
