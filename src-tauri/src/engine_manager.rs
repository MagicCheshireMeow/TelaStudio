//! v0.5.26：Tela 引擎自动检测 / 硬件匹配 / 下载安装 / 更新。
//!
//! 设计说明：
//! - 引擎只认 exe 同级 `tela/bin/tela.exe`（经 `AppPaths.tela_exe`），不回落 PATH；
//! - 安装包来自 `sfumato-ai/tela` GitHub Releases（`cu134` / `cu128` 双变体）；
//! - 下载采用多源自动择优：国内公共 GitHub 镜像优先、GitHub 官方兜底，1 字节 Range 并发探测选最快可用线路，
//!   再用 4 并发 Range 分片 + 断点续传下载；单线路失败自动切换下一线路，全部失败才报错；
//! - 变体选择对齐上游 `install.ps1`：解析 `nvidia-smi` 的 CUDA Version，major >= 13 选 cu134，
//!   否则 cu128；nvidia-smi 不可用/显示 N/A 时先通过 CUDA 用户态驱动 API 兜底，
//!   仍读不到才默认 cu128；
//! - 下载 zip 解压到 exe 同级 `tela/` 子目录（仅解压 `bin/lib/assets/presets/include/LICENSE` 等必要顶层目录，
//!   保持根目录整洁；不触碰 `models/`、`outputs/`、`TelaStudio.conf`（及旧 `studio_config.json`）、`ffmpeg/`），
//!   完成后删除压缩包与临时目录。

use crate::app_state::AppState;
use crate::errors::{AppError, AppResult};
use crate::events::LogEvent;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const TELA_REPO: &str = "sfumato-ai/tela";
const TELA_RELEASE_API: &str = "https://api.github.com/repos/sfumato-ai/tela/releases/latest";
/// 国内可达的 GitHub Release 公共镜像前缀；下载前会并发探测可用性与延迟，按最快可用线路自动择优。
const ENGINE_MIRROR_PREFIXES: &[&str] = &[
    "https://gh-proxy.org/",
    "https://gh-proxy.com/",
    "https://ghproxy.net/",
];
const ENGINE_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const ENGINE_API_TIMEOUT: Duration = Duration::from_secs(8);
const RELEASE_CACHE_TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq, Eq)]
struct DownloadSource {
    label: String,
    url: String,
}

fn mirror_prefixed_url(prefix: &str, url: &str) -> String {
    format!("{}/{}", prefix.trim_end_matches('/'), url)
}

fn source_label(prefix: &str) -> String {
    let host = prefix
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .filter(|s| !s.is_empty())
        .unwrap_or(prefix);
    format!("国内镜像 {}", host)
}

fn configured_mirror_prefixes() -> Vec<String> {
    if let Ok(raw) = std::env::var("TELA_ENGINE_RELEASE_MIRRORS") {
        let items: Vec<String> = raw
            .split(',')
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
            .collect();
        if !items.is_empty() {
            return items;
        }
    }
    ENGINE_MIRROR_PREFIXES.iter().map(|s| s.to_string()).collect()
}

/// Build ordered download candidates. Public mirrors come first for GitHub release URLs, with the
/// official URL as the final fallback. Custom/local URLs (tests or TELA_ENGINE_RELEASE_BASE) are used as-is.
fn engine_download_sources(canonical: &str) -> Vec<DownloadSource> {
    if let Ok(base) = std::env::var("TELA_ENGINE_RELEASE_BASE") {
        if !base.trim().is_empty() {
            return vec![DownloadSource {
                label: "自定义源".to_string(),
                url: canonical.to_string(),
            }];
        }
    }
    if !canonical.starts_with("https://github.com/") {
        return vec![DownloadSource {
            label: "直链源".to_string(),
            url: canonical.to_string(),
        }];
    }
    let mut out = Vec::new();
    for prefix in configured_mirror_prefixes() {
        let url = mirror_prefixed_url(&prefix, canonical);
        let label = source_label(&prefix);
        if !out.iter().any(|s: &DownloadSource| s.url == url) {
            out.push(DownloadSource { label, url });
        }
    }
    out.push(DownloadSource {
        label: "GitHub 官方".to_string(),
        url: canonical.to_string(),
    });
    out
}

fn release_api_sources(api_url: &str) -> Vec<DownloadSource> {
    if !api_url.starts_with("https://api.github.com/") {
        return vec![DownloadSource {
            label: "自定义 API".to_string(),
            url: api_url.to_string(),
        }];
    }
    let mut out = vec![DownloadSource {
        label: "GitHub 官方 API".to_string(),
        url: api_url.to_string(),
    }];
    for prefix in configured_mirror_prefixes() {
        let url = mirror_prefixed_url(&prefix, api_url);
        let label = source_label(&prefix);
        if !out.iter().any(|s: &DownloadSource| s.url == url) {
            out.push(DownloadSource { label, url });
        }
    }
    out
}

async fn probe_download_sources(sources: &[DownloadSource]) -> Vec<Option<(Duration, u64)>> {
    let Ok(client) = reqwest::Client::builder()
        .user_agent(format!("TelaStudio/{}", crate::build_version::SEMVER_VERSION))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(ENGINE_PROBE_TIMEOUT)
        .build()
    else {
        return vec![None; sources.len()];
    };
    let client = &client;
    let futs = sources.iter().map(|src| {
        let url = src.url.clone();
        async move {
            let start = Instant::now();
            match crate::fastdl::probe_remote(client, &url, "", ENGINE_PROBE_TIMEOUT).await {
                Ok(info) => Some((start.elapsed(), info.total)),
                Err(_) => None,
            }
        }
    });
    futures_util::future::join_all(futs).await
}
// 硬件推荐（GPU 型号/驱动版本/推荐变体）在一次会话中极少变化；5 分钟缓存既能让
// About/重新检测拿到新驱动结果，也避免安装进度轮询反复拉起 nvidia-smi。
const HARDWARE_CACHE_TTL: Duration = Duration::from_secs(300);

/// 官方 Windows 预编译包包含的顶层条目白名单（小写比较）。
const ALLOWED_TOP_ENTRIES: &[&str] = &[
    "bin",
    "lib",
    "assets",
    "presets",
    "include",
    "license",
    "licenses",
    "third_party_notices.txt",
];
/// zip 解压防炸弹上限：条目数、单文件解压大小、总解压大小。
const MAX_ENGINE_ZIP_ENTRIES: usize = 60_000;
const MAX_ENGINE_ENTRY_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_ENGINE_UNPACKED_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// 引擎下载/安装单实例进度（前端轮询 `/api/engine/status` 的 `install` 字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineInstallState {
    pub active: bool,
    pub task_id: String,
    pub version: String,
    pub variant: String,
    pub asset: String,
    pub phase: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: f64,
    pub message: String,
    pub error: String,
}

impl Default for EngineInstallState {
    fn default() -> Self {
        EngineInstallState {
            active: false,
            task_id: String::new(),
            version: String::new(),
            variant: String::new(),
            asset: String::new(),
            phase: "idle".to_string(),
            downloaded_bytes: 0,
            total_bytes: 0,
            percent: 0.0,
            message: String::new(),
            error: String::new(),
        }
    }
}

/// 从 `nvidia-smi` 头部输出解析驱动 CUDA 版本（对齐上游 install.ps1 正则）。
pub fn parse_cuda_driver_version(output: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"CUDA (?:UMD )?Version:\s*(\d+)\.(\d+)").expect("valid CUDA regex")
    });
    re.captures(output)
        .map(|c| format!("{}.{}", c.get(1).map(|m| m.as_str()).unwrap_or("0"), c.get(2).map(|m| m.as_str()).unwrap_or("0")))
}

/// 将 CUDA Driver API 的整数版本（`1000*major + 10*minor`，如 13050）转成 `13.5`。
/// `cuDriverGetVersion` 在部分新版驱动上可读到真实版本，而 `nvidia-smi` 显示 `N/A`。
pub fn format_cuda_driver_version(raw: i32) -> Option<String> {
    if raw <= 0 {
        return None;
    }
    let major = raw / 1000;
    let minor = (raw % 1000) / 10;
    if major <= 0 {
        return None;
    }
    Some(format!("{}.{}", major, minor))
}

/// 根据驱动 CUDA 版本选择预编译变体（上游 install.ps1 规则）。
pub fn recommend_variant(driver_cuda: Option<&str>) -> &'static str {
    let major = driver_cuda
        .and_then(|s| s.trim().split('.').next())
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    if major >= 13 {
        "cu134"
    } else {
        "cu128"
    }
}

/// 驱动 CUDA 主版本（无/解析失败返回 0）。
fn driver_cuda_major(driver_cuda: Option<&str>) -> i32 {
    driver_cuda
        .and_then(|s| s.trim().split('.').next())
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0)
}

fn supports_prebuilt_fatbin(cc: i32) -> bool {
    // 官方 Windows 预编译包为 sm_86 / sm_89 / sm_120 多架构 fatbin；
    // cc<=0 表示未能读取 compute capability，交由上游默认规则处理。
    cc <= 0 || cc >= 86
}

