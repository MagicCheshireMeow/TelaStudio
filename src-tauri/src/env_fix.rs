//! 域 C 环境修复（架构 §4.1 / T02）：FFmpeg 三源下载 + libx264 闸门 + 用户 PATH；
//! cuBLAS 运行库安装（清华源→PyPI 回退）；fix-all 串行汇总。
//! 工具链无关：仅用 reqwest/zip 纯 Rust + windows-sys 写注册表（GNU/MSVC 均可编译）。

use crate::app_state::AppState;
use crate::config::Config;
use crate::errors::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::process::{decode_utf8_or_gbk, find_tool, run_capture, run_capture_cancellable};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// FFmpeg 探测结果（类图 FfmpegCaps）。
#[derive(Debug, Clone)]
pub struct FfmpegCaps {
    pub ok: bool,
    pub has_libx264: bool,
    pub ffmpeg_path: String,
    pub ffprobe_path: String,
    pub version: String,
    pub path_added: bool,
}

impl FfmpegCaps {
    pub fn to_json(&self) -> Value {
        json!({
            "ok": self.ok,
            "has_libx264": self.has_libx264,
            "ffmpeg_path": self.ffmpeg_path,
            "ffprobe_path": self.ffprobe_path,
            "version": self.version,
            "path_added": self.path_added,
        })
    }

    /// P2-3：从缓存 JSON 还原（mtime 命中时零子进程复用）。
    fn from_json(v: &Value) -> FfmpegCaps {
        FfmpegCaps {
            ok: v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false),
            has_libx264: v.get("has_libx264").and_then(|x| x.as_bool()).unwrap_or(false),
            ffmpeg_path: v.get("ffmpeg_path").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            ffprobe_path: v.get("ffprobe_path").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            version: v.get("version").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            path_added: v.get("path_added").and_then(|x| x.as_bool()).unwrap_or(false),
        }
    }
}

/// FFmpeg 源码。国内网络优先走可用的 GitHub 反代；每个源都附带可校验的 SHA-256 清单，
/// 下载复用 fastdl 的并发 Range + 位图断点续传，不再使用 180s 整请求超时（206MB 包在慢网下必超时）。
struct FfmpegSource {
    label: &'static str,
    url: &'static str,
    /// 按顺序尝试的校验清单 URL（反代优先，官方兜底）。
    sha256_urls: &'static [&'static str],
    archive_name: &'static str,
}

const FFMPEG_SOURCES: &[FfmpegSource] = &[
    FfmpegSource {
        label: "gh-proxy.com · BtbN GPL",
        url: "https://gh-proxy.com/https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
        sha256_urls: &[
            "https://gh-proxy.com/https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/checksums.sha256",
            "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/checksums.sha256",
        ],
        archive_name: "ffmpeg-master-latest-win64-gpl.zip",
    },
    FfmpegSource {
        label: "ghproxy.net · BtbN GPL",
        url: "https://ghproxy.net/https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
        sha256_urls: &[
            "https://ghproxy.net/https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/checksums.sha256",
            "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/checksums.sha256",
        ],
        archive_name: "ffmpeg-master-latest-win64-gpl.zip",
    },
    FfmpegSource {
        label: "GitHub 官方 · BtbN GPL",
        url: "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
        sha256_urls: &["https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/checksums.sha256"],
        archive_name: "ffmpeg-master-latest-win64-gpl.zip",
    },
    FfmpegSource {
        label: "Gyan.dev essentials",
        url: "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
        sha256_urls: &["https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip.sha256"],
        archive_name: "ffmpeg-release-essentials.zip",
    },
];
const MIN_FFMPEG_ZIP_BYTES: u64 = 20 * 1024 * 1024;
const MAX_FFMPEG_ZIP_BYTES: u64 = 512 * 1024 * 1024;
const MAX_FFMPEG_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_FFMPEG_ZIP_ENTRIES: usize = 20_000;
const WINGET_CMD: &str = "winget install --id Gyan.FFmpeg.Essentials -e --accept-source-agreements --accept-package-agreements";
const WINGET_FALLBACK_CMD: &str = "winget install --id Gyan.FFmpeg -e --accept-source-agreements --accept-package-agreements";

/// 取消检查（N4 修复）：
/// - `extra`（调用方外部取消源，如模型下载任务 token）任一置位即视为取消；
/// - 带 task_id 的任务**只看自身 per-task token**，不再 OR 渲染全局 cancel_flag（系统任务互不误停）；
/// - 无 task_id 时才查全局标志（兼容旧调用/渲染任务）。
fn is_cancelled(
    state: &AppState,
    task_id: Option<&str>,
    extra: Option<&std::sync::atomic::AtomicBool>,
) -> bool {
    if let Some(flag) = extra {
        if flag.load(std::sync::atomic::Ordering::SeqCst) {
            return true;
        }
    }
    if let Some(id) = task_id {
        return state.is_task_cancelled(id) || state.queue.is_task_cancelled(id);
    }
    state.cancel_flag.lock().map(|g| *g).unwrap_or(false) || state.queue.cancel_flag()
}

