//! 队列与历史（T02）：BatchQueueController + TaskHistoryStore。
//! 核心：completion_seq 单调序列（SSE done 去重）、snapshot 同构输出、
//! pause/remove/reorder/clear、history 增删改 + 参数脱敏。

use crate::errors::{AppError, AppResult};
use crate::events::{EventBus, LogEvent};
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// 需要脱敏的宿主路径键（等价 task_queue.py::_SENSITIVE_PATH_KEYS）。
const SENSITIVE_PATH_KEYS: &[&str] = &[
    "path",
    "input_path",
    "output_path",
    "role_image",
    "guide_video",
    "ref_image",
    "video_path",
    "rel",
];

/// 任务种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    Image,
    Video,
    Swap,
    Upscale,
    Download,
    System,
}

impl TaskKind {
    pub fn folder(&self) -> &'static str {
        match self {
            TaskKind::Image => "images",
            TaskKind::Video => "videos",
            TaskKind::Swap => "swaps",
            TaskKind::Upscale => "upscales",
            _ => "",
        }
    }
}

/// 任务状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Pending,
    Running,
    Done,
    Failed,
    Canceled,
}

/// 任务栏进度条状态（映射到 Windows 原生 ITaskbarList3 / Tauri `set_progress_bar`：
/// Normal=确定进度、Paused=黄色进行中、Error=红色、Hidden=清除）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarProgressStatus {
    Hidden,
    Normal,
    Paused,
    Error,
}

impl TaskbarProgressStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskbarProgressStatus::Hidden => "hidden",
            TaskbarProgressStatus::Normal => "normal",
            TaskbarProgressStatus::Paused => "paused",
            TaskbarProgressStatus::Error => "error",
        }
    }
}

/// 任务栏进度条展示快照：进行中（Paused → 原生黄色 TBPF_PAUSED）按
/// `已完成成功任务 / 本批队列总任务` 计算百分比。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskbarProgress {
    pub status: TaskbarProgressStatus,
    pub percent: Option<u64>,
    pub completed: usize,
    pub total: usize,
}

impl TaskbarProgress {
    pub fn to_json(self) -> Value {
        json!({
            "status": self.status.as_str(),
            "percent": self.percent,
            "completed": self.completed,
            "total": self.total,
        })
    }

    /// 优先级：有失败/取消 → 红（Error，100%）；否则进行中 → 黄（Paused，done/total 百分比）；
    /// 否则本批全部成功完成 → 正常完成（Normal，100%）；空闲/无任务 → 隐藏。
    fn from_counts(
        active: bool,
        has_pending: bool,
        total: usize,
        done: usize,
        failed: usize,
        canceled: usize,
    ) -> Self {
        if failed > 0 || canceled > 0 {
            return Self {
                status: TaskbarProgressStatus::Error,
                percent: Some(100),
                completed: done,
                total,
            };
        }
        if active || has_pending {
            let pct = if total > 0 {
                ((done as u64).saturating_mul(100) / total as u64).min(100)
            } else {
                0
            };
            return Self {
                status: TaskbarProgressStatus::Paused,
                percent: Some(pct),
                completed: done,
                total,
            };
        }
        if total > 0 && done >= total {
            return Self {
                status: TaskbarProgressStatus::Normal,
                percent: Some(100),
                completed: done,
                total,
            };
        }
        Self {
            status: TaskbarProgressStatus::Hidden,
            percent: None,
            completed: done,
            total,
        }
    }
}

/// 系统任务互斥的资源维度（Bug I / T04）。
/// 注意：不包含 Network——按 Q2/R1，下载带宽争抢可接受，多下载串行由 Models 保证。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKey {
    /// models/ 命名空间写（下载 / 量化 / 编译）。
    Models,
    /// bin/ 与用户 PATH 写（FFmpeg / cuBLAS / 一键修复）。
    Bin,
    /// 显存 / 推理 / 编译（量化 / RefMod）。
    Gpu,
}

impl ResourceKey {
    /// 面向用户的资源名，用于精确冲突提示（I-2）。
    pub fn label(&self) -> &'static str {
        match self {
            ResourceKey::Models => "models/",
            ResourceKey::Bin => "bin/",
            ResourceKey::Gpu => "GPU/显存",
        }
    }
}

/// 系统任务真实种类（I-3）：`/api/task.task_type` 单任务时返回对应小写串。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemTaskKind {
    Download,
    Ffmpeg,
    Cublas,
    FixAll,
    Quantize,
    Refmod,
}

impl SystemTaskKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SystemTaskKind::Download => "download",
            SystemTaskKind::Ffmpeg => "ffmpeg",
            SystemTaskKind::Cublas => "cublas",
            SystemTaskKind::FixAll => "fix_all",
            SystemTaskKind::Quantize => "quantize",
            SystemTaskKind::Refmod => "refmod",
        }
    }

    /// 该任务完成是否会改变环境探测结果（Q5：完成后触发前端自动刷新）。
    pub fn changes_environment(&self) -> bool {
        matches!(
            self,
            SystemTaskKind::Download
                | SystemTaskKind::Ffmpeg
                | SystemTaskKind::Cublas
                | SystemTaskKind::FixAll
                | SystemTaskKind::Quantize
                | SystemTaskKind::Refmod
        )
    }
}

/// 单个系统任务句柄：持有者保存 id 用于释放/取消，token 用于中途检查取消。
#[derive(Clone, Debug)]
pub struct SystemTaskHandle {
    pub id: String,
    pub title: String,
    pub kind: SystemTaskKind,
    pub resources: Vec<ResourceKey>,
    pub started_at: String,
    pub progress_text: String,
    pub cancel_token: Arc<AtomicBool>,
}

/// 单个任务。runtime 私有运行参数以 `_` 前缀存放，public_task 会剔除。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub kind: TaskKind,
    pub title: String,
    pub status: TaskStatus,
    pub params: Value,
    pub progress_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_sec: Option<f64>,
    // 运行态私有字段（下划线前缀，脱敏时剔除）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub _pump_continuing: Option<bool>,
}

impl Task {
    pub fn new(id: String, kind: TaskKind, title: String, params: Value) -> Self {
        Task {
            id,
            kind,
            title,
            status: TaskStatus::Pending,
            params,
            progress_text: "等待中...".to_string(),
            result_url: None,
            started_at: None,
            finished_at: None,
            error: None,
            elapsed_sec: None,
            _pump_continuing: None,
        }
    }
}

/// 递归脱敏：去掉 `_` 前缀键、按开关去掉 params、按开关去掉宿主路径键。
pub fn sanitize_value(val: &Value, include_params: bool, sanitize_paths: bool) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if k.starts_with('_') {
                    continue;
                }
                if !include_params && k == "params" {
                    continue;
                }
                if sanitize_paths && SENSITIVE_PATH_KEYS.contains(&k.as_str()) {
                    continue;
                }
                out.insert(k.clone(), sanitize_value(v, include_params, sanitize_paths));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|v| sanitize_value(v, include_params, sanitize_paths))
                .collect(),
        ),
        _ => val.clone(),
    }
}

/// 任务的公开投影（等价 task_queue.py::public_task）。
pub fn public_task(task: &Task, include_params: bool, sanitize_paths: bool) -> Value {
    let raw = serde_json::to_value(task).unwrap_or(Value::Null);
    let mut out = sanitize_value(&raw, include_params && !sanitize_paths, sanitize_paths);
    // 队列/历史卡片直接读取顶层 out_name / seed；真实值存放在 params 中，这里做只读提升兼容旧前端。
    if include_params && !sanitize_paths {
        if let (Some(obj), Some(params)) = (out.as_object_mut(), task.params.as_object()) {
            for key in ["out_name", "seed", "prompt"] {
                let already = obj
                    .get(key)
                    .map(|v| {
                        !v.is_null()
                            && v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(true)
                    })
                    .unwrap_or(false);
                if already {
                    continue;
                }
                if let Some(v) = params.get(key) {
                    let useful = !v.is_null()
                        && v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(true);
                    if useful {
                        obj.insert(key.to_string(), v.clone());
                    }
                }
            }
        }
    }
    out
}

/// 历史条目总数上限（等价 TaskHistoryStore max_items=500）。
const HISTORY_MAX: usize = 500;

#[derive(Default)]
struct HistoryFlushState {
    dirty: bool,
    stop: bool,
}

