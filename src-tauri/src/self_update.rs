//! 应用自更新（GitHub Releases 为主，CNB Releases 为备用）。
//!
//! 发布约定：
//! - 仓库：`MagicCheshireMeow/TelaStudio`（GitHub 与 CNB 同名公开仓库）；
//! - Release tag：`v<semver>-build-<YYMMDDHHMM>`，如 `v0.6.2-build-2612301200`；
//! - 固定资产名：`TelaStudio.exe`、`en.json.br`、`zh-TW.json.br`、`SHA256SUMS.txt`。
//!
//! 更新流程：优先检查 GitHub latest release -> 不可用或下载失败时回退 CNB
//! latest release -> 比较版本/build 戳 -> 下载到 exe 同级 `.tela-update/`
//! 并逐个校验 SHA-256 -> 应用更新时启动 PowerShell 助手，等待当前进程退出后
//! 替换 exe、同步外挂语言文件并重新启动新版本。

use crate::app_state::AppState;
use crate::errors::{AppError, AppResult};
use futures_util::StreamExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

pub const APP_REPO: &str = "MagicCheshireMeow/TelaStudio";
pub const APP_RELEASES_URL: &str = "https://github.com/MagicCheshireMeow/TelaStudio/releases";
pub const APP_RELEASE_API: &str =
    "https://api.github.com/repos/MagicCheshireMeow/TelaStudio/releases/latest";
pub const APP_CNB_REPO_URL: &str = "https://cnb.cool/MagicCheshireMeow/TelaStudio";
pub const APP_CNB_RELEASES_URL: &str = "https://cnb.cool/MagicCheshireMeow/TelaStudio/-/releases";
pub const APP_CNB_LATEST_URL: &str =
    "https://cnb.cool/MagicCheshireMeow/TelaStudio/-/releases/latest";
pub const APP_EXE_ASSET: &str = "TelaStudio.exe";
pub const APP_CHECKSUMS_ASSET: &str = "SHA256SUMS.txt";
pub const APP_LOCALE_ASSETS: &[&str] = &["en.json.br", "zh-TW.json.br"];
pub const APP_STAGING_DIR: &str = ".tela-update";

const RELEASE_CACHE_TTL: Duration = Duration::from_secs(600);
const API_TIMEOUT: Duration = Duration::from_secs(12);
const CHECKSUM_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
const CNB_HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_EXE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_LOCALE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: usize = 64 * 1024;

/// 当前下载/暂存状态（快照给前端轮询）。
#[derive(Debug, Clone, Default)]
pub struct AppUpdateDownloadState {
    pub active: bool,
    pub done: bool,
    pub ready: bool,
    pub downloaded: u64,
    pub total: u64,
    pub percent: u32,
    pub phase: String,
    pub error: String,
    pub source: String,
    pub target_version: String,
    pub target_tag: String,
    pub sha256: String,
    pub locales: Vec<String>,
}

/// 自更新模块状态：最近一次 release 信息、检查错误与下载状态。
#[derive(Debug, Clone, Default)]
pub struct AppUpdateState {
    pub latest: Option<Value>,
    pub checked_at: Option<Instant>,
    pub remote_checked: bool,
    pub error: String,
    pub download: AppUpdateDownloadState,
    /// N3：应用更新防重入标志。`apply_update` 校验通过后在锁内置 true，
    /// 并发/重复请求直接返回 busy；校验失败时清除，成功后保持到进程退出。
    pub applying: bool,
}

fn lock_state(
    state: &AppState,
) -> Result<std::sync::MutexGuard<'_, AppUpdateState>, AppError> {
    state
        .app_update
        .lock()
        .map_err(|_| AppError::Other("应用更新状态锁获取失败".to_string()))
}

#[cfg(test)]
fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect()
}

fn is_sha256_hex(raw: &str) -> bool {
    let s = raw.trim();
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// 完整版本标签转 Release tag：`v0.6.2 build 2612301047` -> `v0.6.2-build-2612301047`。
pub fn tag_from_build_version(version: &str) -> String {
    version.trim().replace(" build ", "-build-")
}

/// Release tag 转展示版本：`v0.6.2-build-2612301047` -> `v0.6.2 build 2612301047`。
pub fn display_version_from_tag(tag: &str) -> String {
    let t = tag.trim();
    t.replace("-build-", " build ")
}

fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let t = raw.trim().trim_start_matches(['v', 'V']);
    let mut parts = t
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u32>().ok());
    let major = parts.next()?;
    let minor = parts.next()?;
    let patch = parts.next()?;
    Some((major, minor, patch))
}

fn parse_build_stamp(raw: &str) -> Option<u64> {
    let lower = raw.to_ascii_lowercase();
    let idx = lower.find("build")?;
    let tail = &raw[idx + "build".len()..];
    let digits: String = tail
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.len() == 10 {
        digits.parse::<u64>().ok()
    } else {
        None
    }
}

/// 远端版本是否比当前版本新：先比 semver，再比 build 时间戳。
pub fn is_newer_version(current: &str, remote: &str) -> bool {
    let Some(cv) = parse_semver(current) else {
        return false;
    };
    let Some(rv) = parse_semver(remote) else {
        return false;
    };
    if rv > cv {
        return true;
    }
    if rv < cv {
        return false;
    }
    match (parse_build_stamp(current), parse_build_stamp(remote)) {
        (Some(c), Some(r)) => r > c,
        (None, Some(_)) => true,
        _ => false,
    }
}

/// 下载失败回退 CNB 时，备用源目标版本不得低于 GitHub 已确认的更新目标，避免静默装到更旧构建。
fn fallback_target_not_older(github_tag: &str, cnb_tag: &str) -> bool {
    let github_tag = github_tag.trim();
    let cnb_tag = cnb_tag.trim();
    if github_tag.is_empty() {
        return true;
    }
    if cnb_tag.is_empty() {
        return false;
    }
    cnb_tag.eq_ignore_ascii_case(github_tag) || is_newer_version(github_tag, cnb_tag)
}

fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
        && parse_semver(tag).is_some()
}

/// 只接受指向本仓库 GitHub Releases 或 CNB Releases 的 HTTPS 下载地址。
pub fn is_allowed_download_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    let github_prefix = format!("/{}/releases/download/", APP_REPO);
    let cnb_prefix = format!("/{}/-/releases/download/", APP_REPO);
    if url.scheme() == "https"
        && (host == "github.com" || host == "www.github.com")
        && url.path().starts_with(&github_prefix)
    {
        return true;
    }
    if url.scheme() == "https"
        && (host == "cnb.cool" || host == "www.cnb.cool")
        && url.path().starts_with(&cnb_prefix)
    {
        return true;
    }
    // 单元测试用本地 HTTP 服务器覆盖真实下载/校验/回退链路；发布构建不启用该分支。
    #[cfg(test)]
    if url.scheme() == "http"
        && (host == "127.0.0.1" || host == "localhost")
        && (url.path().starts_with(&github_prefix) || url.path().starts_with(&cnb_prefix))
    {
        return true;
    }
    false
}

fn asset_sha_from_digest(asset: &Value) -> String {
    asset
        .get("digest")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .strip_prefix("sha256:")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| is_sha256_hex(s))
        .unwrap_or_default()
}

fn parse_asset_entry(
    asset: &Value,
    required: bool,
    max_bytes: u64,
    allow_unknown_size: bool,
) -> Result<Option<Value>, String> {
    let Some(name) = asset.get("name").and_then(|v| v.as_str()).map(|s| s.trim()) else {
        if required {
            return Err("Release 资产缺少 name".to_string());
        }
        return Ok(None);
    };
    if name.is_empty() {
        return Ok(None);
    }
    let url = asset
        .get("browser_download_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if url.is_empty() {
        if required {
            return Err(format!("Release 资产 {} 缺少下载地址", name));
        }
        return Ok(None);
    }
    if !is_allowed_download_url(url) {
        return Err(format!("Release 资产 {} 的下载地址不在受信任仓库范围", name));
    }
    let size = asset.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
    if required && ((size == 0 && !allow_unknown_size) || size > max_bytes) {
        return Err(format!("Release 资产 {} 大小异常: {}", name, size));
    }
    Ok(Some(json!({
        "name": name,
        "url": url,
        "size": size,
        "sha256": asset_sha_from_digest(asset),
    })))
}

