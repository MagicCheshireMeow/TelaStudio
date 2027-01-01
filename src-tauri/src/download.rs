//! 三源下载（T03 / 架构 §1.6 / AC-4）：选源算法（有映射优先、速度次之）、
//! 固定源无映射降级、MS HTTP 直链等价 SDK、HF/HF-Mirror 设 HF_ENDPOINT + HF_HUB_DISABLE_XET=1、
//! 分源暂存 + header 校验 + os.replace 原子落位。

use crate::config::{Config, ModelSource};
use crate::errors::{AppError, AppResult};
use crate::events::{EventBus, LogEvent};
use crate::model_registry::{self, ModelEntry};
use crate::source_probe::{self, ProbeResult, SourceKind};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// 下载链路统一日志出口：写回放历史 **并** 实时广播 `tela://event`。
/// 禁止在下载链路直接调用 `push_line`（那条路径只进内存，前端收不到）。
pub(crate) fn broadcast_download_line<S: Into<String>>(events: &EventBus, line: S) {
    events.broadcast(LogEvent::line(line));
}

/// 构造 `download_one` 使用的逐行日志发出器；批量入口与单测共用同一实现，
/// 保证每一条下载进度行都走 broadcast 而不是只进历史缓冲。
pub(crate) fn download_emitter(events: &Arc<EventBus>) -> impl Fn(&str) + Sync + '_ {
    move |msg: &str| broadcast_download_line(events, msg.to_string())
}

/// 排队中的下载任务（与当前系统任务锁解耦：锁被占用时先入队，待释放后依次执行）。
#[derive(Clone, Debug)]
pub struct DownloadJob {
    pub id: String,
    pub title: String,
    pub ids: Vec<String>,
    pub cfg: Config,
    pub models_dir: PathBuf,
    pub lang: String,
}

#[derive(Default)]
struct DownloadQueueInner {
    jobs: VecDeque<DownloadJob>,
    draining: bool,
    seq: u64,
}

/// 下载任务等待队列：支持在已有下载/渲染任务占用资源时继续追加，按 FIFO 依次执行。
#[derive(Default)]
pub struct DownloadQueue {
    inner: Mutex<DownloadQueueInner>,
}

impl DownloadQueue {
    fn lock(&self) -> std::sync::MutexGuard<'_, DownloadQueueInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn enqueue(
        &self,
        title: String,
        ids: Vec<String>,
        cfg: Config,
        models_dir: PathBuf,
        lang: String,
    ) -> (String, usize, bool) {
        let mut inner = self.lock();
        inner.seq += 1;
        let id = format!("dlq-{}", inner.seq);
        inner.jobs.push_back(DownloadJob {
            id: id.clone(),
            title,
            ids,
            cfg,
            models_dir,
            lang,
        });
        let pos = inner.jobs.len();
        let start = !inner.draining;
        if start {
            inner.draining = true;
        }
        (id, pos, start)
    }

    fn front_or_idle(&self) -> Option<DownloadJob> {
        let mut inner = self.lock();
        if inner.jobs.is_empty() {
            inner.draining = false;
            None
        } else {
            inner.jobs.front().cloned()
        }
    }

    fn pop_front(&self, id: &str) {
        let mut inner = self.lock();
        if inner.jobs.front().map(|j| j.id == id).unwrap_or(false) {
            inner.jobs.pop_front();
        }
    }

    pub fn len(&self) -> usize {
        self.lock().jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn snapshot(&self) -> Value {
        let inner = self.lock();
        Value::Array(
            inner
                .jobs
                .iter()
                .enumerate()
                .map(|(i, j)| {
                    json!({
                        "id": j.id,
                        "title": j.title,
                        "state": "queued",
                        "position": i + 1,
                        "queued_models": j.ids.len(),
                        "model_ids": j.ids,
                    })
                })
                .collect(),
        )
    }
}

fn broadcast_queue_snapshot(state: &crate::app_state::AppState) {
    let mut snap = state.queue.snapshot();
    if let Value::Object(ref mut m) = snap {
        let pending = state.download_queue.snapshot();
        let count = pending.as_array().map(|a| a.len()).unwrap_or(0);
        m.insert("pending_downloads".to_string(), pending);
        m.insert("pending_download_count".to_string(), json!(count));
    }
    state.events.broadcast(LogEvent {
        queue_updated: true,
        queue: Some(snap),
        ..Default::default()
    });
}

/// 把下载任务加入等待队列；若当前无下载队列 worker 则启动它。
pub fn enqueue_download_job(
    state: &crate::app_state::AppState,
    title: String,
    ids: Vec<String>,
    cfg: Config,
    models_dir: PathBuf,
    lang: String,
) -> Value {
    let (id, pos, start) = state.download_queue.enqueue(title.clone(), ids, cfg, models_dir, lang);
    broadcast_download_line(
        &state.events,
        format!("⏳ 已加入下载队列（第 {} 位）：{}", pos, title),
    );
    broadcast_queue_snapshot(state);
    if start {
        spawn_download_drain(state.clone());
    }
    json!({"id": id, "position": pos})
}

