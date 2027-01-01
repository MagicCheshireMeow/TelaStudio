//! Rust 原生 8 并发 Range 断点续传下载器（BASE-01 / P1-05 / 架构 §3.1）。
//!
//! 语义等价上游 `fast_hf_downloader.py`（纯 Rust，无 Python sidecar，NFR-02）：
//! - 1 字节 `Range: bytes=0-0` 探测 total + ETag（去引号）；
//! - `<out>.fastdl.part` + `.fastdl.chunks` 位图，按 `META\t{total}\t{chunk}\t{etag}` 校验续传；
//! - 最多 `conns` 个并发 worker，各自独立 seek 写入（Windows 安全），5 次重试 + 退避；
//! - 30s 停滞看门狗 + 最多 2 次从位图重启；
//! - 跨主机重定向剥离 `Authorization`；
//! - 探测失败 / 文件偏小 / 全轮失败时同源单线程顺序 GET 兜底；
//! - 取消标志逐块检查；进度回调复用 download.rs 的 5% bucket emitter（契约不变）。

use crate::errors::{AppError, AppResult};
use futures_util::StreamExt;
use reqwest::header::{AUTHORIZATION, CONTENT_RANGE, ETAG, LOCATION, RANGE};
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const USER_AGENT: &str = "tela-studio-fastdl/1.0";

/// 下载器配置（架构 §3.1.2；env 可调，NFR-03 默认 8 连接）。
#[derive(Debug, Clone)]
pub struct DownloadConfig {
    pub conns: usize,
    pub chunk_mb_override: usize,
    pub min_range_bytes: u64,
    pub stall_seconds: f64,
    pub max_restarts: usize,
    /// 单分片最大重试次数（默认 3；指数退避 1s/2s/4s）。
    pub chunk_retries: usize,
    pub socket_timeout: Duration,
    pub write_flush_bytes: usize,
    pub read_block_bytes: usize,
}

fn env_usize(name: &str, default: usize, min: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(default)
        .max(min)
}

fn env_f64(name: &str, default: f64, min: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .unwrap_or(default)
        .max(min)
}

impl Default for DownloadConfig {
    fn default() -> Self {
        DownloadConfig {
            conns: env_usize("TELA_DL_CONNS", 8, 1),
            chunk_mb_override: env_usize("TELA_DL_CHUNK_MB", 0, 0),
            min_range_bytes: 32 * 1024 * 1024,
            stall_seconds: env_f64("TELA_DL_STALL_S", 30.0, 1.0),
            max_restarts: env_usize("TELA_DL_MAX_RESTARTS", 2, 0),
            chunk_retries: env_usize("TELA_DL_CHUNK_RETRIES", 3, 1),
            // 语义改为“连接/响应头超时 + 流读取空闲超时”；不再作为整个响应体总超时。
            socket_timeout: Duration::from_secs(45),
            // 小块刷盘并立即推进进度，避免慢网（几十~几百 KB/s）被误判停滞。
            write_flush_bytes: 512 * 1024,
            read_block_bytes: 64 * 1024,
        }
    }
}

/// 提供方（prov = ms if provider=="modelscope" else hf）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Hf,
    ModelScope,
}

impl Provider {
    pub fn parse(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("modelscope") {
            Provider::ModelScope
        } else {
            Provider::Hf
        }
    }
}

/// 远端探测结果。
#[derive(Debug, Clone)]
pub struct ProbeInfo {
    pub total: u64,
    pub etag: String,
}

/// 自适应分片大小：`conns*4` 目标片数，向上对齐 1MiB，clamp [16MiB, 128MiB]。
pub fn choose_chunk_size(total: u64, conns: usize, override_mb: usize) -> u64 {
    const MIB: u64 = 1024 * 1024;
    if override_mb > 0 {
        return (override_mb as u64) * MIB;
    }
    let target_chunks = (conns.max(1) * 4).max(1) as u64;
    let raw = total.div_ceil(target_chunks);
    let aligned = raw.div_ceil(MIB) * MIB;
    aligned.clamp(16 * MIB, 128 * MIB)
}

/// 自适应并发：失败/停滞/速度骤降时 8 -> 4 -> 2 -> 1，最低 1。
pub fn next_conns(current: usize) -> usize {
    if current <= 1 { 1 } else { current / 2 }
}

/// 位图 sidecar 状态。
#[derive(Debug)]
pub struct ResumeBitmap {
    pub total: u64,
    pub chunk_size: u64,
    pub etag: String,
    pub part_path: PathBuf,
    pub bitmap_path: PathBuf,
    pub nchunks: usize,
    pub done: HashSet<usize>,
    /// 未完成分片已持久化的部分字节数（sidecar `P\t{idx}\t{have}` 行），用于跨轮/降并发续传。
    pub partial: HashMap<usize, u64>,
    /// 位图更新时间，防止清理/重置时误删活跃会话。
    pub updated_at: std::time::SystemTime,
}

impl ResumeBitmap {
    /// META 头格式（与上游一致）。
    pub fn meta_line(&self) -> String {
        format!("META\t{}\t{}\t{}", self.total, self.chunk_size, sanitize_meta(&self.etag))
    }

    /// 载入有效已完成块；part 大小/ETag/META 任一不符则重置（truncate part + 重写 header）。
    pub fn load_or_init(
        part_path: &Path,
        bitmap_path: &Path,
        total: u64,
        chunk_size: u64,
        etag: &str,
    ) -> std::io::Result<Self> {
        let nchunks = (total.div_ceil(chunk_size)).max(1) as usize;
        let expected = format!("META\t{}\t{}\t{}", total, chunk_size, sanitize_meta(etag));
        let mut done = HashSet::new();
        let mut partial: HashMap<usize, u64> = HashMap::new();
        let mut can_resume = false;
        if bitmap_path.is_file() && part_path.is_file() {
            if std::fs::metadata(part_path)?.len() == total {
                if let Ok(text) = std::fs::read_to_string(bitmap_path) {
                    let mut lines = text.lines();
                    if lines.next().map(|l| l.trim() == expected).unwrap_or(false) {
                        for line in lines {
                            let line = line.trim();
                            if let Ok(idx) = line.parse::<usize>() {
                                if idx < nchunks {
                                    done.insert(idx);
                                }
                            } else if let Some(rest) = line.strip_prefix("P\t") {
                                let mut parts = rest.split('\t');
                                let idx = parts.next().and_then(|v| v.parse::<usize>().ok());
                                let have = parts.next().and_then(|v| v.parse::<u64>().ok());
                                if let (Some(idx), Some(have)) = (idx, have) {
                                    if idx < nchunks {
                                        let (start, end) = chunk_bounds(idx, chunk_size, total);
                                        let cap = end - start + 1;
                                        if have > 0 && have < cap {
                                            partial
                                                .entry(idx)
                                                .and_modify(|v| *v = (*v).max(have))
                                                .or_insert(have);
                                        }
                                    }
                                }
                            }
                        }
                        can_resume = true;
                    }
                }
            }
        }
        if let Some(parent) = part_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if !can_resume {
            done.clear();
            partial.clear();
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(part_path)?;
            file.set_len(total)?;
            std::fs::write(bitmap_path, format!("{}\n", expected))?;
        }
        Ok(ResumeBitmap {
            total,
            chunk_size,
            etag: sanitize_meta(etag),
            part_path: part_path.to_path_buf(),
            bitmap_path: bitmap_path.to_path_buf(),
            nchunks,
            done,
            partial,
            updated_at: std::time::SystemTime::now(),
        })
    }