/// 持久化历史存储（JSON 文件，零迁移）。
/// 写盘采用 350ms trailing debounce + 紧凑 JSON + 后台线程，避免每完成一个任务就深拷贝/pretty 序列化整份历史。
pub struct TaskHistoryStore {
    items: std::sync::Arc<Mutex<Vec<Value>>>,
    file: std::sync::Arc<PathBuf>,
    flush: std::sync::Arc<(Mutex<HistoryFlushState>, std::sync::Condvar)>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl TaskHistoryStore {
    pub fn new(file: PathBuf) -> Self {
        let items = std::sync::Arc::new(Mutex::new(load_json_array(&file)));
        let file = std::sync::Arc::new(file);
        let flush = std::sync::Arc::new((Mutex::new(HistoryFlushState::default()), std::sync::Condvar::new()));
        let items_w = items.clone();
        let file_w = file.clone();
        let flush_w = flush.clone();
        let worker = std::thread::Builder::new()
            .name("tela-history-writer".to_string())
            .spawn(move || {
                let (lock, cv) = &*flush_w;
                loop {
                    let mut st = lock.lock().unwrap_or_else(|p| p.into_inner());
                    while !st.dirty && !st.stop {
                        st = cv.wait(st).unwrap_or_else(|p| p.into_inner());
                    }
                    if st.stop {
                        break;
                    }
                    // trailing debounce：连续变更时每次通知重置 350ms 计时，静默后再写一次。
                    let mut remaining = std::time::Duration::from_millis(350);
                    let mut stopping = false;
                    loop {
                        let (guard, timeout_res) = cv
                            .wait_timeout(st, remaining)
                            .unwrap_or_else(|p| p.into_inner());
                        st = guard;
                        if st.stop {
                            stopping = true;
                            break;
                        }
                        if timeout_res.timed_out() {
                            break;
                        }
                        remaining = std::time::Duration::from_millis(350);
                    }
                    if stopping {
                        break;
                    }
                    st.dirty = false;
                    drop(st);
                    let snapshot = items_w.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    let payload = serde_json::to_vec(&snapshot).unwrap_or_else(|_| b"[]".to_vec());
                    let _ = crate::fsutil::atomic_write(&file_w, &payload);
                }
            })
            .ok();
        TaskHistoryStore {
            items,
            file,
            flush,
            worker: Mutex::new(worker),
        }
    }

    fn lock_items(&self) -> std::sync::MutexGuard<'_, Vec<Value>> {
        self.items.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 标记脏并唤醒后台写线程（不阻塞调用方、不做整表克隆/序列化）。
    fn persist(&self) {
        let (lock, cv) = &*self.flush;
        let mut st = lock.lock().unwrap_or_else(|p| p.into_inner());
        st.dirty = true;
        cv.notify_one();
    }

    /// 立即同步落盘（供 Drop/显式需要最新磁盘状态时使用）。
    fn persist_now(&self) {
        let snapshot = self.lock_items().clone();
        let payload = serde_json::to_vec(&snapshot).unwrap_or_else(|_| b"[]".to_vec());
        let _ = crate::fsutil::atomic_write(&self.file, &payload);
    }

    /// 新增（置顶），后台去抖写盘。
    pub fn prepend(&self, item: Value) {
        {
            let mut guard = self.lock_items();
            guard.insert(0, item);
            if guard.len() > HISTORY_MAX {
                guard.truncate(HISTORY_MAX);
            }
        }
        self.persist();
    }

    /// 列表，可带 kind 过滤。
    pub fn list(&self, kind: Option<&str>, limit: usize) -> Vec<Value> {
        self.list_filtered(kind, None, limit)
    }

    /// 列表，可按 kind + status 过滤（先过滤再截断，避免 MCP list_history 因先截断后过滤漏项）。
    pub fn list_filtered(&self, kind: Option<&str>, status: Option<&str>, limit: usize) -> Vec<Value> {
        let guard = self.lock_items();
        guard
            .iter()
            .filter(|it| {
                let kind_ok = kind
                    .map(|k| {
                        it.get("kind")
                            .and_then(|v| v.as_str())
                            .map(|v| v.eq_ignore_ascii_case(k))
                            .unwrap_or(false)
                    })
                    .unwrap_or(true);
                let status_ok = status
                    .map(|s| {
                        it.get("status")
                            .and_then(|v| v.as_str())
                            .map(|v| v.eq_ignore_ascii_case(s))
                            .unwrap_or(false)
                    })
                    .unwrap_or(true);
                kind_ok && status_ok
            })
            .take(limit.max(1))
            .cloned()
            .collect()
    }

    pub fn get(&self, task_id: &str) -> Option<Value> {
        self.lock_items()
            .iter()
            .find(|it| it.get("id").and_then(|v| v.as_str()) == Some(task_id))
            .cloned()
    }

    pub fn delete_one(&self, task_id: &str) -> bool {
        let changed = {
            let mut guard = self.lock_items();
            let before = guard.len();
            guard.retain(|it| it.get("id").and_then(|v| v.as_str()) != Some(task_id));
            guard.len() != before
        };
        if changed {
            self.persist();
        }
        changed
    }

    pub fn delete_many(&self, ids: &[String]) -> usize {
        let set: HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
        let removed = {
            let mut guard = self.lock_items();
            let before = guard.len();
            guard.retain(|it| {
                it.get("id")
                    .and_then(|v| v.as_str())
                    .map(|v| !set.contains(v))
                    .unwrap_or(true)
            });
            before - guard.len()
        };
        if removed > 0 {
            self.persist();
        }
        removed
    }

    pub fn clear(&self) -> usize {
        let count = {
            let mut guard = self.lock_items();
            let count = guard.len();
            guard.clear();
            count
        };
        self.persist();
        count
    }

    pub fn count(&self) -> usize {
        self.lock_items().len()
    }
}

impl Drop for TaskHistoryStore {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.flush;
            let mut st = lock.lock().unwrap_or_else(|p| p.into_inner());
            st.stop = true;
            cv.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = handle.join();
        }
        // 退出前同步写入最后一次内存状态，避免 debounce 窗口内丢历史。
        self.persist_now();
    }
}

fn load_json_array(file: &Path) -> Vec<Value> {
    if let Ok(text) = fs::read_to_string(file) {
        if let Ok(Value::Array(arr)) = serde_json::from_str(&text) {
            return arr;
        }
    }
    Vec::new()
}

/// 队列控制器（等价 BatchQueueController）。
pub struct BatchQueueController {
    inner: Mutex<QueueInner>,
    history: TaskHistoryStore,
    /// completion_seq 用原子自增，保证任何路径下严格单调（<1ms 连续任务不漏）。
    completion_seq: AtomicU64,
    /// 供事件回调注入：queue change 时推送快照（由上层设置）。
    next_id_seq: Mutex<u64>,
    /// 事件总线（由 AppState::new 绑定；单测中可为 None）。
    events: Mutex<Option<Arc<EventBus>>>,
    /// O5：系统任务释放通知，供下载队列 drainer 等资源占用解除（替代固定 200ms 空轮询）。
    task_released: tokio::sync::Notify,
}

struct QueueInner {
    active: Option<Task>,
    pending: VecDeque<Task>,
    /// 已失败任务（队尾展示，不参与 begin_next 调度；支持重试/删除）。
    failed: Vec<Task>,
    paused: bool,
    /// 兼容字段：聚合语义（任一系统任务占用即为 true），渲染门槛读它，零回归。
    system_busy: bool,
    /// 兼容字段：主键任务标题（首个系统任务）。
    system_title: String,
    last_completed: Option<Value>,
    /// 兼容字段：全局取消标志，仅保留给渲染任务。
    cancel_flag: bool,
    /// 当前并行运行的系统任务。
    system_tasks: Vec<SystemTaskHandle>,
    /// 资源 -> task_id，互斥判定的唯一依据。
    resource_owners: HashMap<ResourceKey, String>,
    /// 旧单任务 API 的句柄 id（兼容包装使用）。
    legacy_handle: Option<String>,
    /// P1-11：最近一次下载的结构化进度项 [{id,state,source,models_dir}]。
    download_items: Vec<Value>,
    /// P1-12：最近一次完成的完整结果（最近完成语义，非当前 active）。
    last_result: Option<Value>,
    /// P1-12：最近一次错误文案。
    last_error: String,
    /// 当前批次任务总数（入队累加；删除待跑/失败项时扣减；空闲后新入队重置）。
    batch_total: usize,
    /// 当前批次成功完成数（finish_active Done）。
    batch_done: usize,
    /// 当前批次失败任务 id（finish_active Failed 时加入；重试/删除失败项时按 id 移除）。
    /// 用 id 集合而非纯计数，避免上一批未处理的失败项污染新批次的进度统计。
    batch_failed_ids: HashSet<String>,
    /// 当前批次取消数（finish_active Canceled；视为未全部成功）。
    batch_canceled: usize,
}

