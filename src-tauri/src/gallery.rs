//! 画廊（T04a）：列表 + 图片尺寸探测 + URL 生成（tela-output://）+ 删除（路径穿越防护）。

use crate::errors::{AppError, AppResult};
use crate::events::{EventBus, LogEvent};
use crate::paths::AppPaths;
use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64 as CacheAtomicU64, Ordering as CacheOrdering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

/// 画廊收藏/缩略图缓存（v0.5.2 迁移）锁。
static GALLERY_STARS_LOCK: Mutex<()> = Mutex::new(());
/// 按缩略图 key 分 16 个条带，避免无关缩略图生成被全局串行化。
static THUMB_STRIPE_LOCKS: [Mutex<()>; 16] = [const { Mutex::new(()) }; 16];
static LAST_THUMB_PRUNE_MS: CacheAtomicU64 = CacheAtomicU64::new(0);
static GALLERY_CACHE_GEN: CacheAtomicU64 = CacheAtomicU64::new(0);
static GALLERY_CACHE: Mutex<Option<GalleryCacheEntry>> = Mutex::new(None);

struct GalleryCacheEntry {
    root: String,
    sig: u64,
    /// 基线全量列表：按作品类型分桶缓存（已按 mtime 降序、每桶最多 500），
    /// 收藏状态与 kind/starred_only 过滤在查询时基于内存/收藏文件完成，切筛选不再重扫目录。
    by_kind: HashMap<&'static str, Vec<Value>>,
}

/// P-2：按 (文件大小+mtime, .meta.json 大小+mtime) 缓存单作品的重计算结果
/// （读取/解析 .meta.json、JPEG EXIF/PNG 头探测、格式化时间等），新增/修改单个作品时其余作品零重读。
#[derive(Clone)]
struct CachedFileMeta {
    file_sig: (u64, u128),
    meta_sig: (u64, u128),
    static_item: Value,
    source_input: String,
}

static GALLERY_FILE_META_CACHE: OnceLock<Mutex<HashMap<String, CachedFileMeta>>> = OnceLock::new();

fn file_meta_cache() -> &'static Mutex<HashMap<String, CachedFileMeta>> {
    GALLERY_FILE_META_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn metadata_sig(meta: &fs::Metadata) -> (u64, u128) {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (meta.len(), mtime)
}

fn path_sig(path: &Path) -> (u64, u128) {
    fs::metadata(path).map(|m| metadata_sig(&m)).unwrap_or((0, 0))
}

/// 画廊列表返回精简 meta（P-3）：去掉体积最大的完整 params，仅保留展示/搜索所需摘要字段；
/// 完整参数由 `/api/gallery/meta` 在用户选中作品/点击复用时按需加载。
fn compact_gallery_meta(meta_obj: &Value) -> Value {
    let Some(obj) = meta_obj.as_object() else {
        return json!({});
    };
    let mut out = serde_json::Map::new();
    for (k, v) in obj {
        if k == "params" {
            continue;
        }
        out.insert(k.clone(), v.clone());
    }
    if let Some(params) = obj.get("params").and_then(|v| v.as_object()) {
        for key in ["prompt", "title"] {
            if !out.contains_key(key) {
                if let Some(v) = params.get(key) {
                    let non_empty = match v {
                        Value::Null => false,
                        Value::String(s) => !s.trim().is_empty(),
                        _ => true,
                    };
                    if non_empty {
                        out.insert(key.to_string(), v.clone());
                    }
                }
            }
        }
        for key in ["duration", "seconds", "scale", "upscaler_family", "used_h3_image_dit"] {
            if !out.contains_key(key) {
                if let Some(v) = params.get(key) {
                    if !v.is_null() {
                        out.insert(key.to_string(), v.clone());
                    }
                }
            }
        }
        if !params.is_empty() {
            out.insert("has_params".to_string(), Value::Bool(true));
            out.insert("meta_lite".to_string(), Value::Bool(true));
        }
    }
    Value::Object(out)
}
const THUMB_CACHE_MAX_FILES: usize = 1500;
const THUMB_PRUNE_INTERVAL_MS: u64 = 300_000;
/// 全进程最多同时跑 3 个 ffmpeg 缩略图任务，避免批量请求把 CPU 打满。
const THUMB_MAX_CONCURRENCY: usize = 3;
const THUMB_GEN_TIMEOUT: Duration = Duration::from_millis(8_000);
const THUMB_FAIL_TTL_MS: u64 = 300_000;
static THUMB_ACTIVE: Mutex<usize> = Mutex::new(0);
static THUMB_CV: Condvar = Condvar::new();
static THUMB_FAILED: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn thumb_failed_cache() -> &'static Mutex<HashMap<String, u64>> {
    THUMB_FAILED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn thumb_recently_failed(cache_key: &str) -> bool {
    let now = unix_ms_now();
    let mut guard = thumb_failed_cache().lock().unwrap_or_else(|p| p.into_inner());
    guard.retain(|_, ts| now.saturating_sub(*ts) < THUMB_FAIL_TTL_MS);
    guard.contains_key(cache_key)
}

fn record_thumb_failed(cache_key: &str) {
    let now = unix_ms_now();
    let mut guard = thumb_failed_cache().lock().unwrap_or_else(|p| p.into_inner());
    if guard.len() > 1024 {
        guard.retain(|_, ts| now.saturating_sub(*ts) < THUMB_FAIL_TTL_MS);
    }
    guard.insert(cache_key.to_string(), now);
}

fn clear_thumb_failed(cache_key: &str) {
    if let Ok(mut guard) = thumb_failed_cache().lock() {
        guard.remove(cache_key);
    }
}

/// 后台缩略图预取队列：`/api/gallery` 只负责把缺失缩略图入队后立即返回，
/// 由低并发 worker 线程池生成，不再在请求线程内同步拉起 ffmpeg（P-1）。
/// P-7-2：2 个 worker 并行（受 `generate_thumb_for_key` 全局 3 permit 限流），
/// 队列排空时广播 `gallery_thumbs_updated` 事件，前端无需无休止轮询。
const THUMB_PREFETCH_WORKERS: usize = 2;

struct ThumbPrefetchJob {
    paths: AppPaths,
    path: PathBuf,
}

struct ThumbPrefetchQueue {
    tx: mpsc::Sender<ThumbPrefetchJob>,
    pending: Arc<Mutex<HashSet<String>>>,
    events: Arc<Mutex<Option<Arc<EventBus>>>>,
}

static THUMB_PREFETCH_QUEUE: OnceLock<ThumbPrefetchQueue> = OnceLock::new();

fn thumb_prefetch_queue() -> &'static ThumbPrefetchQueue {
    THUMB_PREFETCH_QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<ThumbPrefetchJob>();
        let pending: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
        let events: Arc<Mutex<Option<Arc<EventBus>>>> = Arc::new(Mutex::new(None));
        let shared_rx = Arc::new(Mutex::new(rx));
        for idx in 0..THUMB_PREFETCH_WORKERS {
            let worker_rx = shared_rx.clone();
            let worker_pending = pending.clone();
            let worker_events = events.clone();
            let _ = std::thread::Builder::new()
                .name(format!("tela-thumb-prefetch-{}", idx))
                .spawn(move || {
                    loop {
                        // 只在 recv 期间持锁，拿到 job 后释放锁并行生成缩略图。
                        let job = {
                            let guard = match worker_rx.lock() {
                                Ok(g) => g,
                                Err(p) => p.into_inner(),
                            };
                            guard.recv()
                        };
                        let Ok(job) = job else { break };
                        let key = crate::paths::path_key(&job.path);
                        let _ = ensure_thumb_for_output(&job.paths, &job.path);
                        let drained = match worker_pending.lock() {
                            Ok(mut set) => {
                                set.remove(&key);
                                set.is_empty()
                            }
                            Err(_) => false,
                        };
                        if drained {
                            let bus = worker_events.lock().ok().and_then(|g| g.clone());
                            if let Some(bus) = bus {
                                bus.broadcast(LogEvent {
                                    gallery_thumbs_updated: true,
                                    ..Default::default()
                                });
                            }
                        }
                    }
                });
        }
        ThumbPrefetchQueue { tx, pending, events }
    })
}

/// 把缺失缩略图作品加入后台队列，返回实际新入队数量（去重）。
fn queue_thumb_prefetch(
    paths: &AppPaths,
    items: &[PathBuf],
    events: Option<Arc<EventBus>>,
) -> usize {
    let queue = thumb_prefetch_queue();
    if let Some(bus) = events {
        if let Ok(mut guard) = queue.events.lock() {
            *guard = Some(bus);
        }
    }
    let mut added = 0usize;
    let Ok(mut pending) = queue.pending.lock() else {
        return 0;
    };
    for path in items {
        let key = crate::paths::path_key(path);
        if !pending.insert(key.clone()) {
            continue;
        }
        if queue
            .tx
            .send(ThumbPrefetchJob {
                paths: paths.clone(),
                path: path.clone(),
            })
            .is_ok()
        {
            added += 1;
        } else {
            pending.remove(&key);
        }
    }
    added
}

/// 当前是否还有后台缩略图预取任务（供 /api/gallery 告知前端延迟刷新一次）。
pub fn thumb_prefetch_pending() -> bool {
    THUMB_PREFETCH_QUEUE
        .get()
        .and_then(|q| q.pending.lock().ok().map(|g| !g.is_empty()))
        .unwrap_or(false)
}

struct ThumbPermit;

impl ThumbPermit {
    fn acquire() -> Self {
        let mut active = THUMB_ACTIVE.lock().unwrap_or_else(|p| p.into_inner());
        while *active >= THUMB_MAX_CONCURRENCY {
            active = THUMB_CV
                .wait(active)
                .unwrap_or_else(|p| p.into_inner());
        }
        *active += 1;
        ThumbPermit
    }
}

impl Drop for ThumbPermit {
    fn drop(&mut self) {
        let mut active = THUMB_ACTIVE.lock().unwrap_or_else(|p| p.into_inner());
        *active = active.saturating_sub(1);
        THUMB_CV.notify_one();
    }
}

/// 资源 URL 生成（前端适配点 #4）：outputs/<rel> -> 自定义协议 URL。
/// Tauri 2 在 Windows/Android 通过 `http://<scheme>.localhost/<path>` 暴露自定义协议，
/// macOS/Linux 使用 `<scheme>://localhost/<path>`。
/// 路径按段 percent-encode，文件名含 `#` / `?` / `%XX` / 空格 / 中文均可正常访问。
pub fn outputs_url(rel_posix: &str) -> String {
    let rel = rel_posix.trim_start_matches('/');
    protocol_url(&encode_url_path(rel))
}

/// 外部输出目录（用户自定义绝对输出目录）中的文件 URL，走同一协议加 `__external__/` 前缀；
/// 协议端仅允许已登记目录内的文件，避免变成任意文件读取。
pub fn outputs_external_url(abs: &Path) -> String {
    // canonical/外部路径可能带 Windows `\\?\` 前缀；先剥离再编码，避免变成 `?/D:/...` 导致协议端判非绝对路径。
    let normalized = crate::paths::strip_verbatim_prefix(abs);
    let posix = normalized.to_string_lossy().replace('\\', "/");
    // Unix 绝对路径以 `/` 开头，保留前导斜杠供协议端还原；Windows 盘符路径本身无前导斜杠。
    let encoded = encode_url_path(&posix);
    protocol_url(&format!("__external__/{}", encoded))
}

fn protocol_url(encoded: &str) -> String {
    #[cfg(any(windows, target_os = "android"))]
    {
        format!("http://tela-output.localhost/{}", encoded)
    }
    #[cfg(not(any(windows, target_os = "android")))]
    {
        format!("tela-output://localhost/{}", encoded)
    }
}

/// 外部输出目录登记（持久化到 outputs/_external_output_dirs.json）：
/// 任务写入自定义目录时登记，重启后历史结果仍可由输出协议预览；最多保留 64 条。
static EXTERNAL_DIRS_LOCK: Mutex<()> = Mutex::new(());

fn external_output_dirs_file(paths: &AppPaths) -> PathBuf {
    paths.output_dir.join("_external_output_dirs.json")
}

fn load_external_output_dirs(paths: &AppPaths) -> Vec<PathBuf> {
    let raw = match fs::read(external_output_dirs_file(paths)) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    let list: Vec<String> = serde_json::from_slice(&raw).unwrap_or_default();
    list.into_iter()
        .map(|s| crate::paths::strip_verbatim_prefix(&PathBuf::from(s.trim())))
        .filter(|p| p.is_absolute() && !p.as_os_str().is_empty())
        .collect()
}

pub fn register_external_output_dir(paths: &AppPaths, dir: &Path) -> AppResult<()> {
    let canon = fs::canonicalize(dir)
        .map(|p| crate::paths::strip_verbatim_prefix(&p))
        .map_err(|e| AppError::invalid(format!("输出目录不可用: {}", e)))?;
    if !canon.is_dir() {
        return Err(AppError::invalid("输出路径不是目录"));
    }
    let _guard = EXTERNAL_DIRS_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut list = load_external_output_dirs(paths);
    let key = crate::paths::path_key(&canon);
    if list.iter().any(|d| crate::paths::path_key(d) == key) {
        return Ok(());
    }
    list.push(canon);
    if list.len() > 64 {
        let drop_n = list.len() - 64;
        list.drain(0..drop_n);
    }
    fs::create_dir_all(&paths.output_dir)
        .map_err(|e| AppError::Other(format!("创建输出目录失败: {}", e)))?;
    let vals: Vec<String> = list
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    let payload = serde_json::to_vec(&vals).unwrap_or_else(|_| b"[]".to_vec());
    crate::fsutil::atomic_write(&external_output_dirs_file(paths), &payload)
        .map_err(|e| AppError::Other(format!("保存外部输出目录失败: {}", e)))
}

/// 一次扫描内复用的外部目录白名单快照（P-2）：目录键只计算一次，
/// 避免每条候选在 add_candidate / thumb_cache_key_for / is_within_dir 中重复读 JSON + canonicalize。
#[derive(Clone)]
struct ExternalAllowList {
    output_key: String,
    dir_keys: Vec<String>,
}

fn canonical_dir_key(dir: &Path) -> String {
    let canon = fs::canonicalize(dir)
        .map(|p| crate::paths::strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| crate::paths::strip_verbatim_prefix(dir));
    crate::paths::path_key(&canon)
}

fn key_within_dir(pk: &str, dk: &str) -> bool {
    if pk.is_empty() || dk.is_empty() {
        return false;
    }
    if pk == dk {
        return true;
    }
    let prefix = if dk.ends_with('\\') {
        dk.to_string()
    } else {
        format!("{}\\", dk)
    };
    pk.starts_with(&prefix)
}

impl ExternalAllowList {
    fn load(paths: &AppPaths) -> Self {
        let output_key = canonical_dir_key(&paths.output_dir);
        let dir_keys = load_external_output_dirs(paths)
            .iter()
            .map(|d| canonical_dir_key(d))
            .filter(|k| !k.is_empty())
            .collect();
        Self { output_key, dir_keys }
    }

    fn is_within_output(&self, normalized_path: &Path) -> bool {
        key_within_dir(
            &crate::paths::path_key(&crate::paths::strip_verbatim_prefix(normalized_path)),
            &self.output_key,
        )
    }

    fn is_external_allowed(&self, normalized_path: &Path) -> bool {
        let pk = crate::paths::path_key(&crate::paths::strip_verbatim_prefix(normalized_path));
        self.dir_keys.iter().any(|dk| key_within_dir(&pk, dk))
    }

    fn allows(&self, normalized_path: &Path) -> bool {
        self.is_within_output(normalized_path) || self.is_external_allowed(normalized_path)
    }

    /// N5：`__external__/` token 的收紧校验——仅允许「画廊作品媒体文件」：
    /// 1. 路径必须在 outputs 或已登记外部输出目录内（`allows`）；
    /// 2. 扩展名必须在画廊媒体白名单内（png/jpg/jpeg/webp/mp4/mov/mkv/webm，与扫描/缩略图同源），
    ///    防止借外部 token 删除 `.json/.exe/.dll` 等非作品文件；
    /// 3. 位于 outputs 内时只允许四个作品桶 `images/videos/swaps/upscales` 下的文件，
    ///    拒绝 outputs 根下保留文件（`_generated_works.json` / `_external_output_dirs.json`）、
    ///    `uploads/`（参考素材）、`cache/`（缩略图等缓存）、`_tmp/` 等内部路径。
    fn allows_work_file(&self, normalized_path: &Path) -> bool {
        if !self.allows(normalized_path) {
            return false;
        }
        let ext = normalized_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !gallery_ext_allowed(&ext) {
            return false;
        }
        let pk = crate::paths::path_key(&crate::paths::strip_verbatim_prefix(normalized_path));
        if key_within_dir(&pk, &self.output_key) {
            let prefix = if self.output_key.ends_with('\\') {
                self.output_key.clone()
            } else {
                format!("{}\\", self.output_key)
            };
            let rel = pk.strip_prefix(&prefix).unwrap_or("");
            if rel.is_empty() {
                return false;
            }
            let first = rel.split('\\').next().unwrap_or("");
            if !matches!(first, "images" | "videos" | "swaps" | "upscales") {
                return false;
            }
        }
        true
    }
}

/// 协议/打开目录白名单：path 是否位于任意已登记的外部输出目录内（含目录本身）。
pub fn is_external_output_allowed(paths: &AppPaths, path: &Path) -> bool {
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    load_external_output_dirs(paths)
        .iter()
        .any(|dir| crate::paths::is_within_dir(&canon, dir))
}