fn parse_release_payload_for_source(
    payload: &Value,
    current_version: &str,
    source: &str,
    allow_unknown_size: bool,
) -> Result<Value, String> {
    let tag = payload
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .unwrap_or("");
    if !valid_tag(tag) {
        return Err(format!("Release tag 不合法或不受支持: {}", tag));
    }
    let assets = payload
        .get("assets")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Release 缺少 assets 列表".to_string())?;
    let mut by_name: HashMap<String, Value> = HashMap::new();
    for a in assets {
        if let Some(name) = a.get("name").and_then(|v| v.as_str()) {
            by_name.insert(name.to_string(), a.clone());
        }
    }

    let exe_src = by_name
        .get(APP_EXE_ASSET)
        .ok_or_else(|| format!("Release 缺少固定资产 {}", APP_EXE_ASSET))?;
    let exe = parse_asset_entry(exe_src, true, MAX_EXE_BYTES, allow_unknown_size)?
        .ok_or_else(|| format!("Release 缺少固定资产 {}", APP_EXE_ASSET))?;

    let checksums_src = by_name
        .get(APP_CHECKSUMS_ASSET)
        .ok_or_else(|| format!("Release 缺少校验文件 {}", APP_CHECKSUMS_ASSET))?;
    let checksums = parse_asset_entry(
        checksums_src,
        true,
        MAX_CHECKSUM_BYTES as u64,
        allow_unknown_size,
    )?
    .ok_or_else(|| format!("Release 缺少校验文件 {}", APP_CHECKSUMS_ASSET))?;
    if checksums["size"].as_u64().unwrap_or(0) > MAX_CHECKSUM_BYTES as u64 {
        return Err(format!("{} 大小超过限制", APP_CHECKSUMS_ASSET));
    }

    let mut locales = Vec::new();
    for name in APP_LOCALE_ASSETS {
        let src = by_name
            .get(*name)
            .ok_or_else(|| format!("Release 缺少语言资源 {}", name))?;
        let item = parse_asset_entry(src, true, MAX_LOCALE_BYTES, allow_unknown_size)?
            .ok_or_else(|| format!("Release 缺少语言资源 {}", name))?;
        locales.push(item);
    }

    let latest_version = display_version_from_tag(tag);
    let update_available = is_newer_version(current_version, tag);
    let release_notes: String = payload
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(4000)
        .collect();
    let release_name = payload
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(&latest_version)
        .to_string();
    let published_at = payload
        .get("published_at")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let exe_size = exe["size"].as_u64().unwrap_or(0);
    let total_size = exe_size
        + locales
            .iter()
            .map(|v| v["size"].as_u64().unwrap_or(0))
            .sum::<u64>();
    let release_url = if source == "cnb" {
        format!("{}/-/releases/tag/{}", APP_CNB_REPO_URL, tag)
    } else {
        format!("https://github.com/{}/releases/tag/{}", APP_REPO, tag)
    };

    Ok(json!({
        "source": source,
        "latest_version": latest_version,
        "latest_tag": tag,
        "release_name": release_name,
        "release_notes": release_notes,
        "release_url": release_url,
        "published_at": published_at,
        "update_available": update_available,
        "asset_name": APP_EXE_ASSET,
        "asset_url": exe["url"],
        "asset_size": exe_size,
        "sha256": exe["sha256"],
        "checksums_url": checksums["url"],
        "checksums_size": checksums["size"],
        "locales": locales,
        "total_size": total_size,
    }))
}

/// 解析 GitHub `releases/latest` JSON，返回自更新信息对象。
pub fn parse_release_payload(payload: &Value, current_version: &str) -> Result<Value, String> {
    parse_release_payload_for_source(payload, current_version, "github", false)
}

/// 解析由 CNB Release 重定向与下载地址构造的发布信息。
pub fn parse_cnb_release_payload(payload: &Value, current_version: &str) -> Result<Value, String> {
    parse_release_payload_for_source(payload, current_version, "cnb", true)
}

/// 解析 `SHA256SUMS.txt`：支持 `<hash>  <name>` 与 `SHA256 (<name>) = <hash>` 行。
pub fn parse_checksums(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("SHA256 (") {
            if let Some((name, hash)) = rest.split_once(") = ") {
                let hash = hash.trim().to_ascii_lowercase();
                if is_sha256_hex(&hash) {
                    out.insert(name.trim().to_string(), hash);
                }
            }
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        let name = name.trim_start_matches('*').trim();
        let hash = hash.to_ascii_lowercase();
        if is_sha256_hex(&hash) && !name.is_empty() {
            out.insert(name.to_string(), hash);
        }
    }
    out
}

fn download_snapshot_json(d: &AppUpdateDownloadState) -> Value {
    json!({
        "active": d.active,
        "done": d.done,
        "ready": d.ready,
        "downloaded": d.downloaded,
        "total": d.total,
        "percent": d.percent,
        "phase": if d.phase.is_empty() { "idle" } else { d.phase.as_str() },
        "error": d.error,
        "source": d.source,
        "target_version": d.target_version,
        "target_tag": d.target_tag,
        "sha256": d.sha256,
        "locales": d.locales,
        "file_name": if d.ready { format!("{}.new", APP_EXE_ASSET) } else { String::new() },
    })
}

/// 状态快照（纯内存读取，不触发网络）。
pub fn snapshot(state: &AppState) -> Value {
    let (latest, remote_checked, error, checked, download, applying) = match lock_state(state) {
        Ok(g) => (
            g.latest.clone(),
            g.remote_checked,
            g.error.clone(),
            g.latest.is_some() && g.checked_at.is_some(),
            g.download.clone(),
            g.applying,
        ),
        Err(_) => (
            None,
            false,
            "应用更新状态锁获取失败".to_string(),
            false,
            AppUpdateDownloadState::default(),
            false,
        ),
    };
    let info = latest.as_ref();
    let get_str = |key: &str| -> Value {
        info.and_then(|v| v.get(key))
            .cloned()
            .unwrap_or(Value::String(String::new()))
    };
    let get_u64 = |key: &str| -> u64 {
        info.and_then(|v| v.get(key))
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
    };
    json!({
        "ok": true,
        "current_version": crate::build_version::BUILD_VERSION,
        "current_tag": tag_from_build_version(crate::build_version::BUILD_VERSION),
        "repo": APP_REPO,
        "repo_name": "TelaStudio",
        "repo_url": format!("https://github.com/{}", APP_REPO),
        "releases_url": APP_RELEASES_URL,
        "cnb_repo_url": APP_CNB_REPO_URL,
        "cnb_releases_url": APP_CNB_RELEASES_URL,
        "asset_name": APP_EXE_ASSET,
        "checked": checked,
        "remote_checked": remote_checked,
        "error": error,
        "source": get_str("source"),
        "update_available": info
            .and_then(|v| v.get("update_available"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "latest_version": get_str("latest_version"),
        "latest_tag": get_str("latest_tag"),
        "release_name": get_str("release_name"),
        "release_notes": get_str("release_notes"),
        "release_url": get_str("release_url"),
        "published_at": get_str("published_at"),
        "asset_url": get_str("asset_url"),
        "asset_size": get_u64("asset_size"),
        "sha256": get_str("sha256"),
        "total_size": get_u64("total_size"),
        "locales": info
            .and_then(|v| v.get("locales"))
            .cloned()
            .unwrap_or_else(|| json!([])),
        "download": download_snapshot_json(&download),
        "applying": applying,
    })
}

fn build_http_client(timeout: Duration) -> Result<reqwest::Client, String> {
    let builder = reqwest::Client::builder()
        .user_agent(format!("TelaStudio/{}", crate::build_version::SEMVER_VERSION))
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .read_timeout(DOWNLOAD_READ_TIMEOUT)
        // Release 资产会 302 到带签名的临时地址，禁用长连接复用避免复用失效连接导致发送失败。
        .pool_max_idle_per_host(0);
    #[cfg(test)]
    let builder = builder.no_proxy();
    builder
        .build()
        .map_err(|e| format!("HTTP 客户端初始化失败: {}", e))
}

async fn fetch_github_latest_info() -> Result<Value, String> {
    let api_url = std::env::var("TELA_APP_UPDATE_API")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| APP_RELEASE_API.to_string());
    let client = build_http_client(API_TIMEOUT)?;
    let resp = client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .timeout(API_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("无法连接 GitHub Releases: {}", e))?;
    let status = resp.status();
    if !status.is_success() {
        if status.as_u16() == 404 {
            return Err("GitHub 仓库尚未发布可用版本（HTTP 404）".to_string());
        }
        return Err(format!("GitHub Releases 返回 HTTP {}", status.as_u16()));
    }
    let payload = resp
        .json::<Value>()
        .await
        .map_err(|e| format!("解析 GitHub Release 响应失败: {}", e))?;
    parse_release_payload(&payload, crate::build_version::BUILD_VERSION)
}

/// 从 CNB `releases/latest` 重定向后的最终地址解析 tag 与站点 origin。
pub fn parse_cnb_latest_final_url(raw: &str) -> Result<(String, String), String> {
    let url = reqwest::Url::parse(raw).map_err(|e| format!("CNB Release 地址无效: {}", e))?;
    let segments: Vec<&str> = url
        .path_segments()
        .ok_or_else(|| "CNB Release 地址缺少路径".to_string())?
        .collect();
    let Some(pos) = segments
        .windows(2)
        .position(|pair| pair[0] == "releases" && pair[1] == "tag")
    else {
        return Err("CNB 最新 Release 未重定向到具体 tag".to_string());
    };
    let tag = segments
        .get(pos + 2)
        .copied()
        .unwrap_or("")
        .trim();
    if !valid_tag(tag) || pos + 3 != segments.len() {
        return Err(format!("CNB Release tag 不合法或不受支持: {}", tag));
    }
    let origin = url.origin().ascii_serialization();
    Ok((tag.to_string(), origin))
}

fn cnb_asset_max_bytes(name: &str) -> u64 {
    match name {
        APP_EXE_ASSET => MAX_EXE_BYTES,
        APP_CHECKSUMS_ASSET => MAX_CHECKSUM_BYTES as u64,
        _ => MAX_LOCALE_BYTES,
    }
}

async fn fetch_cnb_asset_size(
    client: &reqwest::Client,
    url: &str,
    max_bytes: u64,
) -> Result<u64, String> {
    let resp = client
        .head(url)
        .timeout(CNB_HEAD_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("探测 CNB 资产失败: {}", e))?;
    let status = resp.status();
    if status.as_u16() == 404 {
        return Err("CNB Release 缺少该资产（HTTP 404）".to_string());
    }
    if !status.is_success() {
        // HEAD 不可用或临时错误时允许未知大小，下载阶段仍会做 SHA-256 校验。
        return Ok(0);
    }
    Ok(resp
        .content_length()
        .filter(|len| *len > 0 && *len <= max_bytes)
        .unwrap_or(0))
}

/// 通过 CNB `releases/latest` 的公开重定向获取最新 tag，并构造固定资产下载地址。
async fn fetch_cnb_latest_info() -> Result<Value, String> {
    let latest_url = std::env::var("TELA_APP_UPDATE_CNB_API")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| APP_CNB_LATEST_URL.to_string());
    let client = build_http_client(API_TIMEOUT)?;
    let resp = client
        .get(&latest_url)
        .header("Accept", "text/html,application/xhtml+xml")
        .timeout(API_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("无法连接 CNB Releases: {}", e))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("CNB Releases 返回 HTTP {}", status.as_u16()));
    }
    let final_url = resp.url().to_string();
    let (tag, origin) = parse_cnb_latest_final_url(&final_url)
        .map_err(|e| format!("解析 CNB 最新 Release 失败: {}（{}）", e, final_url))?;
    let mut assets = Vec::new();
    for name in [APP_EXE_ASSET, "en.json.br", "zh-TW.json.br", APP_CHECKSUMS_ASSET] {
        let url = format!(
            "{}/{}/-/releases/download/{}/{}",
            origin.trim_end_matches('/'),
            APP_REPO,
            tag,
            name
        );
        if !is_allowed_download_url(&url) {
            return Err(format!("CNB 资产 {} 的下载地址不在受信任仓库范围", name));
        }
        let size = fetch_cnb_asset_size(&client, &url, cnb_asset_max_bytes(name)).await?;
        assets.push(json!({
            "name": name,
            "browser_download_url": url,
            "size": size,
        }));
    }
    let payload = json!({
        "tag_name": tag,
        "name": display_version_from_tag(&tag),
        "body": "",
        "published_at": "",
        "assets": assets,
    });
    parse_cnb_release_payload(&payload, crate::build_version::BUILD_VERSION)
}