impl QueueInner {
    /// 当前批次已排空（没有运行/待跑任务）时，为下一批新任务重置统计。
    /// 注意：`failed` 列表会保留上一批的失败项供用户重试/删除，不能作为是否仍有活动任务的判据，
    /// 否则失败后直接入队新批次会沿用旧的 `batch_failed`，新任务一入队就显示红色 Error。
    fn reset_batch_if_idle(&mut self) {
        if self.active.is_none() && self.pending.is_empty() {
            self.batch_total = 0;
            self.batch_done = 0;
            self.batch_failed_ids.clear();
            self.batch_canceled = 0;
        }
    }

    fn taskbar_progress(&self) -> TaskbarProgress {
        TaskbarProgress::from_counts(
            self.active.is_some(),
            !self.pending.is_empty(),
            self.batch_total,
            self.batch_done,
            self.batch_failed_ids.len(),
            self.batch_canceled,
        )
    }
}

impl BatchQueueController {
    pub fn new(history_file: PathBuf) -> Self {
        BatchQueueController {
            inner: Mutex::new(QueueInner {
                active: None,
                pending: VecDeque::new(),
                failed: Vec::new(),
                paused: false,
                system_busy: false,
                system_title: String::new(),
                last_completed: None,
                cancel_flag: false,
                system_tasks: Vec::new(),
                resource_owners: HashMap::new(),
                legacy_handle: None,
                download_items: Vec::new(),
                last_result: None,
                last_error: String::new(),
                batch_total: 0,
                batch_done: 0,
                batch_failed_ids: HashSet::new(),
                batch_canceled: 0,
            }),
            history: TaskHistoryStore::new(history_file),
            completion_seq: AtomicU64::new(0),
            next_id_seq: Mutex::new(0),
            events: Mutex::new(None),
            task_released: tokio::sync::Notify::new(),
        }
    }

    /// O5：等待任一系统任务释放（或超时）。`notify_waiters` 只在已有等待者时生效，
    /// 因此调用方须配合有上限的超时重试，既能在释放瞬间立刻唤醒，也不会丢唤醒。
    pub async fn wait_for_task_release(&self, max: std::time::Duration) {
        let _ = tokio::time::timeout(max, self.task_released.notified()).await;
    }