/// 外部作品在画廊 API 中的稳定相对标识：`__external__/<绝对路径 posix>`。
/// 前端收藏/删除/懒加载元数据原样回传该 token，后端解析后仍受外部输出目录白名单约束。
fn external_rel_token(path: &Path) -> String {
    let normalized = crate::paths::strip_verbatim_prefix(path);
    format!(
        "__external__/{}",
        normalized.to_string_lossy().replace('\\', "/")
    )
}

/// 解析 `__external__/...` 相对标识为绝对路径；非该前缀或非绝对路径返回 None。
fn parse_external_rel(raw: &str) -> Option<PathBuf> {
    let normalized = raw.trim().replace('\\', "/");
    let rest = normalized.strip_prefix("__external__/")?;
    if rest.is_empty() || rest.contains('\0') {
        return None;
    }
    let path = crate::paths::strip_verbatim_prefix(&PathBuf::from(rest));
    if !path.is_absolute() {
        return None;
    }
    // N5：拒绝词法走位组件（`.`/`..`），绝对路径 token 不允许任何相对跳转。
    if path.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )
    }) {
        return None;
    }
    Some(path)
}

fn normalized_abs_path(path: &Path) -> PathBuf {
    fs::canonicalize(path)
        .map(|p| crate::paths::strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| crate::paths::strip_verbatim_prefix(path))
}

/// 生成作品路径台账（outputs/_generated_works.json）：
/// 每次成功生成后立即记录产物的绝对路径与展示摘要，尤其覆盖自定义外部输出目录，
/// 让资产中心-作品不依赖内置 outputs/<桶> 扫描也能列出新作品与缩略图。
static GENERATED_WORKS_LOCK: Mutex<()> = Mutex::new(());
const GENERATED_WORKS_MAX: usize = 1000;

fn default_work_seed() -> i64 {
    -1
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct GeneratedWorkRecord {
    #[serde(default)]
    path: String,
    /// 持久化的规范路径键（P-3）：去重/查找不再逐条 canonicalize。
    #[serde(default)]
    path_key: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    width: i64,
    #[serde(default)]
    height: i64,
    #[serde(default)]
    elapsed_sec: f64,
    #[serde(default)]
    elapsed_text: String,
    #[serde(default = "default_work_seed")]
    seed: i64,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    size: String,
    #[serde(default)]
    added_at: f64,
}

fn generated_works_file(paths: &AppPaths) -> PathBuf {
    paths.output_dir.join("_generated_works.json")
}

fn load_generated_works_unlocked(paths: &AppPaths) -> Vec<GeneratedWorkRecord> {
    let Ok(raw) = fs::read(generated_works_file(paths)) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<GeneratedWorkRecord>>(&raw).unwrap_or_default()
}

fn load_generated_works(paths: &AppPaths) -> Vec<GeneratedWorkRecord> {
    let _guard = GENERATED_WORKS_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    load_generated_works_unlocked(paths)
}

fn save_generated_works_unlocked(
    paths: &AppPaths,
    records: &[GeneratedWorkRecord],
) -> AppResult<()> {
    if let Some(parent) = generated_works_file(paths).parent() {
        fs::create_dir_all(parent)
            .map_err(|e| AppError::Other(format!("创建作品台账目录失败: {}", e)))?;
    }
    let payload = serde_json::to_vec(records)
        .map_err(|e| AppError::invalid(format!("序列化作品台账失败: {}", e)))?;
    crate::fsutil::atomic_write(&generated_works_file(paths), &payload)
        .map_err(|e| AppError::Other(format!("保存作品台账失败: {}", e)))
}

fn work_record_key(record: &GeneratedWorkRecord) -> String {
    let stored = record.path_key.trim();
    if !stored.is_empty() {
        return stored.to_string();
    }
    let raw = record.path.trim();
    if raw.is_empty() {
        return String::new();
    }
    crate::paths::path_key(&crate::paths::strip_verbatim_prefix(Path::new(raw)))
}

fn trim_work_prompt(raw: &str) -> String {
    raw.chars().take(8000).collect()
}

/// 记录一次成功生成的产物路径；由任务完成线程在落盘/元数据/缩略图后调用。
pub fn register_generated_work(paths: &AppPaths, params: &Value, outcome: &Value) {
    let Some(path_raw) = outcome.get("path").and_then(|v| v.as_str()) else {
        return;
    };
    let path = PathBuf::from(path_raw);
    if !path.is_file() {
        return;
    }
    let path = normalized_abs_path(&path);
    let kind = outcome
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !["swap", "video", "image", "upscale"].contains(&kind.as_str()) {
        return;
    }
    let name = outcome
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string()
        });
    let prompt = params
        .get("prompt")
        .or_else(|| params.get("custom_prompt"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let seed = outcome
        .get("seed")
        .and_then(|v| v.as_i64())
        .or_else(|| params.get("seed").and_then(|v| v.as_i64()))
        .unwrap_or(-1);
    let size = params
        .get("size")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut width = outcome.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
    let mut height = outcome.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
    if (width <= 0 || height <= 0) && (kind == "image" || kind == "upscale") {
        let (w, h) = probe_image_dimensions(&path);
        if w > 0 && h > 0 {
            width = w as i64;
            height = h as i64;
        }
    }
    let elapsed_sec = outcome
        .get("elapsed_sec")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let elapsed_text = outcome
        .get("elapsed_text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let key = crate::paths::path_key(&path);
    let rec = GeneratedWorkRecord {
        path: path.to_string_lossy().to_string(),
        path_key: key.clone(),
        kind,
        name,
        width,
        height,
        elapsed_sec,
        elapsed_text,
        seed,
        prompt: trim_work_prompt(prompt),
        size,
        added_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0),
    };
    {
        let _guard = GENERATED_WORKS_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut records = load_generated_works_unlocked(paths);
        // 旧台账一次性补写 path_key，后续登记/删除不再逐条 canonicalize。
        for r in records.iter_mut() {
            if r.path_key.trim().is_empty() && !r.path.trim().is_empty() {
                let p = PathBuf::from(r.path.trim());
                r.path_key = crate::paths::path_key(&normalized_abs_path(&p));
            }
        }
        records.retain(|r| {
            let rk = work_record_key(r);
            !rk.is_empty() && rk != key
        });
        records.push(rec);
        if records.len() > GENERATED_WORKS_MAX {
            let drop_n = records.len() - GENERATED_WORKS_MAX;
            records.drain(0..drop_n);
        }
        let _ = save_generated_works_unlocked(paths, &records);
    }
    invalidate_gallery_cache();
}

/// 从作品台账移除指定路径（删除作品或覆盖失效时调用）。
pub fn unregister_generated_work(paths: &AppPaths, path: &Path) {
    let key = crate::paths::path_key(&normalized_abs_path(path));
    let changed = {
        let _guard = GENERATED_WORKS_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let mut records = load_generated_works_unlocked(paths);
        let before = records.len();
        records.retain(|r| {
            let rk = work_record_key(r);
            !rk.is_empty() && rk != key
        });
        let changed = records.len() != before;
        if changed {
            let _ = save_generated_works_unlocked(paths, &records);
        }
        changed
    };
    if changed {
        invalidate_gallery_cache();
    }
}

fn registry_meta_value(rec: &GeneratedWorkRecord) -> Value {
    let seed = if rec.seed < 0 { Value::Null } else { json!(rec.seed) };
    let mut params = serde_json::Map::new();
    if !rec.prompt.trim().is_empty() {
        params.insert("prompt".to_string(), json!(rec.prompt));
    }
    if !rec.size.trim().is_empty() {
        params.insert("size".to_string(), json!(rec.size));
    }
    if !rec.name.trim().is_empty() {
        params.insert("out_name".to_string(), json!(rec.name));
    }
    if !seed.is_null() {
        params.insert("seed".to_string(), seed.clone());
    }
    json!({
        "ok": true,
        "kind": rec.kind,
        "name": rec.name,
        "seed": seed,
        "size": rec.size,
        "elapsed_sec": rec.elapsed_sec,
        "elapsed_text": rec.elapsed_text,
        "params": Value::Object(params),
    })
}

fn find_generated_work_for_path(paths: &AppPaths, path: &Path) -> Option<GeneratedWorkRecord> {
    let key = crate::paths::path_key(&normalized_abs_path(path));
    load_generated_works(paths)
        .into_iter()
        .find(|r| work_record_key(r) == key)
}

fn find_history_entry_for_path(paths: &AppPaths, path: &Path) -> Option<Value> {
    let key = crate::paths::path_key(&normalized_abs_path(path));
    let raw = fs::read_to_string(&paths.history_file).ok()?;
    let arr: Vec<Value> = serde_json::from_str(&raw).ok()?;
    arr.into_iter().find(|it| {
        let out = it.get("output_path").and_then(|v| v.as_str()).unwrap_or("");
        if out.trim().is_empty() {
            return false;
        }
        crate::paths::path_key(&normalized_abs_path(&PathBuf::from(out))) == key
    })
}

fn encode_url_path(rel: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(rel.len() + 16);
    for b in rel.as_bytes() {
        let ch = *b;
        if ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(ch as char);
        } else {
            out.push('%');
            out.push(HEX[(ch >> 4) as usize] as char);
            out.push(HEX[(ch & 0x0f) as usize] as char);
        }
    }
    out
}

fn stable_hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// 高精度文件戳（mtime 纳秒 + 大小），避免同一秒内覆盖更新命中旧缩略图。
fn file_stamp_from_meta(meta: &fs::Metadata) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Ok(t) = meta.modified() {
        if let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) {
            d.as_nanos().hash(&mut h);
        }
    }
    meta.len().hash(&mut h);
    h.finish()
}

fn file_stamp(path: &Path) -> u64 {
    match fs::metadata(path) {
        Ok(meta) => file_stamp_from_meta(&meta),
        Err(_) => 0,
    }
}

fn thumb_cache_rel(rel_posix: &str, stamp: u64) -> String {
    let key = stable_hash(&rel_posix.replace('\\', "/").to_ascii_lowercase());
    format!("cache/thumbs/{:016x}_{:016x}.jpg", key, stamp)
}

/// 缩略图缓存键：内置作品桶返回桶内相对路径；外部输出目录返回带绝对路径哈希的 external key。
/// `allow` 为 Some 时复用同一次画廊扫描加载好的白名单快照，避免每条作品重复读 JSON/canonicalize（P-2）。
fn thumb_cache_key_for_allow(
    paths: &AppPaths,
    target: &Path,
    allow: Option<&ExternalAllowList>,
) -> Option<String> {
    let normalized = crate::paths::strip_verbatim_prefix(target);
    if let Ok(rel) = normalized.strip_prefix(&paths.output_dir) {
        let rel = rel.to_string_lossy().replace('\\', "/");
        let bucket = rel.split('/').next().unwrap_or("").to_ascii_lowercase();
        if ["swaps", "videos", "images", "upscales", "uploads"].contains(&bucket.as_str()) {
            return Some(rel);
        }
        return None;
    }
    let allowed = match allow {
        Some(a) => a.is_external_allowed(&normalized),
        None => is_external_output_allowed(paths, &normalized),
    };
    if allowed {
        return Some(format!("external:{}", crate::paths::path_key(&normalized)));
    }
    None
}

fn thumb_cache_key_for(paths: &AppPaths, target: &Path) -> Option<String> {
    thumb_cache_key_for_allow(paths, target, None)
}

/// 已缓存缩略图存在时返回 tela-output URL（不触发生成）。
/// `stamp` 可传入已获取的文件戳，省去一次 metadata 系统调用（P-2）。
fn thumb_url_if_cached_with_stamp(
    paths: &AppPaths,
    target: &Path,
    stamp: u64,
    allow: Option<&ExternalAllowList>,
) -> String {
    let normalized = crate::paths::strip_verbatim_prefix(target);
    let Some(key) = thumb_cache_key_for_allow(paths, &normalized, allow) else {
        return String::new();
    };
    if stamp == 0 {
        return String::new();
    }
    let rel_thumb = thumb_cache_rel(&key, stamp);
    if paths.output_dir.join(&rel_thumb).is_file() {
        outputs_url(&rel_thumb)
    } else {
        String::new()
    }
}

/// 已缓存缩略图存在时返回 tela-output URL（不触发生成）。
pub fn thumb_url_if_cached(paths: &AppPaths, target: &Path) -> String {
    let normalized = crate::paths::strip_verbatim_prefix(target);
    let stamp = file_stamp(&normalized);
    thumb_url_if_cached_with_stamp(paths, &normalized, stamp, None)
}

fn prune_thumb_cache(cache_dir: &Path) {
    let Ok(entries) = fs::read_dir(cache_dir) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.is_file() && p.extension().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case("jpg")).unwrap_or(false) {
                let mt = e.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(std::time::UNIX_EPOCH);
                Some((mt, p))
            } else {
                None
            }
        })
        .collect();
    if files.len() <= THUMB_CACHE_MAX_FILES {
        return;
    }
    files.sort_by_key(|(mt, _)| *mt);
    let prune = (files.len() - THUMB_CACHE_MAX_FILES + 200).min(files.len());
    for (_, p) in files.into_iter().take(prune) {
        let _ = fs::remove_file(p);
    }
}

/// 为内置作品桶或已登记外部输出目录中的图片/视频生成缓存 JPEG 缩略图；返回可访问的 tela-output URL。
pub fn ensure_thumb_for_output(paths: &AppPaths, target: &Path) -> String {
    let normalized = crate::paths::strip_verbatim_prefix(target);
    let target = normalized.as_path();
    let ext = target
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !["png", "jpg", "jpeg", "webp", "mp4", "mov", "mkv", "webm"].contains(&ext.as_str()) {
        return String::new();
    }
    let Ok(meta) = fs::metadata(target) else {
        return String::new();
    };
    if !meta.is_file() {
        return String::new();
    }
    let Some(key) = thumb_cache_key_for(paths, target) else {
        return String::new();
    };
    let stamp = file_stamp_from_meta(&meta);
    let rel_thumb = thumb_cache_rel(&key, stamp);
    generate_thumb_for_key(paths, target, &rel_thumb, &ext)
}

fn generate_thumb_for_key(paths: &AppPaths, target: &Path, rel_thumb: &str, ext: &str) -> String {
    let dst = paths.output_dir.join(rel_thumb);
    if dst.is_file() {
        return outputs_url(rel_thumb);
    }
    // P-1：损坏/超时文件写入负缓存 TTL，避免每次 /api/gallery 都重复拉起 ffmpeg 卡住。
    if thumb_recently_failed(rel_thumb) {
        return String::new();
    }
    let Some(ffmpeg) = crate::paths::resolve_ffmpeg(paths) else {
        return String::new();
    };
    let Some(cache_dir) = dst.parent() else { return String::new() };
    if fs::create_dir_all(cache_dir).is_err() {
        return String::new();
    }
    let stripe = (stable_hash(rel_thumb) as usize) % THUMB_STRIPE_LOCKS.len();
    let _guard = THUMB_STRIPE_LOCKS[stripe]
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if dst.is_file() {
        return outputs_url(rel_thumb);
    }
    if thumb_recently_failed(rel_thumb) {
        return String::new();
    }
    let _permit = ThumbPermit::acquire();
    if dst.is_file() {
        return outputs_url(rel_thumb);
    }
    if thumb_recently_failed(rel_thumb) {
        return String::new();
    }
    let tmp = cache_dir.join(format!(
        ".{}.{}.{}.tmp.jpg",
        dst.file_stem().and_then(|s| s.to_str()).unwrap_or("thumb"),
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let is_video = ["mp4", "mov", "mkv", "webm"].contains(&ext);
    let mut args: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-nostdin".to_string(),
        "-y".to_string(),
    ];
    if is_video {
        args.push("-ss".to_string());
        args.push("0.1".to_string());
    }
    args.extend([
        "-i".to_string(),
        target.to_string_lossy().to_string(),
        "-frames:v".to_string(),
        "1".to_string(),
        "-vf".to_string(),
        "scale='min(360,iw)':-2".to_string(),
        "-q:v".to_string(),
        "4".to_string(),
        tmp.to_string_lossy().to_string(),
    ]);
    let env = HashMap::new();
    let ran_ok = match crate::process::run_capture_limited(
        &ffmpeg.to_string_lossy(),
        &args,
        &env,
        THUMB_GEN_TIMEOUT,
    ) {
        Ok((code, _, _)) => code == 0,
        Err(_) => false,
    };
    let ok = ran_ok
        && tmp.is_file()
        && fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false);
    if ok {
        if crate::fsutil::atomic_replace(&tmp, &dst).is_err() {
            let _ = fs::remove_file(&tmp);
        }
        maybe_prune_thumb_cache(cache_dir);
        if dst.is_file() {
            clear_thumb_failed(rel_thumb);
            return outputs_url(rel_thumb);
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
    record_thumb_failed(rel_thumb);
    String::new()
}

fn maybe_prune_thumb_cache(cache_dir: &Path) {
    let now_ms = unix_ms_now();
    let last = LAST_THUMB_PRUNE_MS.load(CacheOrdering::Relaxed);
    if now_ms.saturating_sub(last) < THUMB_PRUNE_INTERVAL_MS {
        return;
    }
    if LAST_THUMB_PRUNE_MS
        .compare_exchange(last, now_ms, CacheOrdering::AcqRel, CacheOrdering::Relaxed)
        .is_ok()
    {
        prune_thumb_cache(cache_dir);
    }
}

fn stars_file(paths: &AppPaths) -> PathBuf {
    paths.root.join("studio_gallery_stars.json")
}

fn gallery_stars_lock() -> std::sync::MutexGuard<'static, ()> {
    GALLERY_STARS_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn load_gallery_stars_unlocked(paths: &AppPaths) -> HashMap<String, String> {
    let file = stars_file(paths);
    let raw = match fs::read_to_string(&file) {
        Ok(t) => t,
        Err(_) => return HashMap::new(),
    };
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(map)) => map
            .into_iter()
            .filter(|(k, _)| !k.is_empty())
            .map(|(k, v)| (k, v.as_str().unwrap_or("").to_string()))
            .collect(),
        Ok(Value::Array(arr)) => arr
            .into_iter()
            .filter_map(|v| v.as_str().map(|s| (s.to_string(), String::new())))
            .collect(),
        _ => HashMap::new(),
    }
}