/// 把“任务 token / 外部 token”桥接为可被阻塞线程（winget/哈希/解压）读取的取消标志。
/// 100ms 轮询；Drop 时中止后台任务（所有提前返回路径都会自动清理）。
struct CancelTicker {
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl CancelTicker {
    fn spawn(
        state: &AppState,
        task_id: Option<&str>,
        extra: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    ) -> Self {
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let st = state.clone();
        let tid = task_id.map(|s| s.to_string());
        let target = flag.clone();
        let task = tokio::spawn(async move {
            loop {
                if is_cancelled(&st, tid.as_deref(), extra.as_deref()) {
                    target.store(true, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        });
        CancelTicker { flag, task }
    }
}

impl Drop for CancelTicker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn push_line(state: &AppState, text: &str) {
    // P1-07：实时广播，前端逐行可见（原仅进内存回放缓冲）。
    state.events.broadcast(crate::events::LogEvent::line(text.to_string()));
}

/// P2-3：检查 ffmpeg/ffprobe 是否完整可用，合并解析以省子进程。
///
/// 改前：固定拉 `ffmpeg -version` + `ffmpeg -encoders` + `ffprobe -version` 共 3 进程。
/// 改后：`ffmpeg -hide_banner -encoders` 单次输出同时含版本头（`ffmpeg version X.Y`）与 libx264 行，
///       省掉独立 `-version`（3 -> 2 进程）。ffprobe 存在性由文件扫描保证（resolve_ffprobe），
///       不再为探测拉 `ffprobe -version`（再省 1 进程，共省 2；需版本确认处另有显式调用点）。
/// 返回 (ok, has_x264, version)；版本从 -encoders 首部解析，缺失则空串（不白屏）。
fn check_ffmpeg_exe(ffmpeg: &str, ffprobe: &str) -> (bool, bool, String) {
    let env = HashMap::new();
    let (code, stdout, _) = match run_capture(ffmpeg, &["-hide_banner".into(), "-encoders".into()], &env) {
        Ok(v) => v,
        Err(_) => return (false, false, String::new()),
    };
    if code != 0 {
        return (false, false, String::new());
    }
    let has_x264 = stdout.contains("libx264");
    // 版本头：`ffmpeg version 7.1 ...`（-encoders 输出首行即版本横幅）。
    let version = stdout
        .lines()
        .find(|line| line.to_ascii_lowercase().contains("ffmpeg version"))
        .map(|line| line.trim().to_string())
        .unwrap_or_default();
    // ffprobe 由 resolve_ffprobe 文件扫描确认存在（路径非空即视为可用），省去 -version 子进程。
    let probe_ok = !ffprobe.trim().is_empty();
    (has_x264 && probe_ok, has_x264, version)
}

/// 取文件 mtime（unix secs）作为缓存键；不存在/异常返回 0。
fn file_mtime_u64(path: &str) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 探测本机 FFmpeg 能力（统一走 paths 解析：exe 同级 ffmpeg/ 优先，回落 PATH）。
/// P2-3：按 ffmpeg/ffprobe 的 exe mtime 缓存，未变化直接复用（零子进程）。
pub fn probe_ffmpeg_caps(state: &AppState) -> FfmpegCaps {
    let ffmpeg = crate::paths::resolve_ffmpeg(&state.paths)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let ffprobe = crate::paths::resolve_ffprobe(&state.paths)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let ff_mtime = if ffmpeg.is_empty() { 0 } else { file_mtime_u64(&ffmpeg) };
    let fp_mtime = if ffprobe.is_empty() { 0 } else { file_mtime_u64(&ffprobe) };

    // 缓存命中：路径 + 两者 mtime 均一致（且非全 0），直接复用上次探测结果。
    if let Ok(guard) = state.ffmpeg_caps_cache.read() {
        if let Some((p1, m1, p2, m2, cached)) = guard.as_ref() {
            if p1 == &ffmpeg && m1 == &ff_mtime && p2 == &ffprobe && m2 == &fp_mtime
                && !(ff_mtime == 0 && fp_mtime == 0)
            {
                return FfmpegCaps::from_json(cached);
            }
        }
    }

    let (ok, has_x264, version) = if ffmpeg.is_empty() || ffprobe.is_empty() {
        (false, false, String::new())
    } else {
        check_ffmpeg_exe(&ffmpeg, &ffprobe)
    };
    let caps = FfmpegCaps {
        ok,
        has_libx264: has_x264,
        ffmpeg_path: ffmpeg.clone(),
        ffprobe_path: ffprobe.clone(),
        version,
        path_added: false,
    };
    if let Ok(mut guard) = state.ffmpeg_caps_cache.write() {
        *guard = Some((ffmpeg, ff_mtime, ffprobe, fp_mtime, caps.to_json()));
    }
    caps
}

/// FFmpeg PATH 校准持久化辅助（v0.5.26）：校准成功写入设置文件，下次启动先读取并校验，
/// 仅在未记录、记录损坏、目录/文件缺失或与当前解析到的 FFmpeg 目录不一致时才需要重新校准。
fn ffmpeg_dir_has_binaries(dir: &Path) -> bool {
    #[cfg(windows)]
    {
        dir.join("ffmpeg.exe").is_file() && dir.join("ffprobe.exe").is_file()
    }
    #[cfg(not(windows))]
    {
        dir.join("ffmpeg").is_file() && dir.join("ffprobe").is_file()
    }
}

fn normalized_ffmpeg_dir(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir)
        .map(|p| crate::paths::strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| crate::paths::strip_verbatim_prefix(dir))
}

/// 读取设置中的校准记录并校验：记录有效且与当前可解析的 ffmpeg/ffprobe 目录一致时返回目录。
pub fn validated_calibrated_ffmpeg_dir(paths: &AppPaths, cfg: &Config) -> Option<PathBuf> {
    if cfg.ffmpeg_skip_path || !cfg.ffmpeg_path_calibrated {
        return None;
    }
    let raw = cfg.ffmpeg_path_dir.trim();
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let dir = crate::paths::strip_verbatim_prefix(&PathBuf::from(raw));
    if !dir.is_absolute() || !dir.is_dir() || !ffmpeg_dir_has_binaries(&dir) {
        return None;
    }
    let saved_key = crate::paths::path_key(&normalized_ffmpeg_dir(&dir));
    if let Some(actual) = crate::paths::resolve_ffmpeg(paths)
        .and_then(|p| p.parent().map(normalized_ffmpeg_dir))
    {
        if crate::paths::path_key(&actual) != saved_key {
            return None;
        }
    }
    if let Some(actual_probe) = crate::paths::resolve_ffprobe(paths)
        .and_then(|p| p.parent().map(normalized_ffmpeg_dir))
    {
        if crate::paths::path_key(&actual_probe) != saved_key {
            return None;
        }
    }
    Some(normalized_ffmpeg_dir(&dir))
}

/// 当前解析到的某个 ffmpeg 目录是否与设置里的有效校准记录一致（供状态接口判定 ffmpeg_in_path）。
pub fn is_ffmpeg_path_calibrated(paths: &AppPaths, cfg: &Config, bin_dir: &Path) -> bool {
    let Some(saved) = validated_calibrated_ffmpeg_dir(paths, cfg) else {
        return false;
    };
    crate::paths::path_key(&normalized_ffmpeg_dir(bin_dir)) == crate::paths::path_key(&saved)
}

fn ffmpeg_bin_dir_for_caps(state: &AppState, caps: &FfmpegCaps) -> PathBuf {
    let raw = caps.ffmpeg_path.trim();
    if !raw.is_empty() {
        let p = Path::new(raw);
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() && parent.is_dir() {
                return normalized_ffmpeg_dir(parent);
            }
        }
    }
    normalized_ffmpeg_dir(&state.paths.ffmpeg_dir)
}

fn persist_ffmpeg_path_calibration(state: &AppState, bin_dir: &Path) -> AppResult<()> {
    let dir = normalized_ffmpeg_dir(bin_dir);
    let mut cfg = state
        .config
        .write()
        .map_err(|_| AppError::Other("更新 FFmpeg PATH 校准设置失败：配置锁异常".to_string()))?;
    cfg.ffmpeg_path_calibrated = true;
    cfg.ffmpeg_path_dir = dir.to_string_lossy().to_string();
    cfg.save_atomic(&state.paths.config_file)
}

fn calibrate_ffmpeg_path(state: &AppState, bin_dir: &Path, skip_path: bool) -> AppResult<bool> {
    if skip_path {
        return Ok(false);
    }
    let added = write_user_path(bin_dir)?;
    if let Err(e) = persist_ffmpeg_path_calibration(state, bin_dir) {
        push_line(
            state,
            &format!("FFmpeg PATH 已写入，但校准记录保存失败：{}", e.detail()),
        );
    }
    Ok(added)
}

/// 启动时读取设置文件中的校准记录并校验；有效则同步/恢复当前进程与用户 PATH。
/// 返回是否已恢复（未记录或不一致返回 false，由状态页提示用户重新校准）。
pub fn restore_ffmpeg_path_from_config(paths: &AppPaths, cfg: &Config) -> bool {
    let Some(dir) = validated_calibrated_ffmpeg_dir(paths, cfg) else {
        return false;
    };
    #[cfg(windows)]
    {
        if write_user_path(&dir).is_err() {
            ensure_process_path_contains(&dir);
        }
        crate::paths::is_dir_in_path(&dir)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        false
    }
}

/// POST /api/fix-ffmpeg（AC-C1~C5）。
pub async fn fix_ffmpeg(state: &AppState, force: bool) -> AppResult<Value> {
    fix_ffmpeg_cancellable(state, force, None).await
}

/// 可被外部取消源（如模型下载预检）中断的 FFmpeg 修复入口（N1）。
pub async fn fix_ffmpeg_cancellable(
    state: &AppState,
    force: bool,
    extra_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> AppResult<Value> {
    let cfg = state.config_snapshot();
    // Bug I / T05：FFmpeg 只写 ffmpeg/ 与 PATH，可与下载模型（models/）并行。
    let handle = state.queue.acquire_task(
        "修复 FFmpeg",
        crate::queue::SystemTaskKind::Ffmpeg,
        &[crate::queue::ResourceKey::Bin],
    )?;
    state.register_cancel_token(&handle.id, handle.cancel_token.clone());
    let result = fix_ffmpeg_inner(state, force, cfg.ffmpeg_skip_path, Some(&handle.id), extra_cancel.clone()).await;
    let cancelled = state.is_task_cancelled(&handle.id)
        || extra_cancel
            .as_ref()
            .map(|f| f.load(std::sync::atomic::Ordering::SeqCst))
            .unwrap_or(false);
    state.unregister_cancel_token(&handle.id);
    state.queue.release_task(&handle.id);
    crate::task::wake_worker_after_system_task(state);
    if cancelled {
        return Err(AppError::Cancelled);
    }
    result
}

async fn fix_ffmpeg_inner(
    state: &AppState,
    force: bool,
    skip_path: bool,
    task_id: Option<&str>,
    extra_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> AppResult<Value> {
    push_line(state, "探测本机 FFmpeg…");
    let caps = probe_ffmpeg_caps(state);
    if caps.ok && !force {
        // 校准入口（force=false）必须确认/写入用户 PATH，并把校准目录持久化到设置文件。
        let bin_dir = ffmpeg_bin_dir_for_caps(state, &caps);
        let path_added = calibrate_ffmpeg_path(state, &bin_dir, skip_path)?;
        let mut out = caps.clone();
        out.path_added = path_added;
        if skip_path {
            push_line(state, "FFmpeg 已就绪且完整（含 libx264），按配置未写 PATH。");
        } else if path_added {
            push_line(state, "FFmpeg 已就绪且完整（含 libx264），已写入用户 PATH 并保存校准记录。");
        } else {
            push_line(state, "FFmpeg 已就绪且完整（含 libx264），已确认用户 PATH 并保存校准记录。");
        }
        return Ok(out.to_json());
    }
    if is_cancelled(state, task_id, extra_cancel.as_deref()) {
        return Err(AppError::Cancelled);
    }
    let ticker = CancelTicker::spawn(state, task_id, extra_cancel.clone());

    // 强制更新（force=true）不再复用已有版本：下载流程会先写 .new 并通过 libx264 校验，
    // 成功后再原子替换 ffmpeg/ 下的组件，失败时保留原文件，确保更新真正落到本地 ffmpeg/ 目录。

    let probe_client = reqwest::Client::builder()
        .user_agent("tela-studio-envfix/1")
        .connect_timeout(std::time::Duration::from_secs(6))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| AppError::network_unavailable(format!("构建探测客户端失败: {}", e)))?;
    let checksum_client = reqwest::Client::builder()
        .user_agent("tela-studio-envfix/1")
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| AppError::network_unavailable(format!("构建校验客户端失败: {}", e)))?;

    push_line(state, "检测 FFmpeg 下载源延迟…");
    let ranked = rank_ffmpeg_sources(&probe_client, FFMPEG_SOURCES).await;
    let mut last_error = String::new();
    for (attempt, idx) in ranked.iter().enumerate() {
        if is_cancelled(state, task_id, Some(&ticker.flag)) {
            return Err(AppError::Cancelled);
        }
        let src = &FFMPEG_SOURCES[*idx];
        push_line(
            state,
            &format!(
                "下载 FFmpeg（源 {}/{}：{}）…",
                attempt + 1,
                ranked.len(),
                src.label
            ),
        );
        match download_and_install(state, &checksum_client, src, task_id, &ticker.flag).await {
            Ok(mut installed) => {
                let bin_dir = ffmpeg_bin_dir_for_caps(state, &installed);
                let path_added = calibrate_ffmpeg_path(state, &bin_dir, skip_path)?;
                installed.path_added = path_added;
                push_line(state, "FFmpeg 安装完成并通过 SHA-256 / libx264 校验。");
                return Ok(installed.to_json());
            }
            Err(AppError::Cancelled) => return Err(AppError::Cancelled),
            Err(e) => {
                last_error = e.detail();
                push_line(state, &format!("源 {}（{}）失败：{}", attempt + 1, src.label, last_error));
            }
        }
    }

    if is_cancelled(state, task_id, Some(&ticker.flag)) {
        return Err(AppError::Cancelled);
    }
    // 兜底 winget：先装 Essentials（体积小、含 libx264），再试完整包。
    // N1：winget 在 spawn_blocking 中执行，并用可取消的 run_capture_cancellable 轮询取消标志，
    // 避免长时间阻塞 Tokio worker 且用户无法取消。
    push_line(state, "全部下载源均失败，尝试 winget 安装…");
    let winget = find_tool("winget").unwrap_or_else(|| "winget".to_string());
    let mut winget_ok = false;
    for cmd in [WINGET_CMD, WINGET_FALLBACK_CMD] {
        if is_cancelled(state, task_id, Some(&ticker.flag)) {
            return Err(AppError::Cancelled);
        }
        let parts: Vec<String> = cmd.split_whitespace().map(|s| s.to_string()).collect();
        if parts.len() <= 1 {
            continue;
        }
        let winget_c = winget.clone();
        let args: Vec<String> = parts[1..].to_vec();
        let flag_c = ticker.flag.clone();
        let joined = tokio::task::spawn_blocking(move || {
            run_capture_cancellable(&winget_c, &args, &HashMap::new(), Some(flag_c.as_ref()))
        })
        .await;
        match joined {
            Ok(Ok((0, _, _))) => {
                winget_ok = true;
                break;
            }
            Ok(Err(AppError::Cancelled)) => return Err(AppError::Cancelled),
            _ => {
                if is_cancelled(state, task_id, Some(&ticker.flag)) {
                    return Err(AppError::Cancelled);
                }
            }
        }
    }
    if winget_ok {
        let caps2 = probe_ffmpeg_caps(state);
        if caps2.ok {
            let mut localized = caps2;
            localize_ffmpeg_components(state, &mut localized);
            let bin_dir = ffmpeg_bin_dir_for_caps(state, &localized);
            let path_added = calibrate_ffmpeg_path(state, &bin_dir, skip_path)?;
            localized.path_added = path_added;
            return Ok(localized.to_json());
        }
    }

    Err(AppError::env_dep_missing(
        "完整 FFmpeg（含 libx264）",
        format!(
            "依次尝试了 gh-proxy.com / ghproxy.net / GitHub / Gyan.dev 四源与 winget 均失败（最后错误：{}）。可手动下载 https://www.gyan.dev/ffmpeg/builds/ 的 essentials 构建，将 ffmpeg.exe/ffprobe.exe 放入 ffmpeg/ 后重试",
            last_error
        ),
    ))
}

/// 并发探测各源延迟（Range: bytes=0-0），返回按可用性/延迟排序的下标。
/// 探测失败的源排在最后作为兜底（fastdl 自身还有单线程回退）。
async fn rank_ffmpeg_sources(
    client: &reqwest::Client,
    sources: &'static [FfmpegSource],
) -> Vec<usize> {
    use futures_util::future::join_all;
    let probes = sources.iter().enumerate().map(|(i, src)| async move {
        let start = std::time::Instant::now();
        let resp = client
            .get(src.url)
            .header(reqwest::header::RANGE, "bytes=0-0")
            .send()
            .await;
        match resp {
            Ok(r) if r.status().is_success() || r.status().as_u16() == 206 => {
                let total = r
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.rsplit('/').next())
                    .and_then(|n| n.trim().parse::<u64>().ok())
                    .or_else(|| r.content_length());
                let plausible = total
                    .map(|n| n >= MIN_FFMPEG_ZIP_BYTES && n <= MAX_FFMPEG_ZIP_BYTES)
                    .unwrap_or(true);
                Some((i, plausible, start.elapsed().as_millis() as u64))
            }
            _ => None,
        }
    });
    let mut ok: Vec<(usize, bool, u64)> = join_all(probes).await.into_iter().flatten().collect();
    ok.sort_by_key(|(_, plausible, latency)| (!*plausible, *latency));
    let mut ranked: Vec<usize> = ok.into_iter().map(|(i, _, _)| i).collect();
    for i in 0..sources.len() {
        if !ranked.contains(&i) {
            ranked.push(i);
        }
    }
    ranked
}

/// 解析校验清单：支持 `<hash>  <filename>` 与裸 hash 两种格式。
fn parse_expected_sha256(text: &str, archive_name: &str) -> Option<String> {
    let mut bare: Option<String> = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        match parts.next() {
            Some(name) => {
                let normalized = name.trim_start_matches('*');
                let file = normalized.rsplit('/').next().unwrap_or(normalized);
                if file.eq_ignore_ascii_case(archive_name) {
                    return Some(hash.to_ascii_lowercase());
                }
            }
            None => {
                if bare.is_none() {
                    bare = Some(hash.to_ascii_lowercase());
                }
            }
        }
    }
    bare
}