    /// 由 AppState::new 注入事件总线；系统任务变更时广播 additive 字段。
    pub fn bind_events(&self, bus: Arc<EventBus>) {
        let mut guard = self.events.lock().unwrap_or_else(|p| p.into_inner());
        *guard = Some(bus);
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, QueueInner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn history(&self) -> &TaskHistoryStore {
        &self.history
    }

    /// 公开可调用的 task_id 生成（供 task.rs 入队前预分配 id）。
    pub fn next_public_id(&self) -> String {
        self.next_task_id()
    }

    /// 生成单调唯一 task_id（微秒时间戳 + 序号）。
    fn next_task_id(&self) -> String {
        let base = Local::now().format("%Y%m%d_%H%M%S%f").to_string();
        if let Ok(mut seq) = self.next_id_seq.lock() {
            *seq += 1;
            format!("{}_{:03}", base, *seq)
        } else {
            base
        }
    }

    /// 入队一批任务，返回公开快照列表。
    pub fn enqueue(&self, tasks: Vec<Task>) -> AppResult<Vec<Value>> {
        let mut out = Vec::with_capacity(tasks.len());
        if tasks.is_empty() {
            return Ok(out);
        }
        let added = tasks.len();
        let mut guard = self.lock_inner();
        guard.reset_batch_if_idle();
        guard.batch_total = guard.batch_total.saturating_add(added);
        for mut task in tasks {
            if task.id.is_empty() {
                task.id = self.next_task_id();
            }
            out.push(public_task(&task, true, false));
            guard.pending.push_back(task);
        }
        Ok(out)
    }

    /// 追加单个任务，返回 id。
    pub fn enqueue_one(&self, kind: TaskKind, title: String, params: Value) -> AppResult<String> {
        let id = self.next_task_id();
        let task = Task::new(id.clone(), kind, title, params);
        let mut guard = self.lock_inner();
        guard.reset_batch_if_idle();
        guard.batch_total = guard.batch_total.saturating_add(1);
        guard.pending.push_back(task);
        Ok(id)
    }

    /// 取下一个待执行任务并置为 active；暂停或无 pending 时返回 None。
    pub fn begin_next(&self) -> Option<Task> {
        let mut guard = self.lock_inner();
        // Q1 二道防线：已有 active 时绝不覆盖（worker 单例守卫之外的兜底）。
        if guard.paused || guard.system_busy || guard.active.is_some() {
            return None;
        }
        let mut item = guard.pending.pop_front()?;
        item.status = TaskStatus::Running;
        item.started_at = Some(Local::now().to_rfc3339());
        item.progress_text = "正在启动...".to_string();
        guard.active = Some(item.clone());
        // 新渲染任务开始即清空上一轮结果/错误，避免失败收尾时旧结果被前端误用。
        guard.last_result = None;
        guard.last_error.clear();
        Some(item)
    }

    /// 完成当前任务：写历史、completion_seq += 1、清空 active。
    pub fn finish_active(
        &self,
        status: TaskStatus,
        result: Option<Value>,
        error: Option<String>,
    ) -> u64 {
        let mut history_entry: Option<Value> = None;
        {
            let mut guard = self.lock_inner();
            if let Some(mut item) = guard.active.take() {
                match status {
                    TaskStatus::Done => {
                        guard.batch_done = guard.batch_done.saturating_add(1);
                    }
                    TaskStatus::Failed => {
                        guard.batch_failed_ids.insert(item.id.clone());
                    }
                    TaskStatus::Canceled => {
                        guard.batch_canceled = guard.batch_canceled.saturating_add(1);
                    }
                    _ => {}
                }
                item.status = status.clone();
                item.error = error.clone();
                item.finished_at = Some(Local::now().to_rfc3339());
                if let Some(res) = result.as_ref().and_then(|v| v.as_object()) {
                    item.result_url = res
                        .get("url")
                        .or_else(|| res.get("result_url"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                }
                // P2-05：历史条目补 elapsed_text/output_path/orig_url/output_name/output_rel，
                // 供「历史 -> 超分」链路与耗时显示（脱敏由 public_task 处理）。
                let mut public = public_task(&item, true, false);
                if let (Value::Object(ref mut pm), Some(res)) = (&mut public, result.as_ref()) {
                    let elapsed = item.elapsed_sec.unwrap_or(0.0);
                    pm.insert("elapsed_text".to_string(), Value::String(format_elapsed(elapsed)));
                    for (key, src) in [
                        ("output_path", "output_path"),
                        ("orig_url", "orig_url"),
                        ("output_name", "output_name"),
                        ("output_rel", "output_rel"),
                    ] {
                        if let Some(v) = res.get(src) {
                            pm.entry(key.to_string()).or_insert_with(|| v.clone());
                        }
                    }
                    // output_path 缺省回落到 path（历史 -> 超分依赖此字段）。
                    if pm.get("output_path").is_none() {
                        if let Some(p) = res.get("path").or_else(|| res.get("output_path")) {
                            pm.insert("output_path".to_string(), p.clone());
                        }
                    }
                }
                // R6-01：last_completed 必须保留 result 回填的输出名/路径/URL 等字段，
                // 否则 SSE 完成瞬间前端只能拿到空快照，会短暂（或长期）出现空作品卡片。
                let mut last_completed = public.clone();
                if let Some(obj) = last_completed.as_object_mut() {
                    obj.remove("params");
                }
                history_entry = Some(public.clone());
                guard.last_completed = Some(last_completed);
                // P1-12：last_result = 最近一次完成的结果（含完整 result 字段）；last_error 记录失败。
                if status == TaskStatus::Done {
                    let mut res = result.clone().unwrap_or_else(|| json!({}));
                    if let Value::Object(ref mut m) = res {
                        m.entry("kind".to_string()).or_insert(Value::String(item.kind_str().to_string()));
                        m.entry("id".to_string()).or_insert(Value::String(item.id.clone()));
                        m.entry("title".to_string()).or_insert(Value::String(item.title.clone()));
                        m.entry("elapsed_text".to_string()).or_insert(Value::String(format_elapsed(item.elapsed_sec.unwrap_or(0.0))));
                        m.entry("task_id".to_string()).or_insert(Value::String(item.id.clone()));
                    }
                    guard.last_result = Some(res);
                    guard.last_error.clear();
                } else {
                    // 失败/取消不保留上一轮成功结果，前端也不会把旧产物写进当前分镜。
                    guard.last_result = None;
                    guard.last_error = error.clone().unwrap_or_default();
                    // 失败任务移到队尾（独立 failed 列表，不阻塞后续 pending），供重试/删除。
                    if status == TaskStatus::Failed {
                        let mut failed_task = item.clone();
                        failed_task.status = TaskStatus::Failed;
                        failed_task.error = error.clone();
                        failed_task.progress_text = "失败".to_string();
                        guard.failed.push(failed_task);
                        if guard.failed.len() > 100 {
                            let drop_n = guard.failed.len() - 100;
                            guard.failed.drain(0..drop_n);
                        }
                    }
                }
            }
        }
        // 历史落盘在队列锁外执行，避免磁盘 IO 阻塞 /api/task、/api/queue 轮询。
        if let Some(entry) = history_entry {
            self.history.prepend(entry);
        }
        // 原子自增：无论 above 是否命中，调用一次即代表一次完成事件。
        self.completion_seq.fetch_add(1, Ordering::SeqCst);
        self.completion_seq.load(Ordering::SeqCst)
    }

    /// 更新 active 进度文本。
    pub fn update_progress(&self, text: &str) {
        let mut guard = self.lock_inner();
        if let Some(active) = guard.active.as_mut() {
            active.progress_text = text.to_string();
        }
    }

    pub fn set_active_progress(&self, text: &str) {
        self.update_progress(text);
    }

    /// P1-12：记录当前 active 任务的耗时（秒）。
    pub fn set_active_elapsed(&self, secs: f64) {
        let mut guard = self.lock_inner();
        if let Some(active) = guard.active.as_mut() {
            active.elapsed_sec = Some(secs);
        }
    }

    /// 暂停/恢复队列。
    pub fn set_paused(&self, paused: bool) -> bool {
        let mut guard = self.lock_inner();
        guard.paused = paused;
        guard.paused
    }

    pub fn paused(&self) -> bool {
        self.lock_inner().paused
    }

    /// 删除 pending 项。
    pub fn remove_pending(&self, task_id: &str) -> Option<Value> {
        let mut guard = self.lock_inner();
        let pos = guard.pending.iter().position(|t| t.id == task_id)?;
        let task = guard.pending.remove(pos)?;
        guard.batch_total = guard.batch_total.saturating_sub(1);
        Some(public_task(&task, true, false))
    }

    /// 删除队尾失败项（历史记录保留，队列卡片移除）。
    pub fn remove_failed(&self, task_id: &str) -> Option<Value> {
        let mut guard = self.lock_inner();
        let pos = guard.failed.iter().position(|t| t.id == task_id)?;
        let task = guard.failed.remove(pos);
        // Only a failure belonging to the current batch shrink the current batch totals;
        // stale failures left over from an earlier batch leave the new batch untouched.
        if guard.batch_failed_ids.remove(&task.id) {
            guard.batch_total = guard.batch_total.saturating_sub(1);
        }
        Some(public_task(&task, true, false))
    }

    /// 重试失败任务：分配新 id、清空错误/计时并移到 pending 队尾，返回新的公开任务投影。
    pub fn retry_failed(&self, task_id: &str) -> Option<Value> {
        let mut guard = self.lock_inner();
        let pos = guard.failed.iter().position(|t| t.id == task_id)?;
        let mut task = guard.failed.remove(pos);
        // A stale failure from an earlier batch rejoins the current batch as a new task;
        // a current-batch failure was already counted in batch_total.
        if !guard.batch_failed_ids.remove(&task.id) {
            guard.batch_total = guard.batch_total.saturating_add(1);
        }
        task.id = self.next_task_id();
        task.status = TaskStatus::Pending;
        task.error = None;
        task.finished_at = None;
        task.started_at = None;
        task.elapsed_sec = None;
        task.result_url = None;
        task.progress_text = "等待中...".to_string();
        let public = public_task(&task, true, false);
        guard.pending.push_back(task);
        Some(public)
    }

    /// 重排 pending 项：direction = up | down | top | bottom。
    pub fn reorder_pending(&self, task_id: &str, direction: &str) -> bool {
        let mut guard = self.lock_inner();
        let pos = match guard.pending.iter().position(|t| t.id == task_id) {
            Some(p) => p,
            None => return false,
        };
        let len = guard.pending.len();
        let target = match direction.to_ascii_lowercase().as_str() {
            "up" => pos.saturating_sub(1),
            "down" => (pos + 1).min(len - 1),
            "top" => 0,
            "bottom" => len - 1,
            _ => return false,
        };
        if target != pos {
            if let Some(item) = guard.pending.remove(pos) {
                guard.pending.insert(target, item);
            }
        }
        true
    }

    /// 清空 pending（不影响 active）。
    pub fn clear_pending(&self) -> usize {
        let mut guard = self.lock_inner();
        let count = guard.pending.len();
        guard.pending.clear();
        guard.batch_total = guard.batch_total.saturating_sub(count);
        count
    }

    /// 轻量读取任务栏进度（后台定时器每 200ms 调用，不构造完整快照）。
    pub fn taskbar_progress(&self) -> TaskbarProgress {
        self.lock_inner().taskbar_progress()
    }

    /// 取消标志：终止当前 active/下载。
    pub fn set_cancel_flag(&self, flag: bool) {
        self.lock_inner().cancel_flag = flag;
    }

    pub fn cancel_flag(&self) -> bool {
        self.lock_inner().cancel_flag
    }

    pub fn has_active(&self) -> bool {
        self.lock_inner().active.is_some()
    }

    /// P1-06②：系统任务是否占用 worker（aggregate 语义：任一系统任务即 true）。
    /// 渲染门槛 task.rs:200 / queue.rs:begin_next 依赖此语义，零改动。
    pub fn is_system_busy(&self) -> bool {
        let guard = self.lock_inner();
        guard.system_busy || !guard.system_tasks.is_empty()
    }

    /// P1-06③：是否还有 pending 任务（供系统任务结束后判断是否需要唤醒）。
    pub fn has_pending(&self) -> bool {
        !self.lock_inner().pending.is_empty()
    }

    /// 内部：广播系统任务变更事件（不在持锁状态下调用）。
    fn broadcast_system_tasks(&self, tasks: Vec<Value>, env_changed: bool) {
        let bus = self
            .events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(bus) = bus {
            bus.broadcast(LogEvent {
                system_tasks: Some(Value::Array(tasks)),
                env_changed,
                queue_updated: true,
                queue: Some(self.snapshot()),
                ..Default::default()
            });
        }
    }

    /// 新 API（T04）：按资源维度获取系统任务锁。
    /// 冲突时返回精确到「占用者 + 资源名」的 BUSY 错误（I-2）。
    /// 渲染任务 active 时仍拒绝系统任务，保持 Q1 双向互斥。
    pub fn acquire_task(
        &self,
        title: &str,
        kind: SystemTaskKind,
        resources: &[ResourceKey],
    ) -> AppResult<SystemTaskHandle> {
        let handle = {
            let mut guard = self.lock_inner();
            if guard.active.is_some() {
                return Err(AppError::Engine(
                    "当前正在执行渲染任务，请等待完成后再试".to_string(),
                ));
            }
            for key in resources {
                if let Some(holder_id) = guard.resource_owners.get(key) {
                    let holder = guard
                        .system_tasks
                        .iter()
                        .find(|t| &t.id == holder_id)
                        .map(|t| t.title.clone())
                        .unwrap_or_else(|| holder_id.clone());
                    return Err(AppError::resource_conflict(title, holder, key.label()));
                }
            }
            let id = uuid::Uuid::new_v4().simple().to_string();
            let handle = SystemTaskHandle {
                id: id.clone(),
                title: title.to_string(),
                kind,
                resources: resources.to_vec(),
                started_at: Local::now().to_rfc3339(),
                progress_text: String::new(),
                cancel_token: Arc::new(AtomicBool::new(false)),
            };
            for key in resources {
                guard.resource_owners.insert(*key, id.clone());
            }
            guard.system_tasks.push(handle.clone());
            guard.system_busy = true;
            if guard.system_tasks.len() == 1 {
                guard.system_title = title.to_string();
            }
            // 系统任务并行期间不触碰全局 cancel_flag：它只属于渲染任务。
            handle
        };
        self.broadcast_system_tasks(self.system_tasks_public(), false);
        Ok(handle)
    }

    /// 新 API（T04）：按 id 释放系统任务，只清掉该任务持有的资源。
    fn release_inner(&self, id: &str) -> bool {
        let env_changed = {
            let mut guard = self.lock_inner();
            let Some(pos) = guard.system_tasks.iter().position(|t| t.id == id) else {
                return false;
            };
            let task = guard.system_tasks.remove(pos);
            guard.resource_owners.retain(|_, owner| owner != id);
            if guard.legacy_handle.as_deref() == Some(id) {
                guard.legacy_handle = None;
            }
            guard.system_busy = !guard.system_tasks.is_empty();
            guard.system_title = guard
                .system_tasks
                .first()
                .map(|t| t.title.clone())
                .unwrap_or_default();
            task.kind.changes_environment()
        };
        self.task_released.notify_waiters();
        self.broadcast_system_tasks(self.system_tasks_public(), env_changed);
        true
    }

    /// 新 API（T04）：按 id 释放（支持多任务各自释放）。
    pub fn release_task(&self, id: &str) {
        self.release_inner(id);
    }

    /// 新 API（T04/Q7）：只取消指定 id 的系统任务，其它任务 token 不受影响。
    pub fn cancel_task(&self, id: &str) -> bool {
        let hit = {
            let guard = self.lock_inner();
            match guard.system_tasks.iter().find(|t| t.id == id) {
                Some(t) => {
                    t.cancel_token.store(true, Ordering::SeqCst);
                    true
                }
                None => false,
            }
        };
        if hit {
            self.broadcast_system_tasks(self.system_tasks_public(), false);
        }
        hit
    }

    pub fn is_task_cancelled(&self, id: &str) -> bool {
        self.lock_inner()
            .system_tasks
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.cancel_token.load(Ordering::SeqCst))
            .unwrap_or(false)
    }

    /// 更新指定系统任务的进度文本（供长任务 occupier 调用）。
    pub fn update_task_progress(&self, id: &str, text: &str) {
        let mut guard = self.lock_inner();
        if let Some(t) = guard.system_tasks.iter_mut().find(|t| t.id == id) {
            t.progress_text = text.to_string();
        }
    }

    /// 系统任务公开投影（additive 字段；旧 UI 只读 system_busy/title 不受影响）。
    pub fn system_tasks_public(&self) -> Vec<Value> {
        self.lock_inner()
            .system_tasks
            .iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "title": t.title,
                    "kind": t.kind.as_str(),
                    "type": t.kind.as_str(),
                    "resources": t.resources.iter().map(|r| r.label()).collect::<Vec<_>>(),
                    "progress_text": t.progress_text,
                    "started_at": t.started_at,
                    "cancelled": t.cancel_token.load(Ordering::SeqCst),
                })
            })
            .collect()
    }

    /// 兼容包装：旧 API 语义等同「全资源互斥」（旧单任务假设，零回归）。
    pub fn acquire_system_task(&self, title: &str) -> AppResult<()> {
        let handle = self.acquire_task(
            title,
            SystemTaskKind::Download,
            &[ResourceKey::Models, ResourceKey::Bin, ResourceKey::Gpu],
        )?;
        self.lock_inner().legacy_handle = Some(handle.id);
        Ok(())
    }

    /// 兼容包装：释放 legacy 句柄；无 legacy 句柄时释放全部（兜住旧调用点遗漏）。
    pub fn release_system_task(&self) {
        let legacy = self.lock_inner().legacy_handle.take();
        match legacy {
            Some(id) => {
                self.release_inner(&id);
            }
            None => {
                let ids: Vec<String> = self
                    .lock_inner()
                    .system_tasks
                    .iter()
                    .map(|t| t.id.clone())
                    .collect();
                for id in ids {
                    self.release_inner(&id);
                }
            }
        }
        self.set_cancel_flag(false);
    }

    /// P1-11：设置最近一次下载的结构化进度项。
    pub fn set_download_items(&self, items: Vec<Value>) {
        self.lock_inner().download_items = items;
    }

    /// P1-12：最近一次完成的完整结果（最近完成语义）。
    pub fn last_result(&self) -> Option<Value> {
        self.lock_inner().last_result.clone()
    }

    pub fn active_public(&self) -> Option<Value> {
        self.lock_inner()
            .active
            .as_ref()
            .map(|t| public_task(t, true, false))
    }

    /// 队列快照（与 /api/queue 同构，含 completion_seq）。
    pub fn snapshot(&self) -> Value {
        let (paused, system_busy, system_title, active, pending, failed, last_completed, system_tasks, taskbar) = {
            let g = self.lock_inner();
            (
                g.paused,
                g.system_busy || !g.system_tasks.is_empty(),
                g.system_title.clone(),
                g.active.as_ref().map(|t| public_task(t, true, false)),
                g.pending
                    .iter()
                    .map(|t| public_task(t, true, false))
                    .collect::<Vec<_>>(),
                g.failed
                    .iter()
                    .map(|t| public_task(t, true, false))
                    .collect::<Vec<_>>(),
                g.last_completed.clone(),
                g.system_tasks
                    .iter()
                    .map(|t| {
                        json!({
                            "id": t.id,
                            "title": t.title,
                            "kind": t.kind.as_str(),
                            "type": t.kind.as_str(),
                            "progress_text": t.progress_text,
                            "cancelled": t.cancel_token.load(Ordering::SeqCst),
                        })
                    })
                    .collect::<Vec<_>>(),
                g.taskbar_progress(),
            )
        };
        let pending_count = pending.len();
        let failed_count = failed.len();
        let system_task_count = system_tasks.len();
        let seq = self.completion_seq.load(Ordering::SeqCst);
        // 历史锁在队列锁释放后获取，避免嵌套持锁。
        let history_count = self.history.count();
        serde_json::json!({
            "paused": paused,
            "system_busy": system_busy,
            "system_title": system_title,
            "active": active,
            "pending": pending,
            "failed": failed,
            "pending_count": pending_count,
            "failed_count": failed_count,
            "total_queued": (if active.is_some() { 1 } else { 0 }) + pending_count,
            "history_count": history_count,
            "completion_seq": seq,
            "last_completed": last_completed,
            "system_tasks": system_tasks,
            "system_task_count": system_task_count,
            // 任务栏进度条状态（additive）：hidden|normal|paused|error + percent/completed/total。
            "taskbar_progress": taskbar.to_json(),
        })
    }

    pub fn completion_seq(&self) -> u64 {
        self.completion_seq.load(Ordering::SeqCst)
    }

    /// /api/task 状态聚合（前端兜底轮询）。
    /// I-3：单系统任务返回真实 kind（保 models.rs:913 的 "download" 断言），
    /// 多任务返回 "system" 并通过 `system_tasks[]` 给出逐项真实类型。
    pub fn task_state(&self) -> Value {
        let system_tasks = self.system_tasks_public();
        let system_task_count = system_tasks.len();
        let (running, task_type, title, progress, last_result, download_items, last_error, elapsed_sec) = {
            let g = self.lock_inner();
            let task_type = if let Some(t) = g.active.as_ref() {
                t.kind_str().to_string()
            } else if g.system_tasks.len() == 1 {
                g.system_tasks[0].kind.as_str().to_string()
            } else if g.system_tasks.len() > 1 {
                "system".to_string()
            } else {
                String::new()
            };
            (
                g.active.is_some() || g.system_busy || !g.system_tasks.is_empty(),
                task_type,
                g.active
                    .as_ref()
                    .map(|t| t.title.clone())
                    .unwrap_or_else(|| g.system_title.clone()),
                g.active
                    .as_ref()
                    .map(|t| t.progress_text.clone())
                    .unwrap_or_else(|| {
                        g.system_tasks
                            .first()
                            .map(|t| t.progress_text.clone())
                            .unwrap_or_default()
                    }),
                // P1-12：last_result = 最近完成结果，active 为空时用 active 兜底（兼容旧前端）。
                g.last_result.clone().or_else(|| g.active.as_ref().map(|t| public_task(t, true, false))),
                g.download_items.clone(),
                g.last_error.clone(),
                g.active.as_ref().and_then(|t| t.elapsed_sec).unwrap_or(0.0),
            )
        };
        let queue = self.snapshot();
        serde_json::json!({
            "running": running,
            "task_type": task_type,
            "title": title,
            "progress_text": progress,
            "last_result": last_result,
            "last_error": last_error,
            "elapsed_sec": elapsed_sec,
            "elapsed_text": format_elapsed(elapsed_sec),
            "download_items": download_items,
            "system_tasks": system_tasks,
            "system_task_count": system_task_count,
            // 完成瞬间的 env_changed=true 通过 tela://event 事件推送（Q5）；轮询字段恒 false。
            "env_changed": false,
            "queue": queue,
        })
    }
}