/// 纯函数：基于硬件探测结果生成推荐包与兼容性说明。
pub fn hardware_recommendation(
    has_gpu: bool,
    gpu_name: &str,
    gpu_cc: i32,
    driver_version: &str,
    driver_cuda: Option<&str>,
) -> Value {
    let variant = recommend_variant(driver_cuda);
    let asset = format!("tela-windows-x86_64-{}.zip", variant);
    let driver_major = driver_cuda_major(driver_cuda);
    let mut compatibility = "supported";
    let mut prebuilt_supported = true;
    let mut auto_download_supported = true;
    let mut warning = String::new();
    let reason;

    if !has_gpu {
        compatibility = "no_gpu";
        warning = "未检测到 NVIDIA 显卡，将按上游默认规则选择 cu128 预编译包。".to_string();
        reason = format!(
            "nvidia-smi 不可用 → 默认 cu128 回退（{}）",
            asset
        );
    } else if gpu_cc == 75 {
        compatibility = "turing_source_build";
        prebuilt_supported = false;
        auto_download_supported = false;
        warning = "当前显卡为 Turing（sm_75），官方 Windows 预编译包仅含 sm_86/sm_89/sm_120；请前往发布页手动下载源码自行编译（-DCMAKE_CUDA_ARCHITECTURES=75）。".to_string();
        reason = "Turing (sm_75) 需要源码自编译，不自动下载预编译包".to_string();
    } else if !supports_prebuilt_fatbin(gpu_cc) {
        compatibility = "unsupported_arch";
        prebuilt_supported = false;
        auto_download_supported = false;
        warning = format!(
            "当前显卡 compute capability sm_{} 不在官方预编译包支持范围（sm_86/sm_89/sm_120）；请前往发布页查看手动下载或源码编译说明。",
            gpu_cc
        );
        reason = format!("sm_{} 不受官方预编译包支持", gpu_cc);
    } else if driver_cuda.is_some() && driver_major >= 13 {
        reason = format!(
            "检测到 {}（sm_{}），驱动 CUDA {} ≥ 13 → 推荐 {}（L2 hint 开启）",
            if gpu_name.trim().is_empty() { "NVIDIA GPU" } else { gpu_name },
            gpu_cc,
            driver_cuda.unwrap_or(""),
            variant
        );
    } else if driver_cuda.is_some() {
        reason = format!(
            "检测到 {}（sm_{}），驱动 CUDA {} < 13 → 推荐 {}",
            if gpu_name.trim().is_empty() { "NVIDIA GPU" } else { gpu_name },
            gpu_cc,
            driver_cuda.unwrap_or(""),
            variant
        );
    } else {
        reason = format!(
            "检测到 {}（sm_{}），但未能读取驱动的 CUDA 版本 → 默认 {}",
            if gpu_name.trim().is_empty() { "NVIDIA GPU" } else { gpu_name },
            gpu_cc,
            variant
        );
    }

    json!({
        "has_gpu": has_gpu,
        "gpu_name": gpu_name,
        "gpu_cc": gpu_cc,
        "driver_version": driver_version,
        "driver_cuda": driver_cuda.unwrap_or(""),
        "driver_cuda_major": driver_major,
        "recommended_variant": variant,
        "recommended_asset": asset,
        "fallback_variant": "cu128",
        "compatibility": compatibility,
        "prebuilt_supported": prebuilt_supported,
        "auto_download_supported": auto_download_supported,
        "warning": warning,
        "reason": reason,
    })
}

fn default_hardware_json() -> Value {
    hardware_recommendation(false, "", 0, "", None)
}

/// 读取/缓存本机硬件推荐（TTL 30s；复用 hw 模块统一 GPU 快照与 nvidia-smi 探测）。
pub fn hardware_snapshot(state: &AppState) -> Value {
    if let Ok(guard) = state.engine_hw_cache.read() {
        if let Some((at, cached)) = guard.as_ref() {
            if at.elapsed() < HARDWARE_CACHE_TTL {
                return cached.clone();
            }
        }
    }
    let device = state.config_snapshot().gpu_device;
    let gpu = crate::hw::engine_gpu_snapshot(state, device);
    let driver_cuda = crate::hw::driver_cuda_version();
    let (has_gpu, name, cc, driver_version) = match gpu.as_ref() {
        Some(g) => (
            true,
            g.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            g.get("compute_cap").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
            g.get("driver_version").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        ),
        None => (false, String::new(), 0, String::new()),
    };
    let hw = hardware_recommendation(has_gpu, &name, cc, &driver_version, driver_cuda.as_deref());
    if let Ok(mut guard) = state.engine_hw_cache.write() {
        *guard = Some((Instant::now(), hw.clone()));
    }
    hw
}

async fn hardware_snapshot_async(state: &AppState) -> Value {
    let s = state.clone();
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle
            .spawn_blocking(move || hardware_snapshot(&s))
            .await
            .unwrap_or_else(|_| default_hardware_json()),
        Err(_) => hardware_snapshot(state),
    }
}

/// 规范化并校验版本号（允许 v 前缀，输出三段纯数字版本；拒绝路径/URL 元字符）。
pub fn normalize_version(raw: &str) -> Option<String> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    if s.is_empty() || s.len() > 32 {
        return None;
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    {
        return None;
    }
    let core = s.split('-').next().unwrap_or(s);
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    Some(s.to_string())
}

fn asset_name_for_variant(variant: &str) -> AppResult<String> {
    match variant {
        "cu128" | "cu134" => Ok(format!("tela-windows-x86_64-{}.zip", variant)),
        _ => Err(AppError::invalid("CUDA 变体仅支持 cu128 或 cu134")),
    }
}

fn release_asset_url(version: &str, asset: &str) -> String {
    if let Ok(base) = std::env::var("TELA_ENGINE_RELEASE_BASE") {
        let base = base.trim().trim_end_matches('/');
        if !base.is_empty() {
            return format!("{}/v{}/{}", base, version, asset);
        }
    }
    format!(
        "https://github.com/{}/releases/download/v{}/{}",
        TELA_REPO, version, asset
    )
}

fn cache_release(state: &AppState, info: Value, checked: bool, error: &str, ttl_secs: u64) {
    let entry = json!({
        "checked": checked,
        "error": error,
        "ttl_secs": ttl_secs,
        "info": info,
    });
    if let Ok(mut guard) = state.engine_release_cache.write() {
        *guard = Some((Instant::now(), entry));
    }
}

fn read_cached_release(state: &AppState) -> Option<(Value, bool, String)> {
    let guard = state.engine_release_cache.read().ok()?;
    let (at, cached) = guard.as_ref()?;
    let ttl = cached
        .get("ttl_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(RELEASE_CACHE_TTL.as_secs());
    if at.elapsed() >= Duration::from_secs(ttl) {
        return None;
    }
    // 兼容直接预置原始 release 对象的测试/调用方：无 meta 视为已在线核对成功。
    if let Some(info) = cached.get("info").cloned() {
        let checked = cached.get("checked").and_then(|v| v.as_bool()).unwrap_or(true);
        let error = cached.get("error").and_then(|v| v.as_str()).unwrap_or("").to_string();
        Some((info, checked, error))
    } else {
        Some((cached.clone(), true, String::new()))
    }
}

async fn fetch_latest_release(state: &AppState, force: bool) -> (Value, bool, String) {
    let baseline = crate::build_version::SEMVER_VERSION.to_string();
    let fallback = json!({
        "version": baseline,
        "tag": format!("v{}", baseline),
        "release_url": format!("{}/tag/v{}", crate::updater::TELA_RELEASES_URL, baseline),
        "releases_url": crate::updater::TELA_RELEASES_URL,
        "assets": {},
    });
    if !force {
        if let Some(hit) = read_cached_release(state) {
            return hit;
        }
    }
    let api_url = std::env::var("TELA_ENGINE_RELEASE_API").unwrap_or_else(|_| TELA_RELEASE_API.to_string());
    let client = match reqwest::Client::builder()
        .user_agent(format!("TelaStudio/{}", baseline))
        .timeout(ENGINE_API_TIMEOUT)
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            let msg = format!("HTTP 客户端初始化失败: {}", e);
            cache_release(state, fallback.clone(), false, &msg, 120);
            return (fallback, false, msg);
        }
    };
    let mut payload_opt: Option<Value> = None;
    let mut last_err = String::new();
    for src in release_api_sources(&api_url) {
        let response = match client
            .get(&src.url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("无法连接 GitHub Releases（{}）: {}", src.label, e);
                continue;
            }
        };
        if !response.status().is_success() {
            last_err = format!(
                "GitHub Releases 返回 HTTP {}（{}）",
                response.status().as_u16(),
                src.label
            );
            continue;
        }
        match response.json::<Value>().await {
            Ok(v) if v.get("tag_name").is_some() => {
                payload_opt = Some(v);
                break;
            }
            Ok(_) => {
                last_err = format!("Releases JSON 缺少版本标签（{}）", src.label);
            }
            Err(e) => {
                last_err = format!("Releases JSON 解析失败（{}）: {}", src.label, e);
            }
        }
    }
    let Some(payload) = payload_opt else {
        cache_release(state, fallback.clone(), false, &last_err, 120);
        return (fallback, false, last_err);
    };
    let tag = payload.get("tag_name").and_then(|v| v.as_str()).unwrap_or("");
    let version = match normalize_version(tag) {
        Some(v) => v,
        None => {
            let msg = format!("Releases 版本标签无法识别: {}", tag);
            cache_release(state, fallback.clone(), false, &msg, 120);
            return (fallback, false, msg);
        }
    };
    let mut assets = serde_json::Map::new();
    let mut asset_digests = serde_json::Map::new();
    let (assets_parsed, digests_parsed) = asset_paths_from_payload(&payload);
    assets.extend(assets_parsed);
    asset_digests.extend(digests_parsed);
    let html_url = payload
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("{}/tag/v{}", crate::updater::TELA_RELEASES_URL, version));
    let info = json!({
        "version": version,
        "tag": format!("v{}", version),
        "release_url": html_url,
        "releases_url": crate::updater::TELA_RELEASES_URL,
        "assets": Value::Object(assets),
        "asset_digests": Value::Object(asset_digests),
        "published_at": payload.get("published_at").cloned().unwrap_or(Value::Null),
    });
    cache_release(state, info.clone(), true, "", RELEASE_CACHE_TTL.as_secs());
    (info, true, String::new())
}

fn asset_url_from_release(release: &Value, version: &str, variant: &str, asset: &str) -> String {
    if let Ok(base) = std::env::var("TELA_ENGINE_RELEASE_BASE") {
        let base = base.trim().trim_end_matches('/');
        if !base.is_empty() {
            return format!("{}/v{}/{}", base, version, asset);
        }
    }
    if release.get("version").and_then(|v| v.as_str()) == Some(version) {
        if let Some(url) = release
            .get("assets")
            .and_then(|a| a.get(variant))
            .and_then(|u| u.as_str())
            .filter(|u| !u.is_empty())
        {
            return url.to_string();
        }
    }
    release_asset_url(version, asset)
}