pub fn load_gallery_stars(paths: &AppPaths) -> HashMap<String, String> {
    let _guard = gallery_stars_lock();
    load_gallery_stars_unlocked(paths)
}

fn save_gallery_stars_unlocked(
    paths: &AppPaths,
    stars: &HashMap<String, String>,
) -> AppResult<()> {
    let file = stars_file(paths);
    let text = serde_json::to_string_pretty(stars)
        .map_err(|e| AppError::invalid(format!("序列化收藏记录失败: {}", e)))?;
    crate::fsutil::atomic_write_string(&file, &text)?;
    Ok(())
}

pub fn gallery_star_key(kind: &str, rel_posix: &str) -> String {
    format!(
        "{}:{}",
        kind.trim().to_ascii_lowercase(),
        rel_posix.trim().trim_start_matches('/').replace('\\', "/")
    )
}

/// GET /api/thumb 的 Tauri JSON 适配：校验源路径、生成/命中缓存并返回 {ok,url}。
pub fn thumb_route(paths: &AppPaths, src: &str) -> AppResult<Value> {
    let raw = src.trim();
    if raw.is_empty() || raw.contains('\0') {
        return Err(AppError::invalid("无效的缩略图路径"));
    }
    let normalized = raw.replace('\\', "/");
    let rel = if let Some(rest) = normalized.strip_prefix("/outputs/") {
        rest.trim_start_matches('/').to_string()
    } else if normalized.starts_with('/') || normalized.contains(':') {
        return Err(AppError::invalid("不允许访问该路径"));
    } else {
        normalized.trim_start_matches('/').to_string()
    };
    let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        return Err(AppError::invalid("无效的缩略图路径"));
    }
    for seg in &parts {
        let low = seg.to_ascii_lowercase();
        if *seg == "." || *seg == ".." || low == "cache" || low == "_tmp" {
            return Err(AppError::invalid("不允许访问该路径"));
        }
    }
    let bucket = parts[0].to_ascii_lowercase();
    if !["swaps", "videos", "images", "upscales", "uploads"].contains(&bucket.as_str()) {
        return Err(AppError::invalid("不允许访问该路径"));
    }
    let target = AppPaths::safe_join(&paths.output_dir, &rel)?;
    if !crate::paths::is_within_dir(&target, &paths.output_dir) {
        return Err(AppError::invalid("不允许访问该路径"));
    }
    if !target.is_file() {
        return Err(AppError::NotFound("找不到源文件".to_string()));
    }
    let url = ensure_thumb_for_output(paths, &target);
    if url.is_empty() {
        return Err(AppError::invalid("无法生成缩略图"));
    }
    Ok(json!({"ok": true, "url": url}))
}

fn apply_gallery_star(
    paths: &AppPaths,
    kind_norm: &str,
    rel_posix: &str,
    starred: Option<bool>,
) -> AppResult<Value> {
    let star_k = gallery_star_key(kind_norm, rel_posix);
    let new_state = {
        let _guard = gallery_stars_lock();
        let mut stars = load_gallery_stars_unlocked(paths);
        let currently = stars.contains_key(&star_k);
        let new_state = starred.unwrap_or(!currently);
        if new_state {
            stars.insert(star_k, chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string());
        } else {
            stars.remove(&star_k);
        }
        save_gallery_stars_unlocked(paths, &stars)?;
        new_state
    };
    // 收藏状态在查询时动态读取，基线文件缓存保持有效，无需整表重扫。
    Ok(json!({"ok": true, "kind": kind_norm, "rel": rel_posix, "starred": new_state}))
}

/// POST /api/gallery/star：切换或显式设置作品收藏状态。
pub fn gallery_toggle_star(
    paths: &AppPaths,
    kind: &str,
    rel_target: &str,
    starred: Option<bool>,
) -> AppResult<Value> {
    let kind_norm = kind.trim().to_ascii_lowercase();
    if !["swap", "video", "image", "upscale"].contains(&kind_norm.as_str()) {
        return Err(AppError::invalid("无效的作品类型"));
    }
    let raw = rel_target.trim();
    if raw.is_empty() || raw.contains('\0') {
        return Err(AppError::invalid("无效的文件名"));
    }
    if let Some(ext_target) = parse_external_rel(raw) {
        let canon = normalized_abs_path(&ext_target);
        let allow = ExternalAllowList::load(paths);
        if !canon.is_file() || !allow.allows_work_file(&canon) {
            return Err(AppError::NotFound("找不到指定作品文件".to_string()));
        }
        let rel_posix = external_rel_token(&canon);
        let res = apply_gallery_star(paths, &kind_norm, &rel_posix, starred)?;
        return Ok(res);
    }
    let folder = match kind_norm.as_str() {
        "swap" => "swaps",
        "video" => "videos",
        "image" => "images",
        "upscale" => "upscales",
        _ => return Err(AppError::invalid("无效的作品类型")),
    };
    if raw.starts_with('/')
        || raw.starts_with('\\')
        || raw.contains(':')
        || Path::new(raw).is_absolute()
    {
        return Err(AppError::invalid("无效的文件名"));
    }
    let base_dir = paths.output_dir.join(folder);
    let target = AppPaths::safe_join(&base_dir, raw)?;
    if !target.is_file() || !crate::paths::is_within_dir(&target, &base_dir) {
        return Err(AppError::NotFound("找不到指定作品文件".to_string()));
    }
    let rel_posix = target
        .strip_prefix(&base_dir)
        .unwrap_or(&target)
        .to_string_lossy()
        .replace('\\', "/");
    apply_gallery_star(paths, &kind_norm, &rel_posix, starred)
}

/// 局部读取文件开头最多 `n` 字节（不整文件载入内存）。
fn read_head(path: &Path, n: usize) -> Option<Vec<u8>> {
    let mut file = fs::File::open(path).ok()?;
    let mut buf = vec![0u8; n];
    let mut filled = 0usize;
    while filled < n {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(k) => filled += k,
            Err(_) => return None,
        }
    }
    buf.truncate(filled);
    Some(buf)
}

/// 从指定偏移精确读取一小段字节（头部/段头解析用，避免整文件 `fs::read`）。
fn read_at(file: &mut fs::File, offset: u64, buf: &mut [u8]) -> bool {
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return false;
    }
    file.read_exact(buf).is_ok()
}

/// 解析 EXIF TIFF 块中的 Orientation 标签（1..8），缺失/非法返回 None。
fn parse_exif_orientation(tiff: &[u8]) -> Option<u16> {
    if tiff.len() < 8 {
        return None;
    }
    let le = tiff.starts_with(b"II");
    let read_u16 = |off: usize| -> u16 {
        match tiff.get(off..off.saturating_add(2)) {
            Some(b) if b.len() == 2 => {
                if le {
                    u16::from_le_bytes([b[0], b[1]])
                } else {
                    u16::from_be_bytes([b[0], b[1]])
                }
            }
            _ => 0,
        }
    };
    let read_u32 = |off: usize| -> u32 {
        match tiff.get(off..off.saturating_add(4)) {
            Some(b) if b.len() == 4 => {
                let arr = [b[0], b[1], b[2], b[3]];
                if le {
                    u32::from_le_bytes(arr)
                } else {
                    u32::from_be_bytes(arr)
                }
            }
            _ => 0,
        }
    };
    let ifd0 = read_u32(4) as usize;
    if ifd0.checked_add(2).map(|v| v <= tiff.len()).unwrap_or(false) {
        let n = read_u16(ifd0);
        for e in 0..n as usize {
            let entry = match ifd0
                .checked_add(2)
                .and_then(|v| v.checked_add(e.saturating_mul(12)))
            {
                Some(v) => v,
                None => break,
            };
            let entry_end = match entry.checked_add(12) {
                Some(v) => v,
                None => break,
            };
            if entry_end > tiff.len() {
                break;
            }
            if read_u16(entry) == 0x0112 {
                let v = read_u16(entry + 8);
                return Some(if (1..=8).contains(&v) { v } else { 1 });
            }
        }
    }
    None
}

/// JPEG 头部局部解析：一次扫描同时取尺寸（首个 SOF）与 EXIF 方向。
/// 到 SOS(0xDA)/EOI(0xD9) 即停止，不读取图像扫描数据，避免整文件读取。
fn probe_jpeg_meta(path: &Path) -> (Option<(i32, i32)>, u16) {
    let mut file = match fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return (None, 1),
    };
    let len = match file.metadata() {
        Ok(m) => m.len(),
        Err(_) => return (None, 1),
    };
    if len < 4 {
        return (None, 1);
    }
    let mut head = [0u8; 2];
    if !read_at(&mut file, 0, &mut head) || head != [0xFF, 0xD8] {
        return (None, 1);
    }
    let mut dims: Option<(i32, i32)> = None;
    let mut orientation: u16 = 1;
    let mut exif_found = false;
    let mut offset: u64 = 2;
    while offset + 2 <= len {
        let mut one = [0u8; 1];
        if !read_at(&mut file, offset, &mut one) {
            break;
        }
        if one[0] != 0xFF {
            offset += 1;
            continue;
        }
        let mut marker_byte = [0u8; 1];
        if !read_at(&mut file, offset + 1, &mut marker_byte) {
            break;
        }
        let marker = marker_byte[0];
        if marker == 0xFF {
            offset += 1; // 允许连续 0xFF 填充字节
            continue;
        }
        offset += 2;
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if offset + 2 > len {
            break;
        }
        let mut lb = [0u8; 2];
        if !read_at(&mut file, offset, &mut lb) {
            break;
        }
        let seg_len = u16::from_be_bytes(lb) as u64;
        if seg_len < 2 {
            break;
        }
        let data_start = offset + 2;
        let seg_end = offset + seg_len;
        if seg_end > len {
            break;
        }
        if (0xC0..=0xCF).contains(&marker)
            && marker != 0xC4
            && marker != 0xC8
            && marker != 0xCC
        {
            if dims.is_none() && data_start + 5 <= len {
                let mut sof = [0u8; 5];
                if read_at(&mut file, data_start, &mut sof) {
                    let h = u16::from_be_bytes([sof[1], sof[2]]) as i32;
                    let w = u16::from_be_bytes([sof[3], sof[4]]) as i32;
                    dims = Some((w, h));
                }
            }
        } else if marker == 0xE1 && !exif_found && seg_len >= 8 {
            // APP1 段长度上限 65533 字节：只读这一段检查 EXIF（非整文件）。
            let data_len = (seg_len - 2) as usize;
            let mut seg = vec![0u8; data_len];
            if read_at(&mut file, data_start, &mut seg) && seg.starts_with(b"Exif\0\0") {
                exif_found = true;
                orientation = parse_exif_orientation(&seg[6..]).unwrap_or(1);
            }
        }
        offset = seg_end;
        if dims.is_some() && exif_found {
            break;
        }
    }
    (dims, orientation)
}

/// 探测 PNG/JPEG/WebP 尺寸（仅读文件头/段头，不整文件载入）。
pub fn probe_image_dimensions(path: &Path) -> (i32, i32) {
    let bytes = match read_head(path, 32) {
        Some(b) => b,
        None => return (0, 0),
    };
    if bytes.len() < 24 {
        return (0, 0);
    }
    // PNG: 8 字节签名 + IHDR(宽 16..20, 高 20..24)
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as i32;
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]) as i32;
        return (w, h);
    }
    // JPEG: 扫描头部段（遇到 SOS/EOI 即停）。
    if bytes[0] == 0xFF && bytes[1] == 0xD8 {
        return probe_jpeg_meta(path).0.unwrap_or((0, 0));
    }
    // WebP: VP8X / VP8 (lossy) / VP8L (lossless)。
    if bytes.len() >= 20 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8X" => {
                if bytes.len() >= 30 {
                    let w = 1 + (bytes[24] as i32) + ((bytes[25] as i32) << 8) + ((bytes[26] as i32) << 16);
                    let h = 1 + (bytes[27] as i32) + ((bytes[28] as i32) << 8) + ((bytes[29] as i32) << 16);
                    return (w, h);
                }
            }
            b"VP8 " => {
                // RFC 6386：payload 起始 3 字节帧标签 + 3 字节起始码 0x9d 0x01 0x2a，随后 16-bit LE 宽高（各 14-bit）。
                if bytes.len() >= 30 && bytes[23..26] == [0x9d, 0x01, 0x2a] {
                    let w = ((bytes[26] as i32) | ((bytes[27] as i32) << 8)) & 0x3FFF;
                    let h = ((bytes[28] as i32) | ((bytes[29] as i32) << 8)) & 0x3FFF;
                    return (w, h);
                }
            }
            b"VP8L" => {
                // WebP lossless：payload 首字节签名 0x2f，随后 32-bit LE 中低 14 位宽-1、高 14 位高-1。
                if bytes.len() >= 25 && bytes[20] == 0x2f {
                    let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                    let w = ((bits & 0x3FFF) as i32) + 1;
                    let h = (((bits >> 14) & 0x3FFF) as i32) + 1;
                    return (w, h);
                }
            }
            _ => {}
        }
    }
    (0, 0)
}

fn classify_aspect(w: i32, h: i32, fallback_kind: &str) -> (String, String) {
    if w <= 0 || h <= 0 {
        // 尺寸未知时不要默认判成竖图（旧行为把所有未知图片归为 9:16）；图片保持中性方图占位。
        if fallback_kind == "image" || fallback_kind == "upscale" {
            return ("1:1".to_string(), "square".to_string());
        }
        return ("16:9".to_string(), "landscape".to_string());
    }
    let ratio = w as f64 / h as f64;
    if (ratio - 1.0).abs() < 0.08 {
        ("1:1".to_string(), "square".to_string())
    } else if (ratio - 9.0 / 16.0).abs() < 0.12 {
        ("9:16".to_string(), "portrait".to_string())
    } else if (ratio - 3.0 / 4.0).abs() < 0.08 {
        ("3:4".to_string(), "portrait".to_string())
    } else {
        ("16:9".to_string(), "landscape".to_string())
    }
}