impl Task {
    fn kind_str(&self) -> &'static str {
        match self.kind {
            TaskKind::Image => "image",
            TaskKind::Video => "video",
            TaskKind::Swap => "swap",
            TaskKind::Upscale => "upscale",
            TaskKind::Download => "download",
            TaskKind::System => "system",
        }
    }
}

/// 秒数 -> 中文友好耗时文本（如 "2分3秒"）。
pub fn format_elapsed(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s < 60 {
        format!("{}秒", s)
    } else if s < 3600 {
        format!("{}分{}秒", s / 60, s % 60)
    } else {
        format!("{}小时{}分", s / 3600, (s % 3600) / 60)
    }
}

/// seed 展开（等价 task_queue.py::expand_batch_seeds）。
/// random: 多任务返回 [-1,...] 交由运行时解析；increment: 连续；same: 同一随机种子。
pub fn expand_batch_seeds(base_seed: i64, count: i32, seed_mode: &str) -> Vec<i64> {
    use rand::Rng;
    let n = count.clamp(1, 10) as usize;
    let seed = base_seed;
    if n == 1 {
        return vec![seed];
    }
    let mode = seed_mode.trim().to_ascii_lowercase();
    match mode.as_str() {
        "same" => {
            let shared = if seed >= 0 {
                seed
            } else {
                rand::thread_rng().gen_range(1..2_000_000_000i64)
            };
            vec![shared; n]
        }
        "increment" => {
            let start = if seed >= 0 {
                seed
            } else {
                rand::thread_rng().gen_range(1..2_000_000_000i64)
            };
            (0..n as i64).map(|i| start + i).collect()
        }
        _ => vec![-1; n],
    }
}