    /// 追加一个已完成块索引（去重）。
    pub fn append_done(&mut self, idx: usize) -> std::io::Result<()> {
        if idx >= self.nchunks || !self.done.insert(idx) {
            return Ok(());
        }
        self.partial.remove(&idx);
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.bitmap_path)?;
        writeln!(file, "{}", idx)?;
        self.updated_at = std::time::SystemTime::now();
        Ok(())
    }

    /// 已完成字节数。
    pub fn done_bytes(&self) -> u64 {
        let full = (self.nchunks.saturating_sub(1)) as u64 * self.chunk_size;
        let last = self.total.saturating_sub(full);
        self.done.iter().map(|&i| {
            if i + 1 == self.nchunks { last } else { self.chunk_size }
        }).sum()
    }

    /// O7：续传起点字节数 = 已完成分片 + 已持久化的部分分片进度（不重复计已完成块），上限 total。
    /// 此前只用 done_bytes()，导致带 partial 的续传进度条从 0 起跳、与真实已落盘字节不符。
    pub fn resumed_bytes(&self) -> u64 {
        let full = (self.nchunks.saturating_sub(1)) as u64 * self.chunk_size;
        let last = self.total.saturating_sub(full);
        let partial: u64 = self
            .partial
            .iter()
            .filter(|(i, _)| !self.done.contains(i))
            .map(|(&i, &have)| {
                let cap = if i + 1 == self.nchunks { last } else { self.chunk_size };
                have.min(cap)
            })
            .sum();
        self.done_bytes().saturating_add(partial).min(self.total)
    }
}

fn sanitize_meta(v: &str) -> String {
    v.replace('\t', " ").replace('\r', "").replace('\n', "").trim().to_string()
}

/// 块边界 [start, end]（含端点）。
fn chunk_bounds(index: usize, chunk_size: u64, total: u64) -> (u64, u64) {
    let start = index as u64 * chunk_size;
    let end = (start + chunk_size).min(total) - 1;
    (start, end)
}

/// 构建不带自动重定向的 reqwest client（便于手动跟随并剥 Authorization）。
/// 注意：这里**不设置** reqwest 的全局 `.timeout()`——那会限制整个响应体总时长；
/// 只用 connect_timeout + read_timeout（每次读的空闲超时），响应头等待由调用处 timeout 控制。
fn build_client(cfg: &DownloadConfig) -> AppResult<reqwest::Client> {
    let connect = cfg.socket_timeout.min(Duration::from_secs(15)).max(Duration::from_secs(1));
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(connect)
        .read_timeout(cfg.socket_timeout)
        .build()
        .map_err(|e| AppError::Download(format!("构建下载客户端失败: {}", e)))
}

/// 解析 `Content-Range: bytes start-end/total`（total 可为 `*`，返回 None）。
fn parse_content_range(value: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = value.trim().strip_prefix("bytes ").or_else(|| value.trim().strip_prefix("BYTES "))?.trim();
    let (span, total_part) = rest.split_once('/')?;
    let (start_s, end_s) = span.split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let end = end_s.trim().parse::<u64>().ok()?;
    if end < start {
        return None;
    }
    let total = if total_part.trim() == "*" {
        None
    } else {
        Some(total_part.trim().parse::<u64>().ok()?)
    };
    Some((start, end, total))
}

/// 校验 206 响应头是否精确匹配请求区间与预期总长；不符时返回错误原因。
fn validate_partial_response(
    resp: &reqwest::Response,
    requested_start: u64,
    requested_end: u64,
    expected_total: u64,
) -> Result<(), String> {
    let cr_raw = resp
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let (start, end, total) = parse_content_range(cr_raw)
        .ok_or_else(|| format!("无效的 Content-Range 头：{}", cr_raw))?;
    if start != requested_start || end != requested_end {
        return Err(format!(
            "Content-Range 不匹配：请求 {}-{}，响应 {}-{}",
            requested_start, requested_end, start, end
        ));
    }
    match total {
        Some(t) if t == expected_total => {}
        Some(t) => return Err(format!("Content-Range 总长度不一致：期望 {}，响应 {}", expected_total, t)),
        None => return Err("Content-Range 缺少总长度".to_string()),
    }
    if let Some(cl) = resp.headers().get(reqwest::header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()) {
        if let Ok(cl) = cl.trim().parse::<u64>() {
            let expected_len = requested_end.saturating_sub(requested_start) + 1;
            if cl != expected_len {
                return Err(format!("Content-Length 不匹配：期望 {}，响应 {}", expected_len, cl));
            }
        }
    }
    Ok(())
}

/// 手动跟随重定向；同源（scheme + host + 有效端口）时才保留 Authorization（BASE-01 AC④）。
async fn get_with_safe_redirect(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    range: Option<(u64, u64)>,
    timeout: Duration,
) -> AppResult<reqwest::Response> {
    let mut current = reqwest::Url::parse(url)
        .map_err(|e| AppError::Download(format!("无效的下载地址: {}", e)))?;
    let mut current_token = token.to_string();
    for _ in 0..10 {
        if !matches!(current.scheme(), "http" | "https") {
            return Err(AppError::Download(format!("不支持的下载协议: {}", current.scheme())));
        }
        let mut req = client.get(current.clone()).header("Accept-Encoding", "identity");
        if !current_token.is_empty() {
            req = req.header(AUTHORIZATION, format!("Bearer {}", current_token));
        }
        if let Some((start, end)) = range {
            req = req.header(RANGE, format!("bytes={}-{}", start, end));
        }
        // 仅包住“连接 + 响应头”阶段，避免把响应体总时长也限制在 timeout 内。
        let resp = tokio::time::timeout(timeout, req.send())
            .await
            .map_err(|_| AppError::Download("连接超时".to_string()))?
            .map_err(|e| AppError::Download(format!("连接失败: {}", e)))?;
        let status = resp.status();
        if status.is_redirection() {
            let location = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            if location.is_empty() {
                return Err(AppError::Download("重定向缺少 Location 头".to_string()));
            }
            // 相对 Location 必须基于当前 URL 解析；仅同源（scheme/host/有效端口）保留 token。
            let next = current
                .join(&location)
                .map_err(|e| AppError::Download(format!("无效的重定向地址: {}", e)))?;
            if !matches!(next.scheme(), "http" | "https") {
                return Err(AppError::Download(format!("不支持的下载协议: {}", next.scheme())));
            }
            let same_origin = current.scheme() == next.scheme()
                && current.host_str() == next.host_str()
                && current.port_or_known_default() == next.port_or_known_default();
            if !same_origin {
                current_token.clear();
            }
            current = next;
            continue;
        }
        return Ok(resp);
    }
    Err(AppError::Download("重定向次数超过上限".to_string()))
}