/// 从 GitHub Releases API 的 `assets[].digest` 提取 `sha256:<hex>` 期望值。
fn asset_digest_from_release(release: &Value, version: &str, variant: &str) -> Option<String> {
    if release.get("version").and_then(|v| v.as_str()) != Some(version) {
        return None;
    }
    let raw = release
        .get("asset_digests")
        .and_then(|m| m.get(variant))
        .and_then(|v| v.as_str())?
        .trim();
    let hex = raw
        .strip_prefix("sha256:")
        .or_else(|| raw.strip_prefix("SHA256:"))
        .unwrap_or(raw);
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

fn asset_paths_from_payload(payload: &Value) -> (serde_json::Map<String, Value>, serde_json::Map<String, Value>) {
    let mut assets = serde_json::Map::new();
    let mut asset_digests = serde_json::Map::new();
    if let Some(arr) = payload.get("assets").and_then(|v| v.as_array()) {
        for item in arr {
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let url = item.get("browser_download_url").and_then(|v| v.as_str()).unwrap_or("");
            let digest = item
                .get("digest")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            if name == "tela-windows-x86_64-cu128.zip" && !url.is_empty() {
                assets.insert("cu128".to_string(), json!(url));
                if let Some(d) = digest {
                    asset_digests.insert("cu128".to_string(), json!(d));
                }
            } else if name == "tela-windows-x86_64-cu134.zip" && !url.is_empty() {
                assets.insert("cu134".to_string(), json!(url));
                if let Some(d) = digest {
                    asset_digests.insert("cu134".to_string(), json!(d));
                }
            }
        }
    }
    (assets, asset_digests)
}

/// 指定旧版本安装时按 tag 查询该版本 release 的 digest（仅官方 API 路由）。
async fn fetch_release_info_by_tag(version: &str) -> Option<Value> {
    if std::env::var("TELA_ENGINE_RELEASE_API").is_ok() {
        return None;
    }
    let tag_api = TELA_RELEASE_API
        .replace("/releases/latest", &format!("/releases/tags/v{}", version));
    let client = reqwest::Client::builder()
        .user_agent(format!("TelaStudio/{}", crate::build_version::SEMVER_VERSION))
        .timeout(ENGINE_API_TIMEOUT)
        .build()
        .ok()?;
    for src in release_api_sources(&tag_api) {
        let resp = match client
            .get(&src.url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            _ => continue,
        };
        let Ok(payload) = resp.json::<Value>().await else { continue };
        let tag = payload.get("tag_name").and_then(|v| v.as_str()).unwrap_or("");
        if normalize_version(tag).as_deref() != Some(version) {
            continue;
        }
        let (assets, asset_digests) = asset_paths_from_payload(&payload);
        return Some(json!({
            "version": version,
            "tag": format!("v{}", version),
            "assets": Value::Object(assets),
            "asset_digests": Value::Object(asset_digests),
        }));
    }
    None
}

/// `/api/engine/status`：始终返回完整对象（离线/超时以基准版本兜底，不 500）。
pub async fn status_async(state: &AppState, force_remote: bool) -> AppResult<Value> {
    let installing = state
        .engine_install
        .lock()
        .map(|g| g.active)
        .unwrap_or(false);
    // 安装进度轮询期间直接复用最近一次硬件推荐（哪怕超过 TTL），绝不为进度查询新增子进程。
    let cached_hw_when_installing = if installing {
        state
            .engine_hw_cache
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|(_, hw)| hw.clone()))
    } else {
        None
    };
    let hardware = match cached_hw_when_installing {
        Some(hw) => hw,
        None => hardware_snapshot_async(state).await,
    };
    let (release, remote_checked, remote_error) = fetch_latest_release(state, force_remote).await;
    Ok(build_status_payload(
        state,
        &hardware,
        &release,
        remote_checked,
        &remote_error,
    ))
}

fn build_status_payload(
    state: &AppState,
    hardware: &Value,
    release: &Value,
    remote_checked: bool,
    remote_error: &str,
) -> Value {
    let exists = state.paths.tela_exe.is_file();
    let local_version = if exists {
        crate::hw::tela_version_cached(state)
    } else {
        String::new()
    };
    let baseline = crate::build_version::SEMVER_VERSION.to_string();
    let latest_version = release
        .get("version")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&baseline)
        .to_string();
    let variant = hardware
        .get("recommended_variant")
        .and_then(|v| v.as_str())
        .unwrap_or("cu128")
        .to_string();
    let asset = hardware
        .get("recommended_asset")
        .and_then(|v| v.as_str())
        .unwrap_or("tela-windows-x86_64-cu128.zip")
        .to_string();
    let download_url = asset_url_from_release(release, &latest_version, &variant, &asset);

    let local_tuple = crate::updater::parse_semver3(&local_version);
    let latest_tuple = crate::updater::parse_semver3(&latest_version);
    let (status, update_available, needs_attention, summary) = if !exists {
        (
            "missing",
            false,
            true,
            format!(
                "未检测到 Tela 引擎（tela/bin/tela.exe）；最新版本 v{}，推荐下载 {}（{}）。",
                latest_version, variant, asset
            ),
        )
    } else if local_tuple.is_none() {
        (
            "unknown",
            false,
            true,
            "已检测到 tela/bin/tela.exe，但版本读取失败或超时；可重新下载安装最新版本修复。".to_string(),
        )
    } else if latest_tuple.map(|l| local_tuple.unwrap() < l).unwrap_or(false) {
        (
            "update_available",
            true,
            true,
            format!(
                "检测到引擎更新：本机 v{} → 最新 v{}（推荐 {}）。",
                local_version, latest_version, variant
            ),
        )
    } else {
        (
            "up_to_date",
            false,
            false,
            format!("本机引擎 v{} 已是最新版本（最新 v{}）。", local_version, latest_version),
        )
    };

    let install = state
        .engine_install
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();

    json!({
        "ok": true,
        "status": status,
        "update_available": update_available,
        "needs_attention": needs_attention,
        "exists": exists,
        "local_version": local_version,
        "latest_version": latest_version,
        "latest_tag": release.get("tag").cloned().unwrap_or(json!(format!("v{}", latest_version))),
        "baseline_version": baseline,
        "best_version": baseline,
        "min_version": crate::updater::DEFAULT_MIN_TELA,
        "release_url": release.get("release_url").cloned().unwrap_or(json!(crate::updater::TELA_RELEASES_URL)),
        "releases_url": crate::updater::TELA_RELEASES_URL,
        "published_at": release.get("published_at").cloned().unwrap_or(Value::Null),
        "remote_checked": remote_checked,
        "remote_error": remote_error,
        "summary": summary,
        "asset": {
            "variant": variant,
            "name": asset,
            "download_url": download_url,
            "alternatives": {
                "cu128": format!("tela-windows-x86_64-cu128.zip"),
                "cu134": format!("tela-windows-x86_64-cu134.zip"),
            }
        },
        "hardware": hardware,
        "install": install,
        "tela_exe": state.paths.tela_exe.to_string_lossy().to_string(),
    })
}

/// `/api/engine/install`：校验请求 → 占系统任务锁 → 后台下载/解压/替换并清理。
pub async fn start_install(state: &AppState, body: &Value) -> AppResult<Value> {
    {
        let guard = state
            .engine_install
            .lock()
            .map_err(|_| AppError::Other("引擎安装状态锁获取失败".to_string()))?;
        if guard.active {
            return Err(AppError::busy("已有 Tela 引擎下载/安装任务正在进行"));
        }
    }
    let hardware = hardware_snapshot_async(state).await;
    if hardware.get("auto_download_supported").and_then(|v| v.as_bool()) != Some(true) {
        let warning = hardware
            .get("warning")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("当前显卡不支持自动下载官方预编译引擎，请前往发布页手动下载或源码编译。");
        return Err(AppError::Engine(warning.to_string()));
    }

    let raw_version = body.get("version").and_then(|v| v.as_str()).unwrap_or("").trim();
    let (release, _, _) = fetch_latest_release(state, false).await;
    let version = if raw_version.is_empty() {
        release
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or(crate::build_version::SEMVER_VERSION)
            .to_string()
    } else {
        normalize_version(raw_version)
            .ok_or_else(|| AppError::invalid("引擎版本号格式非法（示例：0.5.26）"))?
    };

    let raw_variant = body.get("variant").and_then(|v| v.as_str()).unwrap_or("").trim();
    let variant = if raw_variant.is_empty() {
        hardware
            .get("recommended_variant")
            .and_then(|v| v.as_str())
            .unwrap_or("cu128")
            .to_string()
    } else {
        match raw_variant {
            "cu128" | "cu134" => raw_variant.to_string(),
            _ => return Err(AppError::invalid("CUDA 变体仅支持 cu128 或 cu134")),
        }
    };
    let asset = asset_name_for_variant(&variant)?;
    let url = asset_url_from_release(&release, &version, &variant, &asset);
    let mut expected_sha256 = asset_digest_from_release(&release, &version, &variant);
    if expected_sha256.is_none() && !raw_version.is_empty() {
        // 指定版本（回退/旧版）时最新 release 的 digest 不适用，单独按 tag 查询。
        if let Some(tag_release) = fetch_release_info_by_tag(&version).await {
            expected_sha256 = asset_digest_from_release(&tag_release, &version, &variant);
        }
        if expected_sha256.is_none() {
            broadcast_line(
                state,
                &format!(
                    "未获取到 v{} 的官方 SHA-256 摘要（离线或镜像不可用），将继续依赖 zip 结构与可执行闸门校验",
                    version
                ),
            );
        }
    }

    let title = format!("下载 Tela 引擎 v{}", version);
    let handle = state.queue.acquire_task(
        &title,
        crate::queue::SystemTaskKind::Download,
        &[crate::queue::ResourceKey::Bin],
    )?;
    state.register_cancel_token(&handle.id, handle.cancel_token.clone());

    let initial = EngineInstallState {
        active: true,
        task_id: handle.id.clone(),
        version: version.clone(),
        variant: variant.clone(),
        asset: asset.clone(),
        phase: "queued".to_string(),
        downloaded_bytes: 0,
        total_bytes: 0,
        percent: 0.0,
        message: format!("准备多源择优下载 tela v{}（{}）", version, variant),
        error: String::new(),
    };
    if let Ok(mut guard) = state.engine_install.lock() {
        *guard = initial.clone();
    }
    broadcast_line(
        state,
        &format!(
            "检测到引擎包：tela v{} {} → {}（多源自动择优：国内镜像 + GitHub 官方）",
            version, variant, asset
        ),
    );

    let worker_state = state.clone();
    let worker_task_id = handle.id.clone();
    let worker_version = version.clone();
    let worker_variant = variant.clone();
    let worker_asset = asset.clone();
    let worker_url = url.clone();
    let worker_digest = expected_sha256.clone();
    tokio::spawn(async move {
        let result = download_and_install(
            &worker_state,
            &worker_task_id,
            &worker_version,
            &worker_variant,
            &worker_asset,
            &worker_url,
            worker_digest.as_deref(),
        )
        .await;
        let cancelled = worker_state.is_task_cancelled(&worker_task_id)
            || matches!(result, Err(AppError::Cancelled));
        // 先失效版本/CLI 能力/状态缓存，再标记 active=false，避免轮询看到完成态却读到旧版本缓存。
        if matches!(result, Ok(_)) {
            worker_state.invalidate_engine_cache();
        }
        if let Ok(mut guard) = worker_state.engine_install.lock() {
            match &result {
                Ok(_) => {
                    guard.active = false;
                    guard.phase = "done".to_string();
                    guard.percent = 100.0;
                    guard.message = format!("已安装 Tela 引擎 v{}（{}）", worker_version, worker_variant);
                    guard.error.clear();
                }
                Err(_) if cancelled => {
                    guard.active = false;
                    guard.phase = "cancelled".to_string();
                    guard.message = "引擎下载已取消".to_string();
                    guard.error.clear();
                }
                Err(err) => {
                    guard.active = false;
                    guard.phase = "error".to_string();
                    guard.error = err.detail();
                    guard.message = format!("引擎安装失败：{}", guard.error);
                }
            }
        }
        match &result {
            Ok(_) => {
                broadcast_line(
                    &worker_state,
                    &format!(
                        "Tela 引擎 v{}（{}）已安装到 {}，下载压缩包已删除。",
                        worker_version,
                        worker_variant,
                        worker_state.paths.root.to_string_lossy()
                    ),
                );
            }
            Err(_) if cancelled => {
                broadcast_line(&worker_state, "Tela 引擎下载已取消，已保留下载分片，下次安装可继续下载。");
            }
            Err(err) => {
                broadcast_line(
                    &worker_state,
                    &format!("Tela 引擎安装失败：{}", err.detail()),
                );
            }
        }
        worker_state.unregister_cancel_token(&worker_task_id);
        worker_state.queue.release_task(&worker_task_id);
        crate::task::wake_worker_after_system_task(&worker_state);
    });

    Ok(json!({
        "ok": true,
        "task_id": handle.id,
        "version": version,
        "variant": variant,
        "asset": asset,
        "download_url": url,
        "install": initial,
    }))
}