async fn fetch_expected_sha256(
    client: &reqwest::Client,
    src: &FfmpegSource,
) -> AppResult<String> {
    let mut last = String::from("无可用校验地址");
    for url in src.sha256_urls {
        match client.get(*url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.text().await {
                Ok(text) => {
                    if let Some(hash) = parse_expected_sha256(&text, src.archive_name) {
                        return Ok(hash);
                    }
                    last = format!("校验清单中未找到 {}", src.archive_name);
                }
                Err(e) => last = format!("读取校验清单失败: {}", e),
            },
            Ok(resp) => last = format!("校验清单 HTTP {}", resp.status().as_u16()),
            Err(e) => last = format!("获取校验清单失败: {}", e),
        }
    }
    Err(AppError::Download(format!(
        "无法校验 {} 的 SHA-256（{}）",
        src.archive_name, last
    )))
}

/// 解压失败/取消时的 `.new` 清理守卫。
struct StagedFiles {
    paths: Vec<PathBuf>,
    dispose: bool,
}

impl Drop for StagedFiles {
    fn drop(&mut self) {
        if self.dispose {
            for p in &self.paths {
                let _ = fs::remove_file(p);
            }
        }
    }
}

/// 下载 zip（fastdl 并发 Range + 续传）→ SHA-256 校验 → 流式安全解压 → .new 校验 → 原子落位。
async fn download_and_install(
    state: &AppState,
    checksum_client: &reqwest::Client,
    src: &FfmpegSource,
    task_id: Option<&str>,
    cancel_flag: &std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> AppResult<FfmpegCaps> {
    use std::sync::Arc;
    let dir = &state.paths.ffmpeg_dir;
    fs::create_dir_all(dir)?;
    let zip_path = dir.join("ffmpeg_dl.zip");
    if zip_path.exists() {
        let _ = fs::remove_file(&zip_path);
    }

    let log_state = state;
    let on_log = move |line: &str| {
        push_line(log_state, &format!("[FFmpeg] {}", line));
    };
    let last_bucket = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let progress_state = state;
    let last_bucket_cb = last_bucket.clone();
    let on_progress = move |done: u64, total: u64| {
        if total == 0 {
            return;
        }
        let pct = (done.saturating_mul(100) / total).min(100);
        let bucket = pct / 10;
        if last_bucket_cb.swap(bucket, std::sync::atomic::Ordering::Relaxed) != bucket {
            push_line(
                progress_state,
                &format!(
                    "FFmpeg 下载进度 {}% ({:.1}/{:.1} MB)",
                    pct,
                    done as f64 / 1_048_576.0,
                    total as f64 / 1_048_576.0
                ),
            );
        }
    };

    let mut dl_cfg = crate::fastdl::DownloadConfig::default();
    // 国内反代对过高并发可能限速：最高 6 并发，失败时 fastdl 会自动降并发并保留位图续传。
    if dl_cfg.conns > 6 {
        dl_cfg.conns = 6;
    }
    if dl_cfg.chunk_mb_override == 0 {
        // 8MiB 分片：慢网/断流时单次重试代价更低，配合 read_timeout 与活动进度判定可稳定完成。
        dl_cfg.chunk_mb_override = 8;
    }
    dl_cfg.max_restarts = dl_cfg.max_restarts.max(3);
    dl_cfg.stall_seconds = dl_cfg.stall_seconds.max(30.0);
    dl_cfg.chunk_retries = dl_cfg.chunk_retries.max(4);
    let dl_result = crate::fastdl::download_model_file(
        crate::fastdl::Provider::Hf,
        src.url,
        "",
        &zip_path,
        &dl_cfg,
        cancel_flag,
        &on_log,
        &on_progress,
    )
    .await;
    if is_cancelled(state, task_id, Some(cancel_flag.as_ref()))
        || matches!(dl_result, Err(AppError::Cancelled))
    {
        let _ = fs::remove_file(&zip_path);
        return Err(AppError::Cancelled);
    }
    dl_result.map_err(|e| AppError::Download(format!("下载失败: {}", e.detail())))?;

    let size = fs::metadata(&zip_path)?.len();
    if size < MIN_FFMPEG_ZIP_BYTES {
        let _ = fs::remove_file(&zip_path);
        return Err(AppError::Download(format!(
            "下载文件过小（{} bytes < 20MB），疑似错误页",
            size
        )));
    }
    if size > MAX_FFMPEG_ZIP_BYTES {
        let _ = fs::remove_file(&zip_path);
        return Err(AppError::Download(format!(
            "下载文件异常过大（{} bytes > 512MB）",
            size
        )));
    }

    if is_cancelled(state, task_id, Some(cancel_flag.as_ref())) {
        let _ = fs::remove_file(&zip_path);
        return Err(AppError::Cancelled);
    }
    // 完整性校验：反代下载的包也必须与官方 checksums.sha256 一致。
    push_line(state, "校验 FFmpeg 安装包 SHA-256…");
    let expected = match fetch_expected_sha256(checksum_client, src).await {
        Ok(h) => h,
        Err(e) => {
            let _ = fs::remove_file(&zip_path);
            return Err(e);
        }
    };
    // N1：SHA-256 哈希 + zip 流式解压统一放到 spawn_blocking，不阻塞 Tokio worker；
    // 解压循环每个条目检查取消标志，错误/取消时清理所有 .new 与 zip。
    let zip_path_c = zip_path.clone();
    let dir_c = dir.clone();
    let expected_c = expected.clone();
    let flag_c = cancel_flag.clone();
    let staged_res = tokio::task::spawn_blocking(move || -> AppResult<Vec<(String, PathBuf)>> {
        use std::sync::atomic::Ordering as AOrd;
        let cleanup = |created: &[PathBuf], zip: &Path| {
            for p in created {
                let _ = fs::remove_file(p);
            }
            let _ = fs::remove_file(zip);
        };
        if flag_c.load(AOrd::SeqCst) {
            return Err(AppError::Cancelled);
        }
        let actual = match crate::fsutil::sha256_file_hex(&zip_path_c) {
            Ok(h) => h,
            Err(e) => {
                let _ = fs::remove_file(&zip_path_c);
                return Err(e);
            }
        };
        if !actual.eq_ignore_ascii_case(&expected_c) {
            let _ = fs::remove_file(&zip_path_c);
            return Err(AppError::Download(format!(
                "SHA-256 校验失败（期望 {}…，实际 {}…），已删除损坏包",
                &expected_c[..12.min(expected_c.len())],
                &actual[..12.min(actual.len())]
            )));
        }
        if flag_c.load(AOrd::SeqCst) {
            let _ = fs::remove_file(&zip_path_c);
            return Err(AppError::Cancelled);
        }
        // 流式解压（File 作为 Read，不再整包进内存）+ 条目/大小/软链接限制。
        let zip_file = match fs::File::open(&zip_path_c) {
            Ok(f) => f,
            Err(e) => {
                let _ = fs::remove_file(&zip_path_c);
                return Err(AppError::Download(format!("打开安装包失败: {}", e)));
            }
        };
        let mut archive = match zip::ZipArchive::new(zip_file) {
            Ok(a) => a,
            Err(e) => {
                let _ = fs::remove_file(&zip_path_c);
                return Err(AppError::Download(format!("zip 解析失败: {}", e)));
            }
        };
        if archive.len() > MAX_FFMPEG_ZIP_ENTRIES {
            let _ = fs::remove_file(&zip_path_c);
            return Err(AppError::Download(format!(
                "zip 条目过多（{} > {}）",
                archive.len(),
                MAX_FFMPEG_ZIP_ENTRIES
            )));
        }
        let wanted = ["ffmpeg.exe", "ffprobe.exe", "ffplay.exe"];
        let mut created: Vec<PathBuf> = Vec::new();
        let mut declared_total = 0u64;
        let mut staged: Vec<(String, PathBuf)> = Vec::new();
        let inner: AppResult<()> = (|| {
            for i in 0..archive.len() {
                if flag_c.load(AOrd::SeqCst) {
                    return Err(AppError::Cancelled);
                }
                let mut entry = archive
                    .by_index(i)
                    .map_err(|e| AppError::Download(format!("zip 条目错误: {}", e)))?;
                let declared = entry.size();
                declared_total = declared_total.saturating_add(declared);
                if declared_total > MAX_FFMPEG_UNPACKED_BYTES {
                    return Err(AppError::Download("zip 解压后总大小超过 1GB 限制".to_string()));
                }
                let raw = entry.name().to_string();
                let name = raw.replace('\\', "/");
                let base = name.rsplit('/').next().unwrap_or("");
                let base_lower = base.to_ascii_lowercase();
                if !wanted.contains(&base_lower.as_str()) {
                    continue;
                }
                // zip-slip 防护：拒绝绝对路径 / 盘符 / .. / 软链接。
                let rel_path = Path::new(&name);
                if rel_path.is_absolute()
                    || rel_path
                        .components()
                        .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_) | Component::RootDir))
                {
                    return Err(AppError::invalid("zip 含路径穿越条目"));
                }
                if let Some(mode) = entry.unix_mode() {
                    if (mode & 0o170000) == 0o120000 {
                        return Err(AppError::invalid("zip 含符号链接条目"));
                    }
                }
                if staged.iter().any(|(n, _)| n == &base_lower) {
                    return Err(AppError::invalid(format!("zip 含重复条目 {}", base)));
                }
                let new_path = dir_c.join(format!("{}.new", base_lower));
                created.push(new_path.clone());
                {
                    let mut out = fs::File::create(&new_path)?;
                    let mut limited = (&mut entry).take(declared.saturating_add(1));
                    let copied = std::io::copy(&mut limited, &mut out)?;
                    if copied > declared || copied > MAX_FFMPEG_UNPACKED_BYTES {
                        return Err(AppError::Download(format!("zip 条目 {} 解压大小异常", base)));
                    }
                    out.sync_all()?;
                }
                staged.push((base_lower, new_path));
            }
            Ok(())
        })();
        if let Err(e) = inner {
            cleanup(&created, &zip_path_c);
            return Err(e);
        }
        let _ = fs::remove_file(&zip_path_c);
        Ok(staged)
    })
    .await;
    let staged = match staged_res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return Err(e),
        Err(e) => return Err(AppError::Download(format!("解压任务失败: {}", e))),
    };
    let mut guard = StagedFiles {
        paths: staged.iter().map(|(_, p)| p.clone()).collect(),
        dispose: true,
    };
    if is_cancelled(state, task_id, Some(cancel_flag.as_ref())) {
        drop(guard);
        return Err(AppError::Cancelled);
    }
    if staged.is_empty() {
        return Err(AppError::Download(
            "zip 中未找到 ffmpeg/ffprobe/ffplay 可执行文件（可能下载到了错误页面）".to_string(),
        ));
    }

    // 校验 .new：找出 ffmpeg/ffprobe 临时文件跑闸门。
    let new_ffmpeg = staged
        .iter()
        .find(|(n, _)| n == "ffmpeg.exe")
        .map(|(_, p)| p.clone())
        .ok_or_else(|| AppError::Download("zip 中缺少 ffmpeg.exe".to_string()))?;
    let new_ffprobe = staged
        .iter()
        .find(|(n, _)| n == "ffprobe.exe")
        .map(|(_, p)| p.clone())
        .ok_or_else(|| AppError::Download("zip 中缺少 ffprobe.exe".to_string()))?;
    let (gate_ok, has_x264, version) = check_ffmpeg_exe(
        &new_ffmpeg.to_string_lossy(),
        &new_ffprobe.to_string_lossy(),
    );
    if !gate_ok || !has_x264 {
        return Err(AppError::Download(
            "下载包未通过 libx264 / ffprobe 校验闸门，已清理临时文件".to_string(),
        ));
    }

    // 原子落位（MoveFileExW REPLACE_EXISTING）。逐文件替换若中途失败，
    // 用预先复制的 .bak 回滚已替换文件，避免新旧版本混装。
    let mut backups: Vec<(std::path::PathBuf, Option<std::path::PathBuf>)> = Vec::new();
    for (name, _) in &staged {
        let target = dir.join(name);
        let backup = if target.is_file() {
            let bak = dir.join(format!(
                "{}.bak.{}.{}",
                name,
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            if let Err(e) = fs::copy(&target, &bak) {
                for (_, prev) in &backups {
                    if let Some(prev_bak) = prev {
                        let _ = fs::remove_file(prev_bak);
                    }
                }
                return Err(AppError::Download(format!(
                    "备份旧 {} 失败: {}",
                    name, e
                )));
            }
            Some(bak)
        } else {
            None
        };
        backups.push((target, backup));
    }
    let replace_result: std::io::Result<()> = (|| {
        for (i, (_, new_path)) in staged.iter().enumerate() {
            let target = &backups[i].0;
            crate::fsutil::atomic_replace(new_path, target).map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::Other,
                    format!("替换 {} 失败: {}", target.display(), e),
                )
            })?;
        }
        Ok(())
    })();
    if let Err(e) = replace_result {
        // 逆序回滚已替换文件：有 .bak 用 .bak 原子恢复，新建目标则删除。
        for (target, backup) in backups.iter().rev() {
            if let Some(bak) = backup {
                let _ = crate::fsutil::atomic_replace(bak, target);
            } else if target.exists() {
                let _ = fs::remove_file(target);
            }
        }
        return Err(AppError::Download(format!("FFmpeg 落位失败，已回滚旧版本: {}", e)));
    }
    for (_, backup) in &backups {
        if let Some(bak) = backup {
            let _ = fs::remove_file(bak);
        }
    }
    guard.dispose = false;
    // 落位后用统一解析器回报实际路径（ffmpeg/ 命中），与检测/媒体模块保持同一口径。
    let installed_ffmpeg = crate::paths::resolve_ffmpeg(&state.paths)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| state.paths.ffmpeg_dir.join("ffmpeg.exe").to_string_lossy().to_string());
    let installed_ffprobe = crate::paths::resolve_ffprobe(&state.paths)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| state.paths.ffmpeg_dir.join("ffprobe.exe").to_string_lossy().to_string());
    Ok(FfmpegCaps {
        ok: true,
        has_libx264: true,
        ffmpeg_path: installed_ffmpeg,
        ffprobe_path: installed_ffprobe,
        version,
        path_added: false,
    })
}