/// 1 字节 Range 探测 total + ETag（BASE-01 架构锚点 :109-132）。
pub async fn probe_remote(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    timeout: Duration,
) -> AppResult<ProbeInfo> {
    let resp = get_with_safe_redirect(client, url, token, Some((0, 0)), timeout).await?;
    if resp.status().as_u16() != 206 {
        return Err(AppError::Download(format!(
            "服务端不支持 Range 分片 (HTTP {})",
            resp.status().as_u16()
        )));
    }
    let cr = resp
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let (cr_start, cr_end, cr_total) = parse_content_range(&cr).ok_or_else(|| {
        AppError::Download(format!("无效的 Content-Range 头：{}", cr))
    })?;
    if cr_start != 0 || cr_end != 0 {
        return Err(AppError::Download(format!("Range 探测响应范围异常：{}", cr)));
    }
    let total = cr_total.ok_or_else(|| {
        AppError::Download(format!("无效的 Content-Range 头：{}", cr))
    })?;
    if total == 0 {
        return Err(AppError::Download("无效的远端文件大小：0".to_string()));
    }
    let etag = resp
        .headers()
        .get(ETAG)
        .or_else(|| resp.headers().get("x-linked-etag"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .to_string();
    Ok(ProbeInfo { total, etag: sanitize_meta(&etag) })
}

/// 单个 Range 块下载结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PassOutcome {
    Completed,
    Stalled,
    Failed,
    /// O7：用户取消。与 Failed 区分，外层必须立即返回 Cancelled，
    /// 不得打印「部分分片未完成…并发降为」或进入退避 sleep。
    Cancelled,
}

/// 执行一轮并发 Range 下载（架构 §3.1 :192-377）。
/// `progress` 为已落盘字节数；`activity` 单独记录收到的流字节，供看门狗判定“慢但有进展”不算停滞。
async fn fetch_range_once(
    client: &reqwest::Client,
    bitmap: &mut ResumeBitmap,
    url: &str,
    token: &str,
    cfg: &DownloadConfig,
    conns: usize,
    cancel: &Arc<AtomicBool>,
    progress: &Arc<AtomicU64>,
    failed_chunks: &Arc<AtomicUsize>,
    on_progress: &(dyn Fn(u64, u64) + Sync),
) -> AppResult<PassOutcome> {
    let done_snapshot = bitmap.done.clone();
    let partial_snapshot = bitmap.partial.clone();
    let part_path = bitmap.part_path.clone();
    let bitmap_path = bitmap.bitmap_path.clone();
    let total = bitmap.total;
    let chunk_size = bitmap.chunk_size;

    let pending: VecDeque<usize> = (0..bitmap.nchunks)
        .filter(|idx| !done_snapshot.contains(idx))
        .collect();
    let pending_len = pending.len();
    if pending_len == 0 {
        progress.store(bitmap.done_bytes(), Ordering::SeqCst);
        return Ok(PassOutcome::Completed);
    }
    // 所有 worker 共享同一个消费队列：每个分片只允许被一个 worker 领取一次。
    // 之前每个 worker 克隆整份 Vec 导致所有并发连接重复下载全部分片（N 倍流量、进度提前到 100%）。
    let tasks = Arc::new(Mutex::new(pending));

    let stalled = Arc::new(AtomicBool::new(false));
    // 达到阈值才向 worker 写入部分进度，避免每次 512KiB 刷盘都追加一行 sidecar。
    let partial_flush_step: u64 = 2 * 1024 * 1024;
    let activity = Arc::new(AtomicU64::new(progress.load(Ordering::SeqCst)));
    // 看门狗任务：stall_seconds 内 activity 无增长则置 stalled（架构 :330-364）。
    let stall_sec = cfg.stall_seconds;
    let stall_watch = tokio::spawn({
        let activity = activity.clone();
        let cancel = cancel.clone();
        let stalled = stalled.clone();
        async move {
            let poll_ms = ((stall_sec / 6.0).clamp(0.05, 1.0) * 1000.0) as u64;
            let mut last = activity.load(Ordering::SeqCst);
            let mut streak: u64 = 0;
            loop {
                tokio::time::sleep(Duration::from_millis(poll_ms)).await;
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                let cur = activity.load(Ordering::SeqCst);
                if cur > last {
                    last = cur;
                    streak = 0;
                } else {
                    streak += poll_ms;
                    if (streak as f64 / 1000.0) >= stall_sec {
                        stalled.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            }
        }
    });

    let nworkers = conns.max(1).min(pending_len);
    let mut set = tokio::task::JoinSet::new();
    for _worker_id in 0..nworkers {
        let client = client.clone();
        let url = url.to_string();
        let token = token.to_string();
        let part_path = part_path.clone();
        let bitmap_path = bitmap_path.clone();
        let tasks = tasks.clone();
        let total = total;
        let chunk_size = chunk_size;
        let cfg = cfg.clone();
        let cancel = cancel.clone();
        let progress = progress.clone();
        let activity = activity.clone();
        let stalled = stalled.clone();
        let done_snapshot = done_snapshot.clone();
        let partial_snapshot = partial_snapshot.clone();
        let failed_chunks = failed_chunks.clone();
        set.spawn(async move {
            let mut file = tokio::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&part_path)
                .await
                .map_err(|e| AppError::Download(format!("打开分片文件失败: {}", e)))?;
            use tokio::io::{AsyncSeekExt, AsyncWriteExt};
            let poll_step = Duration::from_millis(((cfg.stall_seconds / 6.0).clamp(0.05, 1.0) * 1000.0) as u64);
            loop {
                let idx = {
                    let mut q = tasks.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    match q.pop_front() {
                        Some(idx) => idx,
                        None => break,
                    }
                };
                if done_snapshot.contains(&idx) {
                    continue;
                }
                if cancel.load(Ordering::SeqCst) || stalled.load(Ordering::SeqCst) {
                    return Err(AppError::Cancelled);
                }
                let (start, end) = chunk_bounds(idx, chunk_size, total);
                let need = end - start + 1;
                // have 跨重试与跨轮续传：优先取 sidecar 持久化的部分字节，其次同 worker 重试保留。
                let mut have: u64 = partial_snapshot
                    .get(&idx)
                    .copied()
                    .unwrap_or(0)
                    .min(need.saturating_sub(1));
                let mut last_error = String::new();
                let attempts = cfg.chunk_retries.max(1);
                let mut recorded_partial = have;
                'attempt: for attempt in 1..=attempts {
                    if cancel.load(Ordering::SeqCst) || stalled.load(Ordering::SeqCst) {
                        if have > 0 && have > recorded_partial {
                            let _ = append_partial(idx, have, &bitmap_path).await;
                        }
                        return Err(AppError::Cancelled);
                    }
                    match get_with_safe_redirect(&client, &url, &token, Some((start + have, end)), cfg.socket_timeout).await {
                        Ok(resp) => {
                            let status = resp.status().as_u16();
                            if status != 206 {
                                last_error = format!("HTTP {}", status);
                                if (401..=404).contains(&status) {
                                    break 'attempt;
                                }
                            } else {
                                if let Err(reason) = validate_partial_response(&resp, start + have, end, total) {
                                    last_error = reason;
                                    if attempt < attempts {
                                        let backoff = 1u64 << (attempt - 1).min(4);
                                        tokio::time::sleep(Duration::from_secs(backoff)).await;
                                    }
                                    continue 'attempt;
                                }
                                let mut stream = resp.bytes_stream();
                                let mut buf: Vec<u8> = Vec::with_capacity(cfg.read_block_bytes);
                                let mut stream_error: Option<String> = None;
                                loop {
                                    if cancel.load(Ordering::SeqCst) || stalled.load(Ordering::SeqCst) {
                                        if !buf.is_empty() {
                                            if have + buf.len() as u64 > need {
                                                return Err(AppError::Download(format!("分片 {} 字节溢出", idx)));
                                            }
                                            file.seek(std::io::SeekFrom::Start(start + have)).await?;
                                            file.write_all(&buf).await?;
                                            have += buf.len() as u64;
                                            buf.clear();
                                            let _ = file.flush().await;
                                            if have > recorded_partial {
                                                let _ = append_partial(idx, have, &bitmap_path).await;
                                            }
                                        }
                                        return Err(AppError::Cancelled);
                                    }
                                    let next = match tokio::time::timeout(poll_step, stream.next()).await {
                                        Err(_) => continue,
                                        Ok(v) => v,
                                    };
                                    match next {
                                        Some(Ok(bytes)) => {
                                            if bytes.is_empty() {
                                                continue;
                                            }
                                            // 即使还没攒满刷盘缓冲，也视为有效活动，慢速网络不会被误判停滞。
                                            activity.fetch_add(bytes.len() as u64, Ordering::SeqCst);
                                            buf.extend_from_slice(&bytes);
                                            if buf.len() >= cfg.write_flush_bytes {
                                                if have + buf.len() as u64 > need {
                                                    return Err(AppError::Download(format!("分片 {} 字节溢出", idx)));
                                                }
                                                file.seek(std::io::SeekFrom::Start(start + have)).await?;
                                                file.write_all(&buf).await?;
                                                have += buf.len() as u64;
                                                progress.fetch_add(buf.len() as u64, Ordering::SeqCst);
                                                buf.clear();
                                                if have.saturating_sub(recorded_partial) >= partial_flush_step {
                                                    let _ = file.flush().await;
                                                    if append_partial(idx, have, &bitmap_path).await.is_ok() {
                                                        recorded_partial = have;
                                                    }
                                                }
                                            }
                                        }
                                        Some(Err(e)) => {
                                            stream_error = Some(format!("下载中断: {}", e));
                                            break;
                                        }
                                        None => break,
                                    }
                                }
                                if !buf.is_empty() {
                                    if have + buf.len() as u64 > need {
                                        return Err(AppError::Download(format!("分片 {} 字节溢出", idx)));
                                    }
                                    file.seek(std::io::SeekFrom::Start(start + have)).await?;
                                    file.write_all(&buf).await?;
                                    have += buf.len() as u64;
                                    progress.fetch_add(buf.len() as u64, Ordering::SeqCst);
                                    buf.clear();
                                }
                                file.flush().await?;
                                if have > 0 && have > recorded_partial {
                                    let _ = append_partial(idx, have, &bitmap_path).await;
                                    recorded_partial = have;
                                }
                                if let Some(e) = stream_error {
                                    last_error = e;
                                } else if have >= need {
                                    completed_sender(idx, &bitmap_path).await?;
                                    last_error.clear();
                                    break 'attempt;
                                } else {
                                    last_error = format!("分片 {} 不完整 ({}/{})", idx, have, need);
                                }
                            }
                        }
                        Err(e) => {
                            last_error = e.detail();
                        }
                    }
                    if attempt < attempts {
                        // 指数退避 1s / 2s / 4s ...（上限 16s）。
                        let backoff = 1u64 << (attempt - 1).min(4);
                        tokio::time::sleep(Duration::from_secs(backoff)).await;
                    }
                }
                if !last_error.is_empty() {
                    // 该分片重试耗尽：不再拖垮同 worker 的其它分片；
                    // 已写字节保留在 part 文件里，外层按位图续传并自动降低并发。
                    failed_chunks.fetch_add(1, Ordering::SeqCst);
                }
            }
            Ok::<(), AppError>(())
        });
    }

    let mut all_ok = true;
    let mut first_err: Option<AppError> = None;
    let total = bitmap.total;
    // 主任务周期性把进度原子值推给 on_progress（borrowed 回调不能进 spawn，故在此调用）。
    let mut progress_tick = tokio::time::interval(Duration::from_millis(200));
    loop {
        if set.is_empty() {
            break;
        }
        tokio::select! {
            maybe = set.join_next() => {
                match maybe {
                    Some(Ok(Ok(()))) => {}
                    Some(Ok(Err(AppError::Cancelled))) => { all_ok = false; }
                    Some(Ok(Err(e))) => { all_ok = false; if first_err.is_none() { first_err = Some(e); } }
                    Some(Err(_)) => { all_ok = false; }
                    None => break,
                }
            }
            _ = progress_tick.tick() => {
                let done = progress.load(Ordering::SeqCst).min(total);
                on_progress(done, total);
            }
        }
    }
    stall_watch.abort();
    // 无论本轮是否有分片失败，都重新载入位图：已完成分片与部分进度必须被保留，
    // 外层据此从断点续传（而不是整批重来或从头兜底）。
    reload_bitmap_sidecar(bitmap).await;
    let remaining = bitmap.nchunks.saturating_sub(bitmap.done.len());
    on_progress(bitmap.resumed_bytes(), total);
    if cancel.load(Ordering::SeqCst) {
        return Ok(PassOutcome::Cancelled);
    }
    if remaining == 0 {
        return Ok(PassOutcome::Completed);
    }
    if stalled.load(Ordering::SeqCst) {
        return Ok(PassOutcome::Stalled);
    }
    if let Some(e) = first_err {
        return Err(e);
    }
    let _ = all_ok; // 分片级失败由 remaining 表达，单个 worker 故障不再抹掉整轮成果。
    Ok(PassOutcome::Failed)
}

/// 追加部分进度（sidecar `P\t{idx}\t{have}`）。
async fn append_partial(idx: usize, have: u64, bitmap_path: &Path) -> AppResult<()> {
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::OpenOptions::new()
        .append(true)
        .open(bitmap_path)
        .await
        .map_err(|e| AppError::Download(format!("写位图失败: {}", e)))?;
    file.write_all(format!("P\t{}\t{}\n", idx, have).as_bytes()).await?;
    file.flush().await?;
    Ok(())
}

/// 重载位图中的完成块与部分进度（保留内存里已解析的并集）。
async fn reload_bitmap_sidecar(bitmap: &mut ResumeBitmap) {
    bitmap.partial.clear();
    if let Ok(text) = tokio::fs::read_to_string(&bitmap.bitmap_path).await {
        for line in text.lines().skip(1) {
            let line = line.trim();
            if let Ok(idx) = line.parse::<usize>() {
                if idx < bitmap.nchunks {
                    bitmap.done.insert(idx);
                    bitmap.partial.remove(&idx);
                }
            } else if let Some(rest) = line.strip_prefix("P\t") {
                let mut parts = rest.split('\t');
                let idx = parts.next().and_then(|v| v.parse::<usize>().ok());
                let have = parts.next().and_then(|v| v.parse::<u64>().ok());
                if let (Some(idx), Some(have)) = (idx, have) {
                    if idx < bitmap.nchunks && !bitmap.done.contains(&idx) {
                        let (start, end) = chunk_bounds(idx, bitmap.chunk_size, bitmap.total);
                        let cap = end.saturating_sub(start) + 1;
                        if have > 0 && have < cap {
                            bitmap
                                .partial
                                .entry(idx)
                                .and_modify(|v| *v = (*v).max(have))
                                .or_insert(have);
                        }
                    }
                }
            }
        }
    }
}

/// worker 追加完成块（追加方式，去重由读侧保证）。
async fn completed_sender(idx: usize, bitmap_path: &Path) -> AppResult<()> {
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::OpenOptions::new()
        .append(true)
        .open(bitmap_path)
        .await
        .map_err(|e| AppError::Download(format!("写位图失败: {}", e)))?;
    let _ = file.write_all(format!("{}\n", idx).as_bytes()).await;
    let _ = file.flush().await;
    Ok(())
}

/// 同源单线程兜底（架构 :389-429）：流式写入同目录临时文件，完成后原子替换 out_path。
/// 不设置总超时：只受 reqwest read_timeout（读空闲超时）约束，慢网大包可正常完成。
async fn fallback_sequential(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    out_path: &Path,
    expected_total: Option<u64>,
    cfg: &DownloadConfig,
    cancel: &AtomicBool,
    progress: &Arc<AtomicU64>,
    on_progress: &(dyn Fn(u64, u64) + Sync),
) -> AppResult<u64> {
    let resp = get_with_safe_redirect(client, url, token, None, cfg.socket_timeout).await?;
    if !resp.status().is_success() {
        return Err(AppError::Download(format!("兜底下载 HTTP {}", resp.status().as_u16())));
    }
    let content_length = resp.content_length();
    if let (Some(expect), Some(actual)) = (expected_total, content_length) {
        if expect != actual {
            return Err(AppError::Download(format!(
                "兜底响应长度不一致: 期望 {}，响应 {}",
                expect, actual
            )));
        }
    }
    let total_hint = expected_total.or(content_length).filter(|v| *v > 0);
    if let Some(parent) = out_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let tmp_path = PathBuf::from(format!("{}.fastdl.seq.tmp", out_path.to_string_lossy()));
    let result: AppResult<u64> = async {
        let mut file = tokio::fs::File::create(&tmp_path).await?;
        use tokio::io::AsyncWriteExt;
        let mut stream = resp.bytes_stream();
        let mut written: u64 = 0;
        let mut last_emit = std::time::Instant::now() - Duration::from_secs(1);
        if let Some(total) = total_hint {
            progress.store(0, Ordering::SeqCst);
            on_progress(0, total);
        }
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(AppError::Cancelled);
            }
            let next = match tokio::time::timeout(Duration::from_millis(500), stream.next()).await {
                Err(_) => continue,
                Ok(v) => v,
            };
            match next {
                Some(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    file.write_all(&chunk).await?;
                    written += chunk.len() as u64;
                    if let Some(total) = total_hint {
                        progress.store(written.min(total), Ordering::SeqCst);
                        if written >= total || last_emit.elapsed() >= Duration::from_millis(150) {
                            on_progress(written.min(total), total);
                            last_emit = std::time::Instant::now();
                        }
                    }
                }
                Some(Err(e)) => {
                    return Err(AppError::Download(format!("兜底下载中断: {}", e)));
                }
                None => break,
            }
        }
        file.flush().await?;
        if let Some(total) = total_hint {
            if written != total {
                return Err(AppError::Download(format!(
                    "兜底下载长度不完整: 已接收 {} / 期望 {}",
                    written, total
                )));
            }
        }
        file.sync_all().await?;
        drop(file);
        let tmp = tmp_path.clone();
        let dst = out_path.to_path_buf();
        tokio::task::spawn_blocking(move || crate::fsutil::atomic_replace(&tmp, &dst))
            .await
            .map_err(|e| AppError::Download(format!("兜底落位任务失败: {}", e)))?
            .map_err(|e| AppError::Download(format!("兜底落位失败: {}", e)))?;
        if let Some(total) = total_hint {
            progress.store(total, Ordering::SeqCst);
            on_progress(total, total);
        }
        Ok(written)
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp_path).await;
    }
    result
}