/// `/api/engine/cancel`：取消当前引擎下载任务（清理由后台任务完成）。
pub fn cancel_install(state: &AppState, body: &Value) -> AppResult<Value> {
    let task_id = body
        .get("task_id")
        .or_else(|| body.get("id"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            state
                .engine_install
                .lock()
                .ok()
                .map(|g| g.task_id.clone())
                .filter(|s| !s.is_empty())
        });
    let Some(task_id) = task_id else {
        return Ok(json!({"ok": true, "cancelled": false, "message": "当前没有引擎下载任务"}));
    };
    let cancelled = state.queue.cancel_task(&task_id);
    Ok(json!({"ok": true, "cancelled": cancelled, "task_id": task_id}))
}

fn broadcast_line(state: &AppState, text: &str) {
    state
        .events
        .broadcast(LogEvent::line(text.to_string()));
}

fn update_install<F: FnOnce(&mut EngineInstallState)>(state: &AppState, f: F) {
    if let Ok(mut guard) = state.engine_install.lock() {
        f(&mut guard);
    }
}

fn is_cancelled(state: &AppState, task_id: &str) -> bool {
    state.is_task_cancelled(task_id) || state.queue.is_task_cancelled(task_id)
}

/// Multi-source engine download: probe candidates concurrently, try fastest first, fallback on
/// failure. Uses FastDL 4-way Range chunks + bitmap resume and returns the winning source label.
async fn download_zip_with_fallback(
    state: &AppState,
    task_id: &str,
    version: &str,
    variant: &str,
    asset: &str,
    zip_path: &Path,
    sources: &[DownloadSource],
    expected_sha256: Option<&str>,
) -> AppResult<String> {
    if sources.is_empty() {
        return Err(AppError::Download("没有可用的引擎下载源".to_string()));
    }
    broadcast_line(
        state,
        &format!(
            "正在探测 {} 个引擎下载线路（国内镜像 + GitHub 官方）…",
            sources.len()
        ),
    );
    let probes = probe_download_sources(sources).await;
    for (i, src) in sources.iter().enumerate() {
        match probes[i] {
            Some((latency, total)) => broadcast_line(
                state,
                &format!(
                    "下载线路可用：{}（{} ms · {}）",
                    src.label,
                    latency.as_millis(),
                    format_bytes(total)
                ),
            ),
            None => broadcast_line(
                state,
                &format!("下载线路探测失败：{}（保留为后备线路）", src.label),
            ),
        }
    }
    let mut ranked: Vec<(usize, Option<(Duration, u64)>)> = probes.into_iter().enumerate().collect();
    ranked.sort_by_key(|(idx, probe)| match probe {
        Some((latency, _)) => (0u8, latency.as_millis() as u128, *idx),
        None => (1u8, 0u128, *idx),
    });

    let mut last_error = String::new();
    for (attempt, (idx, probe)) in ranked.iter().enumerate() {
        if is_cancelled(state, task_id) {
            return Err(AppError::Cancelled);
        }
        let src = &sources[*idx];
        // N2：只删除已完成的 zip（避免旧包干扰兜底逻辑）；保留 .fastdl.part/.fastdl.chunks，
        // 让 fastdl 依据 ETag 判断能否跨会话/跨线路续传（ETag 不同会自动重置位图与分片）。
        let _ = fs::remove_file(zip_path);
        let probe_total = probe.map(|(_, total)| total).unwrap_or(0);
        update_install(state, |g| {
            g.phase = "downloading".to_string();
            g.message = format!(
                "正在下载 tela v{}（{} · 线路：{}）…",
                version, variant, src.label
            );
            g.downloaded_bytes = 0;
            g.total_bytes = probe_total;
            g.percent = 0.0;
        });
        broadcast_line(
            state,
            &format!(
                "开始下载 {}（尝试 {}/{} · 线路：{}）…",
                asset,
                attempt + 1,
                ranked.len(),
                src.label
            ),
        );

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let ticker = {
            let tick_state = state.clone();
            let tick_task = task_id.to_string();
            let tick_flag = cancel_flag.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    if is_cancelled(&tick_state, &tick_task) {
                        tick_flag.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            })
        };
        let last_quarter = Arc::new(AtomicU64::new(0));
        let label_progress = src.label.clone();
        let on_progress = move |done: u64, total: u64| {
            let eff_total = if total > 0 { total } else { probe_total };
            let percent = if eff_total > 0 {
                ((done as f64 / eff_total as f64) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            update_install(state, |g| {
                g.downloaded_bytes = done;
                g.total_bytes = eff_total;
                g.percent = (percent * 10.0).round() / 10.0;
                g.message = if eff_total > 0 {
                    format!(
                        "正在下载 tela v{}（{} / {} · {:.1}% · {}）",
                        version,
                        format_bytes(done),
                        format_bytes(eff_total),
                        percent,
                        label_progress
                    )
                } else {
                    format!(
                        "正在下载 tela v{}（{} · {}）",
                        version,
                        format_bytes(done),
                        label_progress
                    )
                };
            });
            let quarter = if eff_total > 0 { (percent / 25.0).floor() as u64 } else { 0 };
            let prev = last_quarter.load(Ordering::Relaxed);
            if quarter > prev
                && quarter <= 4
                && last_quarter
                    .compare_exchange(prev, quarter, Ordering::SeqCst, Ordering::Relaxed)
                    .is_ok()
            {
                broadcast_line(
                    state,
                    &format!(
                        "引擎下载进度：{:.0}%（{} · {}）",
                        percent, asset, label_progress
                    ),
                );
            }
        };
        let label_log = src.label.clone();
        let on_log = move |line: &str| {
            broadcast_line(state, &format!("[{}] {}", label_log, line));
        };
        let mut cfg = crate::fastdl::DownloadConfig::default();
        if cfg.conns > 4 {
            cfg.conns = 4;
        }
        cfg.max_restarts = cfg.max_restarts.min(1);
        cfg.stall_seconds = cfg.stall_seconds.min(20.0);
        cfg.chunk_retries = cfg.chunk_retries.min(2);
        let result = crate::fastdl::download_model_file(
            crate::fastdl::Provider::Hf,
            &src.url,
            "",
            zip_path,
            &cfg,
            &cancel_flag,
            &on_log,
            &on_progress,
        )
        .await;
        ticker.abort();
        if is_cancelled(state, task_id) || matches!(result, Err(AppError::Cancelled)) {
            return Err(AppError::Cancelled);
        }
        match result {
            Ok(_) => {
                let size = fs::metadata(zip_path).map(|m| m.len()).unwrap_or(0);
                if size == 0 {
                    last_error = "下载的引擎压缩包为空".to_string();
                    broadcast_line(
                        state,
                        &format!("线路 {} 下载结果为空，自动切换下一线路…", src.label),
                    );
                    continue;
                }
                if let Some(expected) = expected_sha256 {
                    // P-7-3：大引擎包 SHA-256 移到 blocking 线程并支持分块取消。
                    let hash_path = zip_path.to_path_buf();
                    let hash_state = state.clone();
                    let hash_task_id = task_id.to_string();
                    let hash_result = tokio::task::spawn_blocking(move || {
                        crate::fsutil::sha256_file_hex_cancellable(&hash_path, || {
                            is_cancelled(&hash_state, &hash_task_id)
                        })
                    })
                    .await
                    .unwrap_or_else(|e| Err(AppError::Download(format!("校验线程失败: {}", e))));
                    match hash_result {
                        Ok(actual) if actual.eq_ignore_ascii_case(expected) => {}
                        Ok(actual) => {
                            last_error = format!(
                                "SHA-256 校验失败（期望 {}…，实际 {}…）",
                                &expected[..12.min(expected.len())],
                                &actual[..12.min(actual.len())]
                            );
                            broadcast_line(
                                state,
                                &format!(
                                    "线路 {} 的引擎包 {}，已丢弃并切换下一线路…",
                                    src.label, last_error
                                ),
                            );
                            let _ = fs::remove_file(zip_path);
                            continue;
                        }
                        Err(AppError::Cancelled) => return Err(AppError::Cancelled),
                        Err(e) => {
                            last_error = format!("计算 SHA-256 失败: {}", e.detail());
                            broadcast_line(
                                state,
                                &format!(
                                    "线路 {} 的引擎包无法校验（{}），切换下一线路…",
                                    src.label, last_error
                                ),
                            );
                            let _ = fs::remove_file(zip_path);
                            continue;
                        }
                    }
                } else {
                    broadcast_line(
                        state,
                        "发布元数据未提供 SHA-256 digest，将依赖 zip CRC 与解压白名单校验。",
                    );
                }
                broadcast_line(
                    state,
                    &format!(
                        "下载线路 {} 成功（{}）。",
                        src.label,
                        format_bytes(size)
                    ),
                );
                return Ok(src.label.clone());
            }
            Err(err) => {
                last_error = err.detail();
                broadcast_line(
                    state,
                    &format!(
                        "线路 {} 下载失败：{}；自动切换下一线路…",
                        src.label, last_error
                    ),
                );
            }
        }
    }
    Err(AppError::Download(format!(
        "全部 {} 个引擎下载源均失败（最后错误：{}）",
        sources.len(),
        last_error
    )))
}

/// 本地已下载的引擎 zip 是否可复用：仅在发布元数据提供 SHA-256 且实际摘要匹配时复用。
/// 这样“下载并校验成功、但解压/落位阶段失败（如磁盘满）”后重试无需重新下载数 GB 引擎包；
/// 摘要不匹配或无摘要时返回 false，由调用方删除旧包并重新下载（保留 fastdl 分片续传）。
fn cached_engine_zip_matches(
    zip_path: &Path,
    expected_sha256: Option<&str>,
    is_cancelled: impl FnMut() -> bool,
) -> bool {
    let Some(expected) = expected_sha256 else {
        return false;
    };
    if !zip_path.is_file() {
        return false;
    }
    match crate::fsutil::sha256_file_hex_cancellable(zip_path, is_cancelled) {
        Ok(actual) => actual.eq_ignore_ascii_case(expected),
        Err(_) => false,
    }
}

/// 核心流程：下载到根目录下临时目录 → 安全解压到 staging → 校验 → 落位 → 清理压缩包。
async fn download_and_install(
    state: &AppState,
    task_id: &str,
    version: &str,
    variant: &str,
    asset: &str,
    url: &str,
    expected_sha256: Option<&str>,
) -> AppResult<Value> {
    let download_dir = state
        .paths
        .root
        .join(format!(".tela-engine-download-{}-{}", version, variant));
    let staging_dir = state
        .paths
        .root
        .join(format!(".tela-engine-stage-{}", task_id));
    // N2：download_dir 跨会话保留——失败/取消时保留 fastdl 的 .part/.chunks 分片，下次安装同一版本可直接续传；
    // 仅在安装成功或显式清理时删除。staging 是一次性解压目录，按 task_id 隔离，每次启动前清掉残留即可。
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&download_dir)?;

    let result = async {
        let zip_path = download_dir.join(asset);
        // 上次已下载并校验通过、但解压/落位失败时 zip 仍保留（N2 只删成功安装的目录）：
        // 先在 blocking 线程校验其 SHA-256，可复用则直接跳过网络下载。
        let reuse_cached = if zip_path.is_file() {
            let check_path = zip_path.clone();
            let check_state = state.clone();
            let check_task = task_id.to_string();
            let expected = expected_sha256.map(|s| s.to_string());
            tokio::task::spawn_blocking(move || {
                cached_engine_zip_matches(&check_path, expected.as_deref(), || {
                    is_cancelled(&check_state, &check_task)
                })
            })
            .await
            .unwrap_or(false)
        } else {
            false
        };
        if is_cancelled(state, task_id) {
            return Err(AppError::Cancelled);
        }
        let selected_source = if reuse_cached {
            "本地已校验缓存".to_string()
        } else {
            let _ = fs::remove_file(&zip_path);
            let sources = engine_download_sources(url);
            download_zip_with_fallback(
                state,
                task_id,
                version,
                variant,
                asset,
                &zip_path,
                &sources,
                expected_sha256,
            )
            .await?
        };
        if is_cancelled(state, task_id) {
            return Err(AppError::Cancelled);
        }
        let downloaded = fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
        if downloaded == 0 {
            return Err(AppError::Download("下载的引擎压缩包为空".to_string()));
        }
        update_install(state, |g| {
            g.downloaded_bytes = downloaded;
            g.total_bytes = if g.total_bytes > 0 { g.total_bytes } else { downloaded };
            g.phase = "extracting".to_string();
            g.message = format!("正在校验并解压引擎文件（来源：{}）…", selected_source);
            g.percent = 100.0;
        });
        if reuse_cached {
            broadcast_line(state, "复用本地已校验的引擎安装包，跳过重新下载，开始校验并解压…");
        } else {
            broadcast_line(
                state,
                &format!("下载完成（线路：{}），开始校验并解压引擎文件…", selected_source),
            );
        }

        // P-7-3：解压/落位/清理均为重文件 IO，移出 async worker 并支持条目级取消。
        let extract_zip = zip_path.clone();
        let extract_stage = staging_dir.clone();
        let extract_state = state.clone();
        let extract_task = task_id.to_string();
        let extract = tokio::task::spawn_blocking(move || {
            extract_engine_zip_cancellable(&extract_zip, &extract_stage, || {
                is_cancelled(&extract_state, &extract_task)
            })
        })
        .await
        .map_err(|e| AppError::Download(format!("解压线程失败: {}", e)))??;
        if is_cancelled(state, task_id) {
            return Err(AppError::Cancelled);
        }
        let apply_stage = staging_dir.clone();
        let apply_engine = state.paths.engine_dir.clone();
        let apply_state = state.clone();
        let apply_task = task_id.to_string();
        let applied = tokio::task::spawn_blocking(move || {
            apply_staging_dir_cancellable(&apply_stage, &apply_engine, || {
                is_cancelled(&apply_state, &apply_task)
            })
        })
        .await
        .map_err(|e| AppError::Download(format!("落位线程失败: {}", e)))??;
        if is_cancelled(state, task_id) {
            return Err(AppError::Cancelled);
        }
        if !state.paths.tela_exe.is_file() {
            return Err(AppError::Download(
                "解压完成后未找到 tela/bin/tela.exe".to_string(),
            ));
        }
        Ok(json!({
            "ok": true,
            "version": version,
            "variant": variant,
            "asset": asset,
            "installed_to": state.paths.engine_dir.to_string_lossy().to_string(),
            "tela_exe": state.paths.tela_exe.to_string_lossy().to_string(),
            "files": applied.files,
            "extracted_files": extract.files,
            "skipped_entries": extract.skipped,
            "zip_removed": true,
        }))
    }
    .await;

    // N2：staging 无论成功/失败/取消都清理；download_dir 只在成功后删除，
    // 失败/取消时保留分片（.part/.chunks）以支持跨会话断点续传（fastdl 会按 ETag 校验分片有效性）。
    let succeeded = result.is_ok();
    let cleanup_download = download_dir.clone();
    let cleanup_staging = staging_dir.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if succeeded {
            let _ = fs::remove_dir_all(&cleanup_download);
        }
        let _ = fs::remove_dir_all(&cleanup_staging);
    })
    .await;
    result
}