async fn fetch_latest_info() -> Result<Value, String> {
    match fetch_github_latest_info().await {
        Ok(info) => Ok(info),
        Err(github_err) => match fetch_cnb_latest_info().await {
            Ok(info) => Ok(info),
            Err(cnb_err) => Err(format!(
                "GitHub：{}；CNB 备用源：{}",
                github_err, cnb_err
            )),
        },
    }
}

/// 检查更新；网络/解析失败不返回 500，而是写入 `error` 并保留旧缓存。
pub async fn check_async(state: &AppState, force: bool) -> Value {
    if !force {
        let fresh = lock_state(state)
            .map(|g| {
                g.latest.is_some()
                    && g.checked_at
                        .map(|t| t.elapsed() < RELEASE_CACHE_TTL)
                        .unwrap_or(false)
            })
            .unwrap_or(false);
        if fresh {
            return snapshot(state);
        }
    }
    let active = lock_state(state)
        .map(|g| g.download.active)
        .unwrap_or(false);
    if active {
        return snapshot(state);
    }

    match fetch_latest_info().await {
        Ok(info) => {
            let new_tag = info
                .get("latest_tag")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if let Ok(mut g) = lock_state(state) {
                let old_tag = g
                    .latest
                    .as_ref()
                    .and_then(|v| v.get("latest_tag"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if old_tag != new_tag && !g.download.active {
                    g.download = AppUpdateDownloadState::default();
                }
                g.latest = Some(info);
                g.checked_at = Some(Instant::now());
                g.remote_checked = true;
                g.error.clear();
            }
        }
        Err(e) => {
            if let Ok(mut g) = lock_state(state) {
                g.remote_checked = false;
                g.error = e;
            }
        }
    }
    snapshot(state)
}

fn runtime_exe_paths() -> Result<(PathBuf, PathBuf), String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序路径: {}", e))?;
    let dir = exe
        .parent()
        .ok_or_else(|| "无法定位当前程序所在目录".to_string())?
        .to_path_buf();
    Ok((exe, dir))
}

fn part_path_for(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_os_string();
    s.push(".part");
    PathBuf::from(s)
}

fn set_progress(state: &AppState, downloaded: u64, total: u64, phase: &str) {
    if let Ok(mut g) = lock_state(state) {
        let d = &mut g.download;
        d.downloaded = downloaded;
        d.total = total;
        d.percent = if total > 0 {
            (((downloaded as f64) * 100.0 / (total as f64)).floor() as u32).min(100)
        } else {
            0
        };
        if !phase.is_empty() {
            d.phase = phase.to_string();
        }
    }
}

const DOWNLOAD_RETRIES: u32 = 3;

async fn fetch_text(client: &reqwest::Client, url: &str, max_bytes: usize) -> Result<String, String> {
    if !is_allowed_download_url(url) {
        return Err("校验文件下载地址不受信任".to_string());
    }
    let mut last_err = String::new();
    for attempt in 1..=DOWNLOAD_RETRIES {
        match fetch_text_once(client, url, max_bytes).await {
            Ok(text) => return Ok(text),
            Err(e) => {
                last_err = e;
                if attempt < DOWNLOAD_RETRIES {
                    tokio::time::sleep(Duration::from_millis(600 * attempt as u64)).await;
                }
            }
        }
    }
    Err(last_err)
}

async fn fetch_text_once(client: &reqwest::Client, url: &str, max_bytes: usize) -> Result<String, String> {
    let resp = client
        .get(url)
        .timeout(CHECKSUM_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("下载 {} 失败: {}", APP_CHECKSUMS_ASSET, e))?;
    if !resp.status().is_success() {
        return Err(format!(
            "下载 {} 返回 HTTP {}",
            APP_CHECKSUMS_ASSET,
            resp.status().as_u16()
        ));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(format!("{} 超过大小限制", APP_CHECKSUMS_ASSET));
        }
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("读取 {} 失败: {}", APP_CHECKSUMS_ASSET, e))?;
    if bytes.len() > max_bytes {
        return Err(format!("{} 超过大小限制", APP_CHECKSUMS_ASSET));
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| format!("{} 不是 UTF-8 文本", APP_CHECKSUMS_ASSET))
}

async fn download_asset_verified(
    state: &AppState,
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected_size: u64,
    max_bytes: u64,
    base_downloaded: u64,
    total: u64,
) -> Result<(u64, String), String> {
    if !is_allowed_download_url(url) {
        return Err("下载地址不在受信任仓库范围".to_string());
    }
    let mut last_err = String::new();
    for attempt in 1..=DOWNLOAD_RETRIES {
        match download_asset_verified_once(
            state,
            client,
            url,
            dest,
            expected_size,
            max_bytes,
            base_downloaded,
            total,
        )
        .await
        {
            Ok(res) => return Ok(res),
            Err(e) => {
                last_err = e;
                if attempt < DOWNLOAD_RETRIES {
                    set_progress(state, base_downloaded, total, "downloading");
                    tokio::time::sleep(Duration::from_millis(700 * attempt as u64)).await;
                }
            }
        }
    }
    Err(last_err)
}

async fn download_asset_verified_once(
    state: &AppState,
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected_size: u64,
    max_bytes: u64,
    base_downloaded: u64,
    total: u64,
) -> Result<(u64, String), String> {
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("创建更新目录失败: {}", e))?;
    }
    let part = part_path_for(dest);
    let _ = tokio::fs::remove_file(&part).await;

    let resp = client
        .get(url)
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("下载失败: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("下载返回 HTTP {}", resp.status().as_u16()));
    }
    if let Some(len) = resp.content_length() {
        if len > max_bytes {
            return Err(format!("下载文件超过大小限制: {} B", len));
        }
        if expected_size > 0 && len != expected_size {
            return Err(format!(
                "下载文件大小与发布信息不一致: {} != {}",
                len, expected_size
            ));
        }
    }

    let mut file = tokio::fs::File::create(&part)
        .await
        .map_err(|e| format!("创建更新文件失败（请检查程序目录写入权限）: {}", e))?;
    let mut hasher = Sha256::new();
    let mut got: u64 = 0;
    let mut stream = resp.bytes_stream();
    let stream_res: Result<(), String> = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("下载中断: {}", e))?;
            got += chunk.len() as u64;
            if got > max_bytes {
                return Err(format!("下载文件超过大小限制: {} B", got));
            }
            hasher.update(&chunk);
            file.write_all(&chunk)
                .await
                .map_err(|e| format!("写入更新文件失败（请检查磁盘空间与权限）: {}", e))?;
            set_progress(state, base_downloaded.saturating_add(got), total, "downloading");
        }
        Ok(())
    }
    .await;
    if let Err(e) = stream_res {
        drop(file);
        let _ = tokio::fs::remove_file(&part).await;
        return Err(e);
    }
    if let Err(e) = file.flush().await {
        drop(file);
        let _ = tokio::fs::remove_file(&part).await;
        return Err(format!("刷新更新文件失败: {}", e));
    }
    drop(file);
    if got == 0 {
        let _ = tokio::fs::remove_file(&part).await;
        return Err("下载文件为空".to_string());
    }
    if expected_size > 0 && got != expected_size {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(format!(
            "下载文件大小与发布信息不一致: {} != {}",
            got, expected_size
        ));
    }
    let digest = hasher.finalize();
    let sha: String = digest.iter().map(|b| format!("{:02x}", b)).collect();
    let _ = tokio::fs::remove_file(dest).await;
    if let Err(e) = tokio::fs::rename(&part, dest).await {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(format!("保存更新文件失败: {}", e));
    }
    Ok((got, sha))
}

