//! 生成任务入队与执行（T04a）：四类生成（image/video/swap/upscale）+
//! Pre-Flight L0–L6 守卫 + seed -1→CSPRNG + 17k+5 帧对齐 + 非 ASCII 路径 staging。

use crate::engine::{self, Readiness};
use crate::errors::{AppError, AppResult};
use crate::queue::{expand_batch_seeds, resolve_runtime_seed, Task, TaskKind, TaskStatus};
use crate::AppState;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::time::Instant;

static NEXT_RENDER_SEQ: AtomicU64 = AtomicU64::new(0);

/// 净化用户指定的输出文件名：拒绝路径分隔符/穿越/冒号，替换 Windows 非法字符，
/// 去除尾部点与空格，限制字节长度并拒绝保留设备名。
fn sanitize_output_name(raw: &str, ext: &str) -> AppResult<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(AppError::invalid("输出文件名不能为空"));
    }
    if raw.contains('/') || raw.contains('\\') || raw.contains("..") || raw.contains(':') {
        return Err(AppError::invalid("输出文件名不能包含路径分隔符、.. 或盘符"));
    }
    let mut cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() || cleaned == "." {
        return Err(AppError::invalid("输出文件名无效"));
    }
    let stem_upper = cleaned
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let reserved = matches!(stem_upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem_upper.starts_with("COM") || stem_upper.starts_with("LPT"))
            && stem_upper.len() == 4
            && stem_upper.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Err(AppError::invalid("输出文件名不能使用 Windows 保留设备名"));
    }
    let suffix = format!(".{}", ext);
    if cleaned.to_ascii_lowercase().ends_with(&suffix) {
        let cut = cleaned.len() - suffix.len();
        cleaned = cleaned[..cut].trim_end_matches(['.', ' ']).to_string();
    }
    if cleaned.is_empty() {
        return Err(AppError::invalid("输出文件名无效"));
    }
    // 文件名按字节限制（NTFS 组件上限 255 字节），给扩展名留余量。
    while cleaned.len() + suffix.len() > 220 {
        if cleaned.pop().is_none() {
            break;
        }
    }
    cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() {
        return Err(AppError::invalid("输出文件名过长或无效"));
    }
    Ok(format!("{}{}", cleaned, suffix))
}

/// 解析最终输出文件名：`out_name` 是可选字段，缺省、空串或纯空白都自动生成默认名；
/// 只有用户实际填写了非空名称时才按 `sanitize_output_name` 校验。
pub(crate) fn resolve_output_name(raw: Option<&str>, ext: &str, default_prefix: &str, ts: &str) -> AppResult<String> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => sanitize_output_name(name, ext),
        None => Ok(format!("{}_{}.{}", default_prefix, ts, ext)),
    }
}

/// 批量任务输出名：第一个沿用基名，其余在扩展名前追加 `_2`、`_3`… 避免同名互相覆盖（R6-06）。
pub(crate) fn batch_output_name(base: &str, ext: &str, idx: usize) -> String {
    if idx == 0 {
        return base.to_string();
    }
    let suffix = format!(".{}", ext);
    let stem = base.strip_suffix(suffix.as_str()).unwrap_or(base);
    format!("{}_{}.{}", stem, idx + 1, ext)
}

/// 输出目标解析结果：内置目录（参与画廊）或用户自定义绝对目录（外部）。
pub(crate) struct OutputTarget {
    pub(crate) out_dir: PathBuf,
    pub(crate) out_path: PathBuf,
    /// 相对 outputs/ 的桶前缀路径（如 `videos/a.mp4` / `videos/sub/a.mp4`），外部目录为 None。
    pub(crate) rel: Option<String>,
    pub(crate) url: String,
    pub(crate) external: bool,
}

/// 去掉桶前缀后的画廊 rel（如 `videos/a.mp4` → `a.mp4`），与 /api/gallery 的 item.rel 对齐。
/// 非该桶前缀的路径原样返回，避免误伤外部/异常输入。
pub(crate) fn bucket_rel(folder: &str, rel: &str) -> String {
    let prefix = format!("{}/", folder.trim_matches('/'));
    rel.strip_prefix(prefix.as_str()).unwrap_or(rel).to_string()
}

/// 解析输出目录：
/// - 空：默认 `outputs/<kind>/`
/// - 相对路径：`outputs/<kind>/<subdir>/`（安全拼接，仍参与画廊）
/// - 绝对路径：用户指定目录（新建/规范化并登记到外部输出白名单，供协议预览与打开目录）
pub(crate) fn resolve_output_target(
    paths: &crate::paths::AppPaths,
    kind: GenKind,
    raw_out_dir: Option<&str>,
    out_name: &str,
) -> AppResult<OutputTarget> {
    let raw = raw_out_dir.map(str::trim).unwrap_or("");
    let default_base = paths.output_dir.join(kind.folder());
    if raw.is_empty() {
        let rel = format!("{}/{}", kind.folder(), out_name);
        return Ok(OutputTarget {
            out_path: default_base.join(out_name),
            out_dir: default_base,
            url: crate::gallery::outputs_url(&rel),
            rel: Some(rel),
            external: false,
        });
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(AppError::invalid("输出目录包含非法字符"));
    }
    let normalized = raw.replace('\\', "/");
    let raw_path = Path::new(&normalized);
    let drive_relative = cfg!(windows)
        && normalized.len() >= 2
        && normalized.as_bytes()[1] == b':'
        && !normalized.as_bytes().get(2).map(|b| *b == b'/' || *b == b'\\').unwrap_or(false);
    if drive_relative {
        return Err(AppError::invalid("输出目录盘符路径不完整（应类似 D:/作品）"));
    }
    if raw_path.is_absolute() {
        let dir = PathBuf::from(&normalized);
        std::fs::create_dir_all(&dir)
            .map_err(|e| AppError::invalid(format!("无法创建输出目录: {}", e)))?;
        let canon = std::fs::canonicalize(&dir)
            .map_err(|e| AppError::invalid(format!("输出目录不可用: {}", e)))?;
        if !canon.is_dir() {
            return Err(AppError::invalid("输出路径不是目录"));
        }
        if canon.parent().is_none() {
            return Err(AppError::invalid("输出目录不能选择磁盘根目录"));
        }
        crate::gallery::register_external_output_dir(paths, &canon)?;
        // canonicalize 仅用于校验与登记；对外路径/URL 剥离 Windows `\\?\` 前缀。
        let dir_norm = crate::paths::strip_verbatim_prefix(&canon);
        let out_path = dir_norm.join(out_name);
        let url = crate::gallery::outputs_external_url(&out_path);
        return Ok(OutputTarget {
            out_dir: dir_norm,
            out_path,
            rel: None,
            url,
            external: true,
        });
    }
    // 相对子目录：放在 defaults/outputs/<kind>/ 下，保持画廊可扫描；拒绝 .. 与绝对路径。
    let sub = normalized.trim_matches('/');
    let dir = crate::paths::AppPaths::safe_join(&default_base, sub)?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| AppError::invalid(format!("无法创建输出子目录: {}", e)))?;
    let canon_dir = std::fs::canonicalize(&dir)
        .map_err(|e| AppError::invalid(format!("输出子目录不可用: {}", e)))?;
    let canon_root = std::fs::canonicalize(&paths.output_dir).unwrap_or_else(|_| paths.output_dir.clone());
    if !crate::paths::is_within_dir(&canon_dir, &canon_root) {
        return Err(AppError::invalid("输出目录越界"));
    }
    let rel_dir = canon_dir
        .strip_prefix(&canon_root)
        .map_err(|_| AppError::invalid("输出目录越界"))?
        .to_string_lossy()
        .replace('\\', "/");
    let rel_dir = rel_dir.trim_matches('/');
    if rel_dir.is_empty() {
        return Err(AppError::invalid("输出目录无效"));
    }
    let rel = format!("{}/{}", rel_dir, out_name);
    let out_dir = crate::paths::strip_verbatim_prefix(&canon_dir);
    Ok(OutputTarget {
        out_path: out_dir.join(out_name),
        out_dir,
        url: crate::gallery::outputs_url(&rel),
        rel: Some(rel),
        external: false,
    })
}

/// 支持的生成任务类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenKind {
    Image,
    Video,
    Swap,
    Upscale,
}

impl GenKind {
    pub fn parse(s: &str) -> AppResult<Self> {
        match s.to_ascii_lowercase().as_str() {
            "image" => Ok(GenKind::Image),
            "video" => Ok(GenKind::Video),
            "swap" => Ok(GenKind::Swap),
            "upscale" => Ok(GenKind::Upscale),
            _ => Err(AppError::invalid(format!("未知生成类型: {}", s))),
        }
    }

    fn task_kind(&self) -> TaskKind {
        match self {
            GenKind::Image => TaskKind::Image,
            GenKind::Video => TaskKind::Video,
            GenKind::Swap => TaskKind::Swap,
            GenKind::Upscale => TaskKind::Upscale,
        }
    }

    fn as_str(&self) -> &'static str {
        match self {
            GenKind::Image => "image",
            GenKind::Video => "video",
            GenKind::Swap => "swap",
            GenKind::Upscale => "upscale",
        }
    }

    fn out_ext(&self) -> &'static str {
        match self {
            GenKind::Image => "png",
            _ => "mp4",
        }
    }

    /// 最终输出扩展名：超分保持图片/视频类型；其余按任务类型固定。
    fn resolved_out_ext(&self, params: &Value) -> &'static str {
        if *self == GenKind::Upscale {
            let inp = params.get("input_path").and_then(|v| v.as_str()).unwrap_or("").trim();
            let ext = Path::new(inp)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp") { "png" } else { "mp4" }
        } else {
            self.out_ext()
        }
    }

    fn folder(&self) -> &'static str {
        match self {
            GenKind::Image => "images",
            GenKind::Video => "videos",
            GenKind::Swap => "swaps",
            GenKind::Upscale => "upscales",
        }
    }
}