/// winget 兜底成功后：把解析到的 ffmpeg/ffprobe 复制到 exe 同级 `ffmpeg/`（若尚未在该目录）。
/// 复制失败时不阻断（保留原 PATH 可用路径）；复制成功则重新探测，使返回路径与缓存都指向本地 `ffmpeg/`。
fn localize_ffmpeg_components(state: &AppState, caps: &mut FfmpegCaps) {
    let local_dir = &state.paths.ffmpeg_dir;
    if fs::create_dir_all(local_dir).is_err() {
        return;
    }
    for (src, name) in [(&caps.ffmpeg_path, "ffmpeg.exe"), (&caps.ffprobe_path, "ffprobe.exe")] {
        let src_path = Path::new(src);
        if src.trim().is_empty() || !src_path.is_file() {
            continue;
        }
        let already_local = src_path
            .parent()
            .map(|p| crate::paths::path_key(p) == crate::paths::path_key(local_dir))
            .unwrap_or(false);
        if already_local {
            continue;
        }
        let dst = local_dir.join(name);
        let tmp = local_dir.join(format!(
            "{}.new.{}.{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        // 先复制到同目录临时文件，再原子替换；复制/替换失败都保留旧本地二进制。
        if fs::copy(src_path, &tmp).is_ok() {
            if crate::fsutil::atomic_replace(&tmp, &dst).is_err() {
                let _ = fs::remove_file(&tmp);
            }
        } else {
            let _ = fs::remove_file(&tmp);
        }
    }
    let refreshed = probe_ffmpeg_caps(state);
    if refreshed.ok {
        *caps = refreshed;
    }
}

/// 域 C：cuBLAS 运行库（缺失 DLL → pip 安装 → 复制 DLL → 复检）。
pub async fn fix_cublas(state: &AppState) -> AppResult<Value> {
    fix_cublas_cancellable(state, None).await
}

/// 可被外部取消源（如模型下载预检）中断的 cuBLAS 修复入口（N1）。
pub async fn fix_cublas_cancellable(
    state: &AppState,
    extra_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> AppResult<Value> {
    // 与 FFmpeg 修复共用 Bin 资源锁；cuBLAS DLL 落位到 tela/bin/，互斥由资源锁保证；与下载模型可并行。
    let handle = state.queue.acquire_task(
        "修复 cuBLAS",
        crate::queue::SystemTaskKind::Cublas,
        &[crate::queue::ResourceKey::Bin],
    )?;
    state.register_cancel_token(&handle.id, handle.cancel_token.clone());
    let result = fix_cublas_inner(state, Some(&handle.id), extra_cancel.clone()).await;
    let cancelled = state.is_task_cancelled(&handle.id)
        || extra_cancel
            .as_ref()
            .map(|f| f.load(std::sync::atomic::Ordering::SeqCst))
            .unwrap_or(false);
    state.unregister_cancel_token(&handle.id);
    state.queue.release_task(&handle.id);
    crate::task::wake_worker_after_system_task(state);
    if cancelled {
        return Err(AppError::Cancelled);
    }
    result
}

fn missing_cuda_dlls(state: &AppState) -> Vec<String> {
    let must = ["cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll"];
    let mut missing = Vec::new();
    for dll in must {
        let in_bin = state.paths.tela_bin_dir.join(dll);
        if in_bin.is_file() || find_tool(dll).is_some() {
            continue;
        }
        missing.push(dll.to_string());
    }
    missing
}

async fn fix_cublas_inner(
    state: &AppState,
    task_id: Option<&str>,
    extra_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> AppResult<Value> {
    let ticker = CancelTicker::spawn(state, task_id, extra_cancel);
    let missing = missing_cuda_dlls(state);
    if missing.is_empty() {
        return Ok(json!({"ok": true, "installed": [], "detail": "CUDA/cuBLAS 运行库已就绪"}));
    }
    push_line(state, &format!("缺失 CUDA DLL：{}", missing.join(", ")));

    // 找一个可用的 python/pip（工具链无关，走 PATH）。
    let python = find_tool("python").or_else(|| find_tool("py")).ok_or_else(|| {
        AppError::env_dep_missing(
            "Python/pip（用于安装 NVIDIA CUDA 运行库 wheel）",
            "安装 Python 3.10+ 并勾选 pip，或使用官网 Python 安装包；装完重试",
        )
    })?;
    let packages = ["nvidia-cuda-runtime-cu12", "nvidia-cublas-cu12"];
    let mirrors = [
        "https://pypi.tuna.tsinghua.edu.cn/simple",
        "https://pypi.org/simple",
    ];
    let mut installed_pkgs = Vec::new();
    let mut last_err = String::new();
    'outer: for pkg in packages {
        for mirror in mirrors {
            if is_cancelled(state, task_id, Some(&ticker.flag)) {
                return Err(AppError::Cancelled);
            }
            let args = vec![
                "-m".to_string(), "pip".to_string(), "install".to_string(),
                "--index-url".to_string(), mirror.to_string(),
                "--disable-pip-version-check".to_string(), pkg.to_string(),
            ];
            let py = python.clone();
            let flag_c = ticker.flag.clone();
            let res = tokio::task::spawn_blocking(move || {
                run_capture_cancellable(&py, &args, &HashMap::new(), Some(flag_c.as_ref()))
            })
            .await;
            match res {
                Ok(Ok((code, _, _))) if code == 0 => {
                    installed_pkgs.push(pkg.to_string());
                    continue 'outer;
                }
                Ok(Err(AppError::Cancelled)) => return Err(AppError::Cancelled),
                Ok(Ok((_, _, stderr))) => last_err = decode_utf8_or_gbk(stderr.as_bytes()),
                Ok(Err(e)) => last_err = e.detail(),
                Err(e) => last_err = e.to_string(),
            }
        }
    }
    if is_cancelled(state, task_id, Some(&ticker.flag)) {
        return Err(AppError::Cancelled);
    }
    if installed_pkgs.is_empty() {
        return Err(AppError::env_dep_missing(
            "NVIDIA CUDA/cuBLAS 运行库",
            format!("pip 安装失败（{}）。可手动 pip install nvidia-cuda-runtime-cu12 nvidia-cublas-cu12 后重试", last_err),
        ));
    }

    // 从 site-packages 复制 DLL 到 tela/bin/（与 tela.exe 同目录，尽力而为，失败给明确路径）。
    // N1：python 探测与 DLL 拷贝放入 spawn_blocking，避免同步 run_capture/文件拷贝阻塞 async 线程。
    let copy_state = state.clone();
    let copy_flag = ticker.flag.clone();
    let copied = tokio::task::spawn_blocking(move || {
        copy_cuda_dlls_to_bin(&copy_state, Some(copy_flag.as_ref()))
    })
    .await
    .unwrap_or_default();
    if is_cancelled(state, task_id, Some(&ticker.flag)) {
        return Err(AppError::Cancelled);
    }
    let remaining = missing_cuda_dlls(state);
    if !remaining.is_empty() {
        return Err(AppError::env_dep_missing(
            format!("CUDA DLL 仍不可见：{}", remaining.join(", ")),
            format!("已将 wheel 安装到 Python 环境（{}），但 DLL 复制不完整。请手动从 Python 的 site-packages/nvidia/*/bin/ 复制这些 DLL 到 tela/bin/ 后重试", copied.join(", ")),
        ));
    }
    Ok(json!({
        "ok": true,
        "installed": installed_pkgs,
        "dlls": copied,
        "detail": "cuBLAS/CUDA 运行库已安装到 tela/bin/ 并复检通过",
    }))
}

/// 尽力从 Python site-packages 的 nvidia/*/bin/ 复制 CUDA DLL 到 tela/bin/（tela.exe 同目录）。
fn copy_cuda_dlls_to_bin(state: &AppState, cancel: Option<&std::sync::atomic::AtomicBool>) -> Vec<String> {
    let mut copied = Vec::new();
    let is_cancelled_now = || cancel.map(|f| f.load(std::sync::atomic::Ordering::SeqCst)).unwrap_or(false);
    if is_cancelled_now() {
        return copied;
    }
    let python = match find_tool("python").or_else(|| find_tool("py")) {
        Some(p) => p,
        None => return copied,
    };
    let args = vec![
        "-c".to_string(),
        "import sysconfig;print(sysconfig.get_paths()['purelib'])".to_string(),
    ];
    let purelib = run_capture_cancellable(&python, &args, &HashMap::new(), cancel)
        .ok()
        .map(|(_, out, _)| PathBuf::from(out.trim().to_string()))
        .unwrap_or_default();
    if is_cancelled_now() || purelib.as_os_str().is_empty() || !purelib.is_dir() {
        return copied;
    }
    let nvidia_root = purelib.join("nvidia");
    let entries = match fs::read_dir(&nvidia_root) {
        Ok(e) => e,
        Err(_) => return copied,
    };
    let _ = fs::create_dir_all(&state.paths.tela_bin_dir);
    for entry in entries.flatten() {
        if is_cancelled_now() {
            return copied;
        }
        let bin_dir = entry.path().join("bin");
        if !bin_dir.is_dir() {
            continue;
        }
        if let Ok(files) = fs::read_dir(&bin_dir) {
            for f in files.flatten() {
                let p = f.path();
                let is_dll = p.extension().and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("dll"))
                    .unwrap_or(false);
                if !is_dll {
                    continue;
                }
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !name.to_ascii_lowercase().starts_with("cu") {
                    continue;
                }
                let dst = state.paths.tela_bin_dir.join(name);
                if fs::copy(&p, &dst).is_ok() {
                    copied.push(name.to_string());
                }
            }
        }
    }
    copied
}

/// POST /api/fix-all-env：串行 cuBLAS → FFmpeg，单项失败不阻断，汇总。
pub async fn fix_all_env(state: &AppState) -> AppResult<Value> {
    // Q6：整体持 Bin 锁一次，内部仍按 cuBLAS → FFmpeg 串行，不拆不并行。
    let handle = state.queue.acquire_task(
        "一键修复环境",
        crate::queue::SystemTaskKind::FixAll,
        &[crate::queue::ResourceKey::Bin],
    )?;
    state.register_cancel_token(&handle.id, handle.cancel_token.clone());
    let task_id = handle.id.clone();

    let cublas = match fix_cublas_inner(state, Some(&task_id), None).await {
        Ok(v) => v,
        Err(e) => json!({"ok": false, "detail": e.detail()}),
    };
    let cfg = state.config_snapshot();
    let ffmpeg = match fix_ffmpeg_inner(state, false, cfg.ffmpeg_skip_path, Some(&task_id), None).await {
        Ok(v) => v,
        Err(e) => json!({"ok": false, "detail": e.detail()}),
    };
    state.unregister_cancel_token(&task_id);
    state.queue.release_task(&task_id);
    crate::task::wake_worker_after_system_task(state);

    // ffmpeg 成功时返回的是 FfmpegCaps（无 detail），失败时才有 detail；按实际结果生成汇总文案。
    let ffmpeg_ok = ffmpeg["ok"].as_bool().unwrap_or(false);
    let ffmpeg_detail = if ffmpeg_ok {
        let has_x264 = ffmpeg["has_libx264"].as_bool().unwrap_or(false);
        let path_added = ffmpeg["path_added"].as_bool().unwrap_or(false);
        json!(format!(
            "FFmpeg 环境已就绪（libx264={}{}）",
            if has_x264 { "是" } else { "否" },
            if path_added { "，已写入用户 PATH" } else { "" }
        ))
    } else {
        ffmpeg["detail"].clone()
    };
    let results = json!([
        {"name": "cublas", "ok": cublas["ok"].as_bool().unwrap_or(false), "detail": cublas["detail"].clone()},
        {"name": "ffmpeg", "ok": ffmpeg_ok, "detail": ffmpeg_detail},
    ]);
    Ok(json!({
        "ok": cublas["ok"].as_bool().unwrap_or(false) && ffmpeg["ok"].as_bool().unwrap_or(false),
        "cublas": cublas,
        "ffmpeg": ffmpeg,
        "results": results,
    }))
}

/// 仅把 bin 目录增量合并进当前进程 PATH：绝不用注册表 current 整体替换，
/// 避免抹掉进程内临时 PATH 项；已在 PATH 时 no-op。
#[cfg(windows)]
fn ensure_process_path_contains(bin_dir: &Path) {
    if crate::paths::is_dir_in_path(bin_dir) {
        return;
    }
    let bin = bin_dir
        .to_string_lossy()
        .trim_end_matches('\\')
        .trim_end_matches('/')
        .trim()
        .to_string();
    if bin.is_empty() {
        return;
    }
    let current = std::env::var_os("PATH").unwrap_or_default();
    let current = current.to_string_lossy();
    let trimmed = current.trim_end_matches(';');
    let merged = if trimmed.is_empty() {
        bin
    } else {
        format!("{};{}", trimmed, bin)
    };
    std::env::set_var("PATH", merged);
}

/// 注册表字符串值（REG_SZ / REG_EXPAND_SZ）按 UTF-16LE 字节解码。
/// 不能复用 decode_utf8_or_gbk：UTF-16LE 的 ASCII 字节含 0x00，会被 from_utf8 误判合法并产出带 NUL 的字符串。
pub(crate) fn decode_reg_sz_bytes(buf: &[u8]) -> String {
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&units)
        .trim_end_matches('\0')
        .to_string()
}

/// 写用户级 PATH（HKCU\Environment）+ WM_SETTINGCHANGE；不改系统级、不需管理员。
#[cfg(windows)]
pub fn write_user_path(bin_dir: &Path) -> AppResult<bool> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    let bin = bin_dir.to_string_lossy().to_string();
    unsafe {
        let mut hkey: HKEY = 0 as HANDLE;
        let subkey: Vec<u16> = "Environment\0".encode_utf16().collect();
        let rc = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut hkey,
        );
        if rc != 0 {
            return Err(AppError::Other(format!("打开用户环境变量失败（code {}）", rc)));
        }
        let name: Vec<u16> = "Path\0".encode_utf16().collect();
        let mut kind: u32 = 0;
        let mut size: u32 = 0;
        let q = RegQueryValueExW(hkey, name.as_ptr(), std::ptr::null(), &mut kind, std::ptr::null_mut(), &mut size);
        // ERROR_FILE_NOT_FOUND（2）表示用户 PATH 尚未创建；其它读取错误绝不能当成空串回写，否则会清空原 PATH。
        let current = if q == 0 && size > 0 {
            let mut buf = vec![0u8; size as usize];
            let mut q2 = RegQueryValueExW(hkey, name.as_ptr(), std::ptr::null(), &mut kind, buf.as_mut_ptr(), &mut size);
            // 两次查询之间长度变化会返回 ERROR_MORE_DATA（234）：按新长度重试一次。
            if q2 == 234 {
                buf.resize(size as usize, 0);
                q2 = RegQueryValueExW(hkey, name.as_ptr(), std::ptr::null(), &mut kind, buf.as_mut_ptr(), &mut size);
            }
            if q2 != 0 {
                RegCloseKey(hkey);
                return Err(AppError::Other(format!("读取用户 PATH 失败（code {}）", q2)));
            }
            let used = (size as usize).min(buf.len());
            decode_reg_sz_bytes(&buf[..used])
        } else if q == 2 || size == 0 {
            String::new()
        } else {
            RegCloseKey(hkey);
            return Err(AppError::Other(format!("读取用户 PATH 失败（code {}）", q)));
        };
        // 与 hw.rs 的 ffmpeg_in_path 判断共用规范化键，避免大小写/斜杠/尾斜杠导致重复写入或误判。
        let already = current
            .split(';')
            .any(|p| crate::paths::path_key(Path::new(p)) == crate::paths::path_key(bin_dir));
        if !already {
            let new_value = if current.trim().is_empty() {
                bin.clone()
            } else {
                format!("{};{}", current.trim_end_matches(';'), bin)
            };
            let wide: Vec<u16> = new_value.encode_utf16().chain(std::iter::once(0)).collect();
            let byte_len = (wide.len() * 2) as u32;
            let set = RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_EXPAND_SZ,
                wide.as_ptr() as *const u8,
                byte_len,
            );
            RegCloseKey(hkey);
            if set != 0 {
                return Err(AppError::Other(format!("写入用户 PATH 失败（code {}）", set)));
            }
            let env_wide: Vec<u16> = "Environment\0".encode_utf16().collect();
            let mut result: usize = 0;
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                env_wide.as_ptr() as isize,
                SMTO_ABORTIFHUNG as u32,
                3000,
                &mut result,
            );
            // 同步更新当前进程 PATH：只追加 bin，不整体替换注册表值。
            ensure_process_path_contains(bin_dir);
            Ok(true)
        } else {
            RegCloseKey(hkey);
            // 注册表已有 bin，但进程可能是写入前启动的，仍需增量同步当前进程 PATH。
            ensure_process_path_contains(bin_dir);
            Ok(false)
        }
    }
}