async fn download_update_files(
    state: &AppState,
    info: &Value,
) -> Result<AppUpdateDownloadState, String> {
    let (_exe, exe_dir) = runtime_exe_paths()?;
    let staging = exe_dir.join(APP_STAGING_DIR);
    tokio::fs::create_dir_all(&staging)
        .await
        .map_err(|e| format!("创建更新目录失败（请检查程序目录写入权限）: {}", e))?;
    // 清理上一次残留的暂存文件，避免旧包混入。
    for name in [
        format!("{}.new", APP_EXE_ASSET),
        format!("{}.part", APP_EXE_ASSET),
        format!("{}.new.part", APP_EXE_ASSET),
    ] {
        let _ = tokio::fs::remove_file(staging.join(name)).await;
    }
    let staged_locales = staging.join("locales");
    let _ = tokio::fs::remove_dir_all(&staged_locales).await;

    let client = build_http_client(DOWNLOAD_TIMEOUT)?;
    let exe_size = info.get("asset_size").and_then(|v| v.as_u64()).unwrap_or(0);
    let locales: Vec<Value> = info
        .get("locales")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let total: u64 = info
        .get("total_size")
        .and_then(|v| v.as_u64())
        .unwrap_or_else(|| {
            exe_size
                + locales
                    .iter()
                    .map(|v| v.get("size").and_then(|x| x.as_u64()).unwrap_or(0))
                    .sum::<u64>()
        });
    set_progress(state, 0, total, "downloading");

    let checksums_url = info
        .get("checksums_url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("发布信息缺少 {} 下载地址", APP_CHECKSUMS_ASSET))?;
    let checksums_text = fetch_text(&client, checksums_url, MAX_CHECKSUM_BYTES).await?;
    let checksums = parse_checksums(&checksums_text);

    let exe_url = info
        .get("asset_url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("发布信息缺少 {} 下载地址", APP_EXE_ASSET))?;
    let exe_sha = checksums
        .get(APP_EXE_ASSET)
        .cloned()
        .or_else(|| {
            info.get("sha256")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| is_sha256_hex(s))
        })
        .ok_or_else(|| format!("发布缺少 {} 的 SHA-256 校验值", APP_EXE_ASSET))?;
    if !is_sha256_hex(&exe_sha) {
        return Err(format!("{} 的 SHA-256 校验值格式错误", APP_EXE_ASSET));
    }

    let new_exe = staging.join(format!("{}.new", APP_EXE_ASSET));
    let (exe_got, actual_exe_sha) = download_asset_verified(
        state,
        &client,
        exe_url,
        &new_exe,
        exe_size,
        MAX_EXE_BYTES,
        0,
        total,
    )
    .await?;
    if !actual_exe_sha.eq_ignore_ascii_case(&exe_sha) {
        let _ = tokio::fs::remove_file(&new_exe).await;
        return Err(format!(
            "{} SHA-256 校验失败：期望 {}，实际 {}",
            APP_EXE_ASSET, exe_sha, actual_exe_sha
        ));
    }

    let mut base = exe_got;
    let mut downloaded_locales = Vec::new();
    for loc in &locales {
        let name = loc.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if !APP_LOCALE_ASSETS.contains(&name) {
            return Err(format!("发布包含未知语言资源: {}", name));
        }
        let url = loc.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let size = loc.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let expected_sha = checksums
            .get(name)
            .cloned()
            .or_else(|| {
                loc.get("sha256")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| is_sha256_hex(s))
            })
            .ok_or_else(|| format!("发布缺少 {} 的 SHA-256 校验值", name))?;
        if !is_sha256_hex(&expected_sha) {
            return Err(format!("{} 的 SHA-256 校验值格式错误", name));
        }
        let dest = staged_locales.join(name);
        let (got, actual_sha) = download_asset_verified(
            state,
            &client,
            url,
            &dest,
            size,
            MAX_LOCALE_BYTES,
            base,
            total,
        )
        .await?;
        if !actual_sha.eq_ignore_ascii_case(&expected_sha) {
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(format!(
                "{} SHA-256 校验失败：期望 {}，实际 {}",
                name, expected_sha, actual_sha
            ));
        }
        base = base.saturating_add(got);
        downloaded_locales.push(name.to_string());
    }

    // 确保必需的两个外挂语言文件都已校验保存。
    for name in APP_LOCALE_ASSETS {
        if !downloaded_locales.iter().any(|x| x == name) {
            return Err(format!("缺少语言资源 {}", name));
        }
    }
    set_progress(state, total.max(base), total.max(base), "verifying");
    Ok(AppUpdateDownloadState {
        active: false,
        done: true,
        ready: true,
        downloaded: total.max(base),
        total: total.max(base),
        percent: 100,
        phase: "ready".to_string(),
        error: String::new(),
        source: info
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        target_version: info
            .get("latest_version")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        target_tag: info
            .get("latest_tag")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        sha256: exe_sha.trim().to_ascii_lowercase(),
        locales: downloaded_locales,
    })
}

async fn cleanup_staging_dir(staging: &Path) {
    let _ = tokio::fs::remove_file(staging.join(format!("{}.new", APP_EXE_ASSET))).await;
    let _ = tokio::fs::remove_file(staging.join(format!("{}.part", APP_EXE_ASSET))).await;
    let _ = tokio::fs::remove_file(staging.join(format!("{}.new.part", APP_EXE_ASSET))).await;
    let _ = tokio::fs::remove_dir_all(staging.join("locales")).await;
}