fn spawn_download_drain(state: crate::app_state::AppState) {
    tokio::spawn(async move {
        loop {
            let Some(job) = state.download_queue.front_or_idle() else {
                break;
            };
            // 串行获取 models/ 资源；若当前有渲染/其它系统任务占用则等待并自动重试。
            // O5：改为「释放通知 + 有上限退避(100ms→1s)」，资源释放可立即唤醒，空闲时最多 1s 探测一次。
            let mut wait_backoff = std::time::Duration::from_millis(100);
            let handle = loop {
                match state.queue.acquire_task(
                    &job.title,
                    crate::queue::SystemTaskKind::Download,
                    &[crate::queue::ResourceKey::Models],
                ) {
                    Ok(h) => break h,
                    Err(_) => {
                        state.queue.wait_for_task_release(wait_backoff).await;
                        wait_backoff = (wait_backoff * 2).min(std::time::Duration::from_secs(1));
                    }
                }
            };
            state.download_queue.pop_front(&job.id);
            state.register_cancel_token(&handle.id, handle.cancel_token.clone());
            broadcast_download_line(
                &state.events,
                format!("[下载队列] 开始：{}", job.title),
            );
            let result = download_models(
                &job.ids,
                &job.cfg,
                &job.models_dir,
                &state,
                &job.lang,
                Some(handle.cancel_token.clone()),
            )
            .await;
            state.unregister_cancel_token(&handle.id);
            state.queue.release_task(&handle.id);
            crate::task::wake_worker_after_system_task(&state);
            state.invalidate_models_scan();
            if let Err(err) = result {
                broadcast_download_line(
                    &state.events,
                    format!("✗ 下载队列任务失败「{}」：{}", job.title, err.detail()),
                );
            }
            broadcast_queue_snapshot(&state);
        }
    });
}

/// 下载项状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Pending,
    Downloading,
    Verifying,
    Installed,
    Failed,
}

impl DownloadState {
    pub fn as_str(&self) -> &'static str {
        match self {
            DownloadState::Pending => "pending",
            DownloadState::Downloading => "downloading",
            DownloadState::Verifying => "verifying",
            DownloadState::Installed => "installed",
            DownloadState::Failed => "failed",
        }
    }
}

/// 单个模型下载计划：选源结果。
#[derive(Debug, Clone)]
pub struct SourcePlan {
    /// 尝试顺序（第一个为首选；降级源随后）。
    pub order: Vec<SourceKind>,
    /// 是否因无映射/探测而降级过（true 时会广播 fallback_notice）。
    pub fell_back: bool,
    /// 降级原因（供 i18n 模板插值）。
    pub fallback_reason: Option<String>,
    /// BASE-02：严格单源缺映射（true -> 明确中文错误，不降级）。
    pub strict_missing: bool,
}

/// 依据配置 model_source + 探测结果为单个模型计算尝试源顺序（§1.6 核心算法）。
///
/// - 有映射过滤优先：只考虑该模型实际有双源映射的源。
/// - auto：候选 ∩ 探测可用源，按延迟升序（噪声内国内源优先）；候选为空则按兜底链实际尝试。
/// - 固定源 s0：若 m 在 s0 有映射 → 首选 s0；否则降级（F-04）：从有映射源按(可用性,延迟)排序，
///   并标记 fell_back，日志/UI 提示"该模型在所选源不可用，已回退至 XXX 源"。
pub fn plan_sources(
    model: &ModelEntry,
    cfg_source: ModelSource,
    probe_results: &[ProbeResult],
) -> SourcePlan {
    // 该模型有映射的全部源（基础候选）。HF 映射同时供 HuggingFace 与 HfMirror 使用。
    let mut mapped: Vec<SourceKind> = Vec::new();
    for kind in SourceKind::all() {
        if model.source_available(kind) {
            mapped.push(kind);
        }
    }

    match cfg_source {
        ModelSource::Auto => {
            let mut available: Vec<SourceKind> = mapped
                .iter()
                .copied()
                .filter(|kind| {
                    probe_results
                        .iter()
                        .find(|r| r.source == *kind)
                        .map(|r| r.available)
                        .unwrap_or(false)
                })
                .collect();
            if available.is_empty() {
                // 探测全部不可用/未命中：不阻断，按兜底链逐源实际尝试（Q-M2 / AC-8）。
                available = default_fallback_chain()
                    .into_iter()
                    .filter(|kind| mapped.contains(kind))
                    .collect();
            }
            SourcePlan {
                order: source_probe::rank_sources_for_model(probe_results, &available),
                fell_back: false,
                fallback_reason: None,
                strict_missing: false,
            }
        }
        fixed => {
            let fixed_kind = match fixed {
                ModelSource::Modelscope => SourceKind::ModelScope,
                ModelSource::Huggingface => SourceKind::HuggingFace,
                ModelSource::HfMirror => SourceKind::HfMirror,
                ModelSource::Auto => unreachable!(),
            };
            // BASE-02（Q1 裁定）：固定源严格单源——只返回 [fixed] 一个候选，
            // 不做降级。缺映射返回 strict_missing，download_one 产出明确中文错误提示切源。
            if model.source_available(fixed_kind) {
                SourcePlan {
                    order: vec![fixed_kind],
                    fell_back: false,
                    fallback_reason: None,
                    strict_missing: false,
                }
            } else {
                SourcePlan {
                    order: Vec::new(),
                    fell_back: false,
                    fallback_reason: Some(fixed_kind.label().to_string()),
                    strict_missing: true,
                }
            }
        }
    }
}