/// P-8-2: preview_cmd may scan model dirs / probe GPUs / invoke `tela --help` on cache miss.
/// Run it on the blocking pool so task submission never stalls async HTTP workers.
async fn preview_plan_for_submit(state: &AppState, kind: &str, body: &Value) -> AppResult<Value> {
    if tokio::runtime::Handle::try_current().is_err() {
        return engine::preview_cmd(state, kind, body);
    }
    let s = state.clone();
    let k = kind.to_string();
    let b = body.clone();
    match tokio::task::spawn_blocking(move || engine::preview_cmd(&s, &k, &b)).await {
        Ok(r) => r,
        Err(e) => Err(AppError::Other(format!("提交前参数体检失败：{}", e))),
    }
}

/// 生成入队（等价 app.py::_enqueue_render_batch :15677-15753）。
/// 1) Pre-Flight L0-L6（webui source 硬守卫）
/// 2) seed 展开：-1 -> CSPRNG；batch_count 受 1..10 限制
/// 3) 每个 seed 构造 Task 并入队
pub async fn enqueue_generate(state: &AppState, kind: &str, body: &Value) -> AppResult<Value> {
    let gen = GenKind::parse(kind)?;
    let cfg = state.config_snapshot();

    if cfg.models_dir.trim().is_empty() {
        return Err(AppError::invalid("请先配置模型目录"));
    }

    // Pre-Fight L0–L6：preview-cmd 复用同一守卫逻辑（P-8-2：移出 async worker）。
    let (ready, _conflicts): (Readiness, Vec<Value>) = {
        let plan = preview_plan_for_submit(state, gen.as_str(), body).await?;
        let readiness = plan
            .get("readiness")
            .and_then(|v| v.as_object())
            .map(|m| Readiness {
                reasons: m
                    .get("reasons")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
            .unwrap_or(Readiness {
                reasons: Vec::new(),
            });
        let conflicts = plan
            .get("conflicts")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        (readiness, conflicts)
    };
    if !ready.reasons.is_empty() {
        return Err(AppError::invalid(ready.reasons.join("；")));
    }

    let base_seed = body.get("seed").and_then(|v| v.as_i64()).unwrap_or(-1);
    let batch_count = body
        .get("batch_count")
        .and_then(|v| v.as_i64())
        .unwrap_or(1) as i32;
    let seed_mode = body
        .get("batch_seed_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("random");
    let seeds = expand_batch_seeds(base_seed, batch_count, seed_mode);
    let total = seeds.len();

    let base_title = body
        .get("prompt")
        .or_else(|| body.get("custom_prompt"))
        .or_else(|| body.get("role_desc"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(60)
        .collect::<String>();
    let base_title = if base_title.is_empty() {
        format!("{} 生成任务", gen.as_str().to_uppercase())
    } else {
        format!("{}: {}", gen.as_str().to_uppercase(), base_title)
    };
    // v0.5.3 PR #57：视频/换人任务标题追加实际步数（knots 段数或 steps）。
    let base_title = if matches!(gen, GenKind::Video | GenKind::Swap) {
        let sd = crate::argv::step_desc_from_params(body);
        if sd != "自动步" {
            format!("{} · {}", base_title, sd)
        } else {
            base_title
        }
    } else {
        base_title
    };

    // R6-06：入队时就解析并校验最终输出文件名，让队列卡片从等待阶段就显示真实落盘名，
    // 同时把非法名称（路径分隔符/.. 等）提前在入队阶段拒绝。
    let enqueue_ts = chrono::Local::now().format("%m%d_%H%M%S_%3f").to_string();
    let out_ext = gen.resolved_out_ext(body);
    let base_out_name = resolve_output_name(
        body.get("out_name").and_then(|v| v.as_str()),
        out_ext,
        gen.as_str(),
        &enqueue_ts,
    )?;
    let out_name_for_index = |idx: usize| -> String { batch_output_name(&base_out_name, out_ext, idx) };

    let mut used_seeds: HashSet<i64> = HashSet::new();
    let mut tasks: Vec<Task> = Vec::with_capacity(total);
    for (idx, s) in seeds.iter().enumerate() {
        let actual_seed = resolve_runtime_seed(*s, &used_seeds);
        used_seeds.insert(actual_seed);
        let resolved_out_name = out_name_for_index(idx);

        let mut params = body.clone();
        if let Value::Object(ref mut m) = params {
            m.insert("seed".into(), json!(actual_seed));
            m.insert("batch_count".into(), json!(1));
            m.insert("batch_seed_mode".into(), json!(seed_mode));
            m.insert("_kind".into(), json!(gen.as_str()));
            m.insert("out_name".into(), json!(resolved_out_name));
        }

        let title = if total > 1 {
            format!(
                "{} [{}/{} · seed={}]",
                base_title,
                idx + 1,
                total,
                actual_seed
            )
        } else {
            base_title.clone()
        };
        let id = state.queue.next_public_id();
        let mut task = Task::new(id, gen.task_kind(), title.clone(), params);
        task.progress_text = "等待中...".to_string();
        tasks.push(task);
    }

    let queued = state.queue.enqueue(tasks)?;
    // v0.5.2：新任务加入队列时中止正在倒计时的自动关机。
    state.auto_shutdown.on_queue_enqueue();

    // 广播队列更新事件（queue_event='start' 由 worker 运行时发出；此处先广播快照）。
    let snap = state.queue.snapshot();
    state.events.broadcast(crate::events::LogEvent {
        queue_updated: true,
        queue: Some(snap.clone()),
        ..Default::default()
    });

    // 触发后台 worker（若有空闲）。
    spawn_worker_if_idle(state);

    Ok(json!({
        "ok": true,
        "queued": queued.len(),
        "tasks": queued,
        "queue": snap,
    }))
}

/// P1-06：系统维护任务释放后调用，若有 pending 渲染任务则唤醒 worker。
pub fn wake_worker_after_system_task(state: &AppState) {
    if state.queue.has_pending() && !state.queue.has_active() && !state.queue.paused() {
        spawn_worker_if_idle(state);
    }
}

/// Q1：渲染 worker 单例槽位守卫；Drop 时复位 `worker_running`（正常退出、panic 都会释放）。
struct WorkerSlotGuard {
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        self.flag.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Q1：尝试占用渲染 worker 单例槽位，已被占用时返回 None。
fn try_claim_worker_slot(state: &AppState) -> Option<WorkerSlotGuard> {
    use std::sync::atomic::Ordering;
    state
        .worker_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .ok()
        .map(|_| WorkerSlotGuard {
            flag: state.worker_running.clone(),
        })
}

/// Worker 退出前交接：先释放单例槽位，再重查 pending。
/// 若在 begin_next() 返回 None 到槽位释放之间恰好有 enqueue，enqueue 侧的 spawn_worker_if_idle
/// 会看到槽位仍被占用而返回；释放后必须由这里补一次唤醒，否则该任务会永久滞留 pending。
fn release_worker_slot_and_handoff(st: &AppState, slot: Option<WorkerSlotGuard>) {
    drop(slot);
    if st.queue.has_pending() {
        spawn_worker_if_idle(st);
    }
}

/// 启动后台 worker（若无 active 且未暂停）：逐任务执行 tela CLI 并广播事件。
pub fn spawn_worker_if_idle(state: &AppState) {
    // P1-06②：系统任务忙时不启动渲染 worker（begin_next 会因 system_busy 返回 None）。
    if state.queue.has_active() || state.queue.paused() || state.queue.is_system_busy() {
        return;
    }
    // Q1：worker 单例槽位（compare_exchange），并发调用只允许一个进入 spawn。
    let Some(slot) = try_claim_worker_slot(state) else {
        return;
    };
    // 占位后二次检查，避免与并发的 enqueue/acquire_task/pause 交错后启动空转 worker。
    if state.queue.has_active() || state.queue.paused() || state.queue.is_system_busy() {
        drop(slot);
        return;
    }
    let st = state.clone();
    tokio::spawn(async move {
        let mut slot = Some(slot);
        loop {
            // 取消标志只作用于当前运行任务；进入下一任务前复位，
            // 避免取消/停止失败任务后 worker 直接退出导致后续 pending 永久卡住。
            if let Ok(mut flag) = st.cancel_flag.lock() {
                *flag = false;
            }
            st.queue.set_cancel_flag(false);
            let task = match st.queue.begin_next() {
                Some(t) => t,
                None => break,
            };
            let title = task.title.clone();
            let kind = task.kind;
            let params = task.params.clone();

            // 广播 start 事件。
            st.events.broadcast(crate::events::LogEvent {
                queue_event: Some("start".to_string()),
                title: Some(title.clone()),
                queue_updated: true,
                queue: Some(st.queue.snapshot()),
                ..Default::default()
            });

            let start = Instant::now();
            let result = run_render(&st, &kind, &params).await;
            let elapsed = start.elapsed().as_secs_f64();
            let (status, mut outcome, error) = match result {
                Ok(v) => (TaskStatus::Done, Some(v), None),
                Err(AppError::Cancelled) => {
                    (TaskStatus::Canceled, None, Some("任务已取消".to_string()))
                }
                Err(e) => (TaskStatus::Failed, None, Some(e.detail())),
            };
            // P1-12 / P2-05：回填耗时到结果与历史。
            if let Some(Value::Object(ref mut m)) = outcome {
                m.insert("elapsed_sec".into(), json!(elapsed));
                m.insert("elapsed_text".into(), json!(crate::queue::format_elapsed(elapsed)));
                m.insert("finished_at".into(), json!(chrono::Local::now().to_rfc3339()));
            }
            st.queue.set_active_elapsed(elapsed);
            let completed_status = match status {
                TaskStatus::Done => "done",
                TaskStatus::Failed => "failed",
                _ => "canceled",
            };
            let completed_error = error.clone().unwrap_or_default();
            let completed_title = title.clone();
            let kind_str = match kind {
                TaskKind::Image => "image",
                TaskKind::Video => "video",
                TaskKind::Swap => "swap",
                TaskKind::Upscale => "upscale",
                _ => "",
            };
            // P-3：先登记轻量作品台账（保证资产中心立刻可见），体积小、无子进程；
            // 元数据/尺寸探测与缩略图生成移到 finish_active 之后后台收尾，避免阻塞队列进入下一任务。
            if completed_status == "done" {
                if let Some(v) = outcome.as_ref() {
                    crate::gallery::register_generated_work(&st.paths, &params, v);
                }
            }
            let enqueue_gen = st.auto_shutdown.enqueue_generation();
            let seq = st.queue.finish_active(status, outcome.clone(), error);
            let snap = st.queue.snapshot();
            // v0.5.2：队列排空后的完成通知 / 自动关机（仅渲染任务结束触发）。
            let completed_item = json!({
                "status": completed_status,
                "kind": kind_str,
                "title": completed_title,
                "error": completed_error,
                "elapsed_sec": elapsed,
            });
            let cfg = st.config_snapshot();
            st.auto_shutdown.on_task_finished(&completed_item, &snap, enqueue_gen);
            st.notify.on_task_finished(&completed_item, &snap, &cfg);
            // v0.5.3 PR #57：任务完成日志追加总耗时。
            let elapsed_txt = crate::queue::format_elapsed(elapsed);
            let done_line = match completed_status {
                "done" => format!("✓ {} 完成（总耗时 {}）", completed_title, elapsed_txt),
                "failed" => format!("✗ {} 失败（总耗时 {}）", completed_title, elapsed_txt),
                _ => format!("■ {} 已取消（总耗时 {}）", completed_title, elapsed_txt),
            };
            st.events.broadcast(crate::events::LogEvent::line(done_line));
            st.events.broadcast(crate::events::LogEvent {
                queue_updated: true,
                queue: Some(snap),
                done_seq: Some(seq),
                ..Default::default()
            });
            // P-3：后台收尾侧车元数据/视频尺寸探测/缩略图，完成后失效画廊缓存供下次刷新取新版。
            if completed_status == "done" {
                if let Some(v) = outcome {
                    let st_bg = st.clone();
                    let params_bg = params.clone();
                    tokio::task::spawn_blocking(move || {
                        write_output_meta(&st_bg, &params_bg, &v, elapsed);
                        if let Some(p) = v.get("path").and_then(|x| x.as_str()) {
                            crate::gallery::ensure_thumb_for_output(
                                &st_bg.paths,
                                std::path::Path::new(p),
                            );
                        }
                        crate::gallery::invalidate_gallery_cache();
                    });
                }
            }
        }
        release_worker_slot_and_handoff(&st, slot.take());
    });
}

/// `--preview <path>[:fps=N]` 的非 ASCII 路径暂存：成功返回替换后的 argv 值与句柄，
/// 纯 ASCII 返回 None；暂存失败显式返回错误（R4-09：不再静默忽略后把中文路径传给 tela）。
async fn stage_preview_arg(raw_val: &str, root: &Path) -> AppResult<Option<(String, crate::prompt_stage::StagedPath)>> {
    if !crate::prompt_stage::needs_staging(raw_val) {
        return Ok(None);
    }
    let (path_part, suffix) = match raw_val.rsplit_once(":fps=") {
        Some((p, fps)) => (p.to_string(), format!(":fps={}", fps)),
        None => (raw_val.to_string(), String::new()),
    };
    match crate::prompt_stage::stage_file_path_async(&path_part, root).await {
        Ok((ascii_path, handle)) => Ok(Some((format!("{}{}", ascii_path, suffix), handle))),
        Err(e) => Err(AppError::Engine(format!(
            "--preview 非 ASCII 路径暂存失败：{}",
            e.detail()
        ))),
    }
}

/// 执行单个渲染任务：stage prompt -> 构造 argv -> 启动 tela -> 持续读 stdout/stderr
/// （P0-02：管道排空 + HUD 帧）-> 落位产物 + 回填 last_result 字段。
async fn run_render(state: &AppState, kind: &TaskKind, params: &Value) -> AppResult<Value> {
    let cfg = state.config_snapshot();
    let seed = params.get("seed").and_then(|v| v.as_i64()).unwrap_or(-1);
    let gen_kind = match kind {
        TaskKind::Image => GenKind::Image,
        TaskKind::Video => GenKind::Video,
        TaskKind::Swap => GenKind::Swap,
        TaskKind::Upscale => GenKind::Upscale,
        _ => return Err(AppError::invalid("不支持的渲染任务类型")),
    };

    // 输出文件名与路径。
    let ts = chrono::Local::now().format("%m%d_%H%M%S_%3f");
    let out_ext = gen_kind.resolved_out_ext(params);
    let out_name = resolve_output_name(
        params.get("out_name").and_then(|v| v.as_str()),
        out_ext,
        gen_kind.as_str(),
        &ts.to_string(),
    )?;
    let target = resolve_output_target(
        &state.paths,
        gen_kind,
        params.get("out_dir").and_then(|v| v.as_str()),
        &out_name,
    )?;
    let out_dir = target.out_dir;
    let out_path = target.out_path;
    let out_rel_opt = target.rel;
    let out_url = target.url;
    let out_external = target.external;
    tokio::fs::create_dir_all(&out_dir).await?;
    // 引擎先写同目录隐藏临时文件，成功后再原子替换最终文件：
    // 失败/取消不会破坏同名旧作品，也不会留下半成品。
    let render_seq = NEXT_RENDER_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let render_name = format!(".tela-render-{}-{}-{}", std::process::id(), render_seq, out_name);
    let render_path = out_dir.join(&render_name);
    let _ = tokio::fs::remove_file(&render_path).await;

    // 只用 exe 同级 tela/bin/tela.exe；缺失给结构化 ENGINE_NOT_FOUND。
    let exe = crate::paths::resolve_tela_exe(&state.paths)?;
    // P0-1：从轻量能力快照读取（不构建完整 /api/status），注入私有键供 compile() 读取。
    let caps = crate::hw::tela_caps_snapshot_async(state).await.0;
    let scan = crate::models::scan_summary_for_preview(state, &cfg);
    let mut effective = params.clone();
    engine::inject_runtime_context(state, &cfg, &mut effective, &caps, scan);
    let argv_kind = crate::argv::TaskKind::parse(gen_kind.as_str())?;
    let compiled = crate::argv::compile(
        &exe.to_string_lossy(),
        argv_kind,
        &effective,
        &render_path,
        seed,
        cfg.gpu_device.max(0),
    )?;
    // 入队后配置可能变化；执行前再次拦截硬冲突，避免引擎因非法组合直接退出。
    let hard_msgs: Vec<String> = compiled
        .conflicts
        .iter()
        .filter(|c| c.get("hard").and_then(|v| v.as_bool()).unwrap_or(false))
        .filter_map(|c| c.get("message").and_then(|v| v.as_str()).map(str::to_string))
        .collect();
    if !hard_msgs.is_empty() {
        return Err(AppError::invalid(hard_msgs.join("；")));
    }
    let step_desc = crate::argv::step_desc_from_argv(&compiled.argv);
    let mut argv = compiled.argv;
    state.events.broadcast(crate::events::LogEvent::line(
        format!("[STEP] 实际步数：{}", step_desc),
    ));
    state.events.broadcast(crate::events::LogEvent::line(
        format!("[CMD] {}", argv.join(" ")),
    ));

    // P0-01：非 ASCII prompt 落盘 UTF-8 临时文件；argv 中 @prompt.txt 替换为真实路径。
    let mut staged = crate::prompt_stage::StagedPrompt::none();
    {
        let prompt = params
            .get("prompt")
            .or_else(|| params.get("custom_prompt"))
            .or_else(|| params.get("role_desc"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if crate::prompt_stage::needs_staging(prompt) && gen_kind != GenKind::Upscale {
            match crate::prompt_stage::stage_prompt(prompt, &state.paths.root) {
                Ok((arg, s)) => {
                    crate::prompt_stage::replace_prompt_marker(&mut argv, &arg);
                    state.events.broadcast(crate::events::LogEvent::line(
                        format!("[PROMPT UTF-8] 已落盘：{}", arg),
                    ));
                    staged = s;
                }
                Err(e) => {
                    return Err(AppError::Engine(format!("中文 prompt 落盘失败：{}", e.detail())));
                }
            }
        }
    }

    // v0.5.0 迁移：非 ASCII `--dub` / `--extend` 路径落盘 ASCII 副本并替换 argv 占位 marker。
    // StagedPaths 持有全部副本句柄，任务结束（成功/失败/取消/异常 Drop）统一清理。
    let mut staged_paths = crate::prompt_stage::StagedPaths::none();
    let mut marker_map: Vec<(&str, String)> = Vec::new();
    for (key, marker) in [
        ("dub_video", crate::prompt_stage::DUB_STAGE_MARKER),
        ("extend_clip", crate::prompt_stage::EXTEND_STAGE_MARKER),
    ] {
        let raw = effective.get(key).and_then(|v| v.as_str()).unwrap_or("").trim();
        if raw.is_empty() || !crate::prompt_stage::needs_staging(raw) {
            continue;
        }
        match crate::prompt_stage::stage_file_path_async(raw, &state.paths.root).await {
            Ok((ascii_path, handle)) => {
                state.events.broadcast(crate::events::LogEvent::line(
                    format!("[FILE UTF-8] {} 已暂存：{}", key, ascii_path),
                ));
                marker_map.push((marker, ascii_path));
                staged_paths.push(handle);
            }
            Err(e) => {
                return Err(AppError::Engine(format!("{} 非 ASCII 路径暂存失败：{}", key, e.detail())));
            }
        }
    }
    if !marker_map.is_empty() {
        crate::prompt_stage::replace_stage_markers(&mut argv, &marker_map);
    }

    // 故事板 `--shots`：把归一化后的分镜 JSON 落盘为 UTF-8 临时文件并替换 `@shots.json` 占位。
    if gen_kind == GenKind::Video && argv.iter().any(|a| a == crate::prompt_stage::SHOTS_STAGE_MARKER) {
        let shots = crate::argv::normalize_shots_payload(params);
        match crate::prompt_stage::stage_text_file(
            &Value::Array(shots).to_string(),
            &state.paths.root,
            "shots",
            "json",
        ) {
            Ok((arg, handle)) => {
                crate::prompt_stage::replace_stage_markers(
                    &mut argv,
                    &[(crate::prompt_stage::SHOTS_STAGE_MARKER, arg.clone())],
                );
                state.events.broadcast(crate::events::LogEvent::line(
                    format!("[SHOTS] 分镜 JSON 已落盘：{}", arg),
                ));
                staged_paths.push(handle);
            }
            Err(e) => {
                return Err(AppError::Engine(format!("分镜 JSON 落盘失败：{}", e.detail())));
            }
        }
    }

    // v0.5.22：非 ASCII `--preview <path>:fps=N` 路径 staging（复制到 ASCII 临时路径并保留 :fps 后缀）。
    if let Some(pos) = argv.iter().position(|a| a == "--preview") {
        if let Some(raw_val) = argv.get(pos + 1).cloned() {
            match stage_preview_arg(&raw_val, &state.paths.root).await? {
                Some((staged_val, handle)) => {
                    argv[pos + 1] = staged_val;
                    staged_paths.push(handle);
                    state.events.broadcast(crate::events::LogEvent::line(
                        format!("[FILE UTF-8] --preview 已暂存：{}", argv[pos + 1]),
                    ));
                }
                None => {}
            }
        }
    }

    // 构造环境并启动子进程（Job Object 可取消，stdout/stderr piped）。
    let env = crate::process::tela_runtime_env(
        &cfg.models_dir, cfg.comfyui_fallback, &std::collections::HashMap::new(),
    );
    let exe_str = exe.to_string_lossy().to_string();
    let child = tokio::task::spawn_blocking({
        let exe = exe_str.clone();
        let args = argv[1..].to_vec();
        let cwd = Some(state.paths.root.clone());
        let env = env.clone();
        move || crate::process::spawn_managed(&exe, &args, cwd.as_deref(), &env)
    })
    .await
    .map_err(|e| AppError::Engine(format!("线程错误: {}", e)))??;

    // P0-02：从 piped stdout/stderr 持续读，喂 HUD parser 广播帧；管道持续排空防止子进程阻塞。
    let events = state.events.clone();
    let progress = state.queue.clone();
    let mut child = child;
    let stdout = child.child.stdout.take();
    let stderr = child.child.stderr.take();
    let mut readers: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let stderr_tail: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));

    if let Some(out) = stdout {
        readers.push(tokio::task::spawn_blocking({
            let events = events.clone();
            let progress = progress.clone();
            move || {
                use std::io::Read;
                let mut reader = out;
                let mut buf = vec![0u8; 8192];
                let mut pending_bytes: Vec<u8> = Vec::new();
                let mut parser = crate::hud::TelaHudParser::new();
                let mut last_emit = std::time::Instant::now() - std::time::Duration::from_millis(200);
                let mut pending_frames: Vec<crate::events::LogEvent> = Vec::new();
                let mut flush_frames = |pending_frames: &mut Vec<crate::events::LogEvent>, force: bool| {
                    if pending_frames.is_empty() {
                        return;
                    }
                    if force || last_emit.elapsed().as_millis() >= 100 {
                        for f in pending_frames.drain(..) {
                            if let Some(status) = f.hud_status.as_ref() {
                                progress.set_active_progress(status.as_str());
                            }
                            events.broadcast(f);
                        }
                        last_emit = std::time::Instant::now();
                    }
                };
                let mut handle_line = |line: &str, parser: &mut crate::hud::TelaHudParser, pending_frames: &mut Vec<crate::events::LogEvent>, flush_frames: &mut dyn FnMut(&mut Vec<crate::events::LogEvent>, bool)| {
                    if line.trim().is_empty() {
                        return;
                    }
                    let frames = parser.feed_str(line);
                    if frames.is_empty() {
                        events.broadcast(crate::events::LogEvent::line(line.to_string()));
                    } else {
                        // 节流不丢帧：先累计，100ms 到期或 EOF 强制广播，并立即同步 progress_text。
                        for f in &frames {
                            if let Some(status) = f.hud_status.as_ref() {
                                progress.set_active_progress(status.as_str());
                            }
                        }
                        pending_frames.extend(frames);
                        flush_frames(pending_frames, false);
                    }
                };
                let mut drain_complete_lines = |pending_bytes: &mut Vec<u8>, handle_line: &mut dyn FnMut(&str, &mut crate::hud::TelaHudParser, &mut Vec<crate::events::LogEvent>, &mut dyn FnMut(&mut Vec<crate::events::LogEvent>, bool))| {
                    loop {
                        let Some(pos) = pending_bytes.iter().position(|b| *b == b'\n' || *b == b'\r') else { break };
                        let mut line = pending_bytes[..pos].to_vec();
                        // 跳过连续 \r\n。
                        let mut skip = pos + 1;
                        if pending_bytes[pos] == b'\r' && pending_bytes.get(skip) == Some(&b'\n') {
                            skip += 1;
                        }
                        pending_bytes.drain(..skip);
                        while line.last() == Some(&b'\r') { line.pop(); }
                        let text = crate::process::decode_utf8_or_gbk(&line);
                        handle_line(&text, &mut parser, &mut pending_frames, &mut flush_frames);
                    }
                    // 防御超长无换行输出（如二进制/异常日志）：达 64KB 立即按当前字节解码输出。
                    if pending_bytes.len() >= 64 * 1024 {
                        let text = crate::process::decode_utf8_or_gbk(pending_bytes);
                        pending_bytes.clear();
                        handle_line(&text, &mut parser, &mut pending_frames, &mut flush_frames);
                    }
                };
                loop {
                    let n = match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(_) => break,
                    };
                    pending_bytes.extend_from_slice(&buf[..n]);
                    drain_complete_lines(&mut pending_bytes, &mut handle_line);
                }
                if !pending_bytes.is_empty() {
                    let text = crate::process::decode_utf8_or_gbk(&pending_bytes);
                    for line in text.lines() {
                        handle_line(line, &mut parser, &mut pending_frames, &mut flush_frames);
                    }
                }
                // EOF 兜底：确保最后 100ms 窗口内的 HUD 帧一定送达前端。
                flush_frames(&mut pending_frames, true);
            }
        }));
    }
    if let Some(err) = stderr {
        let tail = stderr_tail.clone();
        readers.push(tokio::task::spawn_blocking(move || {
            use std::io::Read;
            let mut reader = err;
            let mut buf = vec![0u8; 8192];
            let mut pending_bytes: Vec<u8> = Vec::new();
            let emit_line = |line: &str| {
                if line.trim().is_empty() {
                    return;
                }
                events.broadcast(crate::events::LogEvent::line(format!("[stderr] {}", line)));
                if let Ok(mut guard) = tail.lock() {
                    guard.push(line.to_string());
                    if guard.len() > 40 {
                        let drop_n = guard.len() - 40;
                        guard.drain(0..drop_n);
                    }
                }
            };
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(_) => break,
                };
                pending_bytes.extend_from_slice(&buf[..n]);
                loop {
                    let Some(pos) = pending_bytes.iter().position(|b| *b == b'\n' || *b == b'\r') else { break };
                    let mut line = pending_bytes[..pos].to_vec();
                    let mut skip = pos + 1;
                    if pending_bytes[pos] == b'\r' && pending_bytes.get(skip) == Some(&b'\n') {
                        skip += 1;
                    }
                    pending_bytes.drain(..skip);
                    while line.last() == Some(&b'\r') { line.pop(); }
                    emit_line(&crate::process::decode_utf8_or_gbk(&line));
                }
                if pending_bytes.len() >= 64 * 1024 {
                    let text = crate::process::decode_utf8_or_gbk(&pending_bytes);
                    pending_bytes.clear();
                    for line in text.lines() { emit_line(line); }
                }
            }
            if !pending_bytes.is_empty() {
                let text = crate::process::decode_utf8_or_gbk(&pending_bytes);
                for line in text.lines() { emit_line(line); }
            }
        }));
    }

    // 轮询取消标志 + 等待进程（取消时杀进程树）。
    let cancel = state.cancel_flag.clone();
    let status_code = tokio::task::spawn_blocking(move || loop {
        if cancel.lock().map(|g| *g).unwrap_or(false) {
            let _ = child.kill_tree();
            return -1;
        }
        match child.child.try_wait() {
            Ok(Some(status)) => return status.code().unwrap_or(-1),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(200)),
            Err(_) => return -1,
        }
    })
    .await
    .map_err(|e| AppError::Engine(format!("等待线程错误: {}", e)))?;
    // 等管道读线程收尾，确保 stderr 尾部完整再构造错误信息。
    for h in readers {
        let _ = h.await;
    }

    // 任务结束：清理临时 prompt + 广播 clear_hud（P0-01 AC④ / P0-02 AC③）。
    state.events.broadcast(crate::events::LogEvent {
        clear_hud: true,
        ..Default::default()
    });

    if status_code == -1 && state.cancel_flag.lock().map(|g| *g).unwrap_or(false) {
        let _ = tokio::fs::remove_file(&render_path).await;
        staged.cleanup();
        return Err(AppError::Cancelled);
    }
    if status_code != 0 {
        let _ = tokio::fs::remove_file(&render_path).await;
        let tail = stderr_tail.lock().map(|g| g.clone()).unwrap_or_default();
        let summary = engine::summarize_engine_tail(&tail);
        staged.cleanup();
        return Err(engine::engine_exit_error(status_code, &summary));
    }
    staged.cleanup();
    if !render_path.is_file() {
        return Err(AppError::Engine("引擎执行完成但未找到输出文件".to_string()));
    }
    // 原子落位到最终输出名：替换失败时保留旧文件并清理临时文件。
    if let Err(e) = crate::fsutil::atomic_replace(&render_path, &out_path) {
        let _ = tokio::fs::remove_file(&render_path).await;
        return Err(AppError::Engine(format!("输出文件落位失败: {}", e)));
    }
    // v0.5.3 PR #56：source 跟随模式下渲染网格尺寸与原图不同 → ffmpeg Lanczos 精确回缩原尺寸。
    // O6：Lanczos 回缩（探测尺寸 + ffmpeg 子进程 + 原子替换）是阻塞操作，放入 spawn_blocking，
    // 不阻塞 Tokio worker；画廊缓存失效移到回缩落位之后，避免缓存里记下回缩前的中间尺寸。
    let mut source_size = String::new();
    let mut resized_to_source = false;
    if gen_kind == GenKind::Image {
        if let Some(sp) = crate::argv::image_source_plan(params) {
            source_size = format!("{}x{}", sp.source_w, sp.source_h);
            if sp.resize_back {
                let st_resize = state.clone();
                let out_for_resize = out_path.clone();
                let (tw, th) = (sp.source_w, sp.source_h);
                let (rw, rh) = (sp.render_w, sp.render_h);
                let resize_res = tokio::task::spawn_blocking(move || {
                    resize_image_lanczos(&st_resize, &out_for_resize, tw, th)
                })
                .await;
                match resize_res {
                    Ok(Ok(true)) => {
                        resized_to_source = true;
                        state.events.broadcast(crate::events::LogEvent::line(format!(
                            "[RESIZE] 已用 Lanczos 从 {}x{} 回缩到原图尺寸 {}",
                            rw, rh, source_size
                        )));
                    }
                    Ok(Ok(false)) => {}
                    Ok(Err(e)) => {
                        state.events.broadcast(crate::events::LogEvent::line(format!(
                            "[RESIZE] Lanczos 回缩原尺寸失败，保留渲染网格 {}x{}：{}",
                            rw, rh, e
                        )));
                    }
                    Err(e) => {
                        state.events.broadcast(crate::events::LogEvent::line(format!(
                            "[RESIZE] Lanczos 回缩任务异常，保留渲染网格 {}x{}：{}",
                            rw, rh, e
                        )));
                    }
                }
            }
        }
    }
    // 新作品已落位（含回缩后的最终文件）：刷新 /api/gallery 缓存（签名兜底之外显式失效，覆盖同名覆盖写场景）。
    crate::gallery::invalidate_gallery_cache();

    let output_rel = out_rel_opt.unwrap_or_default();
    // rel 与画廊 item.rel 对齐（桶内相对，如 `a.mp4` / `sub/a.png`）；output_rel 保留桶前缀（如 `videos/a.mp4`）供历史/兼容使用。
    let rel = bucket_rel(gen_kind.folder(), &output_rel);
    let url = out_url;
    state.events.broadcast(crate::events::LogEvent::line(
        format!("✓ 生成完成：{}", out_path.display()),
    ));
    // P1-12：回填丰富字段（最近完成结果语义由 queue.last_completed 承载）。
    Ok(json!({
        "ok": true,
        "kind": gen_kind.as_str(),
        "url": url,
        "path": out_path.to_string_lossy(),
        "rel": rel,
        "name": out_name,
        "seed": seed,
        "step_desc": step_desc,
        "source_size": source_size,
        "resized_to_source": resized_to_source,
        "output_path": out_path.to_string_lossy(),
        "output_name": out_name,
        "output_rel": output_rel,
        "orig_url": url,
        "external": out_external,
        "split_clips": [],
        "refmod_name": "",
        "ready_to_restart": false,
    }))
}

/// 用 ffmpeg Lanczos 把生成图精确缩回原参考图尺寸；失败返回 Err 供上层保留网格输出。
fn resize_image_lanczos(
    state: &AppState,
    out_path: &std::path::Path,
    target_w: u32,
    target_h: u32,
) -> Result<bool, String> {
    let ffmpeg = match crate::paths::resolve_ffmpeg(&state.paths) {
        Some(p) => p.to_string_lossy().to_string(),
        None => return Err("缺少 FFmpeg".to_string()),
    };
    let (cur_w, cur_h) = crate::gallery::probe_image_dimensions(out_path);
    if cur_w == target_w as i32 && cur_h == target_h as i32 {
        return Ok(false);
    }
    let tmp = out_path.with_file_name(format!(
        ".{}.resize_tmp.{}.{}.png",
        out_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".to_string()),
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&tmp);
    let vf = format!("scale={}:{}:flags=lanczos", target_w, target_h);
    let args = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-i".to_string(),
        out_path.to_string_lossy().to_string(),
        "-vf".to_string(),
        vf,
        "-frames:v".to_string(),
        "1".to_string(),
        tmp.to_string_lossy().to_string(),
    ];
    let env = std::collections::HashMap::new();
    let (code, _, stderr) = crate::process::run_capture(&ffmpeg, &args, &env)
        .map_err(|e| e.detail())?;
    if code != 0 || !tmp.is_file() || std::fs::metadata(&tmp).map(|m| m.len() == 0).unwrap_or(true) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("ffmpeg exit {} {}", code, stderr.trim()));
    }
    if let Err(e) = crate::fsutil::atomic_replace(&tmp, out_path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Lanczos 回缩落位失败: {}", e));
    }
    Ok(true)
}