async fn run_download_worker(state: AppState, info: Value) {
    let target_version = info
        .get("latest_version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let target_tag = info
        .get("latest_tag")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut source = info
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("github")
        .to_string();
    let mut result = download_update_files(&state, &info).await;

    // GitHub 下载/校验失败时，改用 CNB Releases 备用源重试一次。
    if result.is_err() && source == "github" {
        let github_err = result.err().unwrap_or_default();
        if let Ok((_exe, exe_dir)) = runtime_exe_paths() {
            cleanup_staging_dir(&exe_dir.join(APP_STAGING_DIR)).await;
        }
        source = "cnb".to_string();
        match fetch_cnb_latest_info().await {
            Ok(cnb_info) => {
                let cnb_tag = cnb_info
                    .get("latest_tag")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !fallback_target_not_older(&target_tag, cnb_tag) {
                    result = Err(format!(
                        "GitHub 下载失败：{}；CNB 备用源版本 {} 低于更新目标 {}，已拒绝回退以避免降级",
                        github_err,
                        display_version_from_tag(cnb_tag),
                        display_version_from_tag(&target_tag)
                    ));
                } else if cnb_info
                    .get("update_available")
                    .and_then(|v| v.as_bool())
                    == Some(true)
                {
                    if let Ok(mut g) = lock_state(&state) {
                        g.latest = Some(cnb_info.clone());
                        g.checked_at = Some(Instant::now());
                        g.remote_checked = true;
                        g.error.clear();
                    }
                    result = download_update_files(&state, &cnb_info)
                        .await
                        .map_err(|cnb_err| {
                            format!(
                                "GitHub 下载失败：{}；CNB 备用源下载失败：{}",
                                github_err, cnb_err
                            )
                        });
                } else {
                    result = Err(format!(
                        "GitHub 下载失败：{}；CNB 备用源当前无可用更新",
                        github_err
                    ));
                }
            }
            Err(cnb_err) => {
                result = Err(format!(
                    "GitHub 下载失败：{}；CNB 备用源不可用：{}",
                    github_err, cnb_err
                ));
            }
        }
    }

    match result {
        Ok(done) => {
            if let Ok(mut g) = lock_state(&state) {
                g.download = done;
            }
        }
        Err(e) => {
            if let Ok((_exe, exe_dir)) = runtime_exe_paths() {
                let staging = exe_dir.join(APP_STAGING_DIR);
                cleanup_staging_dir(&staging).await;
            }
            if let Ok(mut g) = lock_state(&state) {
                let total = g.download.total;
                g.download = AppUpdateDownloadState {
                    active: false,
                    done: false,
                    ready: false,
                    downloaded: 0,
                    total,
                    percent: 0,
                    phase: "error".to_string(),
                    error: e,
                    source: source.clone(),
                    target_version,
                    target_tag,
                    sha256: String::new(),
                    locales: Vec::new(),
                };
            }
        }
    }
}

/// `/api/app-update/download`：启动后台下载并对 exe / 语言文件做 SHA-256 校验。
pub async fn start_download(state: &AppState) -> AppResult<Value> {
    let need_check = lock_state(state)
        .map(|g| {
            g.latest.is_none()
                || g.checked_at
                    .map(|t| t.elapsed() >= RELEASE_CACHE_TTL)
                    .unwrap_or(true)
        })
        .unwrap_or(true);
    if need_check {
        let _ = check_async(state, false).await;
    }
    let info = {
        let g = lock_state(state)?;
        let Some(info) = g.latest.clone() else {
            let reason = if g.error.is_empty() {
                "尚未获取到应用更新信息，请先检查更新".to_string()
            } else {
                g.error.clone()
            };
            return Err(AppError::Other(reason));
        };
        if g.download.active {
            return Err(AppError::busy("已有应用更新下载任务正在进行"));
        }
        if g.download.ready
            && g.download.target_tag
                == info
                    .get("latest_tag")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            && runtime_exe_paths()
                .map(|(_, dir)| {
                    dir.join(APP_STAGING_DIR)
                        .join(format!("{}.new", APP_EXE_ASSET))
                        .is_file()
                })
                .unwrap_or(false)
        {
            return Ok(snapshot(state));
        }
        info
    };
    if info.get("update_available").and_then(|v| v.as_bool()) != Some(true) {
        return Ok(snapshot(state));
    }
    let target_version = info
        .get("latest_version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let target_tag = info
        .get("latest_tag")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let total = info.get("total_size").and_then(|v| v.as_u64()).unwrap_or(0);
    let source = info
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    {
        let mut g = lock_state(state)?;
        if g.download.active {
            return Err(AppError::busy("已有应用更新下载任务正在进行"));
        }
        g.download = AppUpdateDownloadState {
            active: true,
            done: false,
            ready: false,
            downloaded: 0,
            total,
            percent: 0,
            phase: "downloading".to_string(),
            error: String::new(),
            source,
            target_version,
            target_tag,
            sha256: String::new(),
            locales: Vec::new(),
        };
    }
    let worker_state = state.clone();
    tokio::spawn(async move {
        run_download_worker(worker_state, info).await;
    });
    Ok(snapshot(state))
}

const APPLY_SCRIPT: &str = r#"param(
  [Parameter(Mandatory=$true)][int]$OldPid,
  [Parameter(Mandatory=$true)][string]$TargetExe,
  [Parameter(Mandatory=$true)][string]$NewExe,
  [Parameter(Mandatory=$true)][string]$StagingDir,
  [Parameter(Mandatory=$true)][string]$LocaleDir,
  [Parameter(Mandatory=$true)][string]$LogFile
)
$ErrorActionPreference = 'Stop'
function Write-Log([string]$Message) {
  try { Add-Content -LiteralPath $LogFile -Value ((Get-Date).ToString('s') + ' ' + $Message) -Encoding UTF8 } catch {}
}
$targetDir = Split-Path -Parent $TargetExe
$targetName = [System.IO.Path]::GetFileName($TargetExe)
$tmpExe = Join-Path $targetDir ($targetName + '.update.tmp')
$bakExe = Join-Path $targetDir ($targetName + '.bak')
try {
  Write-Log "waiting for pid $OldPid"
  for ($i = 0; $i -lt 120; $i++) {
    $p = Get-Process -Id $OldPid -ErrorAction SilentlyContinue
    if (-not $p) { break }
    try { [void]$p.WaitForExit(500) } catch { Start-Sleep -Milliseconds 500 }
  }
  # 1) 先把新 exe 复制到目标同目录的临时文件（同一卷，保证后续替换为原子重命名）
  $staged = $false
  for ($i = 0; $i -lt 120; $i++) {
    try {
      [System.IO.File]::Copy($NewExe, $tmpExe, $true)
      $staged = $true
      break
    } catch {
      Start-Sleep -Milliseconds 500
    }
  }
  if (-not $staged) { throw "failed to stage new exe" }
  # 2) 原子替换目标 exe：优先 File.Replace（同时生成 .bak 备份）；
  #    不支持时用同目录 Move 序列（旧 exe 先改名备份，失败立即恢复）。
  $replaced = $false
  for ($i = 0; $i -lt 120; $i++) {
    try {
      if (Test-Path -LiteralPath $TargetExe) {
        try {
          [System.IO.File]::Replace($tmpExe, $TargetExe, $bakExe, $true)
        } catch {
          if (Test-Path -LiteralPath $bakExe) { Remove-Item -LiteralPath $bakExe -Force -ErrorAction SilentlyContinue }
          [System.IO.File]::Move($TargetExe, $bakExe)
          try {
            [System.IO.File]::Move($tmpExe, $TargetExe)
          } catch {
            try { [System.IO.File]::Move($bakExe, $TargetExe) } catch {}
            throw
          }
        }
      } else {
        [System.IO.File]::Move($tmpExe, $TargetExe)
      }
      $replaced = $true
      break
    } catch {
      Start-Sleep -Milliseconds 500
    }
  }
  if (-not $replaced) { throw "failed to replace exe" }
  Write-Log "replaced exe (backup: $bakExe)"
  $stagedLocales = Join-Path $StagingDir 'locales'
  if (Test-Path -LiteralPath $stagedLocales) {
    if (-not (Test-Path -LiteralPath $LocaleDir)) { [void](New-Item -ItemType Directory -Path $LocaleDir -Force) }
    foreach ($name in @('en.json.br','zh-TW.json.br')) {
      $src = Join-Path $stagedLocales $name
      if (Test-Path -LiteralPath $src) {
        try {
          [System.IO.File]::Copy($src, (Join-Path $LocaleDir $name), $true)
          Write-Log "copied $name"
        } catch {
          Write-Log "locale copy failed ${name}: $($_.Exception.Message)"
        }
      }
    }
  }
  Start-Process -FilePath $TargetExe -WorkingDirectory $targetDir | Out-Null
  Write-Log "started new exe"
  Start-Sleep -Milliseconds 500
  try { Remove-Item -LiteralPath (Join-Path $StagingDir 'TelaStudio.exe.new') -Force -ErrorAction SilentlyContinue } catch {}
  try { Remove-Item -LiteralPath (Join-Path $StagingDir 'locales') -Recurse -Force -ErrorAction SilentlyContinue } catch {}
  Write-Log "done"
} catch {
  Write-Log ("ERROR " + $_.Exception.Message)
  # 3) 回滚：目标 exe 缺失且存在 .bak 时恢复备份；清理临时文件后再尝试启动
  try {
    if ((Test-Path -LiteralPath $bakExe) -and (-not (Test-Path -LiteralPath $TargetExe))) {
      [System.IO.File]::Copy($bakExe, $TargetExe, $true)
      Write-Log "restored exe from backup"
    }
  } catch {
    Write-Log ("ROLLBACK ERROR " + $_.Exception.Message)
  }
  try { Remove-Item -LiteralPath $tmpExe -Force -ErrorAction SilentlyContinue } catch {}
  try { Start-Process -FilePath $TargetExe -WorkingDirectory $targetDir | Out-Null } catch {}
}
"#;

fn render_apply_script() -> &'static str {
    APPLY_SCRIPT
}

#[cfg(windows)]
fn spawn_apply_helper(
    script: &Path,
    old_pid: u32,
    target_exe: &Path,
    new_exe: &Path,
    staging: &Path,
    locale_dir: &Path,
    log_file: &Path,
) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.arg("-NoProfile")
        .arg("-ExecutionPolicy")
        .arg("Bypass")
        .arg("-WindowStyle")
        .arg("Hidden")
        .arg("-File")
        .arg(script)
        .arg("-OldPid")
        .arg(old_pid.to_string())
        .arg("-TargetExe")
        .arg(target_exe)
        .arg("-NewExe")
        .arg(new_exe)
        .arg("-StagingDir")
        .arg(staging)
        .arg("-LocaleDir")
        .arg(locale_dir)
        .arg("-LogFile")
        .arg(log_file);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("无法启动更新助手：{}", e))
}

#[cfg(not(windows))]
fn spawn_apply_helper(
    _script: &Path,
    _old_pid: u32,
    _target_exe: &Path,
    _new_exe: &Path,
    _staging: &Path,
    _locale_dir: &Path,
    _log_file: &Path,
) -> Result<(), String> {
    Err("自动安装更新目前仅支持 Windows".to_string())
}

fn schedule_process_exit() {
    // 给 HTTP 响应与前端提示留出短暂窗口；随后由更新助手等待本进程退出后完成替换。
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(900));
        std::process::exit(0);
    });
}

/// 应用更新失败时清除防重入标志，允许用户修复暂存文件后重试。
fn clear_applying(state: &AppState) {
    if let Ok(mut g) = lock_state(state) {
        g.applying = false;
    }
}