/// v0.5.3 PR #58：为超分作品解析原素材路径并返回可播放 URL。
/// - outputs 内素材：直接返回协议 URL；
/// - 外部素材：`materialize_external=false`（画廊扫描热路径）只检查缓存是否存在，绝不复制大文件；
///   仅当用户真正查看原素材（`/api/upscale-source` 按需请求）时传 true 才落缓存（P-4）。
fn upscale_source_url(paths: &AppPaths, raw_path: &str, materialize_external: bool) -> (String, String) {
    let raw = raw_path.trim();
    if raw.is_empty() {
        return (String::new(), String::new());
    }
    let normalized_path = crate::paths::strip_verbatim_prefix(&PathBuf::from(raw));
    if !normalized_path.is_file() {
        return (String::new(), String::new());
    }
    let ext = normalized_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !["png", "jpg", "jpeg", "webp", "mp4", "mov", "mkv", "webm"].contains(&ext.as_str()) {
        return (String::new(), String::new());
    }
    let name = normalized_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    if let Ok(rel) = normalized_path.strip_prefix(&paths.output_dir) {
        let rel_posix = rel.to_string_lossy().replace('\\', "/");
        return (outputs_url(&rel_posix), name);
    }
    // 外部素材：按 路径哈希 + 高精度戳（mtime nanos + 文件大小）定位 outputs/cache/upscale_sources/。
    // 同一秒内覆盖同名源文件也会生成新缓存键，不会命中旧缓存。
    let path_hash = stable_hash(&raw.replace('\\', "/"));
    let stamp = file_stamp(&normalized_path);
    let cached_name = format!("{:016x}_{:016x}.{}", path_hash, stamp, ext);
    let cache_dir = paths.output_dir.join("cache").join("upscale_sources");
    let cached = cache_dir.join(&cached_name);
    if materialize_external
        && (!cached.is_file() || fs::metadata(&cached).map(|m| m.len() == 0).unwrap_or(true))
    {
        let _ = fs::create_dir_all(&cache_dir);
        // 唯一临时名 + 原子替换，避免并发生成同一外部素材时互相删除/写半截缓存。
        let tmp = cache_dir.join(format!(
            ".{}.{}.{}.tmp",
            cached_name,
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        if fs::copy(&normalized_path, &tmp).is_ok() {
            if crate::fsutil::atomic_replace(&tmp, &cached).is_err() {
                let _ = fs::remove_file(&tmp);
            }
        } else {
            let _ = fs::remove_file(&tmp);
        }
        // 清理同一源路径的旧戳缓存，防止源文件多次更新后缓存目录持续增长。
        if cached.is_file() {
            let prefix = format!("{:016x}_", path_hash);
            if let Ok(entries) = fs::read_dir(&cache_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with(&prefix) && name != cached_name {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }
    }
    if cached.is_file() {
        (
            outputs_url(&format!("cache/upscale_sources/{}", cached_name)),
            name,
        )
    } else {
        (String::new(), name)
    }
}

fn meta_upscale_input_path(meta_obj: &Value) -> String {
    meta_obj
        .get("params")
        .and_then(|p| p.get("input_path"))
        .or_else(|| meta_obj.get("input_path"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// 清理超分作品对应的外部输入素材缓存副本（按源路径哈希前缀匹配）。
fn cleanup_upscale_source_cache(paths: &AppPaths, meta_obj: &Value) {
    let input = meta_upscale_input_path(meta_obj);
    if input.is_empty() {
        return;
    }
    let raw = input.trim();
    let cache_dir = paths.output_dir.join("cache").join("upscale_sources");
    if !cache_dir.is_dir() {
        return;
    }
    let prefix = format!("{:016x}_", stable_hash(&raw.replace('\\', "/")));
    if let Ok(entries) = fs::read_dir(&cache_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&prefix) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// GET /api/upscale-source 的 Tauri JSON 适配（v0.5.3 PR #58）：
/// 内置作品校验 rel 位于 outputs/upscales 内；外部作品（R6-02）解析 `__external__/` token，
/// 校验白名单后读取侧车 meta 的 input_path 并返回原素材 URL。
pub fn upscale_source_route(paths: &AppPaths, rel: &str) -> AppResult<Value> {
    let raw = rel.trim();
    if raw.is_empty() || raw.contains('\0') {
        return Err(AppError::invalid("无效的超分作品路径"));
    }
    if let Some(ext_target) = parse_external_rel(raw) {
        let canon = normalized_abs_path(&ext_target);
        let allow = ExternalAllowList::load(paths);
        if !canon.is_file() || !allow.allows_work_file(&canon) {
            return Err(AppError::NotFound("找不到超分作品".to_string()));
        }
        let meta_file = canon.with_extension("meta.json");
        let meta_obj: Value = fs::read_to_string(&meta_file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(json!({}));
        let input = meta_upscale_input_path(&meta_obj);
        let (url, name) = upscale_source_url(paths, &input, true);
        if url.is_empty() {
            return Err(AppError::NotFound("找不到该作品的原素材".to_string()));
        }
        return Ok(json!({"ok": true, "url": url, "name": name}));
    }
    let normalized = raw.replace('\\', "/");
    let rel_clean = normalized.trim_start_matches('/');
    let rel_clean = rel_clean.strip_prefix("upscales/").unwrap_or(rel_clean);
    if rel_clean.contains("..") || rel_clean.starts_with('/') || rel_clean.contains(':') {
        return Err(AppError::invalid("不允许访问该路径"));
    }
    let target = AppPaths::safe_join(&paths.output_dir.join("upscales"), rel_clean)?;
    if !target.starts_with(&paths.output_dir.join("upscales")) {
        return Err(AppError::invalid("不允许访问该路径"));
    }
    if !target.is_file() {
        return Err(AppError::NotFound("找不到超分作品".to_string()));
    }
    let meta_file = target.with_extension("meta.json");
    let meta_obj: Value = fs::read_to_string(&meta_file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(json!({}));
    let input = meta_upscale_input_path(&meta_obj);
    let (url, name) = upscale_source_url(paths, &input, true);
    if url.is_empty() {
        return Err(AppError::NotFound("找不到该作品的原素材".to_string()));
    }
    Ok(json!({"ok": true, "url": url, "name": name}))
}

/// GET /api/gallery/meta?kind=&rel=：按需读取单个作品完整 `.meta.json`（P-3 列表精简后的懒加载接口）。
pub fn gallery_full_meta(paths: &AppPaths, kind: &str, rel_or_name: &str) -> AppResult<Value> {
    let kind_norm = kind.trim().to_ascii_lowercase();
    if !["swap", "video", "image", "upscale"].contains(&kind_norm.as_str()) {
        return Err(AppError::invalid("无效的作品类型"));
    }
    if let Some(ext_target) = parse_external_rel(rel_or_name) {
        let canon = normalized_abs_path(&ext_target);
        let allow = ExternalAllowList::load(paths);
        if !canon.is_file() || !allow.allows_work_file(&canon) {
            return Err(AppError::NotFound("找不到指定作品文件".to_string()));
        }
        let meta_file = canon.with_extension("meta.json");
        if let Ok(text) = fs::read_to_string(&meta_file) {
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                if v.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                    return Ok(json!({"ok": true, "meta": v}));
                }
            }
        }
        // 旧版外部作品可能没有 .meta.json：回退历史条目 / 作品台账摘要，保证打开与复用不报错。
        if let Some(history_entry) = find_history_entry_for_path(paths, &canon) {
            return Ok(json!({"ok": true, "meta": history_entry}));
        }
        if let Some(rec) = find_generated_work_for_path(paths, &canon) {
            return Ok(json!({"ok": true, "meta": registry_meta_value(&rec)}));
        }
        return Ok(json!({"ok": true, "meta": {}}));
    }
    let folder = match kind_norm.as_str() {
        "swap" => "swaps",
        "video" => "videos",
        "image" => "images",
        "upscale" => "upscales",
        _ => return Err(AppError::invalid("无效的作品类型")),
    };
    let base = paths.output_dir.join(folder);
    let raw = rel_or_name.trim().replace('\\', "/");
    let cleaned = raw.trim_start_matches('/');
    let prefix = format!("{}/", folder);
    let rel = cleaned.strip_prefix(prefix.as_str()).unwrap_or(cleaned);
    let target = AppPaths::safe_join(&base, rel)?;
    if !target.is_file() || !crate::paths::is_within_dir(&target, &base) {
        return Err(AppError::NotFound("找不到指定作品文件".to_string()));
    }
    let meta_file = target.with_extension("meta.json");
    let meta_obj: Value = fs::read_to_string(&meta_file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(json!({}));
    Ok(json!({"ok": true, "meta": meta_obj}))
}

/// /api/gallery：列出各类型作品（含尺寸/metadata/URL）。
/// BASE-03：取消 40/24 硬截断（改 500 上限），支持 page/page_size 分页 + 5 字段。
/// `page`/`page_size` 为 0 时返回旧形状 {items,total}（向后兼容 guard 容错）。
pub fn list_gallery(paths: &AppPaths, kind: &str, page: usize, page_size: usize) -> AppResult<Value> {
    list_gallery_ex(paths, kind, page, page_size, false)
}

/// 清空 /api/gallery 列表缓存（新增/删除/收藏变更后调用）。
pub fn invalidate_gallery_cache() {
    GALLERY_CACHE_GEN.fetch_add(1, CacheOrdering::AcqRel);
    let mut g = GALLERY_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    *g = None;
}

fn is_dir_link(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (meta.file_attributes() & 0x400) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn signature_dir(
    dir: &Path,
    h: &mut std::collections::hash_map::DefaultHasher,
    depth: usize,
    visited: &mut HashSet<String>,
    budget: &mut usize,
) {
    if depth > 16 || *budget == 0 {
        2u8.hash(h);
        return;
    }
    let Ok(meta) = fs::metadata(dir) else {
        0u8.hash(h);
        return;
    };
    let key = fs::canonicalize(dir)
        .map(|p| crate::paths::path_key(&p))
        .unwrap_or_else(|_| crate::paths::path_key(dir));
    if !visited.insert(key) {
        3u8.hash(h);
        return;
    }
    *budget = (*budget).saturating_sub(1);
    1u8.hash(h);
    meta.len().hash(h);
    if let Ok(t) = meta.modified() {
        if let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) {
            d.as_nanos().hash(h);
        }
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut child_dirs: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if let Ok(smeta) = fs::symlink_metadata(&p) {
            if smeta.is_dir() && !is_dir_link(&smeta) {
                child_dirs.push(p);
            }
        }
    }
    // 排序保证目录枚举顺序不影响指纹。
    child_dirs.sort();
    for child in child_dirs {
        signature_dir(&child, h, depth + 1, visited, budget);
    }
}

/// 根目录/各作品目录的轻量变更指纹（不 stat 每个文件；递归子目录元数据以感知子目录新增作品）。
/// 收藏文件不参与指纹：收藏状态在查询时动态读取，避免收藏切换触发整表重扫。
fn gallery_signature(paths: &AppPaths) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    paths.output_dir.to_string_lossy().to_ascii_lowercase().hash(&mut h);
    let mut visited: HashSet<String> = HashSet::new();
    let mut budget = 1024usize;
    // 4 个作品目录递归子目录（修复子目录新增作品指纹不变）。
    // P-7-1：缩略图缓存目录不参与基线签名；缩略图可用性在查询时按条目动态填充，
    // 避免每生成一张缩略图就使整份作品缓存失效并触发全量重扫。
    for (folder, recurse) in [
        ("swaps", true),
        ("videos", true),
        ("images", true),
        ("upscales", true),
    ] {
        folder.hash(&mut h);
        let dir = paths.output_dir.join(folder);
        if recurse {
            signature_dir(&dir, &mut h, 0, &mut visited, &mut budget);
        } else {
            match fs::metadata(&dir) {
                Ok(m) => {
                    1u8.hash(&mut h);
                    m.len().hash(&mut h);
                    if let Ok(t) = m.modified() {
                        if let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) {
                            d.as_nanos().hash(&mut h);
                        }
                    }
                }
                Err(_) => 0u8.hash(&mut h),
            }
        }
    }
    // 作品台账 / 历史 / 外部目录白名单变化会影响外部作品合并结果，纳入指纹。
    for file in [
        generated_works_file(paths),
        paths.history_file.clone(),
        external_output_dirs_file(paths),
    ] {
        file.to_string_lossy().to_ascii_lowercase().hash(&mut h);
        match fs::metadata(&file) {
            Ok(m) => {
                1u8.hash(&mut h);
                m.len().hash(&mut h);
                if let Ok(t) = m.modified() {
                    if let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) {
                        d.as_nanos().hash(&mut h);
                    }
                }
            }
            Err(_) => 0u8.hash(&mut h),
        }
    }
    h.finish()
}

/// P-7-1：按缓存条目的静态字段推导缩略图缓存相对路径，不依赖扫描时 thumb_url。
fn item_thumb_cache_rel(item: &Value) -> Option<String> {
    let external = item.get("external").and_then(|v| v.as_bool()) == Some(true);
    let path_raw = item.get("path").and_then(|v| v.as_str()).unwrap_or("");
    if path_raw.trim().is_empty() {
        return None;
    }
    let normalized = crate::paths::strip_verbatim_prefix(Path::new(path_raw));
    let key = if external {
        format!("external:{}", crate::paths::path_key(&normalized))
    } else {
        let kind = item.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let folder = match kind {
            "swap" => "swaps",
            "video" => "videos",
            "image" => "images",
            "upscale" => "upscales",
            _ => return None,
        };
        let rel = item.get("rel").and_then(|v| v.as_str()).unwrap_or("").replace('\\', "/");
        if rel.is_empty() || rel.starts_with("__external__/") {
            return None;
        }
        format!("{}/{}", folder, rel)
    };
    let stamp = item
        .get("file_stamp")
        .and_then(|v| v.as_str())
        .and_then(|s| u64::from_str_radix(s.trim(), 16).ok())
        .filter(|s| *s != 0)
        .unwrap_or_else(|| file_stamp(&normalized));
    if stamp == 0 {
        return None;
    }
    Some(thumb_cache_rel(&key, stamp))
}

fn cached_thumb_url_for_item(paths: &AppPaths, item: &Value) -> String {
    let Some(rel_thumb) = item_thumb_cache_rel(item) else {
        return String::new();
    };
    if paths.output_dir.join(&rel_thumb).is_file() {
        outputs_url(&rel_thumb)
    } else {
        String::new()
    }
}

fn clone_gallery_item_with_star(paths: &AppPaths, item: &Value, starred: bool) -> Value {
    let mut cloned = item.clone();
    let thumb_url = cached_thumb_url_for_item(paths, item);
    if let Some(obj) = cloned.as_object_mut() {
        obj.insert("starred".to_string(), Value::Bool(starred));
        obj.insert("thumb_url".to_string(), Value::String(thumb_url));
    }
    cloned
}

/// 在基线缓存上做 kind/starred_only 内存过滤与分页，不重扫目录、不重新探测尺寸/生成 URL。
fn query_cached_gallery(
    paths: &AppPaths,
    by_kind: &HashMap<&'static str, Vec<Value>>,
    want: &str,
    stars_map: &HashMap<String, String>,
    starred_only: bool,
    page: usize,
    page_size: usize,
) -> Value {
    let known = ["swap", "video", "image", "upscale"].contains(&want);
    let mut base_refs: Vec<&Value> = if known {
        by_kind
            .get(want)
            .map(|items| items.iter().collect())
            .unwrap_or_default()
    } else {
        let mut merged: Vec<&Value> = Vec::new();
        for item_kind in ["swap", "video", "image", "upscale"] {
            if let Some(items) = by_kind.get(item_kind) {
                merged.extend(items.iter());
            }
        }
        merged.sort_by(|a, b| {
            let am = a.get("mtime").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let bm = b.get("mtime").and_then(|v| v.as_f64()).unwrap_or(0.0);
            bm.partial_cmp(&am).unwrap_or(std::cmp::Ordering::Equal)
        });
        merged.truncate(500);
        merged
    };
    let filtered: Vec<(&Value, bool)> = base_refs
        .drain(..)
        .filter_map(|it| {
            let kind = it.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let rel = it.get("rel").and_then(|v| v.as_str()).unwrap_or("");
            let starred = stars_map.contains_key(&gallery_star_key(kind, rel));
            if starred_only && !starred {
                None
            } else {
                Some((it, starred))
            }
        })
        .collect();
    let total = filtered.len();
    if page >= 1 && page_size >= 1 {
        let ps = page_size.max(1).min(100);
        let total_pages = (total + ps - 1) / ps;
        let cur = page.min(total_pages.max(1));
        let start = (cur - 1) * ps;
        let page_items: Vec<Value> = filtered
            .iter()
            .skip(start)
            .take(ps)
            .map(|(it, starred)| clone_gallery_item_with_star(paths, it, *starred))
            .collect();
        return json!({
            "items": page_items,
            "page": cur,
            "page_size": ps,
            "total": total,
            "total_pages": total_pages.max(1),
            "has_more": cur < total_pages,
        });
    }
    let items: Vec<Value> = filtered
        .iter()
        .map(|(it, starred)| clone_gallery_item_with_star(paths, it, *starred))
        .collect();
    json!({"items": items, "total": total})
}

/// R6-05：缓存命中的外部作品若被外部程序删除/覆盖，文件戳会变化；
/// 仅需校验本次查询 kind 的外部条目，发现不一致就放弃缓存重扫。
fn cached_external_items_changed(by_kind: &HashMap<&'static str, Vec<Value>>, want: &str) -> bool {
    let known = ["swap", "video", "image", "upscale"].contains(&want);
    for item_kind in ["swap", "video", "image", "upscale"] {
        if known && item_kind != want {
            continue;
        }
        let Some(items) = by_kind.get(item_kind) else {
            continue;
        };
        for item in items {
            if item.get("external").and_then(|v| v.as_bool()) != Some(true) {
                continue;
            }
            let path_raw = item.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if path_raw.trim().is_empty() {
                return true;
            }
            let stamp = file_stamp(Path::new(path_raw));
            let expected = item.get("file_stamp").and_then(|v| v.as_str()).unwrap_or("");
            if stamp == 0 || format!("{:016x}", stamp) != expected {
                return true;
            }
        }
    }
    false
}

fn annotate_gallery_pending(mut value: Value) -> Value {
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "thumbs_pending".to_string(),
            Value::Bool(thumb_prefetch_pending()),
        );
    }
    value
}

/// v0.5.2：带 `starred_only` 过滤的画廊列表。
/// 兼容旧调用方（不广播缩略图事件）；生产路由使用 `list_gallery_ex_with_events`。
pub fn list_gallery_ex(
    paths: &AppPaths,
    kind: &str,
    page: usize,
    page_size: usize,
    starred_only: bool,
) -> AppResult<Value> {
    list_gallery_ex_with_events(paths, kind, page, page_size, starred_only, None)
}

/// R7-05 / P-7-2：带事件总线的画廊列表；后台缩略图队列排空时广播刷新事件。
pub fn list_gallery_ex_with_events(
    paths: &AppPaths,
    kind: &str,
    page: usize,
    page_size: usize,
    starred_only: bool,
    events: Option<Arc<EventBus>>,
) -> AppResult<Value> {
    let want = kind.trim().to_ascii_lowercase();
    let per_limit = 500usize; // BASE-03：服务端 500 上限（源码为准）。
    let root_key = paths.output_dir.to_string_lossy().to_ascii_lowercase();
    let generation = GALLERY_CACHE_GEN.load(CacheOrdering::Acquire);
    let sig = gallery_signature(paths);
    // 收藏状态体积很小、变更频繁：每次查询读取最新收藏文件，再在基线缓存上内存过滤。
    let stars_map = load_gallery_stars(paths);
    if let Ok(guard) = GALLERY_CACHE.lock() {
        if let Some(entry) = guard.as_ref() {
            if entry.root == root_key
                && entry.sig == sig
                && !cached_external_items_changed(&entry.by_kind, &want)
            {
                let result = query_cached_gallery(
                    paths,
                    &entry.by_kind,
                    &want,
                    &stars_map,
                    starred_only,
                    page,
                    page_size,
                );
                return Ok(annotate_gallery_pending(result));
            }
        }
    }
    let folders = [
        ("swaps", "swap"),
        ("videos", "video"),
        ("images", "image"),
        ("upscales", "upscale"),
    ];
    let folder_prev_cache = file_meta_cache()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let mut next_file_cache: HashMap<String, CachedFileMeta> = HashMap::new();
    let mut visited_dirs: HashSet<String> = HashSet::new();
    let mut scan_budget = 50_000usize;
    let mut by_kind: HashMap<&'static str, Vec<Value>> = HashMap::new();
    let mut merged_by_kind: HashMap<&'static str, Vec<(f64, Value)>> = HashMap::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    for (folder, item_kind) in folders {
        let dir = paths.output_dir.join(folder);
        let mut folder_items: Vec<(f64, Value)> = Vec::new();
        if dir.is_dir() {
            collect_files(
                paths,
                &dir,
                &dir,
                folder,
                item_kind,
                &mut folder_items,
                &folder_prev_cache,
                &mut next_file_cache,
                &mut visited_dirs,
                0,
                &mut scan_budget,
            )?;
        }
        for (_, item) in &folder_items {
            if let Some(p) = item.get("path").and_then(|v| v.as_str()) {
                seen_paths.insert(crate::paths::path_key(Path::new(p)));
            }
        }
        merged_by_kind.insert(item_kind, folder_items);
    }
    // 合并作品台账 / 历史记录中的外部输出目录生成作品（以及内部桶之外已记录的作品）。
    let external_by_kind = collect_external_works(paths, &seen_paths);
    for (item_kind, ext_items) in external_by_kind {
        let entry = merged_by_kind.entry(item_kind).or_default();
        entry.extend(ext_items);
    }
    for item_kind in ["swap", "video", "image", "upscale"] {
        let mut folder_items = merged_by_kind.remove(item_kind).unwrap_or_default();
        folder_items.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let items: Vec<Value> = folder_items
            .into_iter()
            .take(per_limit)
            .map(|(_, item)| item)
            .collect();
        by_kind.insert(item_kind, items);
    }
    // 扫描期间若有写入/删除使 generation 变化，则不用本次结果覆盖缓存。
    let generation_stable = GALLERY_CACHE_GEN.load(CacheOrdering::Acquire) == generation;
    if generation_stable {
        if let Ok(mut guard) = file_meta_cache().lock() {
            *guard = next_file_cache;
        }
        if let Ok(mut guard) = GALLERY_CACHE.lock() {
            *guard = Some(GalleryCacheEntry {
                root: root_key,
                sig,
                by_kind: by_kind.clone(),
            });
        }
    }
    // P-7-1 / P-7-2：全量扫描时按 mtime 倒序（越靠前越可能是首屏可见作品）为缺失缩略图的作品
    // 入后台队列，最多 80 张；缩略图生成不再改变基线签名，因此不会触发反复全量扫描。
    let mut missing_thumbs: Vec<(f64, PathBuf)> = Vec::new();
    for items in by_kind.values() {
        for item in items {
            if !item.get("thumb_url").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
                continue;
            }
            if let Some(p) = item.get("path").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                let mtime = item.get("mtime").and_then(|v| v.as_f64()).unwrap_or(0.0);
                missing_thumbs.push((mtime, PathBuf::from(p)));
            }
        }
    }
    missing_thumbs.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let targets: Vec<PathBuf> = missing_thumbs.into_iter().take(80).map(|(_, p)| p).collect();
    if !targets.is_empty() {
        let _ = queue_thumb_prefetch(paths, &targets, events);
    }
    Ok(annotate_gallery_pending(query_cached_gallery(
        paths,
        &by_kind,
        &want,
        &stars_map,
        starred_only,
        page,
        page_size,
    )))
}

const MAX_GALLERY_SCAN_DEPTH: usize = 24;

#[allow(clippy::too_many_arguments)]
fn collect_files(
    paths: &AppPaths,
    base: &Path,
    dir: &Path,
    folder: &str,
    item_kind: &str,
    out: &mut Vec<(f64, Value)>,
    prev_cache: &HashMap<String, CachedFileMeta>,
    next_cache: &mut HashMap<String, CachedFileMeta>,
    visited_dirs: &mut HashSet<String>,
    depth: usize,
    budget: &mut usize,
) -> AppResult<()> {
    if depth > MAX_GALLERY_SCAN_DEPTH || *budget == 0 {
        return Ok(());
    }
    let dir_key = fs::canonicalize(dir)
        .map(|p| crate::paths::path_key(&p))
        .unwrap_or_else(|_| crate::paths::path_key(dir));
    if !visited_dirs.insert(dir_key) {
        return Ok(());
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return Ok(()),
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            return Ok(());
        }
        let path = entry.path();
        let entry_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        // 隐藏临时文件/目录（.tela-render-*、.meta.*.tmp 等）不进入画廊。
        if entry_name.starts_with('.') {
            continue;
        }
        // R4-07：不跟随 symlink/junction（防环），限制深度与文件总数，跳过 cache 目录。
        let smeta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if smeta.is_dir() {
            if is_dir_link(&smeta) || entry_name.eq_ignore_ascii_case("cache") {
                continue;
            }
            collect_files(
                paths,
                base,
                &path,
                folder,
                item_kind,
                out,
                prev_cache,
                next_cache,
                visited_dirs,
                depth + 1,
                budget,
            )?;
            continue;
        }
        if is_dir_link(&smeta) || !smeta.is_file() {
            continue;
        }
        *budget = (*budget).saturating_sub(1);

        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        // R7-06：与外部作品白名单/JPEG 头探测保持一致，内置桶也必须识别 .jpeg。
        if !gallery_ext_allowed(&ext) {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        if name.ends_with("_orig_ref.mp4") {
            continue;
        }
        // 旧版末帧 PNG 可能残留在 videos/swaps：非 images 目录的 *_lastframe.png 不作为作品展示。
        if folder != "images" && name.ends_with("_lastframe.png") {
            continue;
        }
        let rel = path
            .strip_prefix(base)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let mtime = smeta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let size_mb = smeta.len() as f64 / 1_048_576.0;

        let cache_key = crate::paths::path_key(&path);
        let file_sig = metadata_sig(&smeta);
        let meta_file = path.with_extension("meta.json");
        let meta_sig = path_sig(&meta_file);
        let cached = prev_cache
            .get(&cache_key)
            .filter(|c| c.file_sig == file_sig && c.meta_sig == meta_sig)
            .cloned();
        let (static_item, source_input) = if let Some(c) = cached {
            next_cache.insert(cache_key, c.clone());
            (c.static_item, c.source_input)
        } else {
            // 读取 .meta.json
            let mut meta_obj = json!({});
            if let Ok(text) = fs::read_to_string(&meta_file) {
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    meta_obj = v;
                }
            }
            let params_meta = meta_obj.get("params").cloned().unwrap_or(json!({}));
            let raw_sz = params_meta
                .get("size")
                .or_else(|| meta_obj.get("size"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let mut gw = 0;
            let mut gh = 0;
            if let Some((w, h)) = raw_sz.to_ascii_lowercase().split_once('x') {
                gw = w.trim().parse().unwrap_or(0);
                gh = h.trim().parse().unwrap_or(0);
            }
            // P2-06：EXIF orientation 探测，6/8 等旋转方向交换宽高。
            // P1-1：JPEG 一次头部扫描同时取 EXIF 与尺寸；PNG/WebP 仅读文件头，不再整文件 fs::read。
            let (exif_orientation, dims) = if ext == "jpg" || ext == "jpeg" {
                let (dims, orientation) = probe_jpeg_meta(&path);
                (orientation, dims)
            } else if (gw <= 0 || gh <= 0) && (ext == "png" || ext == "webp") {
                let (w, h) = probe_image_dimensions(&path);
                (1, Some((w, h)))
            } else {
                (1, None)
            };
            if gw <= 0 || gh <= 0 {
                if let Some((w, h)) = dims {
                    gw = w;
                    gh = h;
                }
            }
            let rotates = matches!(exif_orientation, 5 | 6 | 7 | 8);
            let (disp_w, disp_h) = if rotates { (gh, gw) } else { (gw, gh) };
            let (aspect, orientation) = classify_aspect(disp_w, disp_h, item_kind);
            let time_str = Local
                .timestamp_opt(mtime as i64, 0)
                .single()
                .map(|dt| dt.format("%m-%d %H:%M").to_string())
                .unwrap_or_default();

            let stamp = file_stamp_from_meta(&smeta);
            let rel_url = format!("{}/{}", folder, rel);
            let orig_pair = path.with_file_name(format!(
                "{}_orig_ref.mp4",
                path.file_stem().and_then(|s| s.to_str()).unwrap_or("")
            ));
            let orig_url = if orig_pair.is_file() {
                outputs_url(&format!(
                    "{}/{}",
                    folder,
                    orig_pair
                        .strip_prefix(base)
                        .unwrap_or(&orig_pair)
                        .to_string_lossy()
                        .replace('\\', "/")
                ))
            } else {
                String::new()
            };

            // v0.5.2：耗时回填（.meta.json -> elapsed_sec/elapsed_text）+ 收藏 + 缩略图 URL。
            let elapsed_sec = meta_obj
                .get("elapsed_sec")
                .and_then(|v| v.as_f64())
                .or_else(|| meta_obj.get("meta").and_then(|m| m.get("elapsed_sec")).and_then(|v| v.as_f64()))
                .unwrap_or(0.0);
            let elapsed_text = meta_obj
                .get("elapsed_text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let source_input = if item_kind == "upscale" {
                meta_upscale_input_path(&meta_obj)
            } else {
                String::new()
            };
            let compact_meta = compact_gallery_meta(&meta_obj);
            let item = json!({
                "kind": item_kind,
                "name": name,
                "rel": rel,
                "path": path.to_string_lossy(),
                "url": outputs_url(&rel_url),
                "orig_url": orig_url,
                "source_url": "",
                "source_name": "",
                "thumb_url": "",
                "starred": false,
                "file_stamp": format!("{:016x}", stamp),
                "elapsed_sec": elapsed_sec,
                "elapsed_text": elapsed_text,
                "mtime": mtime,
                "time_str": time_str,
                "size_mb": (size_mb * 100.0).round() / 100.0,
                "width": disp_w,
                "height": disp_h,
                "aspect": aspect,
                "orientation": orientation,
                "exif_orientation": exif_orientation,
                "meta": compact_meta,
            });
            let entry = CachedFileMeta {
                file_sig,
                meta_sig,
                static_item: item,
                source_input,
            };
            next_cache.insert(cache_key, entry.clone());
            (entry.static_item, entry.source_input)
        };

        let mut item = static_item;
        if let Some(obj) = item.as_object_mut() {
            // 动态字段不进入指纹缓存：缩略图缓存目录变化后可即时反映。
            obj.insert("thumb_url".to_string(), json!(thumb_url_if_cached(paths, &path)));
            if item_kind == "upscale" {
                let (source_url, source_name) = if source_input.is_empty() {
                    (String::new(), String::new())
                } else {
                    // P-4：画廊扫描只查已有缓存，不在这里同步复制外部大文件。
                    upscale_source_url(paths, &source_input, false)
                };
                obj.insert("source_url".to_string(), json!(source_url));
                obj.insert("source_name".to_string(), json!(source_name));
            }
            obj.insert("starred".to_string(), Value::Bool(false));
        }
        out.push((mtime, item));
    }
    Ok(())
}

fn gallery_kind_norm(kind: &str) -> Option<&'static str> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "swap" => Some("swap"),
        "video" => Some("video"),
        "image" => Some("image"),
        "upscale" => Some("upscale"),
        _ => None,
    }
}