/// 默认兜底链：ModelScope → HF-Mirror → HuggingFace（等价原隐式兜底）。
pub fn default_fallback_chain() -> Vec<SourceKind> {
    vec![
        SourceKind::ModelScope,
        SourceKind::HfMirror,
        SourceKind::HuggingFace,
    ]
}

/// 构造源下载直链 + 额外环境变量。
/// - ModelScope: `https://www.modelscope.cn/api/v1/models/{repo}/repo?Revision=master&FilePath={path}`
/// - HF/HF-Mirror: `https://{endpoint}/{repo}/resolve/main/{path}`，env 设 HF_ENDPOINT + HF_HUB_DISABLE_XET=1
fn build_request(model: &ModelEntry, kind: SourceKind) -> (String, Vec<(String, String)>) {
    match kind {
        SourceKind::ModelScope => {
            let repo = model.ms_repo.clone().unwrap_or_default();
            let path = model.ms_path.clone().unwrap_or_default();
            let url = format!(
                "https://www.modelscope.cn/api/v1/models/{}/repo?Revision=master&FilePath={}",
                urlencode(&repo),
                urlencode(&path)
            );
            (url, vec![])
        }
        SourceKind::HuggingFace | SourceKind::HfMirror => {
            let endpoint = kind.probe_url().trim_end_matches('/');
            let repo = model.hf_repo.clone().unwrap_or_default();
            let path = model.hf_path.clone().unwrap_or_default();
            let url = format!("{}/{}/resolve/main/{}", endpoint, repo, path);
            (
                url,
                vec![
                    ("HF_ENDPOINT".to_string(), endpoint.to_string()),
                    ("HF_HUB_DISABLE_XET".to_string(), "1".to_string()),
                ],
            )
        }
    }
}

/// 简单 URL 编码（路径段保留 `/` 由调用方决定；这里对 repo/path 整体编码空格等）。
fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// 下载到暂存文件（BASE-01：改调 fastdl 8 并发 Range 断点续传，外壳契约不变）。
/// 失败/探测异常由 fastdl 内部同源兜底；此处只透传事件与进度。
async fn download_to_stage(
    provider: crate::fastdl::Provider,
    url: &str,
    token: &str,
    stage_file: &Path,
    cancel: &Arc<AtomicBool>,
    on_event: &(dyn Fn(&str) + Sync),
    on_progress: &(dyn Fn(u64, u64) + Sync),
) -> AppResult<crate::fastdl::FastDlStats> {
    if let Some(parent) = stage_file.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let cfg = crate::fastdl::DownloadConfig::default();
    crate::fastdl::download_model_file(provider, url, token, stage_file, &cfg, cancel, on_event, on_progress).await
}

/// 下载结果项。
#[derive(Debug, Clone, Serialize)]
pub struct DownloadOutcome {
    pub id: String,
    pub name: String,
    pub filename: String,
    pub source: String,
    pub state: DownloadState,
    pub fell_back: bool,
    /// P1-11 / AC-024：落位后的模型根目录（供前端"已入库 x/n"汇总）。
    pub models_dir: String,
}