/// `/api/app-update/apply`：校验暂存 exe，启动替换/重启助手，然后退出当前进程。
/// N3：`applying` 防重入——首个请求在锁内置位，重复/并发请求返回 busy；
/// 任一前置校验失败会清除标志。O3：暂存 exe 校验改为流式 SHA-256（spawn_blocking），不再整包读入内存。
pub async fn apply_update(state: &AppState) -> AppResult<Value> {
    let (expected_sha, target_tag, target_version) = {
        let mut g = lock_state(state)?;
        if g.applying {
            return Err(AppError::busy("更新正在应用中，请勿重复操作"));
        }
        if g.download.active {
            return Err(AppError::busy("应用更新仍在下载中，请等待下载完成"));
        }
        if !g.download.ready {
            return Err(AppError::invalid("更新包尚未下载完成或未通过校验"));
        }
        g.applying = true;
        (
            g.download.sha256.clone(),
            g.download.target_tag.clone(),
            g.download.target_version.clone(),
        )
    };
    if !is_sha256_hex(&expected_sha) {
        clear_applying(state);
        return Err(AppError::invalid("更新包校验信息缺失，请重新下载"));
    }
    let (target_exe, exe_dir) = match runtime_exe_paths() {
        Ok(v) => v,
        Err(e) => {
            clear_applying(state);
            return Err(AppError::Other(e));
        }
    };
    let staging = exe_dir.join(APP_STAGING_DIR);
    let new_exe = staging.join(format!("{}.new", APP_EXE_ASSET));
    // O3：流式分块计算 SHA-256（spawn_blocking），避免把上百 MB 的 exe 整包读进内存。
    let hash_path = new_exe.clone();
    let actual_sha = match tokio::task::spawn_blocking(move || crate::fsutil::sha256_file_hex(&hash_path)).await {
        Ok(Ok(h)) => h,
        _ => {
            clear_applying(state);
            return Err(AppError::invalid("暂存更新文件不存在，请重新下载更新"));
        }
    };
    if !actual_sha.eq_ignore_ascii_case(&expected_sha) {
        if let Ok(mut g) = lock_state(state) {
            g.download.ready = false;
            g.download.done = false;
            g.download.phase = "error".to_string();
            g.download.error = "暂存更新文件校验失败，请重新下载更新".to_string();
            g.applying = false;
        }
        return Err(AppError::invalid("暂存更新文件校验失败，请重新下载更新"));
    }
    for name in APP_LOCALE_ASSETS {
        let staged = staging.join("locales").join(name);
        if tokio::fs::metadata(&staged).await.is_err() {
            clear_applying(state);
            return Err(AppError::invalid(format!(
                "暂存语言资源缺失（{}），请重新下载更新",
                name
            )));
        }
    }
    let script = staging.join("apply-update.ps1");
    if let Err(e) = std::fs::write(&script, render_apply_script()) {
        clear_applying(state);
        return Err(AppError::Other(format!("写入更新助手脚本失败: {}", e)));
    }
    let log_file = staging.join("apply-update.log");
    let locale_dir = exe_dir.join("locales");
    let old_pid = std::process::id();
    if let Err(e) = spawn_apply_helper(
        &script,
        old_pid,
        &target_exe,
        &new_exe,
        &staging,
        &locale_dir,
        &log_file,
    ) {
        clear_applying(state);
        return Err(AppError::Other(e));
    }
    schedule_process_exit();
    Ok(json!({
        "ok": true,
        "applying": true,
        "restarting": true,
        "target_version": target_version,
        "target_tag": target_tag,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn sha_of(ch: char) -> String {
        std::iter::repeat(ch).take(64).collect()
    }

    fn release_payload(tag: &str, exe_sha: &str, with_locales: bool, with_checksums: bool) -> Value {
        let mut assets = vec![json!({
            "name": APP_EXE_ASSET,
            "browser_download_url": format!(
                "https://github.com/{}/releases/download/{}/{}",
                APP_REPO, tag, APP_EXE_ASSET
            ),
            "size": 8_000_000u64,
            "digest": format!("sha256:{}", exe_sha),
        })];
        if with_locales {
            assets.push(json!({
                "name": "en.json.br",
                "browser_download_url": format!(
                    "https://github.com/{}/releases/download/{}/en.json.br",
                    APP_REPO, tag
                ),
                "size": 93_000u64,
            }));
            assets.push(json!({
                "name": "zh-TW.json.br",
                "browser_download_url": format!(
                    "https://github.com/{}/releases/download/{}/zh-TW.json.br",
                    APP_REPO, tag
                ),
                "size": 84_000u64,
            }));
        }
        if with_checksums {
            assets.push(json!({
                "name": APP_CHECKSUMS_ASSET,
                "browser_download_url": format!(
                    "https://github.com/{}/releases/download/{}/{}",
                    APP_REPO, tag, APP_CHECKSUMS_ASSET
                ),
                "size": 300u64,
            }));
        }
        json!({
            "tag_name": tag,
            "name": format!("{} release", tag),
            "body": "Bug fixes and improvements.",
            "published_at": "2026-12-30T04:00:00Z",
            "assets": assets,
        })
    }

    #[test]
    fn version_tag_roundtrip_and_comparison() {
        assert_eq!(
            tag_from_build_version("v0.6.2 build 2612301047"),
            "v0.6.2-build-2612301047"
        );
        assert_eq!(
            display_version_from_tag("v0.6.2-build-2612301047"),
            "v0.6.2 build 2612301047"
        );
        assert!(is_newer_version(
            "v0.6.2 build 2612301047",
            "v0.6.2-build-2612301200"
        ));
        assert!(!is_newer_version(
            "v0.6.2 build 2612301047",
            "v0.6.2-build-2612301047"
        ));
        assert!(!is_newer_version(
            "v0.6.2 build 2612301047",
            "v0.6.2-build-2612301000"
        ));
        assert!(is_newer_version("v0.6.2 build 2612301047", "v0.6.3"));
        assert!(!is_newer_version("v0.6.2 build 2612301047", "v0.6.2"));
        assert!(is_newer_version("v0.6.2", "v0.6.2-build-2612301047"));
        assert!(!is_newer_version("v0.6.2-build-2612301047", "v0.6.2-build-2612301047"));
        assert!(!is_newer_version("v0.6.2", "nightly"));
    }

    #[test]
    fn parse_expected_release_and_detect_update() {
        let tag = "v0.6.2-build-2612301200";
        let exe_sha = sha_of('a');
        let payload = release_payload(tag, &exe_sha, true, true);
        let info = parse_release_payload(&payload, "v0.6.2 build 2612301047").unwrap();
        assert_eq!(info["latest_tag"], tag);
        assert_eq!(info["latest_version"], "v0.6.2 build 2612301200");
        assert_eq!(info["update_available"], true);
        assert_eq!(info["asset_name"], APP_EXE_ASSET);
        assert_eq!(info["sha256"], exe_sha);
        assert_eq!(info["asset_size"], 8_000_000u64);
        assert_eq!(info["total_size"], 8_000_000u64 + 93_000 + 84_000);
        assert_eq!(info["release_url"], format!("https://github.com/{}/releases/tag/{}", APP_REPO, tag));
        assert_eq!(info["locales"].as_array().unwrap().len(), 2);
        assert!(info["checksums_url"].as_str().unwrap().ends_with("/SHA256SUMS.txt"));
    }

    #[test]
    fn parse_same_release_is_not_update() {
        let tag = "v0.6.2-build-2612301047";
        let payload = release_payload(tag, &sha_of('b'), true, true);
        let info = parse_release_payload(&payload, "v0.6.2 build 2612301047").unwrap();
        assert_eq!(info["update_available"], false);
    }

    #[test]
    fn parse_rejects_missing_assets() {
        let tag = "v0.6.2-build-2612301200";
        let exe_sha = sha_of('c');
        let e1 = parse_release_payload(&release_payload(tag, &exe_sha, false, true), "v0.6.2 build 2612301047").unwrap_err();
        assert!(e1.contains("en.json.br"), "unexpected: {}", e1);
        let e2 = parse_release_payload(&release_payload(tag, &exe_sha, true, false), "v0.6.2 build 2612301047").unwrap_err();
        assert!(e2.contains("SHA256SUMS.txt"), "unexpected: {}", e2);
        let mut p = release_payload(tag, &exe_sha, true, true);
        p["assets"].as_array_mut().unwrap().retain(|a| a["name"] != APP_EXE_ASSET);
        let e3 = parse_release_payload(&p, "v0.6.2 build 2612301047").unwrap_err();
        assert!(e3.contains("TelaStudio.exe"), "unexpected: {}", e3);
    }

    #[test]
    fn parse_rejects_untrusted_url_and_bad_tag() {
        let tag = "v0.6.2-build-2612301200";
        let mut p = release_payload(tag, &sha_of('d'), true, true);
        p["assets"][0]["browser_download_url"] = json!("https://evil.example/TelaStudio.exe");
        let e = parse_release_payload(&p, "v0.6.2 build 2612301047").unwrap_err();
        assert!(e.contains("受信任"), "unexpected: {}", e);
        let p2 = release_payload("../nightly", &sha_of('d'), true, true);
        let e2 = parse_release_payload(&p2, "v0.6.2 build 2612301047").unwrap_err();
        assert!(e2.contains("tag"), "unexpected: {}", e2);
    }

    #[test]
    fn parse_checksums_formats() {
        let h1 = sha_of('e');
        let h2 = sha_of('f');
        let txt = format!("# sums\n{}  TelaStudio.exe\n{} *en.json.br\nSHA256 (zh-TW.json.br) = {}\ninvalid line\n", h1, h2, h1);
        let map = parse_checksums(&txt);
        assert_eq!(map.get("TelaStudio.exe").map(String::as_str), Some(h1.as_str()));
        assert_eq!(map.get("en.json.br").map(String::as_str), Some(h2.as_str()));
        assert_eq!(map.get("zh-TW.json.br").map(String::as_str), Some(h1.as_str()));
        assert_eq!(map.len(), 3);
    }

    #[test]
    fn allowed_download_url_is_strict() {
        assert!(is_allowed_download_url(&format!(
            "https://github.com/{}/releases/download/v0.6.2-build-1/TelaStudio.exe",
            APP_REPO
        )));
        assert!(!is_allowed_download_url("http://github.com/MagicCheshireMeow/TelaStudio/releases/download/v1/TelaStudio.exe"));
        assert!(!is_allowed_download_url("https://github.com/other/repo/releases/download/v1/TelaStudio.exe"));
        assert!(!is_allowed_download_url("https://objects.githubusercontent.com/foo"));
    }

    #[test]
    fn snapshot_default_contract() {
        let root = std::env::temp_dir().join(format!("tela_app_update_snap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        let snap = snapshot(&state);
        assert_eq!(snap["ok"], true);
        assert_eq!(snap["asset_name"], APP_EXE_ASSET);
        assert_eq!(snap["repo"], APP_REPO);
        assert_eq!(snap["checked"], false);
        assert_eq!(snap["update_available"], false);
        assert_eq!(snap["download"]["phase"], "idle");
        assert_eq!(snap["download"]["ready"], false);
        assert!(snap["current_version"].as_str().unwrap().contains("build"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn n3_apply_script_uses_atomic_replace_backup_and_rollback() {
        let script = render_apply_script();
        assert!(script.contains(".update.tmp"), "应先把新 exe 复制到同目录临时文件");
        assert!(script.contains(".bak"), "替换前应保留 .bak 备份");
        assert!(script.contains("[System.IO.File]::Replace("), "应优先使用 File.Replace 原子替换");
        assert!(script.contains("restored exe from backup"), "失败路径必须能从 .bak 回滚");
        assert!(!script.contains("[System.IO.File]::Copy($NewExe, $TargetExe, $true)"), "不得直接覆盖目标 exe");
        assert!(script.contains("Start-Process -FilePath $TargetExe"), "失败后应尝试重新启动目标 exe");
    }

    #[tokio::test]
    async fn n3_apply_update_rejects_reentry_while_applying() {
        let root = std::env::temp_dir().join(format!("tela_app_update_reentry_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        {
            let mut g = state.app_update.lock().unwrap();
            g.applying = true;
        }
        let err = apply_update(&state).await.expect_err("applying=true 时必须拒绝重复应用");
        let msg = err.detail();
        assert!(msg.contains("正在应用") || msg.contains("请勿重复"), "unexpected error: {}", msg);
        let snap = snapshot(&state);
        assert_eq!(snap["applying"], true, "快照应暴露 applying 状态");
        // 校验失败路径（未就绪）不应残留 applying。
        {
            let mut g = state.app_update.lock().unwrap();
            g.applying = false;
        }
        let err2 = apply_update(&state).await.expect_err("未就绪时必须拒绝");
        assert!(err2.detail().contains("尚未下载") || err2.detail().contains("未通过校验"), "unexpected: {}", err2.detail());
        assert_eq!(snapshot(&state)["applying"], false, "前置校验失败不得残留 applying");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn download_verifies_and_stages_release_assets() {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let exe_bytes = b"MZ-TEST-UPDATED-EXE-PAYLOAD-".repeat(128);
        let en_bytes = b"en-locale-brotli-test-bytes".to_vec();
        let zh_bytes = b"zh-tw-locale-brotli-test-bytes".to_vec();
        let exe_sha = sha256_hex(&exe_bytes);
        let en_sha = sha256_hex(&en_bytes);
        let zh_sha = sha256_hex(&zh_bytes);
        let tag = "v9.9.9-build-9999999999";

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{}", addr);
        let asset_base = format!("{}/{}/releases/download/{}", base, APP_REPO, tag);
        let payload = json!({
            "tag_name": tag,
            "name": "v9.9.9 build 9999999999",
            "body": "Integration test release.",
            "published_at": "2026-12-30T04:00:00Z",
            "assets": [
                {"name": APP_EXE_ASSET, "browser_download_url": format!("{}/{}", asset_base, APP_EXE_ASSET), "size": exe_bytes.len(), "digest": format!("sha256:{}", exe_sha)},
                {"name": "en.json.br", "browser_download_url": format!("{}/en.json.br", asset_base), "size": en_bytes.len()},
                {"name": "zh-TW.json.br", "browser_download_url": format!("{}/zh-TW.json.br", asset_base), "size": zh_bytes.len()},
                {"name": APP_CHECKSUMS_ASSET, "browser_download_url": format!("{}/{}", asset_base, APP_CHECKSUMS_ASSET), "size": 300u64},
            ]
        });
        let checksums = format!("{}  {}\n{}  en.json.br\n{}  zh-TW.json.br\n", exe_sha, APP_EXE_ASSET, en_sha, zh_sha);
        let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
        routes.insert("/releases/latest".to_string(), serde_json::to_vec(&payload).unwrap());
        routes.insert(format!("/{}/releases/download/{}/{}", APP_REPO, tag, APP_EXE_ASSET), exe_bytes.clone());
        routes.insert(format!("/{}/releases/download/{}/en.json.br", APP_REPO, tag), en_bytes.clone());
        routes.insert(format!("/{}/releases/download/{}/zh-TW.json.br", APP_REPO, tag), zh_bytes.clone());
        routes.insert(format!("/{}/releases/download/{}/{}", APP_REPO, tag, APP_CHECKSUMS_ASSET), checksums.into_bytes());
        let routes = Arc::new(routes);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { break };
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = match socket.read(&mut buf).await {
                        Ok(n) if n > 0 => n,
                        _ => return,
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .unwrap_or("")
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("")
                        .to_string();
                    let (status, body) = match routes.get(&path) {
                        Some(body) => ("200 OK", body.clone()),
                        None => ("404 Not Found", b"not found".to_vec()),
                    };
                    let header = format!(
                        "HTTP/1.1 {}\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                        status,
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        let root = std::env::temp_dir().join(format!("tela_app_update_dl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let staging = exe_dir.join(APP_STAGING_DIR);
        let _ = std::fs::remove_dir_all(&staging);

        std::env::set_var("TELA_APP_UPDATE_API", format!("{}/releases/latest", base));
        let checked = check_async(&state, true).await;
        std::env::remove_var("TELA_APP_UPDATE_API");
        assert_eq!(checked["checked"], true, "snapshot: {}", checked);
        assert_eq!(checked["remote_checked"], true);
        assert_eq!(checked["error"], "");
        assert_eq!(checked["update_available"], true);
        assert_eq!(checked["latest_tag"], tag);
        assert_eq!(checked["asset_name"], APP_EXE_ASSET);

        let started = start_download(&state).await.unwrap();
        assert_eq!(started["download"]["active"], true, "snapshot: {}", started);
        let mut last = started;
        for _ in 0..400 {
            last = snapshot(&state);
            if last["download"]["active"] == false {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(last["download"]["active"], false, "download did not finish: {}", last);
        assert_eq!(last["download"]["ready"], true, "download error: {}", last["download"]["error"]);
        assert_eq!(last["download"]["percent"], 100);
        assert_eq!(last["download"]["error"], "");
        assert_eq!(last["download"]["sha256"], exe_sha);
        assert_eq!(last["download"]["locales"].as_array().unwrap().len(), 2);
        assert_eq!(std::fs::read(staging.join(format!("{}.new", APP_EXE_ASSET))).unwrap(), exe_bytes);
        assert_eq!(std::fs::read(staging.join("locales").join("en.json.br")).unwrap(), en_bytes);
        assert_eq!(std::fs::read(staging.join("locales").join("zh-TW.json.br")).unwrap(), zh_bytes);

        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_dir_all(&root);
        server.abort();
    }

    #[test]
    fn parse_cnb_latest_url_and_allowed_download_urls() {
        let (tag, origin) = parse_cnb_latest_final_url(
            "https://cnb.cool/MagicCheshireMeow/TelaStudio/-/releases/tag/v0.6.2-build-2612301626",
        )
        .unwrap();
        assert_eq!(tag, "v0.6.2-build-2612301626");
        assert_eq!(origin, "https://cnb.cool");
        assert!(parse_cnb_latest_final_url(
            "https://cnb.cool/MagicCheshireMeow/TelaStudio/-/releases"
        )
        .is_err());
        assert!(is_allowed_download_url(
            "https://cnb.cool/MagicCheshireMeow/TelaStudio/-/releases/download/v0.6.2-build-1/TelaStudio.exe"
        ));
        assert!(!is_allowed_download_url(
            "https://cnb.cool/other/TelaStudio/-/releases/download/v0.6.2-build-1/TelaStudio.exe"
        ));
        assert!(!is_allowed_download_url(
            "http://cnb.cool/MagicCheshireMeow/TelaStudio/-/releases/download/v0.6.2-build-1/TelaStudio.exe"
        ));
    }

    type TestRoute = (u16, Vec<(String, String)>, Vec<u8>);

    async fn spawn_test_server_on(
        listener: tokio::net::TcpListener,
        routes: HashMap<String, TestRoute>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let addr = listener.local_addr().unwrap();
        let base = format!("http://{}", addr);
        let routes = Arc::new(routes);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = match socket.read(&mut buf).await {
                        Ok(n) if n > 0 => n,
                        _ => return,
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut parts = req.lines().next().unwrap_or("").split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts
                        .next()
                        .unwrap_or("")
                        .split('?')
                        .next()
                        .unwrap_or("")
                        .to_string();
                    let (status, headers, body) = match routes.get(&path) {
                        Some(v) => v.clone(),
                        None => (404, vec![], b"not found".to_vec()),
                    };
                    let reason = match status {
                        200 => "OK",
                        302 => "Found",
                        404 => "Not Found",
                        500 => "Internal Server Error",
                        503 => "Service Unavailable",
                        _ => "OK",
                    };
                    let mut head = format!(
                        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n",
                        status,
                        reason,
                        body.len()
                    );
                    for (k, v) in headers {
                        head.push_str(&format!("{}: {}\r\n", k, v));
                    }
                    head.push_str("\r\n");
                    let _ = socket.write_all(head.as_bytes()).await;
                    if method != "HEAD" {
                        let _ = socket.write_all(&body).await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });
        (base, server)
    }

    async fn spawn_test_server(
        routes: HashMap<String, TestRoute>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        spawn_test_server_on(listener, routes).await
    }

    fn route_body(body: &[u8]) -> TestRoute {
        (200, vec![], body.to_vec())
    }

    fn route_redirect(location: &str) -> TestRoute {
        (302, vec![("Location".to_string(), location.to_string())], vec![])
    }

    fn add_cnb_routes(
        routes: &mut HashMap<String, TestRoute>,
        tag: &str,
        exe: &[u8],
        en: &[u8],
        zh: &[u8],
        sums: &str,
    ) {
        let tag_path = format!("/{}/-/releases/tag/{}", APP_REPO, tag);
        routes.insert(tag_path.clone(), route_body(b"<html>release</html>"));
        let dl = format!("/{}/-/releases/download/{}/", APP_REPO, tag);
        routes.insert(format!("{}{}", dl, APP_EXE_ASSET), route_body(exe));
        routes.insert(format!("{}en.json.br", dl), route_body(en));
        routes.insert(format!("{}zh-TW.json.br", dl), route_body(zh));
        routes.insert(format!("{}{}", dl, APP_CHECKSUMS_ASSET), route_body(sums.as_bytes()));
        routes.insert("/cnb/latest".to_string(), route_redirect(&tag_path));
    }

    async fn wait_ready(state: &AppState, iterations: usize) -> Value {
        let mut last = snapshot(state);
        for _ in 0..iterations {
            last = snapshot(state);
            if last["download"]["active"] == false {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        last
    }

    #[tokio::test]
    async fn check_falls_back_to_cnb_when_github_unavailable() {
        let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let exe_bytes = b"MZ-CNB-FALLBACK-EXE-".repeat(128);
        let en_bytes = b"cnb-en-locale".to_vec();
        let zh_bytes = b"cnb-zh-tw-locale".to_vec();
        let exe_sha = sha256_hex(&exe_bytes);
        let en_sha = sha256_hex(&en_bytes);
        let zh_sha = sha256_hex(&zh_bytes);
        let tag = "v9.9.9-build-9999999998";
        let sums = format!(
            "{}  {}\n{}  en.json.br\n{}  zh-TW.json.br\n",
            exe_sha, APP_EXE_ASSET, en_sha, zh_sha
        );
        let mut routes = HashMap::new();
        routes.insert(
            "/github/latest".to_string(),
            (503, vec![], b"unavailable".to_vec()),
        );
        add_cnb_routes(&mut routes, tag, &exe_bytes, &en_bytes, &zh_bytes, &sums);
        let (base, server) = spawn_test_server(routes).await;

        let root = std::env::temp_dir().join(format!("tela_app_update_cnb_check_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        std::env::set_var("TELA_APP_UPDATE_API", format!("{}/github/latest", base));
        std::env::set_var("TELA_APP_UPDATE_CNB_API", format!("{}/cnb/latest", base));
        let checked = check_async(&state, true).await;
        std::env::remove_var("TELA_APP_UPDATE_API");
        std::env::remove_var("TELA_APP_UPDATE_CNB_API");
        assert_eq!(checked["checked"], true, "snapshot: {}", checked);
        assert_eq!(checked["source"], "cnb");
        assert_eq!(checked["error"], "");
        assert_eq!(checked["update_available"], true);
        assert_eq!(checked["latest_tag"], tag);

        let started = start_download(&state).await.unwrap();
        assert_eq!(started["download"]["active"], true, "snapshot: {}", started);
        let last = wait_ready(&state, 600).await;
        assert_eq!(last["download"]["ready"], true, "download error: {}", last["download"]["error"]);
        assert_eq!(last["download"]["source"], "cnb");
        assert_eq!(last["source"], "cnb");
        let (_exe, exe_dir) = runtime_exe_paths().unwrap();
        let staging = exe_dir.join(APP_STAGING_DIR);
        assert_eq!(
            std::fs::read(staging.join(format!("{}.new", APP_EXE_ASSET))).unwrap(),
            exe_bytes
        );
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_dir_all(&root);
        server.abort();
    }

    #[tokio::test]
    async fn download_failure_falls_back_to_cnb() {
        let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let exe_bytes = b"MZ-CNB-DOWNLOAD-FALLBACK-".repeat(128);
        let en_bytes = b"cnb-en-locale-2".to_vec();
        let zh_bytes = b"cnb-zh-tw-locale-2".to_vec();
        let exe_sha = sha256_hex(&exe_bytes);
        let en_sha = sha256_hex(&en_bytes);
        let zh_sha = sha256_hex(&zh_bytes);
        let tag = "v9.9.9-build-9999999997";
        let sums = format!(
            "{}  {}\n{}  en.json.br\n{}  zh-TW.json.br\n",
            exe_sha, APP_EXE_ASSET, en_sha, zh_sha
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());

        let github_base = format!("{}/{}/releases/download/{}", base, APP_REPO, tag);
        let payload = json!({
            "tag_name": tag,
            "name": "fallback test",
            "body": "",
            "published_at": "2026-12-31T00:00:00Z",
            "assets": [
                {"name": APP_EXE_ASSET, "browser_download_url": format!("{}/{}", github_base, APP_EXE_ASSET), "size": exe_bytes.len(), "digest": format!("sha256:{}", exe_sha)},
                {"name": "en.json.br", "browser_download_url": format!("{}/en.json.br", github_base), "size": en_bytes.len()},
                {"name": "zh-TW.json.br", "browser_download_url": format!("{}/zh-TW.json.br", github_base), "size": zh_bytes.len()},
                {"name": APP_CHECKSUMS_ASSET, "browser_download_url": format!("{}/{}", github_base, APP_CHECKSUMS_ASSET), "size": sums.len()},
            ]
        });
        let mut routes = HashMap::new();
        routes.insert(
            "/github/latest".to_string(),
            route_body(&serde_json::to_vec(&payload).unwrap()),
        );
        for name in [APP_EXE_ASSET, "en.json.br", "zh-TW.json.br", APP_CHECKSUMS_ASSET] {
            routes.insert(
                format!("/{}/releases/download/{}/{}", APP_REPO, tag, name),
                (500, vec![], b"github download failed".to_vec()),
            );
        }
        add_cnb_routes(&mut routes, tag, &exe_bytes, &en_bytes, &zh_bytes, &sums);
        let (server_base, server) = spawn_test_server_on(listener, routes).await;
        assert_eq!(server_base, base);

        let root = std::env::temp_dir().join(format!("tela_app_update_cnb_dl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        std::env::set_var("TELA_APP_UPDATE_API", format!("{}/github/latest", base));
        std::env::set_var("TELA_APP_UPDATE_CNB_API", format!("{}/cnb/latest", base));
        let checked = check_async(&state, true).await;
        assert_eq!(checked["source"], "github", "snapshot: {}", checked);
        assert_eq!(checked["update_available"], true);

        let started = start_download(&state).await.unwrap();
        assert_eq!(started["download"]["active"], true, "snapshot: {}", started);
        let last = wait_ready(&state, 800).await;
        std::env::remove_var("TELA_APP_UPDATE_API");
        std::env::remove_var("TELA_APP_UPDATE_CNB_API");
        assert_eq!(last["download"]["ready"], true, "download error: {}", last["download"]["error"]);
        assert_eq!(last["download"]["source"], "cnb");
        assert_eq!(last["source"], "cnb");
        assert_eq!(last["download"]["target_tag"], tag);
        let (_exe, exe_dir) = runtime_exe_paths().unwrap();
        let staging = exe_dir.join(APP_STAGING_DIR);
        assert_eq!(
            std::fs::read(staging.join(format!("{}.new", APP_EXE_ASSET))).unwrap(),
            exe_bytes
        );
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_dir_all(&root);
        server.abort();
    }

    #[test]
    fn cnb_fallback_target_never_downgrades_github_target() {
        assert!(fallback_target_not_older("", "v0.6.4-build-2701020911"));
        assert!(!fallback_target_not_older("v0.6.4-build-2701020911", ""));
        assert!(fallback_target_not_older(
            "v0.6.4-build-2701020911",
            "v0.6.4-build-2701020911"
        ));
        assert!(fallback_target_not_older(
            "v0.6.4-build-2701020911",
            "v0.6.4-build-2701020922"
        ));
        assert!(fallback_target_not_older(
            "v0.6.4-build-2701020911",
            "v0.6.5-build-2701020911"
        ));
        assert!(!fallback_target_not_older(
            "v0.6.4-build-2701020911",
            "v0.6.4-build-2701020900"
        ));
        assert!(!fallback_target_not_older(
            "v0.6.5-build-2701020911",
            "v0.6.4-build-2701020911"
        ));
    }
}