#[cfg(not(windows))]
pub fn write_user_path(_bin_dir: &Path) -> AppResult<bool> {
    // 非 Windows 不写注册表，返回 false（结构化降级，不静默成功）。
    Ok(false)
}

/// P3-04：写/清用户级持久环境变量 TELA_MODELS（HKCU\Environment）。
/// 仅当用户在设置中开启 `tela_models_persist` 时由 settings 路径调用；默认关，
/// "配置即权威"行为不变。values 为 None 时删除该变量。
#[cfg(windows)]
pub fn set_persistent_models(models_dir: Option<&str>) -> AppResult<bool> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };
    unsafe {
        let mut hkey: HKEY = 0 as HANDLE;
        let subkey: Vec<u16> = "Environment\0".encode_utf16().collect();
        let rc = RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut hkey);
        if rc != 0 {
            return Err(AppError::Other(format!("打开用户环境变量失败（code {}）", rc)));
        }
        let name: Vec<u16> = "TELA_MODELS\0".encode_utf16().collect();
        let result = match models_dir {
            Some(dir) if !dir.trim().is_empty() => {
                let wide: Vec<u16> = dir.trim().encode_utf16().chain(std::iter::once(0)).collect();
                RegSetValueExW(hkey, name.as_ptr(), 0, REG_SZ, wide.as_ptr() as *const u8, (wide.len() * 2) as u32)
            }
            _ => RegDeleteValueW(hkey, name.as_ptr()),
        };
        RegCloseKey(hkey);
        if result != 0 {
            return Err(AppError::Other(format!("写入用户级 TELA_MODELS 失败（code {}）", result)));
        }
        // 广播环境变更（WM_SETTINGCHANGE）。
        let env_wide: Vec<u16> = "Environment\0".encode_utf16().collect();
        let mut out: usize = 0;
        SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, env_wide.as_ptr() as isize,
            SMTO_ABORTIFHUNG as u32, 3000, &mut out);
        Ok(true)
    }
}