fn gallery_ext_allowed(ext: &str) -> bool {
    ["png", "jpg", "jpeg", "webp", "mp4", "mov", "mkv", "webm"].contains(&ext)
}

fn infer_gallery_kind_from_ext(ext: &str) -> Option<&'static str> {
    match ext {
        "png" | "jpg" | "jpeg" | "webp" => Some("image"),
        "mp4" | "mov" | "mkv" | "webm" => Some("video"),
        _ => None,
    }
}

fn parse_size_pair(raw: &str) -> (i32, i32) {
    if let Some((w, h)) = raw.trim().to_ascii_lowercase().split_once('x') {
        return (
            w.trim().parse::<i32>().unwrap_or(0),
            h.trim().parse::<i32>().unwrap_or(0),
        );
    }
    (0, 0)
}

struct ExternalWorkCandidate {
    path: PathBuf,
    stamp: u64,
    kind: &'static str,
    history: Option<Value>,
    record: Option<GeneratedWorkRecord>,
}

/// 收集生成作品：合并持久化作品台账（_generated_works.json）与历史记录中的 done 产物，
/// 让自定义外部输出目录中的作品也出现在「资产中心-作品」并生成缩略图。
/// 返回按 kind 分组、尚未按 mtime 排序的 (mtime, item) 列表。
fn collect_external_works(
    paths: &AppPaths,
    seen_paths: &HashSet<String>,
) -> HashMap<&'static str, Vec<(f64, Value)>> {
    let mut candidates: HashMap<String, ExternalWorkCandidate> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    // P-2：白名单只在扫描开始时加载并 canonicalize 一次，后续候选校验全部复用。
    let allow = ExternalAllowList::load(paths);

    let add_candidate = |candidates: &mut HashMap<String, ExternalWorkCandidate>,
                         order: &mut Vec<String>,
                         raw_path: &str,
                         kind_hint: &str,
                         history: Option<Value>,
                         record: Option<GeneratedWorkRecord>| {
        let raw = raw_path.trim();
        if raw.is_empty() || raw.contains('\0') {
            return;
        }
        let p = normalized_abs_path(Path::new(raw));
        let Ok(smeta) = fs::metadata(&p) else {
            return;
        };
        if !smeta.is_file() {
            return;
        }
        let stamp = file_stamp_from_meta(&smeta);
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !gallery_ext_allowed(&ext) {
            return;
        }
        let kind = gallery_kind_norm(kind_hint)
            .or_else(|| infer_gallery_kind_from_ext(&ext));
        let Some(kind) = kind else { return };
        if !allow.allows(&p) {
            return;
        }
        let key = crate::paths::path_key(&p);
        if seen_paths.contains(&key) {
            return;
        }
        if let Some(existing) = candidates.get_mut(&key) {
            if existing.history.is_none() && history.is_some() {
                existing.history = history;
            }
            if existing.record.is_none() && record.is_some() {
                existing.record = record;
            }
            return;
        }
        order.push(key.clone());
        candidates.insert(
            key,
            ExternalWorkCandidate {
                path: p,
                stamp,
                kind,
                history,
                record,
            },
        );
    };

    // 1) 历史记录回填：升级前已在外部目录生成的作品没有台账记录，也能立即显示。
    if let Ok(raw) = fs::read_to_string(&paths.history_file) {
        if let Ok(arr) = serde_json::from_str::<Vec<Value>>(&raw) {
            for item in arr {
                let status = item
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("done");
                if !status.eq_ignore_ascii_case("done") {
                    continue;
                }
                let Some(out_path) = item
                    .get("output_path")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                else {
                    continue;
                };
                let kind_hint = item
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                add_candidate(
                    &mut candidates,
                    &mut order,
                    &out_path,
                    &kind_hint,
                    Some(item),
                    None,
                );
            }
        }
    }
    // 2) 作品台账：新生成任务完成时立即写入，优先于历史记录中的旧字段。
    for rec in load_generated_works(paths) {
        let rec_path = rec.path.clone();
        let rec_kind = rec.kind.clone();
        add_candidate(
            &mut candidates,
            &mut order,
            &rec_path,
            &rec_kind,
            None,
            Some(rec),
        );
    }

    let mut out: HashMap<&'static str, Vec<(f64, Value)>> = HashMap::new();
    // P-7-2：缺失缩略图的预取统一在 list_gallery_ex_with_events 合并完全部作品后按 mtime 排序入队，
    // 避免外部候选 HashMap 无序导致首屏/旧作品乱序排队。
    for key in order {
        let Some(c) = candidates.remove(&key) else { continue };
        if let Some((mtime, item)) = build_external_gallery_item(
            paths,
            &c.path,
            c.kind,
            c.history.as_ref(),
            c.record.as_ref(),
            c.stamp,
            &allow,
        ) {
            out.entry(c.kind).or_default().push((mtime, item));
        }
    }
    out
}