/// /api/task/cancel：兼容入口（无 task_id）——旧行为，取消渲染任务的全局标志。
pub fn cancel_task(state: &AppState) -> AppResult<Value> {
    cancel_task_with_id(state, None)
}

/// /api/task/cancel：带可选 task_id 的分派。
/// - 有 task_id：只置对应系统任务的 per-task token（Q7），其它任务不受影响。
/// - 无 task_id：沿用旧全局取消标志，渲染任务行为零改动。
pub fn cancel_task_with_id(state: &AppState, task_id: Option<&str>) -> AppResult<Value> {
    if let Some(id) = task_id.filter(|s| !s.trim().is_empty()) {
        if state.queue.cancel_task(id) {
            return Ok(json!({"ok": true, "task_id": id, "scope": "system"}));
        }
        // 幂等：任务可能刚结束；返回 ok=false 让前端停止轮询即可，不误触全局渲染取消。
        return Ok(json!({"ok": false, "task_id": id, "scope": "system"}));
    }
    if let Ok(mut flag) = state.cancel_flag.lock() {
        *flag = true;
    }
    state.queue.set_cancel_flag(true);
    Ok(json!({"ok": true, "scope": "render"}))
}

/// 为成功产物写入 `.meta.json` 侧车（参数 + 耗时），供画廊/历史回填展示。
pub fn write_output_meta(state: &AppState, params: &Value, outcome: &Value, elapsed: f64) {
    let Some(path) = outcome.get("path").and_then(|v| v.as_str()) else { return };
    let out_path = std::path::Path::new(path);
    if !out_path.is_file() {
        return;
    }
    let clean_params = crate::queue::sanitize_value(params, true, false);
    let size = params
        .get("size")
        .or_else(|| clean_params.get("size"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let kind = outcome.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let mut width = outcome.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
    let mut height = outcome.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
    if width <= 0 || height <= 0 {
        if matches!(kind, "image" | "upscale") {
            let (w, h) = crate::gallery::probe_image_dimensions(out_path);
            if w > 0 && h > 0 {
                width = w as i64;
                height = h as i64;
            }
        }
        if (width <= 0 || height <= 0) && matches!(kind, "video" | "swap") {
            if let Some((w, h)) = probe_video_dimensions(state, out_path) {
                width = w as i64;
                height = h as i64;
            }
        }
    }
    let meta = json!({
        "ok": true,
        "kind": outcome.get("kind").cloned().unwrap_or(json!("")),
        "name": outcome.get("name").cloned().unwrap_or(json!("")),
        "rel": outcome.get("rel").cloned().unwrap_or(json!("")),
        "size": size,
        "width": width,
        "height": height,
        "seed": outcome.get("seed").cloned().unwrap_or(json!(-1)),
        "step_desc": outcome.get("step_desc").cloned().unwrap_or(json!("")),
        "source_size": outcome.get("source_size").cloned().unwrap_or(json!("")),
        "resized_to_source": outcome.get("resized_to_source").cloned().unwrap_or(json!(false)),
        "elapsed_sec": elapsed,
        "elapsed_text": crate::queue::format_elapsed(elapsed),
        "finished_at": chrono::Local::now().to_rfc3339(),
        "params": clean_params,
    });
    let meta_path = out_path.with_extension("meta.json");
    if let Some(parent) = meta_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = crate::fsutil::atomic_write(
        &meta_path,
        &serde_json::to_vec_pretty(&meta).unwrap_or_default(),
    );
}

/// 用 ffprobe 读取视频宽高（仅任务完成写元数据时调用一次，失败返回 None）。
fn probe_video_dimensions(state: &AppState, path: &std::path::Path) -> Option<(u32, u32)> {
    let ffprobe = crate::paths::resolve_ffprobe(&state.paths)?;
    let args = vec![
        "-v".to_string(),
        "error".to_string(),
        "-select_streams".to_string(),
        "v:0".to_string(),
        "-show_entries".to_string(),
        "stream=width,height".to_string(),
        "-of".to_string(),
        "csv=p=0:s=x".to_string(),
        path.to_string_lossy().to_string(),
    ];
    let env = std::collections::HashMap::new();
    let (code, stdout, _) = crate::process::run_capture(&ffprobe.to_string_lossy(), &args, &env).ok()?;
    if code != 0 {
        return None;
    }
    for line in stdout.lines() {
        let line = line.trim();
        if let Some((w, h)) = line.split_once('x') {
            if let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) {
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
        }
    }
    None
}

/// /api/history 列表。
pub fn list_history(state: &AppState, kind: Option<&str>) -> Value {
    let items = state.queue.history().list(kind, 500);
    json!({"items": items, "count": items.len()})
}

/// R7-03：重跑完成过的历史任务时剥离已解析的最终 `out_name`，让新任务获得新的默认输出名，
/// 避免 `atomic_replace` 静默覆盖原作品及其 `.meta.json`；失败/取消任务没有最终产物，可沿用原名。
fn prepare_rerun_params(item: &Value, kind: &str) -> AppResult<Value> {
    let raw_params = item
        .get("params")
        .cloned()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    let mut params = whitelist_params(kind, &raw_params)?;
    let status = item
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(status.as_str(), "done" | "completed" | "success") {
        if let Some(obj) = params.as_object_mut() {
            obj.remove("out_name");
        }
    }
    Ok(params)
}

/// POST /api/history/{task_id}/rerun（US-A1 / N-10）：
/// 读历史 params → 按 kind 白名单过滤（防注入 `_` 私有键）→ 复用 enqueue_generate → 返回新 id。
pub async fn rerun_history(state: &AppState, task_id: &str) -> AppResult<Value> {
    let item = state
        .queue
        .history()
        .get(task_id)
        .ok_or_else(|| AppError::NotFound(format!("历史记录不存在: {}", task_id)))?;
    let kind = item
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !["image", "video", "swap", "upscale"].contains(&kind.as_str()) {
        return Err(AppError::invalid(format!("历史任务类型不支持重跑: {}", kind)));
    }
    let params = prepare_rerun_params(&item, &kind)?;
    let queued = enqueue_generate(state, &kind, &params).await?;
    // 返回新 task_id（优先取 tasks[0].id）。
    let new_id = queued
        .get("tasks")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|t| t.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Ok(json!({
        "ok": true,
        "task_id": new_id,
        "source_task_id": task_id,
        "kind": kind,
        "queued": queued,
    }))
}

/// 按 kind 的字段白名单过滤（等价 Python model_fields），剔除 `_` 私有键与未知键。
fn whitelist_params(kind: &str, raw: &Value) -> AppResult<Value> {
    // R5-01: keep in sync with buildTaskPayload() in app-core.js.  A stale allowlist silently
    // drops modern fields on "rerun from history" (refs, shots, masks, upscalers, controlnet, ...).
    let common: &[&str] = &[
        "prompt", "custom_prompt", "prompt_neg", "seed", "out_name", "out_dir", "checkpoint",
        "lora", "lora_strength", "lora_mode", "lora2", "lora2_strength", "extra_loras",
        "steps", "cfg", "sampler", "scheduler", "shift", "knots", "size", "aspect",
        "megapixels", "mp", "submode", "image_submode", "facefix", "color_match", "gpu_limit",
        "batch_count", "batch_seed_mode", "seed_mode", "refmods", "denoise", "spectral",
        "text_encoder", "dit_quant", "attn_quant", "vae_enc_quant", "vae_dec_quant",
        "cuda_graph", "ref_cache", "crf", "pix_fmt", "keep_raw_prompt", "window_blend",
        "guidance", "slg", "refiner_residency", "metadata_mode", "residency", "one_shot",
        // shared upscaler / latent upscaler / controlnet / sampler extensions
        "upscaler", "upscaler_scale", "upscaler_quant", "upscaler_detail", "upscaler_interval",
        "upscaler_color_fix", "upscaler_tile",
        "latent_upscaler", "latent_upscaler_mode", "latent_upscaler_s1", "latent_upscaler_s2",
        "latent_upscaler_split_sigma", "latent_upscaler_denoise", "latent_upscaler_scale",
        "latent_upscaler_size", "latent_upscaler_spark_warmup",
        "controlnet", "control_media", "controlnet_strength", "controlnet_start", "controlnet_end",
        "dials", "extra_args", "expert_override",
    ];
    let video_only: &[&str] = &[
        "seconds", "window_beats", "first_media_id", "last_media_id", "single_media_id",
        "ref_media_ids", "video_submode", "dub_video", "audio_mode", "extend_clip",
        "extend_frames", "extend_at", "extend_anchor", "extend_no_audio", "extend_soft",
        "prefix_noise_aug", "window_frames",
        "window_mode", "window_overlap", "window_rope", "window_blend",
        "ref_image", "ref_items", "first_frame", "last_frame", "audio_file",
        "canvas_path", "mask_path", "mask_invert", "mask_grow", "mask_feather", "diff_diffusion",
        "shots", "shotsRefs", "shots_follow_first", "shots_split_export",
        "spark_mode", "spark_reblock_reuse", "spark_tau", "spark_warmup", "spark_min_rows",
        "step_cache", "ref_vlm_drop", "clip_duration", "dwd_adapter",
    ];
    let swap_only: &[&str] = &[
        "role_image", "guide_video", "role_desc", "target_desc", "swap_engine", "duration_mode",
        "start_sec", "pins", "keyframe_until", "extra_images", "extra_media_ids",
        "extra_ref_images", "extra_ref_roles", "swap_scene_note", "ref_mask", "ref_tokens",
        "use_codecopsd", "char_type", "prompt_style", "is_turnaround", "keep_bg", "blur_mode",
        "guide_mp", "window_mode", "window_overlap", "window_frames", "audio_mode",
        "spark_mode", "spark_reblock_reuse", "latent_upscaler_size", "clip_duration",
    ];
    let image_only: &[&str] = &[
        "image_vae", "ref_images", "canvas_path", "mask_path", "mask_invert", "mask_grow",
        "mask_feather", "diff_diffusion",
    ];
    let upscale_only: &[&str] = &[
        "input_path", "scale", "quant", "detail", "interval", "color_fix", "batch_size",
        "overlap", "tile", "tile_overlap", "noise",
    ];
    let allowed: std::collections::HashSet<&str> = match kind {
        "video" => common.iter().chain(video_only.iter()).copied().collect(),
        "swap" => common.iter().chain(swap_only.iter()).copied().collect(),
        "upscale" => common.iter().chain(upscale_only.iter()).copied().collect(),
        _ => common.iter().chain(image_only.iter()).copied().collect(),
    };
    let mut out = serde_json::Map::new();
    if let Value::Object(map) = raw {
        for (k, v) in map {
            if k.starts_with('_') { continue; }
            if allowed.contains(k.as_str()) {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    if out.is_empty() {
        return Err(AppError::invalid("历史参数为空或全部被过滤，无法重跑"));
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod rerun_tests {
    use super::*;
    use std::fs;

    #[test]
    fn whitelist_filters_private_and_unknown() {
        let raw = json!({
            "prompt": "hello", "seed": 42, "_internal": "x", "malicious_key": "y",
            "role_image": "upload:a.png",
        });
        let out = whitelist_params("swap", &raw).unwrap();
        assert_eq!(out["prompt"], "hello");
        assert_eq!(out["role_image"], "upload:a.png");
        assert!(out.get("_internal").is_none());
        assert!(out.get("malicious_key").is_none());
    }

    #[test]
    fn whitelist_video_seconds() {
        let raw = json!({"prompt": "x", "seconds": 5.0});
        let out = whitelist_params("video", &raw).unwrap();
        assert_eq!(out["seconds"], 5.0);
        let out2 = whitelist_params("image", &raw).unwrap();
        assert!(out2.get("seconds").is_none());
    }


    #[test]
    fn r7_03_rerun_done_strips_out_name_but_keeps_dir_and_seed() {
        let done_item = json!({
            "status": "done",
            "params": {
                "prompt": "x", "seed": 7, "out_name": "clip_final.mp4",
                "out_dir": "D:\\out", "seconds": 5.0, "_private": "drop"
            }
        });
        let params = prepare_rerun_params(&done_item, "video").unwrap();
        assert!(params.get("out_name").is_none(), "已完成任务重跑必须剥离旧 out_name，避免覆盖原作品: {}", params);
        assert_eq!(params["out_dir"], "D:\\out");
        assert_eq!(params["seed"], 7);
        assert_eq!(params["prompt"], "x");
        let fresh = resolve_output_name(None, "mp4", "video", "1224_010203_456").unwrap();
        assert_ne!(fresh, "clip_final.mp4", "重跑应得到新的默认文件名");

        let failed_item = json!({
            "status": "failed",
            "params": {"prompt": "x", "out_name": "retry.mp4", "out_dir": "D:\\out"}
        });
        let retry = prepare_rerun_params(&failed_item, "video").unwrap();
        assert_eq!(retry["out_name"], "retry.mp4", "失败任务沿用原名便于续跑");
    }

    #[test]
    fn sanitize_output_name_blocks_traversal_and_bad_chars() {
        assert_eq!(sanitize_output_name("  my_video ", "mp4").unwrap(), "my_video.mp4");
        assert_eq!(sanitize_output_name("my_video.MP4", "mp4").unwrap(), "my_video.mp4");
        assert_eq!(sanitize_output_name("片段?1*.mp4", "mp4").unwrap(), "片段_1_.mp4");
        assert!(sanitize_output_name("片段:1.mp4", "mp4").is_err(), "冒号应拒绝（盘符/ADS）");
        for bad in ["../evil", "a/b", "a\\b", "C:\\x", "..", "CON", "com1.mp4", "   "] {
            assert!(sanitize_output_name(bad, "mp4").is_err(), "应拒绝非法名: {}", bad);
        }
        let long = "中".repeat(200);
        let ok = sanitize_output_name(&long, "mp4").unwrap();
        assert!(ok.len() <= 220 && ok.ends_with(".mp4"));
    }

    #[test]
    fn blank_out_name_falls_back_to_default_and_custom_still_sanitized() {
        let ts = "1223_120102_345";
        // 极简模式/工作台表单没有输出文件名输入，前端固定传 out_name: ""。
        for raw in [None, Some(""), Some("   ")] {
            assert_eq!(
                resolve_output_name(raw, "png", "image", ts).unwrap(),
                format!("image_{}.png", ts),
                "空 out_name 应自动生成默认文件名而不是报错"
            );
        }
        assert_eq!(
            resolve_output_name(Some("  我的图 "), "png", "image", ts).unwrap(),
            "我的图.png"
        );
        assert_eq!(
            resolve_output_name(Some("UP.PNG"), "png", "upscale", ts).unwrap(),
            "UP.png"
        );
        assert!(resolve_output_name(Some("../bad"), "png", "image", ts).is_err());
        assert!(resolve_output_name(Some("a/b"), "mp4", "video", ts).is_err());
    }

    #[test]
    fn r6_06_enqueue_resolution_ext_and_batch_output_names() {
        let body = json!({"out_name": "clip.mov"});
        let ext = GenKind::Video.resolved_out_ext(&body);
        assert_eq!(ext, "mp4");
        // 与 run_render 同源：非目标扩展名保留并追加目标扩展名，路径分隔符直接拒绝。
        assert_eq!(
            resolve_output_name(Some("clip.mov"), ext, "video", "1224_120000_123").unwrap(),
            "clip.mov.mp4"
        );
        assert!(resolve_output_name(Some("foo/bar"), ext, "video", "1224_120000_123").is_err());
        let base = resolve_output_name(None, ext, "video", "1224_120000_123").unwrap();
        assert_eq!(base, "video_1224_120000_123.mp4");
        assert_eq!(batch_output_name(&base, ext, 0), base);
        assert_eq!(
            batch_output_name(&base, ext, 1),
            "video_1224_120000_123_2.mp4",
            "批量任务第二个起必须追加序号，避免同名覆盖"
        );
        assert_eq!(batch_output_name("clip.mov.mp4", ext, 2), "clip.mov_3.mp4");
        let up_img = json!({"input_path": "uploads/a.PNG"});
        assert_eq!(GenKind::Upscale.resolved_out_ext(&up_img), "png");
        let up_vid = json!({"input_path": "uploads/a.mp4"});
        assert_eq!(GenKind::Upscale.resolved_out_ext(&up_vid), "mp4");
    }

    #[test]
    fn output_target_supports_default_subdir_and_custom_absolute_dir() {
        use std::fs;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "tela_out_target_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&root).unwrap();
        let paths = crate::paths::AppPaths::from_root(root.clone());

        // 空 out_dir：默认 outputs/images，参与画廊。
        let def = resolve_output_target(&paths, GenKind::Image, None, "a.png").unwrap();
        assert_eq!(def.out_dir, root.join("outputs").join("images"));
        assert_eq!(def.rel.as_deref(), Some("images/a.png"));
        assert!(!def.external);
        assert!(!def.url.contains("__external__"));

        // 相对子目录：安全限制在 outputs/<kind>/ 内，保持画廊可扫描。
        let rel = resolve_output_target(&paths, GenKind::Image, Some(" 项目A/分镜1 "), "b.png").unwrap();
        assert!(rel.out_dir.ends_with("outputs\\images\\项目A\\分镜1") || rel.out_dir.ends_with("outputs/images/项目A/分镜1"));
        assert!(!rel.out_dir.to_string_lossy().starts_with(r"\\?\"), "相对输出目录不应带 verbatim 前缀");
        assert!(!rel.out_path.to_string_lossy().starts_with(r"\\?\"), "相对输出路径不应带 verbatim 前缀");
        let rel_str = rel.rel.clone().unwrap_or_default();
        assert!(rel_str.ends_with("images/项目A/分镜1/b.png"), "rel={}", rel_str);
        assert_eq!(bucket_rel("images", &rel_str), "项目A/分镜1/b.png", "结果 rel 应与画廊桶内 rel 对齐");
        assert!(!rel.external);
        assert!(resolve_output_target(&paths, GenKind::Image, Some("../outside"), "x.png").is_err());

        // 绝对路径：写入自定义目录，登记白名单并生成 external 协议 URL。
        let ext_root = root.join("我的作品");
        fs::create_dir_all(&ext_root).unwrap();
        let raw = ext_root.to_string_lossy().to_string();
        let ext = resolve_output_target(&paths, GenKind::Video, Some(&raw), "c.mp4").unwrap();
        assert!(ext.external);
        assert_eq!(ext.rel, None);
        let expected_ext = crate::paths::strip_verbatim_prefix(&fs::canonicalize(&ext_root).unwrap());
        assert_eq!(ext.out_path, expected_ext.join("c.mp4"));
        assert_eq!(ext.out_dir, expected_ext);
        assert!(!ext.out_path.to_string_lossy().contains(r"\\?\"), "外部输出路径不应带 verbatim 前缀: {}", ext.out_path.display());
        assert!(ext.url.contains("__external__"), "url={}", ext.url);
        assert!(!ext.url.contains("%3F") && !ext.url.contains("?/"), "外部 URL 不应包含损坏的 ?/ 前缀: {}", ext.url);
        assert!(crate::gallery::is_external_output_allowed(&paths, &ext.out_path));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn concat_output_name_keeps_chinese_and_defaults_to_videos_bucket() {
        let root = std::env::temp_dir().join(format!(
            "tela_concat_target_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let paths = crate::paths::AppPaths::from_root(root.clone());
        let name = resolve_output_name(Some("我的分镜_concat"), "mp4", "concat", "1223_120000").unwrap();
        assert_eq!(name, "我的分镜_concat.mp4");
        let target = resolve_output_target(&paths, GenKind::Video, None, &name).unwrap();
        assert_eq!(target.rel.as_deref(), Some("videos/我的分镜_concat.mp4"));
        assert_eq!(bucket_rel("videos", target.rel.as_deref().unwrap()), "我的分镜_concat.mp4");
        assert!(target.url.ends_with("/videos/%E6%88%91%E7%9A%84%E5%88%86%E9%95%9C_concat.mp4"), "url={}", target.url);
        let def = resolve_output_name(None, "mp4", "concat", "1223_120000").unwrap();
        assert_eq!(def, "concat_1223_120000.mp4");
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn preview_staging_reports_error_and_preserves_fps_suffix() {
        let root = std::env::temp_dir().join(format!(
            "tela_preview_stage_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("中文目录")).unwrap();
        let missing = root.join("中文目录").join("不存在.mp4");
        let raw = format!("{}:fps=12", missing.to_string_lossy());
        let err = stage_preview_arg(&raw, &root).await.unwrap_err();
        assert!(err.detail().contains("--preview 非 ASCII 路径暂存失败"), "err={}", err.detail());
        let src = root.join("中文目录").join("预览源.mp4");
        fs::write(&src, b"preview-bytes").unwrap();
        let raw_ok = format!("{}:fps=12", src.to_string_lossy());
        let (staged_val, mut handle) = stage_preview_arg(&raw_ok, &root).await.unwrap().expect("非 ASCII 预览路径必须暂存");
        assert!(staged_val.ends_with(":fps=12"), "suffix lost: {}", staged_val);
        assert!(staged_val.split(":fps=").next().unwrap().is_ascii(), "staged={}", staged_val);
        handle.cleanup();
        // 纯 ASCII 路径不暂存。
        let ascii = root.join("ascii_preview.mp4");
        fs::write(&ascii, b"x").unwrap();
        let none = stage_preview_arg(&ascii.to_string_lossy(), &root).await.unwrap();
        assert!(none.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn whitelist_preserves_v0521_params_for_rerun() {
        // R5: 含新参数的历史任务重跑后参数不丢 (dub/extend/guidance/slg/residency/metadata).
        let raw = json!({
            "prompt": "x", "video_submode": "dub", "dub_video": "in.mp4", "audio_mode": "generate",
            "extend_clip": "tail.mp4", "extend_frames": 90, "extend_at": 3,
            "extend_no_audio": true, "extend_soft": true,
            "extend_anchor": "tail", "prefix_noise_aug": 0.08,
            "guidance": "7.5", "slg": "3.0", "refiner_residency": "host", "metadata_mode": "sidecar",
            "residency": "park", "one_shot": "off", "latent_upscaler": "split",
            "latent_upscaler_spark_warmup": 0.25,
            "spectral": "fixed:0.65@0,1.0@2", "dwd_adapter": "dwd_h3_v1.safetensors",
            "extra_loras": [{"file": "style.safetensors", "strength": 0.8, "mode": "branch", "sigma": "0.76..1.0", "blocks": "0..41"}],
            "_tela_caps": {"dub": true}
        });
        let out = whitelist_params("video", &raw).unwrap();
        for k in ["video_submode", "dub_video", "audio_mode", "extend_clip", "extend_frames", "extend_at",
                  "extend_no_audio", "extend_soft", "extend_anchor", "prefix_noise_aug",
                  "guidance", "slg", "refiner_residency", "metadata_mode", "residency", "one_shot",
                  "latent_upscaler", "latent_upscaler_spark_warmup", "spectral", "dwd_adapter"] {
            assert!(out.get(k).is_some(), "重跑丢失新参数: {}", k);
        }
        assert_eq!(out["dub_video"], json!("in.mp4"));
        assert_eq!(out["guidance"], json!("7.5"));
        assert_eq!(out["residency"], json!("park"));
        assert_eq!(out["one_shot"], json!("off"));
        assert_eq!(out["latent_upscaler_spark_warmup"], json!(0.25));
        assert_eq!(out["dwd_adapter"], json!("dwd_h3_v1.safetensors"));
        assert_eq!(out["extra_loras"][0]["sigma"], json!("0.76..1.0"));
        assert_eq!(out["extra_loras"][0]["blocks"], json!("0..41"));
        assert!(out.get("_tela_caps").is_none(), "私有键不应进入重跑参数");
    }

    #[test]
    fn whitelist_preserves_all_r5_current_payload_fields() {
        fn sample(keys: &[&str]) -> Value {
            let mut m = serde_json::Map::new();
            for k in keys {
                m.insert((*k).to_string(), json!(format!("v-{}", k)));
            }
            Value::Object(m)
        }
        let cases: &[(&str, &[&str])] = &[
            ("video", &[
                "prompt", "prompt_neg", "video_submode", "ref_image", "ref_items", "first_frame",
                "last_frame", "audio_file", "canvas_path", "mask_path", "mask_invert", "mask_grow",
                "mask_feather", "denoise", "diff_diffusion", "facefix", "shots", "shotsRefs",
                "shots_follow_first", "shots_split_export", "window_mode", "window_frames",
                "window_overlap", "window_blend", "window_rope", "audio_mode", "dub_video",
                "extend_clip", "extend_frames", "extend_at", "extend_anchor", "extend_no_audio", "extend_soft",
                "prefix_noise_aug",
                "spark_mode", "spark_reblock_reuse", "spark_tau", "spark_warmup", "spark_min_rows",
                "step_cache", "dwd_adapter", "sampler", "knots", "upscaler", "upscaler_scale", "latent_upscaler",
                "latent_upscaler_mode", "controlnet", "control_media", "controlnet_strength",
                "dials", "extra_args", "expert_override", "_private", "unknown_field",
            ]),
            ("swap", &[
                "swap_engine", "role_image", "guide_video", "extra_ref_images", "ref_mask",
                "extra_loras", "dit_quant", "attn_quant", "vae_dec_quant", "ref_tokens",
                "use_codecopsd", "ref_cache", "char_type", "prompt_style", "keep_bg", "blur_mode",
                "guide_mp", "window_mode", "window_frames", "window_overlap", "audio_mode",
                "spark_mode", "spark_reblock_reuse", "upscaler", "latent_upscaler",
                "controlnet", "control_media", "dials", "extra_args", "expert_override",
                "_private", "unknown_field",
            ]),
            ("image", &[
                "image_submode", "ref_images", "canvas_path", "mask_path", "mask_invert",
                "mask_grow", "mask_feather", "denoise", "diff_diffusion", "facefix", "image_vae",
                "text_encoder", "keep_raw_prompt", "refmods", "upscaler", "upscaler_scale",
                "color_match", "dials", "extra_args", "expert_override", "_private", "unknown_field",
            ]),
            ("upscale", &[
                "input_path", "scale", "upscaler", "quant", "detail", "interval", "color_fix",
                "batch_size", "overlap", "tile", "tile_overlap", "noise", "crf", "pix_fmt",
                "extra_args", "expert_override", "_private", "unknown_field",
            ]),
        ];
        for (kind, keys) in cases {
            let out = whitelist_params(kind, &sample(keys)).unwrap();
            for key in *keys {
                if key.starts_with('_') || *key == "unknown_field" {
                    assert!(out.get(*key).is_none(), "{kind} 不应保留私有/未知键 {key}");
                } else {
                    assert!(out.get(*key).is_some(), "{kind} 重跑丢失参数字段 {key}");
                }
            }
        }
        // 既有语义：视频专属字段不进入图片重跑白名单。
        let img = whitelist_params("image", &sample(&["prompt", "seconds"])).unwrap();
        assert!(img.get("seconds").is_none());
    }
}

#[cfg(test)]
mod worker_singleton_tests {
    use super::*;
    use crate::paths::AppPaths;
    use crate::queue::{Task, TaskKind};

    fn temp_root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "tela_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ))
    }

    #[test]
    fn worker_slot_is_singleton_and_released_on_drop() {
        let root = temp_root("worker_slot");
        let state = AppState::new(AppPaths::from_root(root.clone()));
        let first = try_claim_worker_slot(&state).expect("首次占用应成功");
        assert!(try_claim_worker_slot(&state).is_none(), "worker 槽位占用期间第二次必须被拒绝");
        drop(first);
        let second = try_claim_worker_slot(&state).expect("守卫释放后应可再次占用");
        drop(second);
        assert!(!state.worker_running.load(std::sync::atomic::Ordering::SeqCst), "Drop 后槽位必须复位");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn begin_next_never_overwrites_existing_active_task() {
        let root = temp_root("begin_next_guard");
        let state = AppState::new(AppPaths::from_root(root.clone()));
        let id1 = state.queue.next_public_id();
        let id2 = state.queue.next_public_id();
        state
            .queue
            .enqueue(vec![
                Task::new(id1.clone(), TaskKind::Image, "t1".into(), json!({"prompt": "x"})),
                Task::new(id2.clone(), TaskKind::Image, "t2".into(), json!({"prompt": "y"})),
            ])
            .unwrap();
        let first = state.queue.begin_next().expect("首个任务应开始");
        assert_eq!(first.id, id1);
        assert!(state.queue.begin_next().is_none(), "已有 active 时 begin_next 必须返回 None");
        let snap = state.queue.snapshot();
        assert_eq!(snap["active"]["id"], id1, "active 不得被第二个任务覆盖");
        assert_eq!(snap["pending_count"], 1, "第二个任务应保持 pending");
        state.queue.finish_active(crate::queue::TaskStatus::Failed, None, Some("test".into()));
        let second = state.queue.begin_next().expect("active 清空后第二个任务才应开始");
        assert_eq!(second.id, id2);
        state.queue.finish_active(crate::queue::TaskStatus::Failed, None, Some("test".into()));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(all(test, windows))]
mod worker_queue_tests {
    use super::*;
    use crate::paths::AppPaths;
    use crate::queue::{Task, TaskKind};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn worker_processes_all_tasks_after_failures_and_stale_cancel_flag() {
        let root = std::env::temp_dir().join(format!(
            "tela_worker_fail_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let bin = root.join("tela").join("bin");
        let _ = std::fs::create_dir_all(&bin);
        // 复制 where.exe 作为伪 tela.exe：收到 render 参数即快速非零退出，稳定模拟引擎失败。
        let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let where_exe = std::path::Path::new(&sysroot).join("System32").join("where.exe");
        if !where_exe.is_file() {
            return;
        }
        std::fs::copy(&where_exe, bin.join("tela.exe")).unwrap();

        let state = AppState::new(AppPaths::from_root(root.clone()));
        // 模拟"取消遗留标志"：旧实现在 worker 循环顶部会直接 break，导致后续任务永久卡住。
        *state.cancel_flag.lock().unwrap() = true;
        state.queue.set_cancel_flag(true);

        let id1 = state.queue.next_public_id();
        let id2 = state.queue.next_public_id();
        state
            .queue
            .enqueue(vec![
                Task::new(id1, TaskKind::Video, "fail-1".into(), json!({"prompt": "x", "seconds": 1})),
                Task::new(id2, TaskKind::Video, "fail-2".into(), json!({"prompt": "y", "seconds": 1})),
            ])
            .unwrap();
        spawn_worker_if_idle(&state);

        let mut snap = Value::Null;
        for _ in 0..200 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            snap = state.queue.snapshot();
            if snap["pending_count"].as_i64() == Some(0) && snap["failed_count"].as_i64() == Some(2) {
                break;
            }
        }
        assert_eq!(snap["pending_count"], 0, "both tasks must be processed: {}", snap);
        assert_eq!(snap["failed_count"], 2, "failed tasks retained at tail: {}", snap);
        assert!(snap["active"].is_null(), "active must be cleared after failure: {}", snap);
        assert!(!*state.cancel_flag.lock().unwrap(), "stale cancel flag must be reset");
        let titles: Vec<&str> = snap["failed"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["title"].as_str())
            .collect();
        assert_eq!(titles, vec!["fail-1", "fail-2"], "failed tasks keep completion order at tail");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn worker_exit_handoff_picks_up_pending_queued_during_slot_release() {
        let root = std::env::temp_dir().join(format!(
            "tela_worker_handoff_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let state = AppState::new(AppPaths::from_root(root.clone()));
        // 模拟 worker 已判定无任务、但槽位尚未释放的退出窗口：此时槽位被占。
        let slot = try_claim_worker_slot(&state).expect("worker slot must be free");
        let id = state.queue.next_public_id();
        state
            .queue
            .enqueue(vec![Task::new(
                id,
                TaskKind::Video,
                "handoff".into(),
                json!({"prompt": "x", "seconds": 1}),
            )])
            .unwrap();
        // 退出交接必须释放槽位并补唤醒 pending 任务（否则任务永久滞留）。
        release_worker_slot_and_handoff(&state, Some(slot));
        let mut snap = Value::Null;
        for _ in 0..200 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            snap = state.queue.snapshot();
            if snap["pending_count"].as_i64() == Some(0)
                && snap["active"].is_null()
                && snap["failed_count"].as_i64() == Some(1)
            {
                break;
            }
        }
        assert_eq!(snap["pending_count"], 0, "pending task stranded: {}", snap);
        assert_eq!(snap["failed_count"], 1, "handoff task must be processed: {}", snap);
        assert!(
            !state.worker_running.load(std::sync::atomic::Ordering::SeqCst),
            "worker slot must be released after exit"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