/// 下载单个模型：按 plan_sources 顺序逐源尝试（BASE-01 走 fastdl 8 并发续传），
/// 校验通过后 os.replace 落位。固定源缺映射（strict_missing）返回明确中文错误，不降级。
/// 全部失败返回明确错误（含代理/SSL 排查建议），不静默；取消立即返回 Cancelled。
pub async fn download_one(
    model: &ModelEntry,
    cfg: &Config,
    models_dir: &Path,
    probe_results: &[ProbeResult],
    cancel: &Arc<AtomicBool>,
    on_event: &(dyn Fn(&str) + Sync),
    lang: &str,
    gpu_cc: i32,
) -> AppResult<DownloadOutcome> {
    let plan = plan_sources(model, cfg.model_source, probe_results);

    // BASE-02：严格单源缺映射 -> 明确中文错误提示切源，不自动降级。
    if plan.strict_missing {
        let msg = crate::i18n::message("model_source.strict_missing", lang);
        on_event(&msg);
        return Err(AppError::Download(format!(
            "{}（当前源：{}，模型：{}）。",
            msg,
            plan.fallback_reason.clone().unwrap_or_default(),
            model.name
        )));
    }
    if plan.fell_back {
        let target = plan.fallback_reason.clone().unwrap_or_default();
        on_event(
            &crate::i18n::render("model_source.fallback_notice", lang, &[("source", &target)]),
        );
    }

    let final_dir = models_dir.join(model.category_dir());
    tokio::fs::create_dir_all(&final_dir).await?;
    let final_dst = final_dir.join(&model.filename);
    let models_dir_str = models_dir.to_string_lossy().to_string();

    // 已存在且校验通过 → 直接跳过（AC-6，不重复下载、不触发探测）。
    if model_registry::is_valid_downloaded_model(&final_dst, &model.category, gpu_cc) {
        on_event(&format!(
            "✓ 校验完整，自动跳过：{} ({})",
            model.name, model.filename
        ));
        return Ok(DownloadOutcome {
            id: model.id.clone(),
            name: model.name.clone(),
            filename: model.filename.clone(),
            source: "cached".into(),
            state: DownloadState::Installed,
            fell_back: plan.fell_back,
            models_dir: models_dir_str,
        });
    }

    for kind in &plan.order {
        if cancel.load(Ordering::SeqCst) {
            return Err(AppError::Cancelled);
        }
        if !model.source_available(*kind) {
            on_event(&format!("  · {} 源无该模型映射，尝试下一源", kind.label()));
            continue;
        }
        let (url, _env_extra) = build_request(model, *kind);
        // token 由环境注入（HF_TOKEN / MODELSCOPE_API_TOKEN），fastdl 内部读取同源代码。
        let token = match kind {
            SourceKind::ModelScope => std::env::var("MODELSCOPE_API_TOKEN").unwrap_or_default(),
            _ => std::env::var("HF_TOKEN").unwrap_or_default(),
        };
        on_event(&format!("  → 连接 {} 源：{} ...", kind.label(), model.id));

        // 分源暂存目录（Q-M5 不跨源续传）。
        let stage_dir_name = match kind {
            SourceKind::ModelScope => "modelscope",
            _ => "hf",
        };
        let stage_file = models_dir
            .join("_studio_dl_tmp")
            .join(stage_dir_name)
            .join(&model.id)
            .join(&model.filename);

        on_event(&format!(
            "  ⬇ 下载中：{} ({:.2} GB)",
            model.name, model.size_gb
        ));
        // 逐块进度：5% bucket + 15s 强制广播（复用既有 emitter，P1 已修机制不回退）。
        let progress_bucket = AtomicU64::new(0);
        let progress_last_ms = AtomicU64::new(0);
        let progress_started = Instant::now();
        let on_progress = move |done: u64, total: u64| {
            let bucket = if total > 0 {
                done.saturating_mul(100) / total / 5
            } else {
                done / (64 * 1024 * 1024)
            };
            let now_ms = progress_started.elapsed().as_millis() as u64;
            let last_bucket = progress_bucket.load(Ordering::Relaxed);
            let last_ms = progress_last_ms.load(Ordering::Relaxed);
            if bucket == last_bucket && now_ms.saturating_sub(last_ms) < 15_000 {
                return;
            }
            progress_bucket.store(bucket, Ordering::Relaxed);
            progress_last_ms.store(now_ms, Ordering::Relaxed);
            let secs = progress_started.elapsed().as_secs_f64().max(0.001);
            let speed_mb = done as f64 / secs / (1024.0 * 1024.0);
            let gb = done as f64 / 1_073_741_824.0;
            if total > 0 {
                let pct = done.saturating_mul(100) / total;
                let total_gb = total as f64 / 1_073_741_824.0;
                on_event(&format!(
                    "  ⬇ 进度：{}% ({:.2}/{:.2} GB · {:.1} MB/s)",
                    pct, gb, total_gb, speed_mb
                ));
            } else {
                on_event(&format!(
                    "  ⬇ 进度：已下载 {:.2} GB · {:.1} MB/s",
                    gb, speed_mb
                ));
            }
        };

        let provider = match kind {
            SourceKind::ModelScope => crate::fastdl::Provider::ModelScope,
            _ => crate::fastdl::Provider::Hf,
        };
        match download_to_stage(provider, &url, &token, &stage_file, cancel, on_event, &on_progress).await {
            Ok(_stats) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err(AppError::Cancelled);
                }
                on_event("  ✓ 校验中...");
                if model_registry::is_valid_downloaded_model(&stage_file, &model.category, gpu_cc) {
                    // Windows MoveFileExW(REPLACE_EXISTING) 原子替换，失败保留旧文件与暂存文件。
                    let src = stage_file.clone();
                    let dst = final_dst.clone();
                    tokio::task::spawn_blocking(move || crate::fsutil::atomic_replace(&src, &dst))
                        .await
                        .map_err(|e| AppError::Download(format!("落位任务失败: {}", e)))?
                        .map_err(|e| AppError::Download(format!("落位失败: {}", e)))?;
                    on_event(&format!("  ✓ 下载并校验就位：{}", final_dst.display()));
                    return Ok(DownloadOutcome {
                        id: model.id.clone(),
                        name: model.name.clone(),
                        filename: model.filename.clone(),
                        source: kind.label().to_string(),
                        state: DownloadState::Installed,
                        fell_back: plan.fell_back,
                        models_dir: models_dir_str,
                    });
                } else {
                    on_event("  ⚠ 校验未通过，尝试下一源");
                    let _ = tokio::fs::remove_file(&stage_file).await;
                }
            }
            Err(AppError::Cancelled) => return Err(AppError::Cancelled),
            Err(err) => {
                on_event(&format!("  ⚠ {} 源失败：{}，尝试下一源", kind.label(), err));
            }
        }
    }

    // 全部失败：明确错误（含代理/SSL 排查建议，等价 app.py:11909-11912）。
    Err(AppError::Download(format!(
        "下载失败或文件校验未通过：{} ({})。如遇 SSL/代理连接错误，请检查系统代理或取消勾选 SSL 拦截后重试。",
        model.name, model.filename
    )))
}