fn build_external_gallery_item(
    paths: &AppPaths,
    path: &Path,
    kind: &'static str,
    history: Option<&Value>,
    record: Option<&GeneratedWorkRecord>,
    stamp: u64,
    allow: &ExternalAllowList,
) -> Option<(f64, Value)> {
    let smeta = fs::metadata(path).ok()?;
    if !smeta.is_file() {
        return None;
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
    if name.is_empty() || name.starts_with('.') {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let meta_file = path.with_extension("meta.json");
    let mut meta_obj = fs::read_to_string(&meta_file)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_else(|| json!({}));
    let meta_from_file = meta_obj
        .as_object()
        .map(|o| !o.is_empty())
        .unwrap_or(false);
    if !meta_from_file {
        meta_obj = if let Some(h) = history {
            let params = h.get("params").cloned().unwrap_or_else(|| json!({}));
            let seed = h
                .get("seed")
                .or_else(|| params.get("seed"))
                .cloned()
                .unwrap_or_else(|| json!(-1));
            json!({
                "ok": true,
                "kind": kind,
                "name": name,
                "seed": seed,
                "elapsed_sec": h.get("elapsed_sec").cloned().unwrap_or_else(|| json!(0.0)),
                "elapsed_text": h.get("elapsed_text").cloned().unwrap_or_else(|| json!("")),
                "finished_at": h.get("finished_at").cloned().unwrap_or_else(|| json!("")),
                "params": params,
            })
        } else if let Some(rec) = record {
            let mut v = registry_meta_value(rec);
            if let Some(obj) = v.as_object_mut() {
                obj.remove("ok");
            }
            v
        } else {
            json!({})
        };
    }
    let elapsed_sec = meta_obj
        .get("elapsed_sec")
        .and_then(|v| v.as_f64())
        .or_else(|| meta_obj.get("meta").and_then(|m| m.get("elapsed_sec")).and_then(|v| v.as_f64()))
        .or_else(|| record.map(|r| r.elapsed_sec))
        .unwrap_or(0.0);
    let elapsed_text = meta_obj
        .get("elapsed_text")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| record.map(|r| r.elapsed_text.clone()))
        .unwrap_or_default();
    let raw_size = meta_obj
        .get("size")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| {
            meta_obj
                .get("params")
                .and_then(|p| p.get("size"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .or_else(|| record.map(|r| r.size.clone()))
        .unwrap_or_default();
    let mut gw = if meta_from_file {
        meta_obj.get("width").and_then(|v| v.as_i64()).unwrap_or(0) as i32
    } else {
        0
    };
    let mut gh = if meta_from_file {
        meta_obj.get("height").and_then(|v| v.as_i64()).unwrap_or(0) as i32
    } else {
        0
    };
    // 无侧车 meta 的图片以磁盘文件头尺寸为准，避免文件被外部覆盖后仍显示台账/历史中的旧尺寸（R6-05）。
    let prefer_probe = !meta_from_file && matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp");
    if !prefer_probe && (gw <= 0 || gh <= 0) {
        let (sw, sh) = parse_size_pair(&raw_size);
        if sw > 0 && sh > 0 {
            gw = sw;
            gh = sh;
        }
    }
    let mut exif_orientation = 1;
    if prefer_probe || gw <= 0 || gh <= 0 {
        let dims = if ext == "jpg" || ext == "jpeg" {
            let (dims, orient) = probe_jpeg_meta(path);
            exif_orientation = orient;
            dims
        } else if ext == "png" || ext == "webp" {
            let (w, h) = probe_image_dimensions(path);
            Some((w, h))
        } else {
            None
        };
        if let Some((w, h)) = dims {
            if w > 0 && h > 0 {
                gw = w;
                gh = h;
            }
        }
    }
    if gw <= 0 || gh <= 0 {
        if let Some(rec) = record {
            if rec.width > 0 && rec.height > 0 {
                gw = rec.width as i32;
                gh = rec.height as i32;
            }
        }
    }
    let rotates = matches!(exif_orientation, 5 | 6 | 7 | 8);
    let (disp_w, disp_h) = if rotates { (gh, gw) } else { (gw, gh) };
    let (aspect, orientation) = classify_aspect(disp_w, disp_h, kind);
    let mtime = smeta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let size_mb = smeta.len() as f64 / 1_048_576.0;
    let time_str = Local
        .timestamp_opt(mtime as i64, 0)
        .single()
        .map(|dt| dt.format("%m-%d %H:%M").to_string())
        .unwrap_or_default();
    let orig_pair = path.with_file_name(format!(
        "{}_orig_ref.mp4",
        path.file_stem().and_then(|s| s.to_str()).unwrap_or("")
    ));
    let orig_url = if orig_pair.is_file() {
        outputs_external_url(&orig_pair)
    } else {
        String::new()
    };
    let source_input = if kind == "upscale" {
        meta_upscale_input_path(&meta_obj)
    } else {
        String::new()
    };
    let (source_url, source_name) = if kind == "upscale" && !source_input.is_empty() {
        upscale_source_url(paths, &source_input, false)
    } else {
        (String::new(), String::new())
    };
    let thumb_url = thumb_url_if_cached_with_stamp(paths, path, stamp, Some(allow));
    let compact_meta = compact_gallery_meta(&meta_obj);
    let item = json!({
        "kind": kind,
        "name": name,
        "rel": external_rel_token(path),
        "path": path.to_string_lossy(),
        "file_stamp": format!("{:016x}", stamp),
        "url": outputs_external_url(path),
        "orig_url": orig_url,
        "source_url": source_url,
        "source_name": source_name,
        "thumb_url": thumb_url,
        "starred": false,
        "elapsed_sec": elapsed_sec,
        "elapsed_text": elapsed_text,
        "mtime": mtime,
        "time_str": time_str,
        "size_mb": (size_mb * 100.0).round() / 100.0,
        "width": disp_w,
        "height": disp_h,
        "aspect": aspect,
        "orientation": orientation,
        "exif_orientation": exif_orientation,
        "meta": compact_meta,
        "external": true,
    });
    Some((mtime, item))
}

/// /api/gallery/delete：删除作品（路径穿越防护）。
pub fn gallery_delete(paths: &AppPaths, kind: &str, rel_or_name: &str) -> AppResult<Value> {
    let kind_norm = kind.trim().to_ascii_lowercase();
    let folder = match kind_norm.as_str() {
        "swap" => "swaps",
        "video" => "videos",
        "image" => "images",
        "upscale" => "upscales",
        _ => return Err(AppError::invalid("无效的作品类型")),
    };
    if let Some(ext_target) = parse_external_rel(rel_or_name) {
        return gallery_delete_external(paths, &kind_norm, &ext_target, rel_or_name);
    }
    let base_dir = paths.output_dir.join(folder);
    let target = AppPaths::safe_join(&base_dir, rel_or_name)?;
    if !target.is_file() || !crate::paths::is_within_dir(&target, &base_dir) {
        return Err(AppError::NotFound("找不到指定作品文件".to_string()));
    }
    let deleted_path = normalized_abs_path(&target);
    let meta = target.with_extension("meta.json");
    let meta_obj: Value = fs::read_to_string(&meta)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}));
    // B16：删除作品时同步清理对应缩略图缓存。
    if let Some(cache_key) = thumb_cache_key_for(paths, &target) {
        let stamp = file_stamp(&target);
        let thumb_rel = thumb_cache_rel(&cache_key, stamp);
        let thumb_path = paths.output_dir.join(&thumb_rel);
        if thumb_path.is_file() {
            let _ = fs::remove_file(&thumb_path);
        }
    }
    fs::remove_file(&target)?;
    // 同步删除 .meta.json 与 _orig_ref.mp4。
    let mut deleted = vec![target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string()];
    if meta.is_file() {
        let _ = fs::remove_file(&meta);
        deleted.push(
            meta.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string(),
        );
    }
    let stem = target.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let orig = target.with_file_name(format!("{}_orig_ref.mp4", stem));
    if orig.is_file() {
        let _ = fs::remove_file(&orig);
    }
    // B16：超分作品删除时清理外部输入素材在 upscale_sources 下的缓存副本（按路径哈希前缀匹配）。
    if folder == "upscales" {
        cleanup_upscale_source_cache(paths, &meta_obj);
    }
    // 触发一次受节流保护的缩略图缓存清理。
    maybe_prune_thumb_cache(&paths.output_dir.join("cache").join("thumbs"));
    // v0.5.2：同步清理该作品的收藏记录（锁内重读-修改-原子保存，避免并发竞态）。
    if let Ok(rel) = target.strip_prefix(&base_dir) {
        let rel = rel.to_string_lossy().replace('\\', "/");
        let k = kind.trim().to_ascii_lowercase();
        let key = gallery_star_key(&k, &rel);
        let _guard = gallery_stars_lock();
        let mut stars = load_gallery_stars_unlocked(paths);
        if stars.remove(&key).is_some() {
            let _ = save_gallery_stars_unlocked(paths, &stars);
        }
    }
    invalidate_gallery_cache();
    unregister_generated_work(paths, &deleted_path);
    Ok(json!({"ok": true, "deleted": deleted}))
}

/// POST /api/gallery/delete-batch：批量删除作品（逐项复用 gallery_delete，单项失败不阻断其余）。
pub fn gallery_delete_many(paths: &AppPaths, items: &[Value]) -> AppResult<Value> {
    let mut deleted = 0usize;
    let mut failed: Vec<Value> = Vec::new();
    for item in items {
        let kind = item.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let rel = item
            .get("rel")
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if kind.trim().is_empty() || rel.trim().is_empty() {
            failed.push(json!({"kind": kind, "rel": rel, "error": "参数不完整"}));
            continue;
        }
        match gallery_delete(paths, kind, rel) {
            Ok(_) => deleted += 1,
            Err(e) => failed.push(json!({"kind": kind, "rel": rel, "error": e.detail()})),
        }
    }
    Ok(json!({"ok": true, "deleted": deleted, "failed": failed}))
}

/// POST /api/gallery/clear：一键清空作品（kind 缺省/all=全部四种；按桶循环分页枚举直到清空）。
pub fn gallery_clear(paths: &AppPaths, kind: Option<&str>) -> AppResult<Value> {
    let want = kind.unwrap_or("").trim().to_ascii_lowercase();
    let kinds: &[&str] = match want.as_str() {
        "" | "all" | "*" => &["swap", "video", "image", "upscale"],
        "swap" => &["swap"],
        "video" => &["video"],
        "image" => &["image"],
        "upscale" => &["upscale"],
        _ => return Err(AppError::invalid("无效的作品类型")),
    };
    let mut deleted = 0usize;
    let mut failed = 0usize;
    for k in kinds {
        // 单桶分页循环重扫兜底超过单页上限的历史目录；某轮无成功删除即停止避免死循环。
        for _pass in 0..512 {
            let val = match list_gallery(paths, k, 0, 0) {
                Ok(v) => v,
                Err(_) => break,
            };
            let rels: Vec<String> = val
                .get("items")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|it| {
                            it.get("rel")
                                .or_else(|| it.get("name"))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                        })
                        .collect()
                })
                .unwrap_or_default();
            if rels.is_empty() {
                break;
            }
            let mut round_ok = 0usize;
            let mut round_fail = 0usize;
            for rel in rels {
                match gallery_delete(paths, k, &rel) {
                    Ok(_) => {
                        round_ok += 1;
                        deleted += 1;
                    }
                    Err(_) => {
                        round_fail += 1;
                    }
                }
            }
            if round_ok == 0 {
                // 终止轮：剩余条目均已无法删除，按真实条目数计一次失败（避免跨轮重复累计）。
                failed += round_fail;
                break;
            }
        }
    }
    Ok(json!({"ok": true, "deleted": deleted, "failed": failed}))
}