fn format_bytes(n: u64) -> String {
    if n >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", n as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{} B", n)
    }
}

fn is_allowed_top_entry(first: &str) -> bool {
    ALLOWED_TOP_ENTRIES.contains(&first.to_ascii_lowercase().as_str())
}

#[derive(Debug, Default, Clone)]
struct ExtractSummary {
    files: usize,
    skipped: usize,
}

#[cfg(test)]
fn extract_engine_zip(zip_path: &Path, staging_dir: &Path) -> AppResult<ExtractSummary> {
    extract_engine_zip_cancellable(zip_path, staging_dir, || false)
}

/// 安全解压：拒绝绝对路径 / 盘符 / `..` / NUL / 冒号 ADS；仅解压白名单顶层条目；
/// 校验必须包含 `bin/tela.exe`。P-7-3：条目/分块拷贝前检查取消，取消时清理半成品。
fn extract_engine_zip_cancellable<F: FnMut() -> bool>(
    zip_path: &Path,
    staging_dir: &Path,
    mut is_cancelled: F,
) -> AppResult<ExtractSummary> {
    let file = fs::File::open(zip_path)
        .map_err(|e| AppError::Download(format!("无法读取引擎压缩包: {}", e)))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| AppError::Download(format!("引擎压缩包解析失败: {}", e)))?;
    fs::create_dir_all(staging_dir)?;
    if archive.len() > MAX_ENGINE_ZIP_ENTRIES {
        return Err(AppError::Download(format!(
            "引擎压缩包条目过多（{} > {}），已拒绝解压",
            archive.len(),
            MAX_ENGINE_ZIP_ENTRIES
        )));
    }
    let mut summary = ExtractSummary::default();
    let mut has_tela_exe = false;
    let mut total_unpacked = 0u64;
    let mut seen_files: std::collections::HashSet<String> = std::collections::HashSet::new();

    for i in 0..archive.len() {
        if is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let mut entry = archive
            .by_index(i)
            .map_err(|e| AppError::Download(format!("引擎压缩包条目读取失败: {}", e)))?;
        let raw = entry.name().to_string();
        let normalized = raw.replace('\\', "/");
        let clean = normalized.trim_start_matches("./");
        if clean.is_empty() {
            continue;
        }
        if clean.starts_with('/') || clean.contains('\0') {
            return Err(AppError::invalid("引擎压缩包含非法绝对路径条目"));
        }
        let rel = Path::new(clean);
        if rel.is_absolute() {
            return Err(AppError::invalid("引擎压缩包含绝对路径条目"));
        }
        for comp in rel.components() {
            match comp {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(AppError::invalid("引擎压缩包含路径穿越条目"));
                }
                Component::Normal(part) => {
                    let s = part.to_string_lossy();
                    if s.contains(':') || s.contains('\0') {
                        return Err(AppError::invalid("引擎压缩包含非法路径字符"));
                    }
                }
                Component::CurDir => {}
            }
        }
        // 拒绝符号链接/设备文件条目（Windows 解压无意义且可能逃逸）。
        if entry
            .unix_mode()
            .map(|m| (m & 0o170000) == 0o120000)
            .unwrap_or(false)
        {
            return Err(AppError::invalid("引擎压缩包含符号链接条目"));
        }
        let first = clean.split('/').next().unwrap_or("");
        if !is_allowed_top_entry(first) {
            summary.skipped += 1;
            continue;
        }
        let dst = staging_dir.join(rel);
        if entry.is_dir() || clean.ends_with('/') {
            fs::create_dir_all(&dst)?;
            continue;
        }
        let declared = entry.size();
        if declared > MAX_ENGINE_ENTRY_BYTES {
            return Err(AppError::Download(format!(
                "引擎压缩包条目 {} 解压大小异常（{} bytes）",
                clean, declared
            )));
        }
        if !seen_files.insert(clean.to_ascii_lowercase()) {
            return Err(AppError::invalid(format!(
                "引擎压缩包含重复条目: {}",
                clean
            )));
        }
        let remaining = MAX_ENGINE_UNPACKED_BYTES.saturating_sub(total_unpacked);
        if remaining == 0 {
            return Err(AppError::Download(
                "引擎压缩包解压后总大小超过 16GB 限制".to_string(),
            ));
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(&dst)?;
        // P-7-3：手动分块拷贝（替代 io::copy），每 256KB 检查取消，避免大 DLL 解压中途无法取消。
        let mut copied = 0u64;
        let mut buf = [0u8; 256 * 1024];
        loop {
            if is_cancelled() {
                drop(out);
                let _ = fs::remove_file(&dst);
                return Err(AppError::Cancelled);
            }
            let allowance = remaining.saturating_sub(copied).saturating_add(1);
            if allowance == 0 {
                break;
            }
            let want = allowance.min(buf.len() as u64) as usize;
            let n = entry.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            copied += n as u64;
            if copied > remaining {
                break;
            }
        }
        if copied > remaining {
            drop(out);
            let _ = fs::remove_file(&dst);
            return Err(AppError::Download(
                "引擎压缩包解压后总大小超过 16GB 限制".to_string(),
            ));
        }
        out.flush()?;
        total_unpacked = total_unpacked.saturating_add(copied);
        summary.files += 1;
        if clean.eq_ignore_ascii_case("bin/tela.exe") {
            has_tela_exe = true;
        }
    }

    if !has_tela_exe {
        return Err(AppError::Download(
            "引擎压缩包中缺少 bin/tela.exe，疑似下载到错误文件".to_string(),
        ));
    }
    Ok(summary)
}