/// R7-02：下载前置自检必须使用真实探测结果，不能将 cublas_ok 硬编码为 true。
fn env_preflight_from_probe(probe: &crate::hw::ProbeDigest) -> (bool, bool) {
    (probe.cublas_ok, probe.ffmpeg_ok)
}

/// Q4 + N4：下载任务取消桥接。
/// - 带 per-task token（队列任务/系统任务）时**只看 token**，不再 OR 渲染全局 `cancel_flag`，
///   避免渲染取消误停下载；全局标志仅在无 task token（旧调用）时作为兜底。
/// - 同时把 token 变化同步到 `download_one`/fastdl 与预检共用的 `cancel` 标志，
///   因此取消在预检阶段即刻生效（修复 Q4：此前 token 只写入从不清理的局部 cancel）。
fn spawn_cancel_bridge(
    state: &crate::app_state::AppState,
    cancel_token: Option<Arc<AtomicBool>>,
    cancel: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    let has_task_token = cancel_token.is_some();
    let st = state.clone();
    tokio::spawn(async move {
        loop {
            let task_cancelled = cancel_token
                .as_ref()
                .map(|t| t.load(Ordering::SeqCst))
                .unwrap_or(false);
            let global_cancelled = if has_task_token {
                false
            } else {
                // 与 env_fix::is_cancelled / engine 全局兜底一致：渲染取消标志与队列取消标志任一置位即取消。
                st.cancel_flag.lock().map(|g| *g).unwrap_or(false) || st.queue.cancel_flag()
            };
            if task_cancelled || global_cancelled {
                cancel.store(true, Ordering::SeqCst);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
}

/// 取消桥接后台任务守卫：离开作用域即中止，防止泄漏。
struct CancelBridgeGuard {
    task: tokio::task::JoinHandle<()>,
}

impl Drop for CancelBridgeGuard {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 批量下载入口（供 router 调用）：下载前环境自检（P1-05②），逐模型下载。
/// `lang` 为本请求语言（I18N-04），用于降级/错误文案。
pub async fn download_models(
    model_ids: &[String],
    cfg: &Config,
    models_dir: &Path,
    state: &crate::app_state::AppState,
    lang: &str,
    cancel_token: Option<Arc<AtomicBool>>,
) -> AppResult<Value> {
    let targets = model_registry::resolve_ids(model_ids);
    if targets.is_empty() {
        broadcast_download_line(&state.events, "✓ 所选模型已全部齐备！");
        return Ok(json!({"ok": true, "completed": [], "items": [], "download_source": cfg.model_source.as_canonical_str()}));
    }

    // Q4/N4：在任何 await 之前建立取消桥接并纳入守卫（提前返回/取消都会中止后台任务）。
    let cancel = Arc::new(AtomicBool::new(false));
    let _cancel_bridge = CancelBridgeGuard {
        task: spawn_cancel_bridge(state, cancel_token.clone(), cancel.clone()),
    };

    // P0-1：单次轻量探测摘要替代两次完整 /api/status 构建。
    let probe = crate::hw::probe_digest_async(state).await;
    // P1-05② 前置自检：缺 CUDA/FFmpeg 自动修复或给出明确提示（静默失败 -> 明确）。
    // 自检为非阻断：修复失败也广播提示后继续下载，避免阻断离线用户。
    // N1：预检传入下载任务取消源，取消时立即停止修复并进入下面的取消收尾，不再无谓等待。
    if !cancel.load(Ordering::SeqCst) {
        // R7-02：使用 ProbeDigest 的真实 cublas_ok（此前硬编码 true 使自动修复分支永不触发）。
        let (cublas_ok, ffmpeg_ok) = env_preflight_from_probe(&probe);
        if !cublas_ok && !cancel.load(Ordering::SeqCst) {
            broadcast_download_line(&state.events, crate::i18n::message("env.fix.probing", lang) + "：检测到 CUDA 运行库缺失，尝试自动修复…");
            match crate::env_fix::fix_cublas_cancellable(state, Some(cancel.clone())).await {
                Ok(_) => {}
                Err(AppError::Cancelled) => {}
                Err(e) => {
                    broadcast_download_line(&state.events, format!("{} {}", crate::i18n::message("env.fix.failed", lang).replace("{what}", "CUDA 运行库"), e.detail()));
                }
            }
        }
        if !ffmpeg_ok && !cancel.load(Ordering::SeqCst) {
            broadcast_download_line(&state.events, crate::i18n::message("env.fix.probing", lang) + "：检测到 FFmpeg 缺失，尝试自动修复…");
            match crate::env_fix::fix_ffmpeg_cancellable(state, false, Some(cancel.clone())).await {
                Ok(_) => {}
                Err(AppError::Cancelled) => {}
                Err(e) => {
                    broadcast_download_line(&state.events, format!("{} {}", crate::i18n::message("env.fix.failed", lang).replace("{what}", "FFmpeg"), e.detail()));
                }
            }
        }
    }

    // 获取三源探测结果（TTL 缓存复用；固定源也会拿探测数据用于降级排序）。已取消则跳过网络探测。
    let probe_results = if cancel.load(Ordering::SeqCst) {
        Vec::new()
    } else {
        source_probe::get_or_probe_shared(&state.probe_cache, false).await
    };

    // P1-05③：gpu_cc 来自轻量探测摘要（不再硬编码 0，也不重复聚合 status）。
    let gpu_cc = probe.gpu_cc;

    let mut completed = Vec::new();
    let mut outcomes = Vec::new();
    let total = targets.len();

    for (idx, model) in targets.iter().enumerate() {
        // Q4/N4：桥接标志已包含 per-task token（或无 token 时的全局兜底），预检、循环、fastdl 共用同一标志。
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        broadcast_download_line(
            &state.events,
            format!("[{}/{}] 开始：{}", idx + 1, total, model.name),
        );
        // 关键修复：emitter 走 broadcast 而非 push_line，逐行进度实时到前端日志框。
        let emitter = download_emitter(&state.events);
        match download_one(model, cfg, models_dir, &probe_results, &cancel, &emitter, lang, gpu_cc).await {
            Ok(outcome) => {
                outcomes.push(serde_json::to_value(&outcome).unwrap_or(json!({})));
                if outcome.state == DownloadState::Installed {
                    completed.push(model.filename.clone());
                }
            }
            Err(AppError::Cancelled) => {
                cancel.store(true, Ordering::SeqCst);
                break;
            }
            Err(err) => {
                broadcast_download_line(&state.events, format!("✗ {}", err));
                outcomes.push(json!({
                    "id": model.id, "name": model.name, "state": "failed",
                    "source": cfg.model_source.as_canonical_str(),
                    "models_dir": models_dir.to_string_lossy(),
                    "error": err.detail()
                }));
                // 单模型失败不阻断其余模型（与原 worker 行为一致：抛异常终止整批；
                // 这里选择继续以保 P0 可用性，最终按需返回错误汇总）。
            }
        }
    }

    // P1-11 / AC-024：把结构化下载项写入队列状态（4 字段：id/state/source/models_dir）。
    state.queue.set_download_items(outcomes.clone());

    // 汇总行也实时广播，让前端日志框"有始有终"（取消单独标注）。
    let cancelled = cancel.load(Ordering::SeqCst);
    if cancelled {
        broadcast_download_line(&state.events, "⚠ 下载任务已取消");
    }
    broadcast_download_line(
        &state.events,
        format!(
            "✓ 下载任务结束：{}/{} 项模型已就位{}",
            completed.len(),
            total,
            if cancelled { "（已取消）" } else { "" }
        ),
    );

    Ok(json!({
        "ok": true,
        "completed": completed,
        "items": outcomes,
        "download_source": cfg.model_source.as_canonical_str(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 回归：已有任务占用 models/ 时，新下载请求进入等待队列，待释放后自动依次执行。
    #[tokio::test]
    async fn queued_download_waits_for_models_lock_then_runs() {
        let root = std::env::temp_dir().join(format!("tela_dl_queue_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let state = crate::app_state::AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        let blocker = state
            .queue
            .acquire_task("进行中下载", crate::queue::SystemTaskKind::Download, &[crate::queue::ResourceKey::Models])
            .expect("先占用 models 锁");
        let info = enqueue_download_job(
            &state,
            "排队下载".to_string(),
            Vec::new(),
            Config::default(),
            root.join("models"),
            "zh-CN".to_string(),
        );
        assert_eq!(info["position"], 1);
        assert_eq!(state.download_queue.len(), 1);
        let snap = state.download_queue.snapshot();
        assert_eq!(snap[0]["title"], "排队下载");
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert_eq!(state.download_queue.len(), 1, "锁被占用时排队任务不得提前执行");
        state.queue.release_task(&blocker.id);
        let mut drained = false;
        for _ in 0..150 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            if state.download_queue.is_empty() && !state.queue.is_system_busy() {
                drained = true;
                break;
            }
        }
        assert!(drained, "释放 models 锁后排队下载应自动执行并释放资源");
        let _ = std::fs::remove_dir_all(&root);
    }

    use crate::events::EVENT_NAME;
    use std::sync::Mutex;

    /// BASE-02：固定源严格单源——缺映射返回 strict_missing，不降级（AC②/③）。
    #[test]
    fn fixed_source_strict_missing_no_fallback() {
        // 构造一个仅 HF 有映射、ModelScope 无映射的条目（ms_repo=None）。
        let model = ModelEntry {
            id: "strict_test".into(), name: "严格源测试".into(), category: "dials".into(),
            filename: "strict.safetensors".into(), alt_filenames: vec![],
            size_gb: 0.01, group: String::new(), precision: String::new(),
            role: String::new(), badge: String::new(), desc: String::new(),
            ms_repo: None, ms_path: None,
            hf_repo: Some("org/repo".into()), hf_path: Some("p.safetensors".into()),
            extra: json!({}),
        };
        let plan = plan_sources(&model, ModelSource::Modelscope, &[]);
        assert!(plan.strict_missing, "固定源无映射必须 strict_missing");
        assert!(plan.order.is_empty(), "严格单源缺映射不得降级到其它源");
        assert!(!plan.fell_back, "strict_missing 不是自动降级");

        // auto 则应使用有映射的源，不 strict_missing。
        let plan_auto = plan_sources(&model, ModelSource::Auto, &[]);
        assert!(!plan_auto.strict_missing);
        assert!(!plan_auto.order.is_empty());
    }

    /// 挂一个模拟前端 listen 的探针，捕获每次 broadcast 的 (事件名, payload)。
    fn capture_broadcasts(bus: &EventBus) -> Arc<Mutex<Vec<(String, LogEvent)>>> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        bus.set_broadcast_probe(Some(Arc::new(move |name, ev| {
            if let Ok(mut guard) = sink.lock() {
                guard.push((name.to_string(), ev.clone()));
            }
        })));
        seen
    }

    /// R7-02：前置自检必须尊重真实探测结果，不能在 cublas 缺失时硬编码放行。
    #[test]
    fn r7_02_preflight_uses_probe_cublas_ok() {
        let missing = crate::hw::ProbeDigest {
            cublas_ok: false,
            ffmpeg_ok: true,
            ..Default::default()
        };
        assert_eq!(env_preflight_from_probe(&missing), (false, true));
        assert!(!env_preflight_from_probe(&missing).0, "cublas 缺失必须触发自动修复分支");
        let ready = crate::hw::ProbeDigest {
            cublas_ok: true,
            ffmpeg_ok: true,
            ..Default::default()
        };
        assert_eq!(env_preflight_from_probe(&ready), (true, true));
    }

    /// Q4 + N4：取消桥接——带 task token 时只看 token（全局渲染标志不误停）；
    /// token 置位后 50ms 轮询内必须反映到共享 cancel；无 token 时全局标志兜底生效。
    #[tokio::test]
    async fn q4_n4_cancel_bridge_honors_task_token_and_isolates_global_flag() {
        let root = std::env::temp_dir().join(format!(
            "tela_dl_cancel_bridge_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&root);
        let state = crate::app_state::AppState::new(crate::paths::AppPaths::from_root(root.clone()));

        // 有 task token：全局渲染取消置位不得影响下载任务；token 置位后必须触发取消。
        state.queue.set_cancel_flag(true);
        let token = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let h1 = spawn_cancel_bridge(&state, Some(token.clone()), cancel.clone());
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            !cancel.load(Ordering::SeqCst),
            "N4：带 per-task token 时不得 OR 全局渲染取消标志"
        );
        token.store(true, Ordering::SeqCst);
        let mut fired = false;
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            if cancel.load(Ordering::SeqCst) {
                fired = true;
                break;
            }
        }
        assert!(fired, "Q4：per-task token 置位后必须桥接到共享 cancel，供预检/下载/队列状态读取");
        h1.abort();

        // 无 task token（旧调用）：全局标志作为兜底仍应触发。
        let cancel2 = Arc::new(AtomicBool::new(false));
        let h2 = spawn_cancel_bridge(&state, None, cancel2.clone());
        let mut fired2 = false;
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            if cancel2.load(Ordering::SeqCst) {
                fired2 = true;
                break;
            }
        }
        assert!(fired2, "无 task token 时全局取消标志应作为兜底触发下载取消");
        h2.abort();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// O5：系统任务释放后，等待者应在远小于旧 200ms 空轮询周期的窗口内被唤醒。
    #[tokio::test]
    async fn o5_wait_for_task_release_wakes_on_release() {
        let root = std::env::temp_dir().join(format!(
            "tela_queue_notify_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&root);
        let state = crate::app_state::AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        let blocker = state
            .queue
            .acquire_task("阻塞", crate::queue::SystemTaskKind::Download, &[crate::queue::ResourceKey::Models])
            .expect("占用 models 锁");
        let q = state.queue.clone();
        let waiter = tokio::spawn(async move {
            let started = std::time::Instant::now();
            q.wait_for_task_release(std::time::Duration::from_secs(3)).await;
            started.elapsed()
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let released_at = std::time::Instant::now();
        state.queue.release_task(&blocker.id);
        let elapsed = waiter.await.expect("等待任务不应 panic");
        assert!(
            elapsed < std::time::Duration::from_millis(150),
            "release_task 应立即 notify 等待者（实际等待 {:?}）",
            elapsed
        );
        let total_wait = released_at.elapsed();
        assert!(total_wait < std::time::Duration::from_millis(250), "释放后总唤醒耗时过长：{:?}", total_wait);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归核心：下载统一出口必须走 broadcast（emit 到前端），而不只是写历史。
    #[test]
    fn download_line_helper_broadcasts_to_frontend_event() {
        let bus = EventBus::new();
        let before = bus.len();
        let seen = capture_broadcasts(&bus);

        broadcast_download_line(&bus, "[1/2] 开始：测试模型");

        let captured = seen.lock().expect("探针锁");
        assert_eq!(captured.len(), 1, "broadcast 必须恰好发出一次事件");
        assert_eq!(captured[0].0, EVENT_NAME, "前端监听的事件名必须是 tela://event");
        assert_eq!(
            captured[0].1.line.as_deref(),
            Some("[1/2] 开始：测试模型"),
            "payload.line 必须携带原始日志行"
        );
        drop(captured);
        assert_eq!(bus.len(), before + 1, "广播同时写回放缓冲，冷订阅仍可补齐");
    }

    /// emitter 是 download_one 内部全部进度行的出口，逐行都必须广播。
    #[test]
    fn download_emitter_broadcasts_every_line() {
        let bus = Arc::new(EventBus::new());
        let seen = capture_broadcasts(&bus);
        let emitter = download_emitter(&bus);

        emitter("  ⬇ 进度：42% (1.80/4.30 GB · 12.3 MB/s)");
        emitter("  ✓ 校验中...");
        emitter("  ✓ 下载并校验就位：C:\\models\\x.safetensors");

        let captured = seen.lock().expect("探针锁");
        let lines: Vec<&str> = captured
            .iter()
            .map(|(name, ev)| {
                assert_eq!(name, EVENT_NAME);
                ev.line.as_deref().unwrap_or("")
            })
            .collect();
        assert_eq!(lines.len(), 3, "每一行进度都要单独广播");
        assert!(lines[0].contains("42%"), "百分比进度行需到达前端");
        assert!(lines[1].contains("校验中"), "校验行需到达前端");
        assert!(lines[2].contains("下载并校验就位"), "落位行需到达前端");
    }

    /// 端到端证明：真实 download_one 的 on_event 输出经 emitter 到达前端事件通道。
    /// 预置合法 safetensors 头使模型被判为已缓存 → 走"校验完整自动跳过"分支，全程不触网。
    #[tokio::test]
    async fn download_one_on_event_reaches_broadcast_probe() {
        let root = std::env::temp_dir().join(format!(
            "tela_dl_emit_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let dst = root.join("dials").join("dial_probe.safetensors");
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).expect("创建临时模型目录");
        }
        let header = json!({"w": {"dtype": "F32", "shape": [1], "data_offsets": [0, 4]}}).to_string();
        let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&[0u8; 4]);
        std::fs::write(&dst, &bytes).expect("写入合法 safetensors 头");

        let model = ModelEntry {
            id: "dial_probe".to_string(),
            name: "探针拨盘".to_string(),
            category: "dials".to_string(),
            filename: "dial_probe.safetensors".to_string(),
            alt_filenames: Vec::new(),
            size_gb: 0.01,
            group: String::new(),
            precision: String::new(),
            role: String::new(),
            badge: String::new(),
            desc: String::new(),
            ms_repo: None,
            ms_path: None,
            hf_repo: None,
            hf_path: None,
            extra: json!({}),
        };
        let bus = Arc::new(EventBus::new());
        let seen = capture_broadcasts(&bus);
        let emitter = download_emitter(&bus);
        let cancel = Arc::new(AtomicBool::new(false));

        let outcome = download_one(&model, &Config::default(), &root, &[], &cancel, &emitter, "zh-CN", 0)
            .await
            .expect("已缓存模型应直接通过校验");
        assert_eq!(outcome.source, "cached");
        assert_eq!(outcome.state, DownloadState::Installed);

        let captured = seen.lock().expect("探针锁");
        assert!(
            captured.iter().any(|(name, ev)| {
                name == EVENT_NAME
                    && ev
                        .line
                        .as_deref()
                        .unwrap_or("")
                        .contains("校验完整，自动跳过")
            }),
            "download_one 内部的 on_event 必须触发前端可接收的广播"
        );
        drop(captured);
        let _ = std::fs::remove_dir_all(&root);
    }
}