/// 删除已登记外部输出目录中的生成作品：严格校验白名单后删除文件/侧车/缩略图/台账/收藏记录。
fn gallery_delete_external(
    paths: &AppPaths,
    kind_norm: &str,
    target: &Path,
    rel_raw: &str,
) -> AppResult<Value> {
    let canon = normalized_abs_path(target);
    if !canon.is_file() {
        return Err(AppError::NotFound("找不到指定作品文件".to_string()));
    }
    let allow = ExternalAllowList::load(paths);
    if !allow.allows_work_file(&canon) {
        return Err(AppError::invalid("不允许删除该路径"));
    }
    if let Some(cache_key) = thumb_cache_key_for_allow(paths, &canon, Some(&allow)) {
        let stamp = file_stamp(&canon);
        let thumb_path = paths.output_dir.join(thumb_cache_rel(&cache_key, stamp));
        if thumb_path.is_file() {
            let _ = fs::remove_file(&thumb_path);
        }
    }
    let meta = canon.with_extension("meta.json");
    let meta_obj: Value = fs::read_to_string(&meta)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}));
    fs::remove_file(&canon)?;
    let mut deleted = vec![canon
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string()];
    if meta.is_file() {
        let _ = fs::remove_file(&meta);
        if let Some(n) = meta.file_name().and_then(|n| n.to_str()) {
            deleted.push(n.to_string());
        }
    }
    let stem = canon.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let orig = canon.with_file_name(format!("{}_orig_ref.mp4", stem));
    if orig.is_file() {
        let _ = fs::remove_file(&orig);
    }
    // R6-02：外部超分作品删除时与内置作品对称清理缓存的原素材副本。
    if kind_norm == "upscale" {
        cleanup_upscale_source_cache(paths, &meta_obj);
    }
    maybe_prune_thumb_cache(&paths.output_dir.join("cache").join("thumbs"));
    // 收藏记录可能由 rel token 或规范化 token 保存，两把键都清理。
    let rel_canon = external_rel_token(&canon);
    let rel_raw_norm = rel_raw.trim().replace('\\', "/");
    {
        let _guard = gallery_stars_lock();
        let mut stars = load_gallery_stars_unlocked(paths);
        let mut changed = false;
        for rel_key in [rel_raw_norm.as_str(), rel_canon.as_str()] {
            if stars.remove(&gallery_star_key(kind_norm, rel_key)).is_some() {
                changed = true;
            }
        }
        if changed {
            let _ = save_gallery_stars_unlocked(paths, &stars);
        }
    }
    invalidate_gallery_cache();
    unregister_generated_work(paths, &canon);
    Ok(json!({"ok": true, "deleted": deleted}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_url_mapping() {
        let url = outputs_url("uploads/a.png");
        #[cfg(any(windows, target_os = "android"))]
        assert_eq!(url, "http://tela-output.localhost/uploads/a.png");
        #[cfg(not(any(windows, target_os = "android")))]
        assert_eq!(url, "tela-output://localhost/uploads/a.png");
        assert_eq!(outputs_url("/cache/thumbs/x.jpg"), url.replace("uploads/a.png", "cache/thumbs/x.jpg"));
        // 文件名含 #/?/空格/中文/百分号时逐段编码，避免 URL 截断或二次解码。
        let enc = outputs_url("videos/a#b?c 中文%.mp4");
        assert!(enc.ends_with("/videos/a%23b%3Fc%20%E4%B8%AD%E6%96%87%25.mp4"), "enc={}", enc);
    }

    #[test]
    fn pagination_fields_and_cap() {
        // BASE-03：page/page_size 返回 5 字段，page_size 上限 100。
        let root = std::env::temp_dir().join(format!("tela_gallery_page_{}", std::process::id()));
        let img_dir = root.join("outputs").join("images");
        fs::create_dir_all(&img_dir).unwrap();
        // 造 3 张最小合法 PNG（按 mtime 排序无分页时全部返回）。
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        for i in 0..3 {
            fs::write(img_dir.join(format!("img{}.png", i)), &png).unwrap();
        }
        // from_root 指向 root，output_dir = root/outputs。
        let paths = AppPaths::from_root(root.clone());
        let p1 = list_gallery(&paths, "image", 1, 2).unwrap();
        assert_eq!(p1["page"], 1);
        assert_eq!(p1["page_size"], 2);
        assert_eq!(p1["total"], 3);
        assert_eq!(p1["total_pages"], 2);
        assert_eq!(p1["has_more"], true);
        assert_eq!(p1["items"].as_array().unwrap().len(), 2);
        let p2 = list_gallery(&paths, "image", 2, 2).unwrap();
        assert_eq!(p2["has_more"], false);
        assert_eq!(p2["items"].as_array().unwrap().len(), 1);
        let cap = list_gallery(&paths, "image", 1, 500).unwrap();
        assert_eq!(cap["page_size"], 100, "page_size 必须 clamp 到 100");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_delete_and_clear_gallery() {
        let root = std::env::temp_dir().join(format!(
            "tela_gallery_bulk_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        for (sub, name) in [("images", "a.png"), ("images", "b.png"), ("images", "c.png"), ("videos", "v.mp4"), ("swaps", "s.mp4")] {
            let dir = root.join("outputs").join(sub);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(name), &png).unwrap();
        }
        let paths = AppPaths::from_root(root.clone());
        // 批量删除：2 个存在 + 1 个缺失（缺失报错不阻断其余）。
        let r = gallery_delete_many(
            &paths,
            &[
                json!({"kind": "image", "rel": "a.png"}),
                json!({"kind": "image", "rel": "b.png"}),
                json!({"kind": "image", "rel": "missing.png"}),
                json!({"kind": "", "rel": "x"}),
            ],
        )
        .unwrap();
        assert_eq!(r["deleted"], 2);
        assert_eq!(r["failed"].as_array().unwrap().len(), 2);
        assert!(!root.join("outputs/images/a.png").exists());
        assert!(root.join("outputs/images/c.png").exists());
        // 一键清空：剩余 images/c.png + videos/v.mp4 + swaps/s.mp4。
        let c = gallery_clear(&paths, None).unwrap();
        assert_eq!(c["deleted"], 3, "clear={}", c);
        let left = list_gallery(&paths, "all", 0, 0).unwrap();
        assert_eq!(left["total"], 0, "left={}", left);
        assert!(!root.join("outputs/videos/v.mp4").exists());
        assert!(!root.join("outputs/swaps/s.mp4").exists());
        // 按类型清空 + 非法类型拒绝。
        fs::write(root.join("outputs/images/d.png"), &png).unwrap();
        fs::create_dir_all(root.join("outputs/videos")).unwrap();
        fs::write(root.join("outputs/videos/w.mp4"), &png).unwrap();
        let c_img = gallery_clear(&paths, Some("image")).unwrap();
        assert_eq!(c_img["deleted"], 1);
        assert!(root.join("outputs/videos/w.mp4").exists(), "按类型清空不得误删其他类型");
        assert!(gallery_clear(&paths, Some("bogus")).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn png_dimensions() {
        let mut bytes = vec![0u8; 24];
        bytes[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        bytes[16..20].copy_from_slice(&1280u32.to_be_bytes());
        bytes[20..24].copy_from_slice(&720u32.to_be_bytes());
        let path = std::env::temp_dir().join(format!("tela_png_test_{}.png", std::process::id()));
        fs::write(&path, &bytes).unwrap();
        assert_eq!(probe_image_dimensions(&path), (1280, 720));
        let _ = fs::remove_file(&path);
    }

    fn append_segment(out: &mut Vec<u8>, marker: u8, data: &[u8]) {
        out.push(0xFF);
        out.push(marker);
        out.extend_from_slice(&((data.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(data);
    }

    /// 测试用 JPEG：APP1(EXIF) + 60KB APP2 + SOF0 + SOS + 128KB 扫描数据。
    /// 头部解析应在 SOS 停止且只读取段头/APP1，不依赖整文件读取。
    fn build_test_jpeg_with_exif(orientation: u16, width: u16, height: u16) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        if orientation > 0 {
            let mut tiff = Vec::new();
            tiff.extend_from_slice(b"II");
            tiff.extend_from_slice(&42u16.to_le_bytes());
            tiff.extend_from_slice(&8u32.to_le_bytes());
            tiff.extend_from_slice(&1u16.to_le_bytes());
            tiff.extend_from_slice(&0x0112u16.to_le_bytes());
            tiff.extend_from_slice(&3u16.to_le_bytes());
            tiff.extend_from_slice(&1u32.to_le_bytes());
            tiff.extend_from_slice(&orientation.to_le_bytes());
            tiff.extend_from_slice(&[0u8, 0u8]);
            tiff.extend_from_slice(&0u32.to_le_bytes());
            let mut exif = b"Exif\0\0".to_vec();
            exif.extend_from_slice(&tiff);
            append_segment(&mut out, 0xE1, &exif);
        }
        append_segment(&mut out, 0xE2, &vec![0xABu8; 60_000]);
        let mut sof = vec![8u8];
        sof.extend_from_slice(&height.to_be_bytes());
        sof.extend_from_slice(&width.to_be_bytes());
        sof.push(1);
        sof.extend_from_slice(&[1, 0x11, 0]);
        append_segment(&mut out, 0xC0, &sof);
        append_segment(&mut out, 0xDA, &[1, 1, 0, 0, 0]);
        out.extend(std::iter::repeat(0x5Au8).take(128 * 1024));
        out
    }

    #[test]
    fn jpeg_dimensions_and_exif_read_from_header() {
        let path = std::env::temp_dir().join(format!("tela_jpeg_test_{}.jpg", std::process::id()));
        fs::write(&path, build_test_jpeg_with_exif(6, 1280, 720)).unwrap();
        assert_eq!(probe_image_dimensions(&path), (1280, 720));
        let (dims, orientation) = probe_jpeg_meta(&path);
        assert_eq!(dims, Some((1280, 720)));
        assert_eq!(orientation, 6, "EXIF Orientation 6 必须从 APP1 头部解析");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn jpeg_without_exif_keeps_orientation_one() {
        let path = std::env::temp_dir().join(format!("tela_jpeg_noexif_{}.jpg", std::process::id()));
        fs::write(&path, build_test_jpeg_with_exif(0, 1920, 1080)).unwrap();
        assert_eq!(probe_image_dimensions(&path), (1920, 1080));
        let (dims, orientation) = probe_jpeg_meta(&path);
        assert_eq!(dims, Some((1920, 1080)));
        assert_eq!(orientation, 1);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn webp_vp8x_dimensions() {
        let mut bytes = vec![0u8; 32];
        bytes[0..4].copy_from_slice(b"RIFF");
        bytes[8..12].copy_from_slice(b"WEBP");
        bytes[12..16].copy_from_slice(b"VP8X");
        let w_minus_1: u32 = 1919;
        let h_minus_1: u32 = 1079;
        bytes[24] = (w_minus_1 & 0xFF) as u8;
        bytes[25] = ((w_minus_1 >> 8) & 0xFF) as u8;
        bytes[26] = ((w_minus_1 >> 16) & 0xFF) as u8;
        bytes[27] = (h_minus_1 & 0xFF) as u8;
        bytes[28] = ((h_minus_1 >> 8) & 0xFF) as u8;
        bytes[29] = ((h_minus_1 >> 16) & 0xFF) as u8;
        let path = std::env::temp_dir().join(format!("tela_webp_test_{}.webp", std::process::id()));
        fs::write(&path, &bytes).unwrap();
        assert_eq!(probe_image_dimensions(&path), (1920, 1080));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn list_gallery_jpeg_uses_header_meta() {
        let root = std::env::temp_dir().join(format!("tela_gallery_jpeg_{}", std::process::id()));
        let img_dir = root.join("outputs").join("images");
        fs::create_dir_all(&img_dir).unwrap();
        fs::write(
            img_dir.join("shot.jpg"),
            build_test_jpeg_with_exif(6, 1280, 720),
        )
        .unwrap();
        let paths = AppPaths::from_root(root.clone());
        let list = list_gallery(&paths, "image", 0, 0).unwrap();
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["width"], json!(720), "Orientation 6 应交换宽高");
        assert_eq!(items[0]["height"], json!(1280));
        assert_eq!(items[0]["aspect"], json!("9:16"));
        assert_eq!(items[0]["exif_orientation"], json!(6));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gallery_star_filter_toggle_and_delete_cleanup() {
        let root = std::env::temp_dir().join(format!("tela_gallery_star_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let img_dir = root.join("outputs").join("images");
        fs::create_dir_all(&img_dir).unwrap();
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        fs::write(img_dir.join("a.png"), &png).unwrap();
        fs::write(img_dir.join("b.png"), &png).unwrap();
        let paths = AppPaths::from_root(root.clone());

        let res = gallery_toggle_star(&paths, "image", "a.png", None).unwrap();
        assert_eq!(res["starred"], true);
        assert!(root.join("studio_gallery_stars.json").is_file(), "收藏应持久化到根目录 JSON");
        let only = list_gallery_ex(&paths, "image", 0, 0, true).unwrap();
        let arr = only["items"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["name"], "a.png");
        assert_eq!(arr[0]["starred"], true);

        let res2 = gallery_toggle_star(&paths, "image", "a.png", Some(false)).unwrap();
        assert_eq!(res2["starred"], false);
        let only2 = list_gallery_ex(&paths, "image", 0, 0, true).unwrap();
        assert_eq!(only2["items"].as_array().unwrap().len(), 0);

        // 路径穿越拒绝
        assert!(gallery_toggle_star(&paths, "image", "../x.png", None).is_err());
        // 删除同步清理收藏记录
        gallery_toggle_star(&paths, "image", "b.png", Some(true)).unwrap();
        let del = gallery_delete(&paths, "image", "b.png").unwrap();
        assert_eq!(del["ok"], true);
        assert!(load_gallery_stars(&paths).is_empty(), "删除作品后收藏记录应移除");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gallery_thumb_url_only_when_cache_exists_and_elapsed_meta() {
        let root = std::env::temp_dir().join(format!("tela_gallery_thumb_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let img_dir = root.join("outputs").join("images");
        fs::create_dir_all(&img_dir).unwrap();
        let img_path = img_dir.join("c.png");
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        fs::write(&img_path, &png).unwrap();
        let meta = json!({"elapsed_sec": 12.5, "elapsed_text": "12.5 秒", "params": {"size": "512x512"}});
        fs::write(img_dir.join("c.meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
        let paths = AppPaths::from_root(root.clone());

        // 未缓存时 thumb_url 为空
        let l0 = list_gallery(&paths, "image", 0, 0).unwrap();
        assert_eq!(l0["items"][0]["thumb_url"], "");
        assert_eq!(l0["items"][0]["elapsed_text"], "12.5 秒");
        assert_eq!(l0["items"][0]["elapsed_sec"], 12.5);
        let sig_before = gallery_signature(&paths);

        // 预置缓存文件后返回 tela-output URL；P-7-1：不改变基线签名、不重扫目录，
        // 由查询时动态填充 thumb_url（此前依赖 cache/thumbs 使整份缓存失效）。
        let rel = "images/c.png";
        let rel_thumb = thumb_cache_rel(rel, file_stamp(&img_path));
        let cache_file = paths.output_dir.join(&rel_thumb);
        fs::create_dir_all(cache_file.parent().unwrap()).unwrap();
        fs::write(&cache_file, b"\xFF\xD8\xFF\xD9").unwrap();
        assert_eq!(gallery_signature(&paths), sig_before, "缩略图写入不得改变画廊基线签名");
        let l1 = list_gallery(&paths, "image", 0, 0).unwrap();
        let tu = l1["items"][0]["thumb_url"].as_str().unwrap_or("");
        let expected_thumb = outputs_url(&rel_thumb);
        assert_eq!(tu, expected_thumb, "thumb_url={}", tu);
        assert!(tu.ends_with(".jpg"));
        // 删除缓存缩略图后查询应即时回落为空（不保留过期 thumb_url）。
        fs::remove_file(&cache_file).unwrap();
        let l2 = list_gallery(&paths, "image", 0, 0).unwrap();
        assert_eq!(l2["items"][0]["thumb_url"], "");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn r7_06_builtin_gallery_lists_jpeg_and_jpg() {
        let root = std::env::temp_dir().join(format!(
            "tela_gallery_jpeg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let img_dir = root.join("outputs").join("images");
        fs::create_dir_all(&img_dir).unwrap();
        let bytes = build_test_jpeg_with_exif(0, 640, 360);
        fs::write(img_dir.join("a.jpg"), &bytes).unwrap();
        fs::write(img_dir.join("b.jpeg"), &bytes).unwrap();
        let paths = AppPaths::from_root(root.clone());
        let list = list_gallery(&paths, "image", 0, 0).unwrap();
        let items = list["items"].as_array().unwrap();
        let names: Vec<&str> = items.iter().filter_map(|it| it["name"].as_str()).collect();
        assert!(names.contains(&"a.jpg"), "names={:?}", names);
        assert!(names.contains(&"b.jpeg"), "内置画廊遗漏 .jpeg: names={:?}", names);
        let jpeg_item = items.iter().find(|it| it["name"] == "b.jpeg").unwrap();
        assert_eq!(jpeg_item["width"], 640);
        assert_eq!(jpeg_item["height"], 360);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn p7_2_thumb_queue_drain_broadcasts_gallery_event() {
        let root = std::env::temp_dir().join(format!(
            "tela_gallery_event_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let paths = AppPaths::from_root(root.clone());
        fs::create_dir_all(&paths.output_dir).unwrap();
        let bus = Arc::new(EventBus::new());
        let seen = Arc::new(Mutex::new(false));
        let seen_probe = seen.clone();
        bus.set_broadcast_probe(Some(Arc::new(move |_name, ev| {
            if ev.gallery_thumbs_updated {
                if let Ok(mut g) = seen_probe.lock() {
                    *g = true;
                }
            }
        })));
        // 不存在的作品：ensure_thumb_for_output 立即返回，队列很快排空并广播事件。
        let missing = root.join("not-a-work.png");
        queue_thumb_prefetch(&paths, &[missing.clone()], Some(bus));
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if *seen.lock().unwrap() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(*seen.lock().unwrap(), "缩略图队列排空应广播 gallery_thumbs_updated");
        // 全局队列可能被并行测试的作品入队，这里只断言本测试的条目已被移除，
        // 且广播已发出（广播只在 worker 观察到队列排空时触发）。
        let key = crate::paths::path_key(&missing);
        let still_pending = thumb_prefetch_queue()
            .pending
            .lock()
            .map(|g| g.contains(&key))
            .unwrap_or(false);
        assert!(!still_pending, "队列排空后本条目不应仍留在 pending");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn b12_webp_vp8_and_vp8l_dimensions() {
        let dir = std::env::temp_dir().join(format!(
            "tela_webp_lossy_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        // VP8 lossy：payload 起始码 9d 01 2a + 14-bit LE 宽高
        let mut vp8 = vec![0u8; 30];
        vp8[0..4].copy_from_slice(b"RIFF");
        vp8[8..12].copy_from_slice(b"WEBP");
        vp8[12..16].copy_from_slice(b"VP8 ");
        vp8[23..26].copy_from_slice(&[0x9d, 0x01, 0x2a]);
        vp8[26..28].copy_from_slice(&((640u16) | (1 << 14)).to_le_bytes()); // 低 14 位 = 640，高 2 位缩放位忽略
        vp8[28..30].copy_from_slice(&360u16.to_le_bytes());
        let p1 = dir.join("lossy.webp");
        fs::write(&p1, &vp8).unwrap();
        assert_eq!(probe_image_dimensions(&p1), (640, 360));

        // VP8L lossless：签名 0x2f + 32-bit LE（低 14 位宽-1，高 14 位高-1）
        let mut vp8l = vec![0u8; 25];
        vp8l[0..4].copy_from_slice(b"RIFF");
        vp8l[8..12].copy_from_slice(b"WEBP");
        vp8l[12..16].copy_from_slice(b"VP8L");
        vp8l[20] = 0x2f;
        let bits: u32 = (1023u32) | (767u32 << 14); // 1024x768
        vp8l[21..25].copy_from_slice(&bits.to_le_bytes());
        let p2 = dir.join("lossless.webp");
        fs::write(&p2, &vp8l).unwrap();
        assert_eq!(probe_image_dimensions(&p2), (1024, 768));

        // 尺寸未知图片使用中性方图占位，而不是固定 9:16
        assert_eq!(classify_aspect(0, 0, "image"), ("1:1".to_string(), "square".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn b16_cache_filter_delete_cleans_thumb_and_upscale_source() {
        let root = std::env::temp_dir().join(format!(
            "tela_gallery_b16_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let img_dir = root.join("outputs").join("images");
        fs::create_dir_all(&img_dir).unwrap();
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        let img = img_dir.join("a.png");
        fs::write(&img, &png).unwrap();
        let paths = AppPaths::from_root(root.clone());
        // 预置缩略图缓存，列表命中后删除作品必须清理这个缩略图
        let thumb_rel = thumb_cache_rel("images/a.png", file_stamp(&img));
        let thumb_path = paths.output_dir.join(&thumb_rel);
        fs::create_dir_all(thumb_path.parent().unwrap()).unwrap();
        fs::write(&thumb_path, b"\xFF\xD8\xFF\xD9").unwrap();
        let list = list_gallery_ex(&paths, "image", 0, 0, false).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        // 收藏切换不使基线缓存失效/重扫，按 starred_only 内存过滤
        gallery_toggle_star(&paths, "image", "a.png", Some(true)).unwrap();
        let starred = list_gallery_ex(&paths, "image", 0, 0, true).unwrap();
        assert_eq!(starred["items"].as_array().unwrap().len(), 1);
        assert!(thumb_path.is_file());
        gallery_delete(&paths, "image", "a.png").unwrap();
        assert!(!thumb_path.exists(), "删除作品须清理缩略图缓存");

        // 外部素材超分：缓存副本在删除超分作品时清理
        let external = root.join("external_src.png");
        fs::write(&external, b"external").unwrap();
        let up_dir = paths.output_dir.join("upscales");
        fs::create_dir_all(&up_dir).unwrap();
        let up = up_dir.join("up.png");
        fs::write(&up, b"up").unwrap();
        let meta = json!({"params": {"input_path": external.to_string_lossy()}});
        fs::write(up_dir.join("up.meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
        let _ = list_gallery_ex(&paths, "upscale", 0, 0, false).unwrap();
        let cache_dir = paths.output_dir.join("cache").join("upscale_sources");
        let cached_count = || fs::read_dir(&cache_dir).map(|it| it.flatten().count()).unwrap_or(0);
        // P-4：画廊扫描热路径不得同步复制外部素材。
        assert_eq!(cached_count(), 0, "画廊列表扫描不应复制外部素材缓存");
        // 用户按需查看原素材时才物化缓存；删除超分作品后同步清理。
        let route = upscale_source_route(&paths, "up.png").unwrap();
        assert!(route["url"].as_str().unwrap_or("").contains("cache/upscale_sources/"), "route={}", route);
        assert!(cached_count() > 0, "按需请求原素材应生成缓存副本");
        gallery_delete(&paths, "upscale", "up.png").unwrap();
        assert_eq!(cached_count(), 0, "删除超分作品须清理对应外部素材缓存");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn upscale_gallery_exposes_source_url_and_route_validates_rel() {
        let root = std::env::temp_dir().join(format!("tela_up_src_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let paths = AppPaths::from_root(root.clone());
        let up_dir = paths.output_dir.join("upscales");
        let upload_dir = paths.output_dir.join("uploads");
        fs::create_dir_all(&up_dir).unwrap();
        fs::create_dir_all(&upload_dir).unwrap();
        let src = upload_dir.join("orig.png");
        let out = up_dir.join("up.png");
        fs::write(&src, b"orig").unwrap();
        fs::write(&out, b"up").unwrap();
        let meta = json!({"params": {"input_path": src.to_string_lossy(), "upscaler": "relayvsr", "scale": 2}});
        fs::write(up_dir.join("up.meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
        let list = list_gallery_ex(&paths, "upscale", 0, 0, false).unwrap();
        let item = &list["items"][0];
        let src_url = item["source_url"].as_str().unwrap_or("");
        assert!(src_url.contains("uploads/orig.png"), "source_url={}", src_url);
        assert_eq!(item["source_name"], "orig.png");
        let route = upscale_source_route(&paths, "up.png").unwrap();
        assert_eq!(route["ok"], true);
        assert_eq!(route["name"], "orig.png");
        assert!(route["url"].as_str().unwrap_or("").contains("uploads/orig.png"));
        assert!(upscale_source_route(&paths, "../secret.png").is_err());
        assert!(upscale_source_route(&paths, "missing.png").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn p2_p3_gallery_lazy_meta_subdir_signature_and_incremental_cache() {
        let root = std::env::temp_dir().join(format!(
            "tela_gallery_p23_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let paths = AppPaths::from_root(root.clone());
        let sub = paths.output_dir.join("images").join("项目A");
        fs::create_dir_all(&sub).unwrap();
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        let img = sub.join("a.png");
        fs::write(&img, &png).unwrap();
        let meta = json!({
            "elapsed_sec": 1.5,
            "elapsed_text": "1.5 秒",
            "params": {"prompt": "一只戴墨镜的猫", "title": "猫图", "size": "512x512", "scale": 2}
        });
        fs::write(sub.join("a.meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();

        let l1 = list_gallery(&paths, "image", 0, 0).unwrap();
        assert_eq!(l1["total"], 1);
        let item = &l1["items"][0];
        assert!(item["meta"].get("params").is_none(), "列表 meta 不应携带完整 params: {}", item["meta"]);
        assert_eq!(item["meta"]["meta_lite"], true);
        assert_eq!(item["meta"]["prompt"], "一只戴墨镜的猫");
        assert_eq!(item["meta"]["title"], "猫图");
        // 完整参数通过 /api/gallery/meta 按需加载。
        let full = gallery_full_meta(&paths, "image", "项目A/a.png").unwrap();
        assert_eq!(full["meta"]["params"]["prompt"], "一只戴墨镜的猫");
        assert_eq!(full["meta"]["params"]["scale"], 2);
        assert!(gallery_full_meta(&paths, "image", "../a.png").is_err());

        // P-2：缓存命中后复用静态元数据（不重新解析 meta/探测头部）。
        // 直接驱动 collect_files，使用本地缓存表避免并行测试共享全局缓存的竞态。
        let mut visited = HashSet::new();
        let mut budget = 50_000usize;
        let mut out_items = Vec::new();
        let mut local_cache: HashMap<String, CachedFileMeta> = HashMap::new();
        collect_files(
            &paths,
            &paths.output_dir.join("images"),
            &paths.output_dir.join("images"),
            "images",
            "image",
            &mut out_items,
            &HashMap::new(),
            &mut local_cache,
            &mut visited,
            0,
            &mut budget,
        )
        .unwrap();
        let cached = local_cache
            .get(&crate::paths::path_key(&img))
            .expect("应写入增量元数据缓存");
        assert_eq!(cached.static_item["name"], "a.png");
        assert_eq!(cached.static_item["meta"]["meta_lite"], true);
        assert_eq!(out_items.len(), 1);

        // 修改 meta 内容触发重算（显式失效模拟任务完成），其余文件仍从缓存复用。
        let meta2 = json!({
            "elapsed_sec": 9.0,
            "elapsed_text": "9.0 秒",
            "params": {"prompt": "新提示词", "size": "512x512"}
        });
        fs::write(sub.join("a.meta.json"), serde_json::to_vec(&meta2).unwrap()).unwrap();
        invalidate_gallery_cache();
        let l2 = list_gallery(&paths, "image", 0, 0).unwrap();
        assert_eq!(l2["items"][0]["elapsed_text"], "9.0 秒");
        assert_eq!(l2["items"][0]["meta"]["prompt"], "新提示词");

        // R3-15/P-2：子目录新增作品时，顶层目录 mtime 可能不变，但递归目录指纹必须感知。
        let b = sub.join("b.png");
        fs::write(&b, &png).unwrap();
        let l3 = list_gallery(&paths, "image", 0, 0).unwrap();
        assert_eq!(l3["total"], 2, "子目录新增文件后列表必须刷新: {}", l3);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn r4_07_gallery_walk_skips_cycles_and_caps_depth() {
        let root = std::env::temp_dir().join(format!(
            "tela_gallery_cycle_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let paths = AppPaths::from_root(root.clone());
        let images = paths.output_dir.join("images");
        fs::create_dir_all(&images).unwrap();
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        fs::write(images.join("ok.png"), &png).unwrap();
        // 超深目录（30 层）必须被深度上限截断而不是无限递归。
        let mut deep_dir = images.join("deep");
        for i in 0..30 {
            deep_dir = deep_dir.join(format!("d{}", i));
        }
        fs::create_dir_all(&deep_dir).unwrap();
        fs::write(deep_dir.join("too_deep.png"), &png).unwrap();
        let l = list_gallery(&paths, "image", 0, 0).unwrap();
        assert_eq!(l["total"], 1, "超出深度上限的嵌套文件不应进入列表: {}", l);

        // Windows junction 目录环：创建成功时必须被跳过且秒级返回。
        #[cfg(windows)]
        {
            let link = images.join("loop_to_images");
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&images)
                .status();
            if let Ok(st) = status {
                if st.success() && link.exists() {
                    invalidate_gallery_cache();
                    let mut visited = HashSet::new();
                    let mut budget = 50_000usize;
                    let prev = file_meta_cache().lock().map(|g| g.clone()).unwrap_or_default();
                    let mut next = HashMap::new();
                    let mut out = Vec::new();
                    collect_files(
                        &paths,
                        &images,
                        &images,
                        "images",
                        "image",
                        &mut out,
                        &prev,
                        &mut next,
                        &mut visited,
                        0,
                        &mut budget,
                    )
                    .unwrap();
                    assert_eq!(out.len(), 1, "junction 环不得重复枚举作品: {}", out.len());
                    let _ = fs::remove_dir(&link);
                }
            }
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn external_generated_works_list_star_meta_delete_and_history_backfill() {
        let root = std::env::temp_dir().join(format!(
            "tela_gallery_ext_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let ext = root.join("ext_works");
        fs::create_dir_all(&ext).unwrap();
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        png[16..20].copy_from_slice(&1280u32.to_be_bytes());
        png[20..24].copy_from_slice(&720u32.to_be_bytes());
        let registered = ext.join("外部作品.png");
        let legacy = ext.join("旧版作品.png");
        fs::write(&registered, &png).unwrap();
        fs::write(&legacy, &png).unwrap();

        let paths = AppPaths::from_root(root.clone());
        fs::create_dir_all(&paths.output_dir).unwrap();
        assert!(register_external_output_dir(&paths, &ext).is_ok());

        // 1) 新生成作品：完成时登记台账，立即可在作品列表看到。
        let outcome = json!({
            "path": registered.to_string_lossy(),
            "kind": "image",
            "name": "外部作品.png",
            "elapsed_sec": 1.5,
            "elapsed_text": "1.5s",
            "seed": 7,
        });
        let params = json!({"prompt": "测试外部作品", "seed": 7, "size": "1280x720"});
        register_generated_work(&paths, &params, &outcome);
        // 2) 升级前旧作品：历史记录里有 output_path，但没有台账与 .meta.json。
        fs::write(
            &paths.history_file,
            serde_json::to_vec(&json!([{
                "id": "legacy-1",
                "kind": "image",
                "status": "done",
                "output_name": "旧版作品.png",
                "output_path": legacy.to_string_lossy(),
                "elapsed_sec": 2.0,
                "elapsed_text": "2.0s",
                "params": {"prompt": "旧版外部作品", "size": "1280x720", "seed": 9}
            }]))
            .unwrap(),
        )
        .unwrap();

        let listing = list_gallery(&paths, "image", 1, 20).unwrap();
        assert_eq!(listing["total"], 2, "frozen listing={}", listing);
        let items = listing["items"].as_array().unwrap();
        let reg_item = items
            .iter()
            .find(|it| it["name"] == "外部作品.png")
            .expect("台账登记的外部作品必须列出");
        assert_eq!(reg_item["external"], true);
        assert_eq!(reg_item["width"], 1280);
        assert_eq!(reg_item["height"], 720);
        assert!(reg_item["url"].as_str().unwrap().contains("__external__/"));
        let rel = reg_item["rel"].as_str().unwrap().to_string();
        assert!(rel.starts_with("__external__/"));
        let legacy_item = items
            .iter()
            .find(|it| it["name"] == "旧版作品.png")
            .expect("历史回填的旧外部作品必须列出");
        assert_eq!(legacy_item["external"], true);

        // 收藏状态与外部 rel 兼容。
        let starred = gallery_toggle_star(&paths, "image", &rel, Some(true)).unwrap();
        assert_eq!(starred["starred"], true);
        let listing2 = list_gallery(&paths, "image", 1, 20).unwrap();
        let reg2 = listing2["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|it| it["name"] == "外部作品.png")
            .unwrap();
        assert_eq!(reg2["starred"], true);

        // 懒加载元数据：无 .meta.json 时回退台账摘要。
        let meta = gallery_full_meta(&paths, "image", &rel).unwrap();
        assert_eq!(meta["meta"]["params"]["prompt"], "测试外部作品");

        // 删除外部作品：删除真实文件并清理台账/列表。
        let deleted = gallery_delete(&paths, "image", &rel).unwrap();
        assert_eq!(deleted["ok"], true);
        assert!(!registered.exists(), "外部作品删除应移除原文件");
        let listing3 = list_gallery(&paths, "image", 1, 20).unwrap();
        assert_eq!(listing3["total"], 1);
        assert_eq!(listing3["items"][0]["name"], "旧版作品.png");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn r6_02_external_upscale_source_route_and_delete_cleans_cache() {
        let root = std::env::temp_dir().join(format!(
            "tela_gallery_ext_up_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        fs::create_dir_all(&paths.output_dir).unwrap();
        let ext = root.join("ext_up");
        fs::create_dir_all(&ext).unwrap();
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        png[16..20].copy_from_slice(&1280u32.to_be_bytes());
        png[20..24].copy_from_slice(&720u32.to_be_bytes());
        let source = ext.join("input.png");
        let up = ext.join("up.png");
        fs::write(&source, &png).unwrap();
        fs::write(&up, &png).unwrap();
        fs::write(
            ext.join("up.meta.json"),
            serde_json::to_vec(&json!({
                "kind": "upscale",
                "name": "up.png",
                "params": {"input_path": source.to_string_lossy(), "prompt": "外部超分"}
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(register_external_output_dir(&paths, &ext).is_ok());
        register_generated_work(
            &paths,
            &json!({"input_path": source.to_string_lossy(), "prompt": "外部超分"}),
            &json!({"path": up.to_string_lossy(), "kind": "upscale", "name": "up.png"}),
        );
        // 预置缩略图，避免后台预取队列在测试清理临时目录时仍在运行。
        let canon_up = normalized_abs_path(&up);
        if let Some(key) = thumb_cache_key_for(&paths, &canon_up) {
            let rel_thumb = thumb_cache_rel(&key, file_stamp(&canon_up));
            let f = paths.output_dir.join(rel_thumb);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(&f, b"\xFF\xD8\xFF\xD9").unwrap();
        }

        let listing = list_gallery(&paths, "upscale", 1, 20).unwrap();
        assert_eq!(listing["total"], 1, "listing={}", listing);
        let rel = listing["items"][0]["rel"].as_str().unwrap().to_string();
        assert!(rel.starts_with("__external__/"), "rel={}", rel);
        assert_eq!(
            listing["items"][0]["source_url"], "",
            "外部超分在列表热路径不应复制原素材，source_url 先为空"
        );

        // R6-02：按外部 rel 请求原图必须成功，并按需落缓存副本。
        let route = upscale_source_route(&paths, &rel).expect("外部超分作品应能解析原素材");
        assert_eq!(route["ok"], true);
        assert_eq!(route["name"], "input.png");
        assert!(route["url"].as_str().unwrap_or("").contains("cache/upscale_sources/"));

        let src_raw = source.to_string_lossy().replace('\\', "/");
        let prefix = format!("{:016x}_", stable_hash(&src_raw));
        let cache_dir = paths.output_dir.join("cache").join("upscale_sources");
        assert!(
            fs::read_dir(&cache_dir)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(&prefix)),
            "应按需生成原素材缓存副本"
        );

        // 删除外部超分作品应同步清理 inputs 缓存副本（与内置删除对称）。
        let deleted = gallery_delete(&paths, "upscale", &rel).unwrap();
        assert_eq!(deleted["ok"], true);
        assert!(!up.exists());
        let leftover: Vec<_> = fs::read_dir(&cache_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .collect();
        assert!(leftover.is_empty(), "外部超分删除后缓存副本应清空: {:?}", leftover);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn r6_05_external_gallery_cache_detects_file_changes_and_registry_stores_path_key() {
        let root = std::env::temp_dir().join(format!(
            "tela_gallery_ext_cache_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        fs::create_dir_all(&paths.output_dir).unwrap();
        let ext = root.join("ext_cache");
        fs::create_dir_all(&ext).unwrap();
        let a = ext.join("a.png");
        let make_png = |w: u32, h: u32| {
            let mut png = vec![0u8; 24];
            png[0..8].copy_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
            png[16..20].copy_from_slice(&w.to_be_bytes());
            png[20..24].copy_from_slice(&h.to_be_bytes());
            png
        };
        fs::write(&a, make_png(1280, 720)).unwrap();
        assert!(register_external_output_dir(&paths, &ext).is_ok());
        register_generated_work(
            &paths,
            &json!({"prompt": "外部缓存"}),
            &json!({"path": a.to_string_lossy(), "kind": "image", "name": "a.png"}),
        );
        // P-3：台账持久化 path_key，后续登记/删除不再逐条 canonicalize。
        let works_raw = fs::read_to_string(generated_works_file(&paths)).unwrap();
        let works: Vec<Value> = serde_json::from_str(&works_raw).unwrap();
        assert_eq!(works.len(), 1);
        let expected_pk = crate::paths::path_key(&normalized_abs_path(&a));
        assert_eq!(works[0]["path_key"].as_str(), Some(expected_pk.as_str()));

        let l1 = list_gallery(&paths, "image", 0, 0).unwrap();
        assert_eq!(l1["total"], 1, "l1={}", l1);
        assert_eq!(l1["items"][0]["width"], 1280);
        assert_eq!(l1["items"][0]["height"], 720);
        assert!(l1["items"][0]["file_stamp"].as_str().unwrap_or("").len() == 16);

        // 外部程序覆盖同名文件：缓存命中前应按文件戳发现变化并重扫。
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(&a, make_png(640, 360)).unwrap();
        let l2 = list_gallery(&paths, "image", 0, 0).unwrap();
        assert_eq!(l2["total"], 1);
        assert_eq!(l2["items"][0]["width"], 640, "覆盖后应刷新尺寸: {}", l2);
        assert_eq!(l2["items"][0]["height"], 360);

        // 外部程序删除文件：列表必须移除旧卡片。
        fs::remove_file(&a).unwrap();
        let l3 = list_gallery(&paths, "image", 0, 0).unwrap();
        assert_eq!(l3["total"], 0, "外部文件删除后不得继续显示缓存旧卡片: {}", l3);
        let _ = fs::remove_dir_all(&root);
    }

    /// N5：`__external__/` token 只能删除/收藏/读取 outputs 作品桶或已登记外部目录中的媒体作品，
    /// 不得借 token 删除 outputs 保留文件、缓存、上传素材或非媒体文件。
    #[test]
    fn n5_external_token_restricted_to_media_work_files() {
        let root = std::env::temp_dir().join(format!(
            "tela_gallery_n5_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let outputs = root.join("outputs");
        for (sub, name) in [
            ("images", "good.png"),
            ("videos", "good.mp4"),
            ("uploads", "ref.png"),
            ("cache/thumbs", "thumb.jpg"),
            ("_tmp", "part.png"),
        ] {
            let d = outputs.join(sub);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join(name), b"data").unwrap();
        }
        for reserved in ["_generated_works.json", "_external_output_dirs.json", "notes.txt"] {
            fs::write(outputs.join(reserved), b"{}").unwrap();
        }
        let paths = AppPaths::from_root(root.clone());
        let allow = ExternalAllowList::load(&paths);
        let good_png = normalized_abs_path(&outputs.join("images/good.png"));
        let good_mp4 = normalized_abs_path(&outputs.join("videos/good.mp4"));
        assert!(allow.allows_work_file(&good_png), "outputs/images 下媒体作品应允许");
        assert!(allow.allows_work_file(&good_mp4), "outputs/videos 下媒体作品应允许");
        for rel in [
            "_generated_works.json",
            "_external_output_dirs.json",
            "notes.txt",
            "uploads/ref.png",
            "cache/thumbs/thumb.jpg",
            "_tmp/part.png",
        ] {
            let p = normalized_abs_path(&outputs.join(rel));
            assert!(!allow.allows_work_file(&p), "{} 不得通过外部 token 访问/删除", rel);
        }
        // 删除：保留文件与上传素材必须被拒绝且文件仍在。
        let reserved_token = external_rel_token(&outputs.join("_generated_works.json"));
        assert!(gallery_delete(&paths, "image", &reserved_token).is_err());
        assert!(outputs.join("_generated_works.json").is_file(), "保留台账文件不得被删除");
        let upload_token = external_rel_token(&outputs.join("uploads/ref.png"));
        assert!(gallery_delete(&paths, "image", &upload_token).is_err());
        assert!(outputs.join("uploads/ref.png").is_file(), "上传素材不得被删除");
        let cache_token = external_rel_token(&outputs.join("cache/thumbs/thumb.jpg"));
        assert!(gallery_delete(&paths, "image", &cache_token).is_err());
        assert!(outputs.join("cache/thumbs/thumb.jpg").is_file(), "缩略图缓存不得被删除");
        // 收藏/读 meta 同源收紧：保留文件与缓存返回错误。
        assert!(gallery_toggle_star(&paths, "image", &reserved_token, Some(true)).is_err());
        assert!(gallery_full_meta(&paths, "image", &reserved_token).is_err());
        assert!(gallery_full_meta(&paths, "image", &cache_token).is_err());
        // 含 `..` 的 token 直接拒绝解析。
        let traversal = format!("__external__/{}", outputs.join("images/../_generated_works.json").to_string_lossy().replace('\\', "/"));
        assert!(gallery_delete(&paths, "image", &traversal).is_err());
        assert!(outputs.join("_generated_works.json").is_file());
        // 正常作品仍可通过外部 token 删除（含侧车 meta 清理）。
        fs::write(outputs.join("images/good.meta.json"), b"{}").unwrap();
        let good_token = external_rel_token(&good_png);
        let res = gallery_delete(&paths, "image", &good_token).expect("正常作品应允许删除");
        assert_eq!(res["ok"], true);
        assert!(!outputs.join("images/good.png").exists());
        assert!(!outputs.join("images/good.meta.json").exists());
        let _ = fs::remove_dir_all(&root);
    }
}
#[cfg(test)]
mod gallery_extension_tests {
    use super::*;

    #[test]
    fn gallery_media_whitelist_matches_thumbnail_and_upscale_formats() {
        for ext in ["png", "jpg", "jpeg", "webp", "mp4", "mov", "mkv", "webm"] {
            assert!(gallery_ext_allowed(ext), "{ext} 应被画廊接受");
        }
        assert_eq!(infer_gallery_kind_from_ext("mov"), Some("video"));
        assert_eq!(infer_gallery_kind_from_ext("mkv"), Some("video"));
        assert_eq!(infer_gallery_kind_from_ext("webm"), Some("video"));
        assert!(!gallery_ext_allowed("exe"));
        assert!(!gallery_ext_allowed("json"));
    }
}