#[cfg(not(windows))]
pub fn set_persistent_models(_models_dir: Option<&str>) -> AppResult<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reg_sz_utf16le_decode_preserves_paths() {
        let encode = |s: &str| -> Vec<u8> {
            s.encode_utf16().chain(std::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect()
        };
        let ascii = encode(r"C:\Windows\system32;D:\Tools");
        assert_eq!(decode_reg_sz_bytes(&ascii), r"C:\Windows\system32;D:\Tools");
        let chinese = encode(r"C:\用户\工具;D:\模型");
        assert_eq!(decode_reg_sz_bytes(&chinese), r"C:\用户\工具;D:\模型");
        assert_eq!(decode_reg_sz_bytes(b""), "");
        assert_eq!(decode_reg_sz_bytes(&[0u8; 4]), "");
    }

    #[test]
    fn ffmpeg_source_order() {
        assert_eq!(FFMPEG_SOURCES.len(), 4);
        assert!(FFMPEG_SOURCES[0].url.contains("gh-proxy.com"));
        assert!(FFMPEG_SOURCES[1].url.contains("ghproxy.net"));
        assert!(FFMPEG_SOURCES[2].url.starts_with("https://github.com/"));
        assert!(FFMPEG_SOURCES[3].url.contains("gyan.dev"));
        for src in FFMPEG_SOURCES {
            assert!(!src.sha256_urls.is_empty(), "每个源都必须有 SHA-256 校验清单: {}", src.label);
            assert!(src.archive_name.ends_with(".zip"));
        }
        assert!(WINGET_CMD.contains("Gyan.FFmpeg.Essentials"));
        assert!(WINGET_FALLBACK_CMD.contains("Gyan.FFmpeg"));
    }

    #[test]
    fn parse_expected_sha256_supports_manifest_and_bare_hash() {
        let hash = "42a3b784a3d640bb98a562ef8081e7ac85cf229d2e95ca961c58da07715a2439";
        let manifest = format!(
            "0000000000000000000000000000000000000000000000000000000000000000  other.zip\n{}  ffmpeg-master-latest-win64-gpl.zip\n",
            hash
        );
        assert_eq!(
            parse_expected_sha256(&manifest, "ffmpeg-master-latest-win64-gpl.zip").as_deref(),
            Some(hash)
        );
        assert_eq!(parse_expected_sha256("not-a-hash\n", "x.zip"), None);
        let bare = "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd\n";
        assert_eq!(
            parse_expected_sha256(bare, "ffmpeg-release-essentials.zip").as_deref(),
            Some("b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd")
        );
    }

    #[test]
    fn ffmpeg_caps_json_shape() {
        let caps = FfmpegCaps {
            ok: true,
            has_libx264: true,
            ffmpeg_path: "ffmpeg/ffmpeg.exe".into(),
            ffprobe_path: "ffmpeg/ffprobe.exe".into(),
            version: "ffmpeg version 7.0".into(),
            path_added: false,
        };
        let j = caps.to_json();
        assert_eq!(j["ok"], true);
        assert_eq!(j["has_libx264"], true);
        assert!(j.get("path_added").is_some());
    }

    #[test]
    fn ffmpeg_caps_cache_roundtrip() {
        // P2-3 行为级证据：to_json -> from_json 无损（mtime 命中时零子进程复用同一结果）。
        let caps = FfmpegCaps {
            ok: true,
            has_libx264: true,
            ffmpeg_path: "C:\\bin\\ffmpeg.exe".into(),
            ffprobe_path: "C:\\bin\\ffprobe.exe".into(),
            version: "ffmpeg version 7.1".into(),
            path_added: true,
        };
        let restored = FfmpegCaps::from_json(&caps.to_json());
        assert_eq!(restored.ok, caps.ok);
        assert_eq!(restored.has_libx264, caps.has_libx264);
        assert_eq!(restored.ffmpeg_path, caps.ffmpeg_path);
        assert_eq!(restored.version, caps.version);
        assert_eq!(restored.path_added, caps.path_added);
    }

    #[test]
    fn find_tool_scans_path_without_spawn() {
        // P2-3 行为级证据：find_tool 改 PATH 文件扫描，不执行 --version（0 子进程）。
        // 用一个 PATH 中必然存在的工具名验证返回完整路径。
        let found = crate::process::find_tool("cmd");
        #[cfg(windows)]
        assert!(found.is_some(), "PATH 文件扫描应找到 cmd.exe");
        if let Some(path) = found {
            assert!(std::path::Path::new(&path).is_file(), "find_tool 应返回真实文件路径");
        }
    }

    #[test]
    fn missing_dll_detection_empty_bin() {
        let root = std::env::temp_dir().join(format!("tela_envfix_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&root);
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        let _missing = missing_cuda_dlls(&state);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn n4_is_cancelled_with_task_id_ignores_global_render_flag() {
        let root = std::env::temp_dir().join(format!(
            "tela_envfix_cancel_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        *state.cancel_flag.lock().unwrap() = true;
        state.queue.set_cancel_flag(true);
        // 带 task_id：全局渲染取消标志不得误停系统任务。
        assert!(!is_cancelled(&state, Some("sys-task-1"), None), "带 task_id 时必须忽略全局取消标志");
        // 无 task_id：保留旧行为（兼容全局取消入口）。
        assert!(is_cancelled(&state, None, None), "无 task_id 时全局标志仍生效");
        // 外部取消源（如下载任务取消）对带 task_id 的系统修复仍然有效。
        let extra = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        assert!(is_cancelled(&state, Some("sys-task-1"), Some(extra.as_ref())));
        // 清理全局标志后，带 task_id 且无取消源应返回 false。
        *state.cancel_flag.lock().unwrap() = false;
        state.queue.set_cancel_flag(false);
        assert!(!is_cancelled(&state, Some("sys-task-1"), None));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn localize_ffmpeg_components_copies_into_local_ffmpeg_dir() {
        let root = std::env::temp_dir().join(format!(
            "tela_envfix_localize_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let sys = root.join("system_tools");
        let _ = fs::create_dir_all(&sys);
        fs::write(sys.join("ffmpeg.exe"), b"FFMPEG_LOCAL_COPY").unwrap();
        fs::write(sys.join("ffprobe.exe"), b"FFPROBE_LOCAL_COPY").unwrap();
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        let mut caps = FfmpegCaps {
            ok: true,
            has_libx264: true,
            ffmpeg_path: sys.join("ffmpeg.exe").to_string_lossy().to_string(),
            ffprobe_path: sys.join("ffprobe.exe").to_string_lossy().to_string(),
            version: "ffmpeg version test".into(),
            path_added: false,
        };
        localize_ffmpeg_components(&state, &mut caps);
        assert_eq!(fs::read(root.join("ffmpeg/ffmpeg.exe")).unwrap(), b"FFMPEG_LOCAL_COPY");
        assert_eq!(fs::read(root.join("ffmpeg/ffprobe.exe")).unwrap(), b"FFPROBE_LOCAL_COPY");
        assert!(!root.join("bin/ffmpeg.exe").exists(), "不应写入根目录 bin/");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn validated_ffmpeg_calibration_requires_existing_matching_binaries() {
        let root = std::env::temp_dir().join(format!(
            "tela_ffmpeg_cal_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let ff_dir = root.join("ffmpeg");
        fs::create_dir_all(&ff_dir).unwrap();
        fs::write(ff_dir.join("ffmpeg.exe"), b"FFMPEG").unwrap();
        fs::write(ff_dir.join("ffprobe.exe"), b"FFPROBE").unwrap();
        let paths = crate::paths::AppPaths::from_root(root.clone());
        let mut cfg = Config::default();
        assert!(validated_calibrated_ffmpeg_dir(&paths, &cfg).is_none(), "未记录校准时必须返回未校准");
        cfg.ffmpeg_path_calibrated = true;
        cfg.ffmpeg_path_dir = ff_dir.to_string_lossy().to_string();
        let valid = validated_calibrated_ffmpeg_dir(&paths, &cfg);
        assert!(valid.is_some(), "记录目录存在且与当前 ffmpeg 一致时应通过校验");
        assert!(is_ffmpeg_path_calibrated(&paths, &cfg, &ff_dir));
        cfg.ffmpeg_skip_path = true;
        assert!(validated_calibrated_ffmpeg_dir(&paths, &cfg).is_none(), "skip_path 开启时不得自动恢复 PATH");
        cfg.ffmpeg_skip_path = false;
        cfg.ffmpeg_path_dir = root.join("other_dir").to_string_lossy().to_string();
        assert!(validated_calibrated_ffmpeg_dir(&paths, &cfg).is_none(), "记录目录不一致时必须重新校准");
        cfg.ffmpeg_path_dir = ff_dir.to_string_lossy().to_string();
        fs::remove_file(ff_dir.join("ffprobe.exe")).unwrap();
        assert!(validated_calibrated_ffmpeg_dir(&paths, &cfg).is_none(), "ffprobe 缺失时必须重新校准");
        let _ = fs::remove_dir_all(&root);
    }
}