/// 同源单线程"续传"兜底：只补位图中未完成的分片，保留已成功分片的数据。
/// Ok(true)=全部补齐；Ok(false)=服务端不接受 Range 或重试耗尽，调用方需改走完整单线程下载。
async fn fallback_resume_sequential(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    bitmap: &mut ResumeBitmap,
    cfg: &DownloadConfig,
    cancel: &AtomicBool,
    progress: &Arc<AtomicU64>,
    on_progress: &(dyn Fn(u64, u64) + Sync),
) -> AppResult<bool> {
    use tokio::io::{AsyncSeekExt, AsyncWriteExt};
    let missing: Vec<usize> = (0..bitmap.nchunks).filter(|i| !bitmap.done.contains(i)).collect();
    if missing.is_empty() {
        return Ok(true);
    }
    let mut file = tokio::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&bitmap.part_path)
        .await
        .map_err(|e| AppError::Download(format!("打开续传兜底文件失败: {}", e)))?;
    let total = bitmap.total;
    let chunk_size = bitmap.chunk_size;
    let attempts = cfg.chunk_retries.max(1);

    for idx in missing {
        if cancel.load(Ordering::SeqCst) {
            return Err(AppError::Cancelled);
        }
        let (start, end) = chunk_bounds(idx, chunk_size, total);
        let need = end - start + 1;
        let mut have: u64 = bitmap
            .partial
            .get(&idx)
            .copied()
            .unwrap_or(0)
            .min(need.saturating_sub(1));
        let mut recorded_partial = have;
        let mut last_error = String::new();
        let poll_step = Duration::from_millis(((cfg.stall_seconds / 6.0).clamp(0.05, 1.0) * 1000.0) as u64);
        'attempt: for attempt in 1..=attempts {
            if cancel.load(Ordering::SeqCst) {
                if have > recorded_partial {
                    let _ = append_partial(idx, have, &bitmap.bitmap_path).await;
                }
                return Err(AppError::Cancelled);
            }
            match get_with_safe_redirect(client, url, token, Some((start + have, end)), cfg.socket_timeout).await {
                Ok(resp) => {
                    if resp.status().as_u16() != 206 {
                        last_error = format!("HTTP {}", resp.status().as_u16());
                        break 'attempt;
                    }
                    if let Err(reason) = validate_partial_response(&resp, start + have, end, total) {
                        last_error = reason;
                        if attempt < attempts {
                            let backoff = 1u64 << (attempt - 1).min(4);
                            tokio::time::sleep(Duration::from_secs(backoff)).await;
                        }
                        continue 'attempt;
                    }
                    let mut stream = resp.bytes_stream();
                    let mut buf: Vec<u8> = Vec::with_capacity(cfg.read_block_bytes);
                    let mut stream_error: Option<String> = None;
                    loop {
                        if cancel.load(Ordering::SeqCst) {
                            if !buf.is_empty() && have + buf.len() as u64 <= need {
                                file.seek(std::io::SeekFrom::Start(start + have)).await?;
                                file.write_all(&buf).await?;
                                have += buf.len() as u64;
                                let _ = file.flush().await;
                            }
                            if have > recorded_partial {
                                let _ = append_partial(idx, have, &bitmap.bitmap_path).await;
                            }
                            return Err(AppError::Cancelled);
                        }
                        let next = match tokio::time::timeout(poll_step, stream.next()).await {
                            Err(_) => continue,
                            Ok(v) => v,
                        };
                        match next {
                            Some(Ok(bytes)) => {
                                buf.extend_from_slice(&bytes);
                                if buf.len() >= cfg.write_flush_bytes {
                                    if have + buf.len() as u64 > need {
                                        return Ok(false);
                                    }
                                    file.seek(std::io::SeekFrom::Start(start + have)).await?;
                                    file.write_all(&buf).await?;
                                    have += buf.len() as u64;
                                    progress.fetch_add(buf.len() as u64, Ordering::SeqCst);
                                    buf.clear();
                                }
                            }
                            Some(Err(e)) => {
                                stream_error = Some(format!("兜底下载中断: {}", e));
                                break;
                            }
                            None => break,
                        }
                    }
                    if !buf.is_empty() {
                        if have + buf.len() as u64 > need {
                            return Ok(false);
                        }
                        file.seek(std::io::SeekFrom::Start(start + have)).await?;
                        file.write_all(&buf).await?;
                        have += buf.len() as u64;
                        progress.fetch_add(buf.len() as u64, Ordering::SeqCst);
                    }
                    file.flush().await?;
                    if have > recorded_partial {
                        let _ = append_partial(idx, have, &bitmap.bitmap_path).await;
                        recorded_partial = have;
                    }
                    if let Some(e) = stream_error {
                        last_error = e;
                    } else if have >= need {
                        completed_sender(idx, &bitmap.bitmap_path).await?;
                        last_error.clear();
                        break 'attempt;
                    } else {
                        last_error = format!("分片 {} 不完整 ({}/{})", idx, have, need);
                    }
                }
                Err(e) => {
                    last_error = e.detail();
                }
            }
            if attempt < attempts {
                let backoff = 1u64 << (attempt - 1).min(4);
                tokio::time::sleep(Duration::from_secs(backoff)).await;
            }
        }
        if !last_error.is_empty() {
            return Ok(false);
        }
    }
    reload_bitmap_sidecar(bitmap).await;
    on_progress(bitmap.resumed_bytes(), total);
    Ok(bitmap.done.len() == bitmap.nchunks)
}