fn collect_staged_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> AppResult<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_staged_files(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|_| AppError::Other("staging 路径异常".to_string()))?
                .to_path_buf();
            out.push(rel);
        }
    }
    Ok(())
}

/// 将 staging 目录文件落位到 exe 同级 `tela/` 子目录：先覆盖 lib/assets/presets 等，最后替换 bin/tela.exe，
/// 降低中途失败导致引擎不可用的窗口；不触碰根目录的 models/、outputs/、TelaStudio.conf（及旧 studio_config.json）、ffmpeg/。
fn copy_file_to_dst(src: &Path, dst: &Path) -> AppResult<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            // 跨卷或目标已存在（Windows rename 不覆盖）：复制到同目录临时文件后原子替换。
            let name = dst
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".to_string());
            let tmp = dst.with_file_name(format!(
                ".{}.install.{}.{}.tmp",
                name,
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            match fs::copy(src, &tmp) {
                Ok(_) => {
                    if let Err(e) = crate::fsutil::atomic_replace(&tmp, dst) {
                        let _ = fs::remove_file(&tmp);
                        return Err(AppError::Io(std::io::Error::new(
                            e.kind(),
                            format!("{} ({})", e, first_err),
                        )));
                    }
                    let _ = fs::remove_file(src);
                    Ok(())
                }
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    Err(AppError::Io(e))
                }
            }
        }
    }
}

#[cfg(test)]
fn apply_staging_dir(staging_dir: &Path, engine_dir: &Path) -> AppResult<ExtractSummary> {
    apply_staging_dir_cancellable(staging_dir, engine_dir, || false)
}