/// 运行时 seed 解析：-1 -> OS CSPRNG 31 位；>=0 原样保留（等价 _resolve_runtime_seed）。
pub fn resolve_runtime_seed(seed: i64, avoid: &HashSet<i64>) -> i64 {
    use rand::Rng;
    if seed >= 0 {
        return seed;
    }
    for _ in 0..16 {
        let cand: i64 = rand::thread_rng().gen_range(1..2_147_483_647i64);
        if !avoid.contains(&cand) {
            return cand;
        }
    }
    rand::thread_rng().gen_range(1..2_147_483_647i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_seq_monotonic() {
        let dir = std::env::temp_dir().join(format!("tela_q_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let q = BatchQueueController::new(dir.join("history.json"));
        let a = q.finish_active(TaskStatus::Done, None, None);
        let b = q.finish_active(TaskStatus::Done, None, None);
        let c = q.finish_active(TaskStatus::Done, None, None);
        assert!(
            a < b && b < c,
            "completion_seq 必须严格单调: {} {} {}",
            a,
            b,
            c
        );
        assert_eq!(q.snapshot()["completion_seq"], c as u64);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_busy_blocks_then_release_allows_begin_next() {
        // P1-06：系统任务忙时 begin_next 返回 None，release 后可取到 pending。
        let dir = std::env::temp_dir().join(format!("tela_q_wake_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let q = BatchQueueController::new(dir.join("h.json"));
        q.enqueue_one(TaskKind::Image, "待唤醒任务".into(), json!({})).unwrap();
        q.acquire_system_task("下载").unwrap();
        assert!(q.is_system_busy());
        assert!(q.begin_next().is_none(), "system_busy 期间不得取走渲染任务");
        q.release_system_task();
        assert!(!q.is_system_busy());
        assert!(q.has_pending());
        assert!(q.begin_next().is_some(), "release 后 pending 任务可被取走");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_task_moves_to_tail_without_blocking_pending() {
        let dir = std::env::temp_dir().join(format!("tela_q_failed_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let q = BatchQueueController::new(dir.join("history.json"));
        let id1 = q.next_public_id();
        let id2 = q.next_public_id();
        q.enqueue(vec![
            Task::new(id1.clone(), TaskKind::Video, "fail-first".into(), json!({"prompt": "a"})),
            Task::new(id2.clone(), TaskKind::Video, "next-ok".into(), json!({"prompt": "b"})),
        ])
        .unwrap();
        let first = q.begin_next().expect("first task should start");
        assert_eq!(first.id, id1);
        // 任务失败：active 清空、失败项进队尾 failed、pending 不被阻塞。
        q.finish_active(TaskStatus::Failed, None, Some("tela 引擎退出码: 1".into()));
        let snap = q.snapshot();
        assert!(snap["active"].is_null(), "failed task must not stay active");
        assert_eq!(snap["pending_count"], 1);
        assert_eq!(snap["failed_count"], 1);
        let failed = snap["failed"].as_array().expect("snapshot.failed must be array");
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0]["id"], id1);
        assert_eq!(failed[0]["status"], "failed");
        assert!(failed[0]["error"].as_str().unwrap_or("").contains("退出码: 1"));
        let second = q.begin_next().expect("subsequent pending task must not be blocked by failed task");
        assert_eq!(second.id, id2);
        assert_eq!(q.snapshot()["failed_count"], 1, "starting next task keeps failed item at tail");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_failed_appends_to_pending_tail_with_new_id() {
        let dir = std::env::temp_dir().join(format!("tela_q_retry_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let q = BatchQueueController::new(dir.join("history.json"));
        let id1 = q.next_public_id();
        let id2 = q.next_public_id();
        q.enqueue(vec![
            Task::new(id1.clone(), TaskKind::Image, "failed".into(), json!({"prompt": "a"})),
            Task::new(id2.clone(), TaskKind::Image, "waiting".into(), json!({"prompt": "b"})),
        ])
        .unwrap();
        let _ = q.begin_next().unwrap();
        q.finish_active(TaskStatus::Failed, None, Some("boom".into()));
        let retried = q.retry_failed(&id1).expect("retry must find failed item");
        assert_ne!(retried["id"], id1, "retry must allocate a fresh id to avoid duplicate history ids");
        assert_eq!(retried["status"], "pending");
        assert!(retried["error"].is_null());
        let snap = q.snapshot();
        assert_eq!(snap["failed_count"], 0);
        let pending = snap["pending"].as_array().unwrap();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0]["id"], id2, "existing pending stays ahead");
        assert_eq!(pending[1]["id"], retried["id"], "retried item goes to pending tail");
        assert!(q.retry_failed(&id1).is_none(), "already retried id must not be found again");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_failed_removes_only_tail_item() {
        let dir = std::env::temp_dir().join(format!("tela_q_remove_failed_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let q = BatchQueueController::new(dir.join("history.json"));
        let id1 = q.next_public_id();
        q.enqueue(vec![Task::new(id1.clone(), TaskKind::Video, "failed".into(), json!({}))])
            .unwrap();
        let _ = q.begin_next().unwrap();
        q.finish_active(TaskStatus::Failed, None, Some("err".into()));
        assert!(q.remove_failed(&id1).is_some());
        let snap = q.snapshot();
        assert_eq!(snap["failed_count"], 0);
        assert_eq!(snap["failed"].as_array().unwrap().len(), 0);
        assert!(q.remove_failed(&id1).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_strips_private_and_paths() {
        let raw = serde_json::json!({
            "id": "x", "_pump_continuing": true,
            "params": {"prompt": "hi", "input_path": "C:/secret.png"},
            "result_url": "/outputs/x.png"
        });
        let clean = sanitize_value(&raw, true, true);
        assert!(clean.get("_pump_continuing").is_none());
        assert!(clean["params"].get("input_path").is_none());
        assert_eq!(clean["params"]["prompt"], "hi");
    }

    #[test]
    fn public_task_promotes_queue_display_fields() {
        let task = Task::new(
            "t1".to_string(),
            TaskKind::Video,
            "标题".to_string(),
            serde_json::json!({"out_name": "C13-1", "seed": 42, "prompt": "提示词"}),
        );
        let visible = public_task(&task, true, false);
        assert_eq!(visible["out_name"], "C13-1");
        assert_eq!(visible["seed"], 42);
        assert_eq!(visible["prompt"], "提示词");
        assert_eq!(visible["params"]["out_name"], "C13-1", "params 必须保持原样");
        let no_params = public_task(&task, false, false);
        assert!(no_params.get("out_name").is_none());
        let sanitized = public_task(&task, true, true);
        assert!(sanitized.get("out_name").is_none(), "脱敏视图不提升展示字段");
    }

    #[test]
    fn seed_modes() {
        assert_eq!(expand_batch_seeds(-1, 1, "random"), vec![-1]);
        assert_eq!(expand_batch_seeds(5, 3, "increment"), vec![5, 6, 7]);
        let same = expand_batch_seeds(-1, 3, "same");
        assert_eq!(same.len(), 3);
        assert_eq!(same[0], same[1]);
        assert!(resolve_runtime_seed(-1, &HashSet::new()) > 0);
    }

    #[test]
    fn resource_matrix_download_parallel_env_and_conflicts() {
        let dir = std::env::temp_dir().join(format!("tela_q_matrix_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let q = BatchQueueController::new(dir.join("h.json"));

        // A∥B：写 models/ 与写 bin/ 无交集，必须并行（用户核心诉求）。
        let a = q
            .acquire_task("下载模型", SystemTaskKind::Download, &[ResourceKey::Models])
            .expect("A 应获取 Models");
        let b = q
            .acquire_task("修复 FFmpeg", SystemTaskKind::Ffmpeg, &[ResourceKey::Bin])
            .expect("B 与 A 并行");
        assert!(q.is_system_busy(), "aggregate 语义保持");
        assert_eq!(q.system_tasks_public().len(), 2);
        assert_eq!(q.task_state()["task_type"].as_str(), Some("system"));

        // B∥C：同写 bin/ 必须拒绝，且文案精确到占用者与资源名。
        let conflict = q
            .acquire_task("修复 cuBLAS", SystemTaskKind::Cublas, &[ResourceKey::Bin])
            .expect_err("C 与 B 必须互斥");
        let detail = conflict.detail();
        assert!(detail.contains("修复 FFmpeg"), "需指出占用者: {}", detail);
        assert!(detail.contains("bin/"), "需指出资源: {}", detail);

        // A∥E：同写 models/ 必须拒绝。
        let conflict2 = q
            .acquire_task(
                "量化模型",
                SystemTaskKind::Quantize,
                &[ResourceKey::Models, ResourceKey::Gpu],
            )
            .expect_err("E 与 A 必须互斥");
        assert!(conflict2.detail().contains("下载模型"));

        // 单任务时 /api/task 返回真实 kind（保 models.rs:913 断言）。
        q.release_task(&b.id);
        assert_eq!(q.task_state()["task_type"].as_str(), Some("download"));
        q.release_task(&a.id);
        assert!(!q.is_system_busy());
        assert_eq!(q.task_state()["task_type"].as_str(), Some(""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn b02_last_result_matches_completed_task_and_clears_on_failure() {
        let dir = std::env::temp_dir().join(format!(
            "tela_q_b02_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = fs::create_dir_all(&dir);
        let q = BatchQueueController::new(dir.join("history.json"));
        let id1 = q.next_public_id();
        q.enqueue(vec![Task::new(id1.clone(), TaskKind::Video, "ok".into(), json!({}))]).unwrap();
        let _ = q.begin_next().unwrap();
        q.finish_active(TaskStatus::Done, Some(json!({"url": "/outputs/a.mp4", "name": "a.mp4"})), None);
        let st1 = q.task_state();
        assert_eq!(st1["last_result"]["kind"], "video");
        assert_eq!(st1["last_result"]["task_id"], id1, "Done 结果必须带 task_id 归属");
        assert!(st1["last_result"]["elapsed_text"].as_str().is_some());

        let id2 = q.next_public_id();
        q.enqueue(vec![Task::new(id2.clone(), TaskKind::Video, "fail".into(), json!({}))]).unwrap();
        let _ = q.begin_next().unwrap();
        let st_running = q.task_state();
        assert_eq!(st_running["running"], true);
        // 新任务开始时旧 last_result 已清除；task_state 兼容兜底返回的是当前 active 任务本身。
        assert_eq!(st_running["last_result"]["id"], id2, "不得返回上一轮已完成结果");
        assert_ne!(st_running["last_result"]["status"], "done");
        q.finish_active(TaskStatus::Failed, None, Some("boom".into()));
        let st2 = q.task_state();
        assert!(st2["last_result"].is_null(), "失败后不得保留旧成功结果");
        assert_eq!(st2["last_error"], "boom");
    }

    #[test]
    fn r6_01_last_completed_keeps_output_fields_without_params() {
        let dir = std::env::temp_dir().join(format!(
            "tela_q_r601_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = fs::create_dir_all(&dir);
        let q = BatchQueueController::new(dir.join("history.json"));
        let id = q.next_public_id();
        let params = json!({"out_name": "final.mp4", "out_dir": "D:/ext", "prompt": "x"});
        q.enqueue(vec![Task::new(id.clone(), TaskKind::Video, "done".into(), params)]).unwrap();
        let _ = q.begin_next().unwrap();
        let result = json!({
            "ok": true,
            "kind": "video",
            "name": "final.mp4",
            "path": "D:/ext/final.mp4",
            "url": "tela-output://external/final.mp4",
            "output_name": "final.mp4",
            "output_rel": "",
            "output_path": "D:/ext/final.mp4",
            "orig_url": "tela-output://external/final.mp4",
        });
        q.finish_active(TaskStatus::Done, Some(result), None);
        let snap = q.snapshot();
        let comp = &snap["last_completed"];
        assert_eq!(comp["status"], "done");
        assert_eq!(comp["kind"], "video");
        assert_eq!(comp["output_name"], "final.mp4");
        assert_eq!(comp["output_path"], "D:/ext/final.mp4");
        assert_eq!(comp["orig_url"], "tela-output://external/final.mp4");
        assert!(comp.get("params").is_none(), "last_completed 仍不应携带大体积 params");
        assert_eq!(comp["result_url"], "tela-output://external/final.mp4");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn b18_history_filters_before_limit() {
        let dir = std::env::temp_dir().join(format!(
            "tela_q_b18_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = fs::create_dir_all(&dir);
        let store = TaskHistoryStore::new(dir.join("history.json"));
        // 最新 5 条 done，更早 2 条 failed：limit=2 + status=failed 必须命中更早的失败项。
        for i in 0..2 {
            store.prepend(json!({"id": format!("old_failed_{}", i), "kind": "video", "status": "failed"}));
        }
        for i in 0..5 {
            store.prepend(json!({"id": format!("new_done_{}", i), "kind": "video", "status": "done"}));
        }
        let failed = store.list_filtered(Some("video"), Some("failed"), 2);
        assert_eq!(failed.len(), 2, "先过滤后截断不得返回空");
        assert!(failed.iter().all(|it| it["status"] == "failed"));
        let image_failed = store.list_filtered(Some("image"), Some("failed"), 10);
        assert!(image_failed.is_empty(), "kind 过滤同样生效");
        drop(store);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn per_task_cancel_does_not_touch_other_task() {
        let dir = std::env::temp_dir().join(format!("tela_q_cancel_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let q = BatchQueueController::new(dir.join("h.json"));
        let a = q
            .acquire_task("下载模型", SystemTaskKind::Download, &[ResourceKey::Models])
            .expect("A");
        let b = q
            .acquire_task("修复 FFmpeg", SystemTaskKind::Ffmpeg, &[ResourceKey::Bin])
            .expect("B");
        assert!(q.cancel_task(&a.id), "取消应命中存在的任务");
        assert!(q.is_task_cancelled(&a.id));
        assert!(!q.is_task_cancelled(&b.id), "不得误停 B");
        assert!(!q.cancel_task("not-exist"), "不存在任务返回 false");
        q.release_task(&a.id);
        q.release_task(&b.id);
        let _ = fs::remove_dir_all(&dir);
    }

    fn mk_queue(tag: &str) -> (BatchQueueController, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "tela_q_taskbar_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = fs::create_dir_all(&dir);
        (BatchQueueController::new(dir.join("h.json")), dir)
    }

    fn mk_tasks(n: usize) -> Vec<Task> {
        (0..n)
            .map(|i| Task::new(format!("t{i}"), TaskKind::Video, format!("任务{i}"), json!({})))
            .collect()
    }

    #[test]
    fn taskbar_progress_yellow_percent_green_complete_and_new_batch_reset() {
        let (q, dir) = mk_queue("flow");
        // 初始空闲：隐藏。
        let p0 = q.taskbar_progress();
        assert_eq!(p0.status, TaskbarProgressStatus::Hidden);
        assert_eq!(p0.percent, None);
        assert_eq!(q.snapshot()["taskbar_progress"]["status"], "hidden");

        q.enqueue(mk_tasks(4)).unwrap();
        let p1 = q.taskbar_progress();
        assert_eq!(p1.status, TaskbarProgressStatus::Paused, "入队待跑应为进行中（Paused/黄色）");
        assert_eq!(p1.percent, Some(0));
        assert_eq!((p1.completed, p1.total), (0, 4));

        for i in 1usize..=4 {
            assert!(q.begin_next().is_some());
            let running = q.taskbar_progress();
            let same: u64 = if i == 4 { 75 } else { ((i - 1) as u64 * 100) / 4 };
            assert_eq!(running.status, TaskbarProgressStatus::Paused, "第 {i} 个执行中应为进行中（Paused/黄色）");
            assert_eq!(running.percent, Some(same), "第 {i} 个执行中按已完成/总数显示");
            q.finish_active(TaskStatus::Done, None, None);
            let snap = q.snapshot();
            if i < 4 {
                let after = q.taskbar_progress();
                assert_eq!(after.status, TaskbarProgressStatus::Paused);
                assert_eq!(after.percent, Some((i as u64 * 100) / 4));
                assert_eq!(after.completed, i);
                assert_eq!(after.total, 4);
                assert_eq!(snap["taskbar_progress"]["status"], "paused");
                assert_eq!(snap["taskbar_progress"]["percent"], (i as u64 * 100) / 4);
            } else {
                let done = q.taskbar_progress();
                assert_eq!(done.status, TaskbarProgressStatus::Normal, "本批全部成功应为完成态 Normal");
                assert_eq!(done.percent, Some(100));
                assert_eq!((done.completed, done.total), (4, 4));
                assert_eq!(snap["taskbar_progress"]["status"], "normal");
                assert_eq!(snap["taskbar_progress"]["percent"], 100);
            }
        }

        // 上一批完成后新入队：重置为新批次，进行中 0%。
        q.enqueue(mk_tasks(2)).unwrap();
        let p2 = q.taskbar_progress();
        assert_eq!(p2.status, TaskbarProgressStatus::Paused);
        assert_eq!(p2.percent, Some(0));
        assert_eq!((p2.completed, p2.total), (0, 2));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn taskbar_progress_error_retry_remove_and_cancel() {
        let (q, dir) = mk_queue("err");
        q.enqueue(mk_tasks(3)).unwrap();
        assert!(q.begin_next().is_some());
        q.finish_active(TaskStatus::Failed, None, Some("boom".into()));
        let err = q.taskbar_progress();
        assert_eq!(err.status, TaskbarProgressStatus::Error, "有失败任务应为红色");
        assert_eq!(err.percent, Some(100));
        assert_eq!(q.snapshot()["taskbar_progress"]["status"], "error");

        // 重试失败项：错误解除，回到进行中按完成占比显示（0/3）。
        let failed_id = q.snapshot()["failed"][0]["id"].as_str().unwrap().to_string();
        assert!(q.retry_failed(&failed_id).is_some());
        let retried = q.taskbar_progress();
        assert_eq!(retried.status, TaskbarProgressStatus::Paused);
        assert_eq!(retried.percent, Some(0));
        assert_eq!((retried.completed, retried.total), (0, 3));

        // 完成全部 3 个：完成态 Normal 100%。
        for _ in 0..3 {
            assert!(q.begin_next().is_some());
            q.finish_active(TaskStatus::Done, None, None);
        }
        assert_eq!(q.taskbar_progress().status, TaskbarProgressStatus::Normal);
        assert_eq!(q.taskbar_progress().percent, Some(100));
        let _ = fs::remove_dir_all(&dir);

        // 失败后删除失败项：剩余已完成任务视为全部完成（Normal 完成态）；
        // 若本批只有失败项，删除后队列为空则隐藏。
        let (q2, dir2) = mk_queue("remove_failed");
        q2.enqueue(mk_tasks(2)).unwrap();
        assert!(q2.begin_next().is_some());
        q2.finish_active(TaskStatus::Done, None, None);
        assert_eq!(q2.taskbar_progress().percent, Some(50));
        assert!(q2.begin_next().is_some());
        q2.finish_active(TaskStatus::Failed, None, Some("err".into()));
        assert_eq!(q2.taskbar_progress().status, TaskbarProgressStatus::Error);
        let failed_id2 = q2.snapshot()["failed"][0]["id"].as_str().unwrap().to_string();
        assert!(q2.remove_failed(&failed_id2).is_some());
        let after_del = q2.taskbar_progress();
        assert_eq!(after_del.status, TaskbarProgressStatus::Normal);
        assert_eq!(after_del.percent, Some(100));
        assert_eq!((after_del.completed, after_del.total), (1, 1));
        let _ = fs::remove_dir_all(&dir2);

        let (q3, dir3) = mk_queue("only_failed");
        q3.enqueue(mk_tasks(1)).unwrap();
        assert!(q3.begin_next().is_some());
        q3.finish_active(TaskStatus::Failed, None, Some("err".into()));
        let failed_id3 = q3.snapshot()["failed"][0]["id"].as_str().unwrap().to_string();
        assert!(q3.remove_failed(&failed_id3).is_some());
        assert_eq!(q3.taskbar_progress().status, TaskbarProgressStatus::Hidden, "清空失败项后无任务应隐藏");
        let _ = fs::remove_dir_all(&dir3);

        // 取消当前任务：视为未全部成功（红色），新一批入队后重置。
        let (q4, dir4) = mk_queue("cancel");
        q4.enqueue(mk_tasks(1)).unwrap();
        assert!(q4.begin_next().is_some());
        q4.finish_active(TaskStatus::Canceled, None, Some("取消".into()));
        assert_eq!(q4.taskbar_progress().status, TaskbarProgressStatus::Error);
        q4.enqueue(mk_tasks(1)).unwrap();
        let new_batch = q4.taskbar_progress();
        assert_eq!(new_batch.status, TaskbarProgressStatus::Paused);
        assert_eq!(new_batch.percent, Some(0));
        assert_eq!(new_batch.total, 1);
        let _ = fs::remove_dir_all(&dir4);
    }

    #[test]
    fn taskbar_progress_new_batch_ignores_stale_failed_item() {
        let (q, dir) = mk_queue("new_batch_after_fail");
        q.enqueue(mk_tasks(2)).unwrap();
        assert!(q.begin_next().is_some());
        q.finish_active(TaskStatus::Done, None, None);
        assert!(q.begin_next().is_some());
        q.finish_active(TaskStatus::Failed, None, Some("boom".into()));
        assert_eq!(q.taskbar_progress().status, TaskbarProgressStatus::Error);
        let stale_id = q.snapshot()["failed"][0]["id"].as_str().unwrap().to_string();

        // 不处理旧失败项直接入队新一批：进度统计必须重置，不能被上一批失败污染。
        q.enqueue(mk_tasks(3)).unwrap();
        let p = q.taskbar_progress();
        assert_eq!(p.status, TaskbarProgressStatus::Paused, "新一批应重置为进行中，不沿用上批 Error");
        assert_eq!((p.completed, p.total, p.percent), (0, 3, Some(0)));
        assert_eq!(q.snapshot()["failed"].as_array().unwrap().len(), 1, "旧失败项保留供重试/删除");

        for _ in 0..3 {
            assert!(q.begin_next().is_some());
            q.finish_active(TaskStatus::Done, None, None);
        }
        assert_eq!(q.taskbar_progress().status, TaskbarProgressStatus::Normal);
        assert_eq!(q.taskbar_progress().percent, Some(100));

        // 新批次完成后删除陈旧失败项：当前批次统计不受影响。
        assert!(q.remove_failed(&stale_id).is_some());
        let after = q.taskbar_progress();
        assert_eq!(after.status, TaskbarProgressStatus::Normal);
        assert_eq!((after.completed, after.total), (3, 3));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn taskbar_progress_retry_stale_failed_joins_current_batch() {
        let (q, dir) = mk_queue("retry_stale");
        q.enqueue(mk_tasks(1)).unwrap();
        assert!(q.begin_next().is_some());
        q.finish_active(TaskStatus::Failed, None, Some("boom".into()));
        let stale_id = q.snapshot()["failed"][0]["id"].as_str().unwrap().to_string();

        q.enqueue(mk_tasks(1)).unwrap();
        assert_eq!((q.taskbar_progress().completed, q.taskbar_progress().total), (0, 1));
        assert!(q.retry_failed(&stale_id).is_some());
        let p = q.taskbar_progress();
        assert_eq!(p.status, TaskbarProgressStatus::Paused);
        assert_eq!((p.completed, p.total, p.percent), (0, 2, Some(0)), "陈旧失败重试后并入当前批次计数");
        for _ in 0..2 {
            assert!(q.begin_next().is_some());
            q.finish_active(TaskStatus::Done, None, None);
        }
        let done = q.taskbar_progress();
        assert_eq!(done.status, TaskbarProgressStatus::Normal);
        assert_eq!((done.completed, done.total), (2, 2));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn taskbar_progress_tracks_removed_and_cleared_pending_tasks() {
        let (q, dir) = mk_queue("shrink");
        q.enqueue(mk_tasks(4)).unwrap();
        assert!(q.begin_next().is_some());
        q.finish_active(TaskStatus::Done, None, None);
        let paused = q.taskbar_progress();
        assert_eq!(paused.status, TaskbarProgressStatus::Paused);
        assert_eq!(paused.percent, Some(25), "1/4=25%");

        // 暂停不影响进行中的进度显示。
        q.set_paused(true);
        assert_eq!(q.taskbar_progress().status, TaskbarProgressStatus::Paused);
        assert_eq!(q.taskbar_progress().percent, Some(25));

        // 删除 1 个待跑任务后总任务数变为 3，已完成占比 1/3=33%。
        let pending_id = q.snapshot()["pending"][0]["id"].as_str().unwrap().to_string();
        assert!(q.remove_pending(&pending_id).is_some());
        assert_eq!(q.taskbar_progress().percent, Some(33));

        // 清空剩余待跑任务：本批只剩 1 个已完成任务 → Normal 完成态 100%。
        assert_eq!(q.clear_pending(), 2);
        let done = q.taskbar_progress();
        assert_eq!(done.status, TaskbarProgressStatus::Normal);
        assert_eq!(done.percent, Some(100));
        assert_eq!((done.completed, done.total), (1, 1));
        let _ = fs::remove_dir_all(&dir);
    }
}