/// 将 part 原子替换到最终输出（Windows MoveFileExW 覆盖，不先删旧文件）。
async fn commit_part_to_out(part_path: &Path, out_path: &Path) -> AppResult<()> {
    let src = part_path.to_path_buf();
    let dst = out_path.to_path_buf();
    tokio::task::spawn_blocking(move || crate::fsutil::atomic_replace(&src, &dst))
        .await
        .map_err(|e| AppError::Download(format!("合并落位任务失败: {}", e)))?
        .map_err(|e| AppError::Download(format!("合并落位失败: {}", e)))
}

/// 下载结果统计（用于日志/测试断言）。
#[derive(Debug, Clone, Serialize)]
pub struct FastDlStats {
    pub provider: String,
    pub total_bytes: u64,
    pub resumed_bytes: u64,
    pub rounds: usize,
    pub used_fallback: bool,
    pub avg_speed_mbps: f64,
}

/// 下载单个模型文件的完整入口（架构 §3.1 状态机）。
///
/// - `url` 已由 download.rs::build_request 生成（含 /resolve/main/ 或 MS API），
///   token 用于 Authorization；
/// - `out_path` 为暂存目标文件（位图/part 落在其旁）；
/// - `on_progress(done,total)` 复用 download.rs 的 emitter。
pub async fn download_model_file(
    provider: Provider,
    url: &str,
    token: &str,
    out_path: &Path,
    cfg: &DownloadConfig,
    cancel: &Arc<AtomicBool>,
    on_log: &(dyn Fn(&str) + Sync),
    on_progress: &(dyn Fn(u64, u64) + Sync),
) -> AppResult<FastDlStats> {
    if cancel.load(Ordering::SeqCst) {
        return Err(AppError::Cancelled);
    }
    let client = build_client(cfg)?;
    let part_path = PathBuf::from(format!("{}.fastdl.part", out_path.to_string_lossy()));
    let bitmap_path = PathBuf::from(format!("{}.fastdl.chunks", out_path.to_string_lossy()));

    // 并发数 <=1 直接兜底。
    if cfg.conns <= 1 {
        on_log("  [FastDL] 并发数设为 1，使用单线程兜底下载");
        let seq_progress = Arc::new(AtomicU64::new(0));
        let total = fallback_sequential(
            &client, url, token, out_path, None, cfg, cancel, &seq_progress, on_progress,
        ).await?;
        return Ok(FastDlStats {
            provider: format!("{:?}", provider), total_bytes: total, resumed_bytes: 0,
            rounds: 0, used_fallback: true, avg_speed_mbps: 0.0,
        });
    }

    // 探测（失败 -> 兜底）。
    let probe = match probe_remote(&client, url, token, cfg.socket_timeout).await {
        Ok(p) => p,
        Err(e) => {
            on_log(&format!("  [FastDL] Range 探测失败（{}），同源单线程兜底", e.detail()));
            let seq_progress = Arc::new(AtomicU64::new(0));
            let total = fallback_sequential(
                &client, url, token, out_path, None, cfg, cancel, &seq_progress, on_progress,
            ).await?;
            return Ok(FastDlStats {
                provider: format!("{:?}", provider), total_bytes: total, resumed_bytes: 0,
                rounds: 0, used_fallback: true, avg_speed_mbps: 0.0,
            });
        }
    };
    // 文件偏小 -> 兜底。
    if probe.total < cfg.min_range_bytes {
        on_log(&format!(
            "  [FastDL] 文件较小 ({:.1} MB)，同源单线程兜底",
            probe.total as f64 / (1024.0 * 1024.0)
        ));
        let seq_progress = Arc::new(AtomicU64::new(0));
        fallback_sequential(
            &client, url, token, out_path, Some(probe.total), cfg, cancel, &seq_progress, on_progress,
        ).await?;
        return Ok(FastDlStats {
            provider: format!("{:?}", provider), total_bytes: probe.total, resumed_bytes: 0,
            rounds: 0, used_fallback: true, avg_speed_mbps: 0.0,
        });
    }

    let chunk_size = choose_chunk_size(probe.total, cfg.conns, cfg.chunk_mb_override);
    let mut bitmap = ResumeBitmap::load_or_init(&part_path, &bitmap_path, probe.total, chunk_size, &probe.etag)
        .map_err(|e| AppError::Download(format!("初始化续传位图失败: {}", e)))?;
    // O7：续传起点包含 partial 分片已落盘字节（此前仅 done 分片，进度起点偏低）。
    let resumed = bitmap.resumed_bytes();
    let progress = Arc::new(AtomicU64::new(resumed));
    on_log(&format!(
        "  [FastDL] 启动 {} 并发 Range 分片 ({:.2} GB, 单片 {} MB, 共 {} 片, 续传 {} 片)",
        cfg.conns.min(bitmap.nchunks),
        probe.total as f64 / (1024f64 * 1024f64 * 1024f64),
        chunk_size / (1024 * 1024),
        bitmap.nchunks,
        bitmap.done.len(),
    ));

    let start = std::time::Instant::now();
    let mut last_outcome = PassOutcome::Failed;
    let mut effective_conns = cfg.conns.max(1).min(bitmap.nchunks);
    let mut prev_speed = 0.0f64;
    for round in 0..=cfg.max_restarts {
        if cancel.load(Ordering::SeqCst) {
            return Err(AppError::Cancelled);
        }
        let failed = Arc::new(AtomicUsize::new(0));
        let bytes_before = progress.load(Ordering::SeqCst);
        let round_start = std::time::Instant::now();
        let outcome = fetch_range_once(
            &client, &mut bitmap, url, token, cfg, effective_conns,
            cancel, &progress, &failed, on_progress,
        ).await;
        let bytes_after = progress.load(Ordering::SeqCst);
        let speed = (bytes_after.saturating_sub(bytes_before)) as f64
            / round_start.elapsed().as_secs_f64().max(0.001)
            / (1024.0 * 1024.0);
        let prev_round_speed = prev_speed;
        prev_speed = speed;
        match outcome {
            Ok(PassOutcome::Completed) => {
                last_outcome = PassOutcome::Completed;
                break;
            }
            Ok(PassOutcome::Cancelled) => {
                // O7：取消立即返回，不打印降并发日志、不 sleep 退避。
                return Err(AppError::Cancelled);
            }
            Ok(PassOutcome::Stalled) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err(AppError::Cancelled);
                }
                last_outcome = PassOutcome::Stalled;
                if round < cfg.max_restarts {
                    effective_conns = next_conns(effective_conns);
                    on_log(&format!(
                        "  [FastDL] 停滞，从断点位图续传（第 {}/{} 次），并发降为 {}",
                        round + 1, cfg.max_restarts, effective_conns
                    ));
                    continue;
                }
                break;
            }
            Ok(PassOutcome::Failed) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err(AppError::Cancelled);
                }
                last_outcome = PassOutcome::Failed;
                if round < cfg.max_restarts {
                    let reduced = next_conns(effective_conns);
                    let reason = if prev_round_speed > 0.0 && speed < prev_round_speed * 0.5 {
                        format!("速度骤降至 {:.1} MB/s", speed)
                    } else if failed.load(Ordering::SeqCst) > 0 {
                        format!("{} 个分片重试后仍失败", failed.load(Ordering::SeqCst))
                    } else {
                        "部分分片未完成".to_string()
                    };
                    effective_conns = reduced;
                    on_log(&format!(
                        "  [FastDL] {}，保留已完成分片续传（第 {}/{} 次），并发降为 {}",
                        reason, round + 1, cfg.max_restarts, effective_conns
                    ));
                    let backoff = 1u64 << round.min(4);
                    tokio::time::sleep(Duration::from_secs(backoff)).await;
                    continue;
                }
                break;
            }
            Err(e) => {
                on_log(&format!("  [FastDL] 分片失败：{}", e.detail()));
                last_outcome = PassOutcome::Failed;
                break;
            }
        }
    }

    if last_outcome != PassOutcome::Completed {
        if cancel.load(Ordering::SeqCst) {
            return Err(AppError::Cancelled);
        }
        on_log("  [FastDL] 并发分片未完成，同源单线程续传兜底（保留已完成分片）");
        // 先尝试按位图补缺片；仅当源站彻底不接受 Range 时才整文件重下。
        match fallback_resume_sequential(
            &client, url, token, &mut bitmap, cfg, cancel, &progress, on_progress,
        ).await {
            Ok(true) => {
                commit_part_to_out(&part_path, out_path).await?;
                let _ = tokio::fs::remove_file(&bitmap_path).await;
                on_log("  [FastDL] 单线程续传补齐完成，已保留已完成分片");
                return Ok(FastDlStats {
                    provider: format!("{:?}", provider), total_bytes: probe.total,
                    resumed_bytes: resumed, rounds: cfg.max_restarts + 1,
                    used_fallback: true, avg_speed_mbps: 0.0,
                });
            }
            Ok(false) => {
                on_log("  [FastDL] 单线程续传不可用，改走完整单线程下载；可降低并发后重试（TELA_DL_CONNS=4 / TELA_DL_CHUNK_RETRIES=5）");
            }
            Err(AppError::Cancelled) => return Err(AppError::Cancelled),
            Err(e) => {
                on_log(&format!("  [FastDL] 单线程续传失败：{}", e.detail()));
            }
        }
        let seq_progress = Arc::new(AtomicU64::new(0));
        fallback_sequential(
            &client, url, token, out_path, Some(probe.total), cfg, cancel, &seq_progress, on_progress,
        ).await?;
        let _ = tokio::fs::remove_file(&part_path).await;
        let _ = tokio::fs::remove_file(&bitmap_path).await;
        return Ok(FastDlStats {
            provider: format!("{:?}", provider), total_bytes: probe.total, resumed_bytes: resumed,
            rounds: cfg.max_restarts + 1, used_fallback: true, avg_speed_mbps: 0.0,
        });
    }

    // Commit：part 原子替换到 out（Windows 下不先删旧文件），清理 sidecar。
    commit_part_to_out(&part_path, out_path).await?;
    let _ = tokio::fs::remove_file(&bitmap_path).await;
    let dt = start.elapsed().as_secs_f64().max(0.001);
    let downloaded = probe.total.saturating_sub(resumed);
    let speed = downloaded as f64 / dt / (1024.0 * 1024.0);
    on_progress(probe.total, probe.total);
    on_log(&format!("  [FastDL] 100.0% 完成，平均速度 {:.1} MB/s", speed));
    Ok(FastDlStats {
        provider: format!("{:?}", provider), total_bytes: probe.total, resumed_bytes: resumed,
        rounds: 0, used_fallback: false, avg_speed_mbps: speed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_size_clamped_and_aligned() {
        // 目标片数 conns*4；clamp [16MiB,128MiB]。
        let small = choose_chunk_size(32 * 1024 * 1024, 8, 0);
        assert_eq!(small, 16 * 1024 * 1024, "小文件应 clamp 到 16MiB");
        let huge = choose_chunk_size(10 * 1024 * 1024 * 1024, 8, 0);
        assert!(huge <= 128 * 1024 * 1024 && huge >= 16 * 1024 * 1024);
        assert_eq!(choose_chunk_size(100, 8, 4), 4 * 1024 * 1024, "override 优先");
    }

    #[test]
    fn meta_sanitization() {
        assert_eq!(sanitize_meta(" abc\td\r\ne "), "abc de");
        assert_eq!(sanitize_meta("\"etag-123\""), "\"etag-123\"");
    }

    #[test]
    fn resume_bitmap_resets_on_etag_mismatch() {
        let root = std::env::temp_dir().join(format!("tela_fastdl_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let part = root.join("model.part");
        let bitmap = root.join("model.chunks");
        // 预置合法 part + 位图（etagA）。
        std::fs::write(&part, vec![0u8; 1024]).unwrap();
        std::fs::write(&bitmap, "META\t1024\t512\tetagA\n0\n").unwrap();
        let bm = ResumeBitmap::load_or_init(&part, &bitmap, 1024, 512, "etagA").unwrap();
        assert_eq!(bm.done_bytes(), 512, "ETag 匹配应恢复 1 片");
        // ETag 变化 -> 重置。
        let bm2 = ResumeBitmap::load_or_init(&part, &bitmap, 1024, 512, "etagB").unwrap();
        assert!(bm2.done.is_empty(), "ETag 不匹配必须重置位图");
        let text = std::fs::read_to_string(&bitmap).unwrap();
        assert!(text.starts_with("META\t1024\t512\tetagB"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn b04_parse_content_range_and_partial_resume() {
        assert_eq!(parse_content_range("bytes 0-99/1000"), Some((0, 99, Some(1000))));
        assert_eq!(parse_content_range("BYTES 10-20/*"), Some((10, 20, None)));
        assert_eq!(parse_content_range("bytes 20-10/100"), None, "end < start 非法");
        assert_eq!(parse_content_range("items 0-1/2"), None);
        assert_eq!(parse_content_range("bytes 0-1"), None);

        // sidecar P 行恢复部分分片进度；超过分片容量/非法行忽略
        let root = std::env::temp_dir().join(format!("tela_fastdl_partial_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let part = root.join("p.part");
        let bitmap = root.join("p.chunks");
        std::fs::write(&part, vec![0u8; 1024]).unwrap();
        std::fs::write(&bitmap, "META\t1024\t512\tetagP\nP\t0\t300\nP\t1\t512\nP\t2\t10\n").unwrap();
        let bm = ResumeBitmap::load_or_init(&part, &bitmap, 1024, 512, "etagP").unwrap();
        assert_eq!(bm.partial.get(&0), Some(&300));
        assert!(!bm.partial.contains_key(&1), "满块 P 行应忽略");
        assert_eq!(bm.done_bytes(), 0);

        // O7：续传起点必须包含 partial 分片已落盘字节（且不超过 total）。
        assert_eq!(bm.resumed_bytes(), 300, "resumed_bytes 应计入 partial 分片进度");
        let mut bm_done = ResumeBitmap::load_or_init(&part, &bitmap, 1024, 512, "etagP").unwrap();
        bm_done.append_done(0).unwrap();
        assert_eq!(bm_done.done_bytes(), 512);
        assert_eq!(bm_done.resumed_bytes(), 512, "已完成块不得与 partial 重复计数");
        // 人工构造 partial 超过 total 的极端位图：resumed_bytes 必须封顶 total。
        let mut capped = bm_done;
        capped.done.clear();
        capped.partial.insert(0, 500);
        capped.partial.insert(1, 500);
        assert!(capped.resumed_bytes() <= 1024, "resumed_bytes 不得超过 total");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cross_host_token_strip_helper_compiles() {
        // 纯逻辑断言：Provider 解析与 chunk bounds 正确（剥 Authorization 由重定向函数实现）。
        assert_eq!(Provider::parse("modelscope"), Provider::ModelScope);
        assert_eq!(Provider::parse("hf"), Provider::Hf);
        assert_eq!(chunk_bounds(0, 100, 250), (0, 99));
        assert_eq!(chunk_bounds(2, 100, 250), (200, 249));
    }

    /// 行为级：用本地 HTTP fixture 验证 Range 请求真实发生 + 8 并发分片合并。
    #[tokio::test]
    async fn parallel_range_download_and_resume_with_local_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let total: usize = 40 * 1024 * 1024; // 40MiB，> 32MiB 触发并发分支
        let payload: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_payload = payload.clone();
        let served_bytes = Arc::new(AtomicUsize::new(0));
        let server_served = served_bytes.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = match listener.accept().await { Ok(v) => v, Err(_) => break };
                let payload = server_payload.clone();
                let served = server_served.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let has_range = req.to_ascii_lowercase().contains("range: bytes=");
                    let (start, end) = if has_range {
                        let line = req.lines().find(|l| l.to_ascii_lowercase().starts_with("range:")).unwrap_or("");
                        let spec = line.split('=').nth(1).unwrap_or("0-0").trim();
                        let mut p = spec.split('-');
                        let s: usize = p.next().unwrap_or("0").parse().unwrap_or(0);
                        let raw_end: usize = p.next().unwrap_or("0").parse().unwrap_or(0);
                        (s, raw_end.min(payload.len() - 1))
                    } else {
                        (0, payload.len() - 1)
                    };
                    if start >= payload.len() { return; }
                    let body = &payload[start..=end];
                    served.fetch_add(body.len(), Ordering::Relaxed);
                    let status = if has_range { "206 Partial Content" } else { "200 OK" };
                    let header = format!(
                        "HTTP/1.1 {}\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nETag: \"fixture-etag\"\r\nConnection: close\r\n\r\n",
                        status, body.len(), start, end, payload.len()
                    );
                    let _ = sock.write_all(header.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                    let _ = sock.flush().await;
                });
            }
        });

        let url = format!("http://{}/model/f.bin", addr);
        let root = std::env::temp_dir().join(format!("tela_fastdl_e2e_{}_{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()));
        std::fs::create_dir_all(&root).unwrap();
        let out = root.join("f.bin");
        let cfg = DownloadConfig { conns: 8, min_range_bytes: 1024, stall_seconds: 5.0, ..DownloadConfig::default() };
        let cancel = Arc::new(AtomicBool::new(false));
        let logs: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log_sink = logs.clone();
        let on_log = move |m: &str| { log_sink.lock().unwrap().push(m.to_string()); };
        let on_progress = |_done: u64, _total: u64| {};

        let stats = download_model_file(Provider::Hf, &url, "", &out, &cfg, &cancel, &on_log, &on_progress)
            .await
            .expect("并发下载应成功");
        assert!(!stats.used_fallback, "大文件应走并发分支而非兜底");
        let written = std::fs::read(&out).unwrap();
        assert_eq!(written.len(), total, "落位文件长度须等于远端总长");
        assert_eq!(written, payload, "分片合并后字节须与源逐字节一致");
        let served = served_bytes.load(Ordering::Relaxed);
        assert!(
            served <= total + 64 * 1024,
            "每个分片只能下载一次：服务端实际发送 {} 字节，不应接近 conns×total（{} 字节）",
            served,
            total * 8
        );
        assert!(logs.lock().unwrap().iter().any(|l| l.contains("并发 Range")), "日志须显示并发 Range 分片启动");
        // 位图/part sidecar 须清理。
        assert!(!PathBuf::from(format!("{}.fastdl.part", out.to_string_lossy())).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn adaptive_conns_halves_down_to_one() {
        assert_eq!(next_conns(8), 4);
        assert_eq!(next_conns(4), 2);
        assert_eq!(next_conns(2), 1);
        assert_eq!(next_conns(1), 1);
        assert_eq!(DownloadConfig::default().chunk_retries, 3);
    }

    /// 行为级 Bug C 回归：本地 fixture 对第 0 分片第一次 Range 响应"写到一半就断连"
    /// （等价真实日志的 `error decoding response body`），证明分片级重试能补齐并落位，
    /// 已成功分片不被整批放弃；同时保留 8 并发 happy path 的逐字节断言。
    #[tokio::test]
    async fn chunk_retry_recovers_from_mid_stream_disconnect() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        const CHUNK: usize = 16 * 1024 * 1024;
        let total = CHUNK * 3; // 48MiB -> 3 片（chunk_mb_override=16）
        let payload: Vec<u8> = (0..total).map(|i| (i % 229) as u8).collect();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let requests: Arc<std::sync::Mutex<std::collections::HashMap<usize, usize>>> =
            Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let truncated_once = Arc::new(AtomicBool::new(false));
        let server_payload = payload.clone();
        let server_requests = requests.clone();
        let server_truncated = truncated_once.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = match listener.accept().await { Ok(v) => v, Err(_) => break };
                let payload = server_payload.clone();
                let requests = server_requests.clone();
                let truncated = server_truncated.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 { return; }
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let line = req.lines().find(|l| l.to_ascii_lowercase().starts_with("range:")).unwrap_or("");
                    let spec = line.split('=').nth(1).unwrap_or("0-0").trim();
                    let mut parts = spec.split('-');
                    let start: usize = parts.next().unwrap_or("0").parse().unwrap_or(0);
                    let raw_end: usize = parts.next().unwrap_or("0").parse().unwrap_or(0);
                    if start >= payload.len() { return; }
                    let chunk_id = start / CHUNK;
                    let end = raw_end.min(payload.len() - 1);
                    let body = &payload[start..=end];
                    let is_probe = start == 0 && end == 0;
                    let mut cut = false;
                    if !is_probe && chunk_id == 0 {
                        let mut map = requests.lock().unwrap();
                        let count = map.entry(chunk_id).or_insert(0);
                        *count += 1;
                        if *count == 1 && !truncated.load(Ordering::SeqCst) {
                            truncated.store(true, Ordering::SeqCst);
                            cut = true;
                        }
                    }
                    let header = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nETag: \"fixture-flaky-etag\"\r\nConnection: close\r\n\r\n",
                        body.len(), start, end, payload.len()
                    );
                    let _ = sock.write_all(header.as_bytes()).await;
                    let send = if cut { body.len() / 2 } else { body.len() };
                    let _ = sock.write_all(&body[..send]).await;
                    let _ = sock.flush().await;
                    // cut=true 时提前 drop socket -> reqwest bytes_stream 报解码中断。
                });
            }
        });

        let url = format!("http://{}/model/flaky.bin", addr);
        let root = std::env::temp_dir().join(format!(
            "tela_fastdl_flaky_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let out = root.join("flaky.bin");
        let cfg = DownloadConfig {
            conns: 8,
            chunk_mb_override: 16,
            min_range_bytes: 1024,
            stall_seconds: 10.0,
            max_restarts: 2,
            chunk_retries: 3,
            ..DownloadConfig::default()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let logs: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = logs.clone();
        let on_log = move |m: &str| { sink.lock().unwrap().push(m.to_string()); };
        let on_progress = |_done: u64, _total: u64| {};

        let stats = download_model_file(Provider::Hf, &url, "", &out, &cfg, &cancel, &on_log, &on_progress)
            .await
            .expect("分片断流后重试应完成下载");
        assert!(!stats.used_fallback, "分片级重试应成功，无需整文件兜底");
        assert!(truncated_once.load(Ordering::SeqCst), "fixture 必须真的制造了一次断流");
        assert!(
            requests.lock().unwrap().get(&0).copied().unwrap_or(0) >= 2,
            "第 0 分片必须被重新 Range 请求（断点续传而非整批重来）"
        );
        let written = std::fs::read(&out).unwrap();
        assert_eq!(written.len(), total, "落位长度须等于远端总长");
        assert_eq!(written, payload, "断流重试后字节须与源逐字节一致");
        assert!(logs.lock().unwrap().iter().any(|l| l.contains("并发 Range")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