/// P-7-3：落位前/每个文件落位前检查取消；取消时由既有回滚逻辑恢复已覆盖文件。
fn apply_staging_dir_cancellable<F: FnMut() -> bool>(
    staging_dir: &Path,
    engine_dir: &Path,
    mut is_cancelled: F,
) -> AppResult<ExtractSummary> {
    if is_cancelled() {
        return Err(AppError::Cancelled);
    }
    let mut rels = Vec::new();
    collect_staged_files(staging_dir, staging_dir, &mut rels)?;
    rels.sort_by_key(|rel| {
        let s = rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
        if s == "bin/tela.exe" {
            2
        } else if s.starts_with("bin/") {
            1
        } else {
            0
        }
    });
    fs::create_dir_all(engine_dir)?;
    // 落位前备份所有会被覆盖的旧文件；中途任何失败都逆序回滚，避免新旧混装。
    let backup_root = engine_dir
        .parent()
        .unwrap_or(engine_dir)
        .join(format!(
            ".tela-engine-backup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
    let file_count = rels.len();
    let mut applied: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    let run: AppResult<()> = (|| {
        for rel in &rels {
            if is_cancelled() {
                return Err(AppError::Cancelled);
            }
            let src = staging_dir.join(rel);
            let dst = engine_dir.join(rel);
            let mut backup = None;
            if dst.is_file() {
                let bak = backup_root.join(rel);
                if let Some(parent) = bak.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(&dst, &bak)?;
                backup = Some(bak);
            }
            if let Err(e) = copy_file_to_dst(&src, &dst) {
                // 当前文件若已被替换失败则无需处理；回滚由外层统一做。
                return Err(e);
            }
            applied.push((dst, backup));
        }
        Ok(())
    })();
    if let Err(err) = run {
        for (dst, backup) in applied.into_iter().rev() {
            if let Some(bak) = backup {
                let _ = crate::fsutil::atomic_replace(&bak, &dst);
            } else {
                let _ = fs::remove_file(&dst);
            }
        }
        let _ = fs::remove_dir_all(&backup_root);
        return Err(err);
    }
    let _ = fs::remove_dir_all(&backup_root);
    let mut summary = ExtractSummary::default();
    summary.files = file_count;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "tela_engine_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn make_test_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, content) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(content).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn parse_cuda_driver_version_handles_umd_and_plain() {
        let sample = "| NVIDIA-SMI 580.97 Driver Version: 580.97 CUDA UMD Version: 13.0 |";
        assert_eq!(parse_cuda_driver_version(sample).as_deref(), Some("13.0"));
        let sample2 = "Driver Version: 572.16   CUDA Version: 12.8";
        assert_eq!(parse_cuda_driver_version(sample2).as_deref(), Some("12.8"));
        assert_eq!(parse_cuda_driver_version("no version here"), None);
    }

    #[test]
    fn format_cuda_driver_version_encodes_major_minor() {
        assert_eq!(format_cuda_driver_version(13050).as_deref(), Some("13.5"));
        assert_eq!(format_cuda_driver_version(12080).as_deref(), Some("12.8"));
        assert_eq!(format_cuda_driver_version(12000).as_deref(), Some("12.0"));
        assert_eq!(format_cuda_driver_version(0), None);
        assert_eq!(format_cuda_driver_version(-1), None);
        assert_eq!(format_cuda_driver_version(999), None);
    }

    #[test]
    fn recommend_variant_matches_install_ps1_rules() {
        assert_eq!(recommend_variant(Some("13.0")), "cu134");
        assert_eq!(recommend_variant(Some("13.2")), "cu134");
        assert_eq!(recommend_variant(Some("12.8")), "cu128");
        assert_eq!(recommend_variant(Some("12.4")), "cu128");
        assert_eq!(recommend_variant(None), "cu128");
        assert_eq!(recommend_variant(Some("bad")), "cu128");
    }

    #[test]
    fn hardware_recommendation_covers_supported_turing_unsupported_and_fallback() {
        let rtx = hardware_recommendation(true, "NVIDIA GeForce RTX 4090", 89, "580.97", Some("13.0"));
        assert_eq!(rtx["recommended_variant"], "cu134");
        assert_eq!(rtx["recommended_asset"], "tela-windows-x86_64-cu134.zip");
        assert_eq!(rtx["compatibility"], "supported");
        assert_eq!(rtx["auto_download_supported"], true);
        assert_eq!(rtx["prebuilt_supported"], true);

        let old = hardware_recommendation(true, "RTX 3090", 86, "572.16", Some("12.8"));
        assert_eq!(old["recommended_variant"], "cu128");
        assert_eq!(old["auto_download_supported"], true);

        let turing = hardware_recommendation(true, "RTX 2080 Ti", 75, "551.00", Some("12.4"));
        assert_eq!(turing["compatibility"], "turing_source_build");
        assert_eq!(turing["auto_download_supported"], false);
        assert!(turing["warning"].as_str().unwrap().contains("sm_75"));

        let a100 = hardware_recommendation(true, "A100", 80, "535.00", Some("12.2"));
        assert_eq!(a100["compatibility"], "unsupported_arch");
        assert_eq!(a100["auto_download_supported"], false);

        let nogpu = hardware_recommendation(false, "", 0, "", None);
        assert_eq!(nogpu["compatibility"], "no_gpu");
        assert_eq!(nogpu["recommended_variant"], "cu128");
        assert_eq!(nogpu["auto_download_supported"], true);
    }

    #[test]
    fn normalize_version_rejects_unsafe_tokens() {
        assert_eq!(normalize_version("v0.5.26").as_deref(), Some("0.5.26"));
        assert_eq!(normalize_version("0.5.26").as_deref(), Some("0.5.26"));
        assert_eq!(normalize_version("0.5.26-rc1").as_deref(), Some("0.5.26-rc1"));
        assert!(normalize_version("0.5").is_none());
        assert!(normalize_version("0.5.26/../../x").is_none());
        assert!(normalize_version("").is_none());
        assert!(normalize_version("v0.5.x").is_none());
        assert!(asset_name_for_variant("cu121").is_err());
        assert_eq!(asset_name_for_variant("cu134").unwrap(), "tela-windows-x86_64-cu134.zip");
    }

    #[test]
    fn extract_and_apply_zip_whitelists_roots_and_preserves_user_data() {
        let root = temp_root("extract");
        let zip_path = root.join("pkg.zip");
        make_test_zip(
            &zip_path,
            &[
                ("bin/tela.exe", b"new-exe"),
                ("bin/tela.dll", b"new-dll"),
                ("lib/tela.lib", b"new-lib"),
                ("assets/readme.txt", b"asset"),
                ("presets/default.txt", b"preset"),
                ("models/evil.safetensors", b"should-skip"),
                ("outputs/evil.mp4", b"should-skip"),
                ("studio_config.json", b"should-skip"),
                ("TelaStudio.conf", b"should-skip"),
            ],
        );
        // 引擎落位到 root/tela；已有用户根目录文件必须保留；旧 tela/bin/tela.exe 被替换。
        let engine_dir = root.join("tela");
        fs::create_dir_all(engine_dir.join("bin")).unwrap();
        fs::create_dir_all(root.join("models")).unwrap();
        fs::create_dir_all(root.join("outputs")).unwrap();
        fs::create_dir_all(root.join("ffmpeg")).unwrap();
        fs::write(engine_dir.join("bin/tela.exe"), b"old-exe").unwrap();
        fs::write(engine_dir.join("bin/tela_keep.dll"), b"keep-engine-dll").unwrap();
        fs::write(root.join("ffmpeg/ffmpeg.exe"), b"keep-ffmpeg").unwrap();
        fs::write(root.join("models/user.safetensors"), b"keep-model").unwrap();
        fs::write(root.join("outputs/user.mp4"), b"keep-output").unwrap();
        fs::write(root.join("TelaStudio.conf"), b"{\"keep\":true}").unwrap();

        let staging = root.join(".stage");
        let summary = extract_engine_zip(&zip_path, &staging).unwrap();
        assert_eq!(summary.files, 5);
        assert_eq!(summary.skipped, 4);
        let applied = apply_staging_dir(&staging, &engine_dir).unwrap();
        assert_eq!(applied.files, 5);
        assert_eq!(fs::read(engine_dir.join("bin/tela.exe")).unwrap(), b"new-exe");
        assert_eq!(fs::read(engine_dir.join("bin/tela.dll")).unwrap(), b"new-dll");
        assert_eq!(fs::read(engine_dir.join("lib/tela.lib")).unwrap(), b"new-lib");
        assert_eq!(fs::read(engine_dir.join("bin/tela_keep.dll")).unwrap(), b"keep-engine-dll");
        assert_eq!(fs::read(root.join("ffmpeg/ffmpeg.exe")).unwrap(), b"keep-ffmpeg");
        assert_eq!(fs::read(root.join("models/user.safetensors")).unwrap(), b"keep-model");
        assert_eq!(fs::read(root.join("outputs/user.mp4")).unwrap(), b"keep-output");
        assert_eq!(fs::read(root.join("TelaStudio.conf")).unwrap(), b"{\"keep\":true}");
        assert!(!root.join("bin/tela.exe").exists(), "引擎不应落到 exe 根目录 bin/");
        assert!(!root.join("lib/tela.lib").exists(), "引擎 lib/ 不应落到 exe 根目录");
        assert!(!root.join("models/evil.safetensors").exists());
        assert!(!engine_dir.join("models").exists());
        assert!(!engine_dir.join("studio_config.json").exists());
        assert!(!engine_dir.join("TelaStudio.conf").exists());
        assert!(!root.join("TelaStudio.conf").to_string_lossy().contains("should-skip"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn p7_3_extract_and_apply_cancellable_stop_without_touching_target() {
        let root = temp_root("cancel");
        let zip_path = root.join("pkg.zip");
        make_test_zip(&zip_path, &[("bin/tela.exe", b"new-exe"), ("lib/a.txt", b"lib")]);
        let staging = root.join(".stage");
        let err = extract_engine_zip_cancellable(&zip_path, &staging, || true).unwrap_err();
        assert!(matches!(err, AppError::Cancelled), "取消解压应返回 Cancelled: {:?}", err);
        // 取消后的 staging 不应含已落盘文件
        assert!(!staging.join("bin/tela.exe").exists());

        fs::create_dir_all(staging.join("bin")).unwrap();
        fs::write(staging.join("bin/tela.exe"), b"new").unwrap();
        let engine_dir = root.join("tela");
        fs::create_dir_all(engine_dir.join("bin")).unwrap();
        fs::write(engine_dir.join("bin/tela.exe"), b"old").unwrap();
        let err2 = apply_staging_dir_cancellable(&staging, &engine_dir, || true).unwrap_err();
        assert!(matches!(err2, AppError::Cancelled), "取消落位应返回 Cancelled: {:?}", err2);
        assert_eq!(fs::read(engine_dir.join("bin/tela.exe")).unwrap(), b"old", "取消落位不得改写目标");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_rejects_zip_slip_missing_exe_and_bad_paths() {
        let root = temp_root("reject");
        let zip_path = root.join("slip.zip");
        make_test_zip(&zip_path, &[("bin/tela.exe", b"x"), ("../escape.txt", b"bad")]);
        let err = extract_engine_zip(&zip_path, &root.join(".stage")).unwrap_err();
        assert!(err.detail().contains("路径穿越"), "err={}", err.detail());

        let no_exe = root.join("noexe.zip");
        make_test_zip(&no_exe, &[("bin/tela.dll", b"x"), ("assets/a.txt", b"a")]);
        let err2 = extract_engine_zip(&no_exe, &root.join(".stage2")).unwrap_err();
        assert!(err2.detail().contains("bin/tela.exe"), "err={}", err2.detail());

        let abs = root.join("abs.zip");
        make_test_zip(&abs, &[("/bin/tela.exe", b"x")]);
        let err3 = extract_engine_zip(&abs, &root.join(".stage3")).unwrap_err();
        assert!(err3.detail().contains("绝对路径"), "err={}", err3.detail());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn build_status_payload_reports_missing_update_and_up_to_date() {
        use crate::app_state::AppState;
        use crate::paths::AppPaths;

        let root = temp_root("status");
        let state = AppState::new(AppPaths::from_root(root.clone()));
        let hw = hardware_recommendation(true, "RTX 4090", 89, "580.0", Some("13.0"));
        let release = json!({
            "version": "99.0.0",
            "tag": "v99.0.0",
            "release_url": "https://example.com/release",
            "assets": {"cu134": "https://example.com/tela-cu134.zip"},
            "published_at": "2026-12-20T00:00:00Z",
        });
        let missing = build_status_payload(&state, &hw, &release, true, "");
        assert_eq!(missing["status"], "missing");
        assert_eq!(missing["exists"], false);
        assert_eq!(missing["latest_version"], "99.0.0");
        assert_eq!(missing["asset"]["variant"], "cu134");
        assert_eq!(missing["asset"]["download_url"], "https://example.com/tela-cu134.zip");
        assert_eq!(missing["needs_attention"], true);
        assert_eq!(missing["hardware"]["recommended_variant"], "cu134");

        fs::create_dir_all(root.join("tela/bin")).unwrap();
        fs::write(root.join("tela/bin/tela.exe"), b"stub").unwrap();
        state.hw_cache.read().unwrap().put_tela_version("0.5.26".to_string());
        let upd = build_status_payload(&state, &hw, &release, true, "");
        assert_eq!(upd["status"], "update_available");
        assert_eq!(upd["update_available"], true);
        assert_eq!(upd["local_version"], "0.5.26");

        state.hw_cache.read().unwrap().put_tela_version("99.0.0".to_string());
        let latest = build_status_payload(&state, &hw, &release, true, "");
        assert_eq!(latest["status"], "up_to_date");
        assert_eq!(latest["update_available"], false);
        assert_eq!(latest["needs_attention"], false);

        state.hw_cache.read().unwrap().put_tela_version(String::new());
        let unknown = build_status_payload(&state, &hw, &release, false, "offline");
        assert_eq!(unknown["status"], "unknown");
        assert_eq!(unknown["remote_checked"], false);
        assert_eq!(unknown["remote_error"], "offline");
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn install_flow_downloads_extracts_replaces_and_removes_zip() {
        use crate::app_state::AppState;
        use crate::paths::AppPaths;
        use std::io::{Read, Write as _};
        use std::net::TcpListener;

        let root = temp_root("install_flow");
        fs::create_dir_all(root.join("models")).unwrap();
        fs::create_dir_all(root.join("outputs")).unwrap();
        fs::create_dir_all(root.join("ffmpeg")).unwrap();
        fs::write(root.join("ffmpeg/ffmpeg.exe"), b"keep-ffmpeg").unwrap();
        fs::write(root.join("models/keep.safetensors"), b"keep-model").unwrap();
        fs::write(root.join("outputs/keep.mp4"), b"keep-output").unwrap();
        fs::write(root.join("TelaStudio.conf"), b"{\"keep\":true}").unwrap();

        // 构造一个极小的引擎 zip（含白名单条目 + 应被忽略的 models/outputs）。
        let zip_src = root.join("fixture.zip");
        make_test_zip(
            &zip_src,
            &[
                ("bin/tela.exe", b"new-engine-exe"),
                ("bin/tela.dll", b"new-engine-dll"),
                ("lib/tela.lib", b"new-lib"),
                ("assets/a.txt", b"asset"),
                ("presets/default.txt", b"preset"),
                ("models/evil.safetensors", b"skip"),
                ("outputs/evil.mp4", b"skip"),
                ("studio_config.json", b"skip"),
                ("TelaStudio.conf", b"skip"),
            ],
        );
        let zip_bytes = std::sync::Arc::new(fs::read(&zip_src).unwrap());
        let zip_sha256 = crate::fsutil::sha256_file_hex(&zip_src).unwrap();
        fs::remove_file(&zip_src).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let server_bytes = zip_bytes.clone();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut last_accept: Option<std::time::Instant> = None;
            let mut count = 0usize;
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        count += 1;
                        last_accept = Some(std::time::Instant::now());
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf);
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            server_bytes.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&server_bytes);
                        let _ = stream.flush();
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if count >= 2 && last_accept.map(|t| t.elapsed() > Duration::from_millis(250)).unwrap_or(false) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let state = AppState::new(AppPaths::from_root(root.clone()));
        let hw = hardware_recommendation(true, "RTX 4090", 89, "580.97", Some("13.0"));
        *state.engine_hw_cache.write().unwrap() = Some((Instant::now(), hw));
        let release = json!({
            "version": "0.5.26",
            "tag": "v0.5.26",
            "release_url": "https://github.com/sfumato-ai/tela/releases/tag/v0.5.26",
            "releases_url": "https://github.com/sfumato-ai/tela/releases",
            "assets": { "cu134": format!("http://{}/tela.zip", addr) },
            "asset_digests": { "cu134": format!("sha256:{}", zip_sha256) },
            "published_at": "2026-12-20T00:00:00Z"
        });
        *state.engine_release_cache.write().unwrap() = Some((Instant::now(), release));

        let resp = start_install(&state, &json!({"version": "0.5.26", "variant": "cu134"}))
            .await
            .unwrap();
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["variant"], "cu134");
        assert_eq!(resp["install"]["active"], true);

        let mut finished = false;
        for _ in 0..250 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if let Ok(g) = state.engine_install.lock() {
                if !g.active {
                    finished = true;
                    assert_eq!(g.phase, "done", "phase={} error={}", g.phase, g.error);
                    assert!(g.error.is_empty());
                    break;
                }
            }
        }
        assert!(finished, "引擎安装任务应在测试超时前完成");
        server.join().unwrap();

        let engine_dir = root.join("tela");
        assert_eq!(fs::read(engine_dir.join("bin/tela.exe")).unwrap(), b"new-engine-exe");
        assert_eq!(fs::read(engine_dir.join("bin/tela.dll")).unwrap(), b"new-engine-dll");
        assert_eq!(fs::read(engine_dir.join("lib/tela.lib")).unwrap(), b"new-lib");
        assert_eq!(fs::read(engine_dir.join("assets/a.txt")).unwrap(), b"asset");
        assert_eq!(fs::read(engine_dir.join("presets/default.txt")).unwrap(), b"preset");
        assert_eq!(fs::read(root.join("ffmpeg/ffmpeg.exe")).unwrap(), b"keep-ffmpeg");
        assert_eq!(fs::read(root.join("models/keep.safetensors")).unwrap(), b"keep-model");
        assert_eq!(fs::read(root.join("outputs/keep.mp4")).unwrap(), b"keep-output");
        assert_eq!(fs::read(root.join("TelaStudio.conf")).unwrap(), b"{\"keep\":true}");
        assert!(!root.join("bin/tela.exe").exists(), "exe 根目录不应出现引擎 bin/");
        assert!(!root.join("lib/tela.lib").exists(), "exe 根目录不应出现引擎 lib/");
        assert!(!root.join("assets/a.txt").exists(), "exe 根目录不应出现引擎 assets/");
        assert!(!root.join("presets/default.txt").exists(), "exe 根目录不应出现引擎 presets/");
        assert!(!engine_dir.join("models/evil.safetensors").exists());
        assert!(!engine_dir.join("outputs/evil.mp4").exists());
        assert!(!engine_dir.join("studio_config.json").exists());
        assert!(!engine_dir.join("TelaStudio.conf").exists());
        assert!(!root.join("models/evil.safetensors").exists());
        assert!(!root.join("outputs/evil.mp4").exists());
        // 压缩包与临时目录（含 staging）必须清理干净。
        let leftovers: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".zip") || n.contains(".tela-engine-"))
            .collect();
        let engine_leftovers: Vec<String> = fs::read_dir(&engine_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains(".zip") || n.contains(".tela-engine-"))
            .collect();
        assert!(leftovers.is_empty(), "根目录临时压缩包/目录残留: {:?}", leftovers);
        assert!(engine_leftovers.is_empty(), "tela/ 临时压缩包/目录残留: {:?}", engine_leftovers);
        assert!(state.engine_hw_cache.read().unwrap().is_none(), "安装完成后应失效硬件/版本缓存");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn status_async_uses_cache_and_survives_network_failure() {
        use crate::app_state::AppState;
        use crate::paths::AppPaths;

        let root = temp_root("status_async");
        let state = AppState::new(AppPaths::from_root(root.clone()));
        // 预置硬件缓存，避免单测拉起 nvidia-smi；强制指向不可达 API 验证离线降级。
        let hw = hardware_recommendation(false, "", 0, "", None);
        *state.engine_hw_cache.write().unwrap() = Some((Instant::now(), hw));
        std::env::set_var("TELA_ENGINE_RELEASE_API", "http://127.0.0.1:1/release.json");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let status = rt.block_on(status_async(&state, true)).unwrap();
        assert_eq!(status["ok"], true);
        assert_eq!(status["remote_checked"], false);
        assert!(!status["remote_error"].as_str().unwrap_or("").is_empty());
        assert!(status["latest_version"].as_str().unwrap_or("").split('.').count() == 3);
        std::env::remove_var("TELA_ENGINE_RELEASE_API");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn engine_download_sources_prefer_mirrors_with_official_fallback() {
        let canonical = "https://github.com/sfumato-ai/tela/releases/download/v0.5.26/tela-windows-x86_64-cu134.zip";
        let sources = engine_download_sources(canonical);
        assert!(sources.len() >= 4, "sources={:?}", sources);
        assert!(sources[0].label.starts_with("国内镜像"), "first={:?}", sources[0]);
        assert!(sources[0].url.starts_with("https://gh-proxy.org/https://github.com/"), "url={}", sources[0].url);
        assert_eq!(sources.last().unwrap().url, canonical);
        assert!(sources.last().unwrap().label.contains("GitHub"));
        assert_eq!(
            mirror_prefixed_url("https://gh-proxy.com/", "https://github.com/a/b.zip"),
            "https://gh-proxy.com/https://github.com/a/b.zip"
        );
        let local = engine_download_sources("http://127.0.0.1:8080/tela.zip");
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].url, "http://127.0.0.1:8080/tela.zip");
        let apis = release_api_sources(TELA_RELEASE_API);
        assert_eq!(apis[0].url, TELA_RELEASE_API);
        assert!(apis.iter().any(|s| s.url.starts_with("https://gh-proxy.org/https://api.github.com/")));
    }

    #[test]
    fn cached_engine_zip_reuse_requires_matching_sha256_and_respects_cancel() {
        let root = temp_root("zipcache");
        fs::create_dir_all(&root).unwrap();
        let zip = root.join("engine.zip");
        fs::write(&zip, b"verified-engine-zip-bytes").unwrap();
        let digest = crate::fsutil::sha256_file_hex(&zip).unwrap();
        assert!(cached_engine_zip_matches(&zip, Some(&digest), || false));
        assert!(cached_engine_zip_matches(&zip, Some(&digest.to_ascii_uppercase()), || false));
        assert!(!cached_engine_zip_matches(&zip, Some(&"0".repeat(64)), || false));
        assert!(!cached_engine_zip_matches(&zip, None, || false), "无摘要时不得盲目复用");
        assert!(!cached_engine_zip_matches(&zip, Some(&digest), || true), "取消时不得继续哈希");
        assert!(!cached_engine_zip_matches(&root.join("missing.zip"), Some(&digest), || false));
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn download_zip_falls_back_to_next_source_after_failure() {
        use crate::app_state::AppState;
        use crate::paths::AppPaths;
        use std::io::{Read, Write as _};
        use std::net::TcpListener;

        let root = temp_root("fallback");
        let state = AppState::new(AppPaths::from_root(root.clone()));
        let payload = Arc::new(b"good-engine-zip-bytes".to_vec());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let server_payload = payload.clone();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut last_accept: Option<Instant> = None;
            let mut count = 0usize;
            while Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        count += 1;
                        last_accept = Some(Instant::now());
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let first = req.lines().next().unwrap_or("");
                        if first.contains("/bad.zip") {
                            let _ = stream.write_all(
                                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        } else {
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                server_payload.len()
                            );
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(&server_payload);
                        }
                        let _ = stream.flush();
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if count >= 4 && last_accept.map(|t| t.elapsed() > Duration::from_millis(250)).unwrap_or(false) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        let zip_path = root.join("engine.zip");
        let sources = vec![
            DownloadSource {
                label: "bad-mirror".to_string(),
                url: format!("http://{}/bad.zip", addr),
            },
            DownloadSource {
                label: "good-mirror".to_string(),
                url: format!("http://{}/good.zip", addr),
            },
        ];
        let winner = download_zip_with_fallback(
            &state, "task-fallback", "0.5.26", "cu134", "tela.zip", &zip_path, &sources, None,
        )
        .await
        .unwrap();
        assert_eq!(winner, "good-mirror");
        assert_eq!(fs::read(&zip_path).unwrap(), payload.as_ref().as_slice());
        server.join().unwrap();
        let _ = fs::remove_dir_all(&root);
    }
}