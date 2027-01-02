//! 模型注册表（T03）：内嵌 56 条兜底模型目录 + 启动时从仓库 models.json 在线拉取
//! （GitHub 优先，失败/慢速超时/校验失败时 CNB 托底），10 类 safetensors header 检查、
//! build_bundle_model_ids、_is_valid_downloaded_model 等价校验。

use crate::source_probe::SourceKind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, UNIX_EPOCH};

/// diffusion 模型 header 检查结果缓存：key=path，value=(mtime_ns, size, gpu_cc, result)。
/// 模型文件未变化时复用，避免每次模型扫描（8s TTL 过期后）重复读取/解析 safetensors header。
static DIFFUSION_HEADER_CACHE: OnceLock<Mutex<HashMap<String, (u128, u64, i32, Value)>>> = OnceLock::new();

/// 内嵌兜底模型目录（离线或在线清单不可用时使用；在线清单见仓库根目录 models.json）。
const CATALOG_JSON: &str = include_str!("catalog.json");
/// 在线模型清单 schema 版本（与 scripts/validate-models-manifest.cjs 保持一致）。
pub const CATALOG_MANIFEST_SCHEMA: u32 = 1;
/// 在线清单地址：GitHub 优先，CNB 托底。
pub const CATALOG_GITHUB_URL: &str =
    "https://raw.githubusercontent.com/MagicCheshireMeow/TelaStudio/main/models.json";
pub const CATALOG_CNB_URL: &str =
    "https://cnb.cool/MagicCheshireMeow/TelaStudio/-/git/raw/main/models.json";
const CATALOG_MAX_BYTES: usize = 512 * 1024;
const CATALOG_MAX_MODELS: usize = 300;
const CATALOG_FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const CATALOG_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const CATALOG_REQUIRED_CORE_IDS: [&str; 4] =
    ["qwen3vl_int4", "video_vae_int8", "audio_vae_fp32", "image_vae_2d"];
const CATALOG_CATEGORIES: [&str; 10] = [
    "diffusion_models",
    "text_encoders",
    "vae",
    "vae_approx",
    "loras",
    "upscale_models",
    "latent_upscale_models",
    "model_patches",
    "controlnet",
    "dials",
];

/// 单个模型条目（含双源字段 ms_*/hf_*）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    pub category: String,
    pub filename: String,
    #[serde(default)]
    pub alt_filenames: Vec<String>,
    #[serde(default)]
    pub size_gb: f64,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub precision: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub badge: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub ms_repo: Option<String>,
    #[serde(default)]
    pub ms_path: Option<String>,
    #[serde(default)]
    pub hf_repo: Option<String>,
    #[serde(default)]
    pub hf_path: Option<String>,
    // 额外元数据（upscaler_family / scale_factor / variant 等）保真。
    #[serde(flatten)]
    pub extra: Value,
}

impl ModelEntry {
    /// 该模型在指定源是否有完整映射（HfMirror 与 HuggingFace 共用 hf_* 映射）。
    pub fn source_available(&self, kind: SourceKind) -> bool {
        match kind {
            SourceKind::ModelScope => {
                self.ms_repo
                    .as_ref()
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
                    && self
                        .ms_path
                        .as_ref()
                        .map(|s| !s.is_empty())
                        .unwrap_or(false)
            }
            SourceKind::HuggingFace | SourceKind::HfMirror => {
                self.hf_repo
                    .as_ref()
                    .map(|s| !s.is_empty())
                    .unwrap_or(false)
                    && self
                        .hf_path
                        .as_ref()
                        .map(|s| !s.is_empty())
                        .unwrap_or(false)
            }
        }
    }

    /// 目标分类目录（相对 models_dir）。
    pub fn category_dir(&self) -> &str {
        &self.category
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogManifest {
    schema: u32,
    version: String,
    updated_at: String,
    models: Vec<ModelEntry>,
}

#[derive(Debug, Clone)]
struct CatalogMeta {
    source: String,
    status: String,
    version: String,
    updated_at: String,
    fetched_at: String,
    error: String,
}

#[derive(Clone)]
struct CatalogStore {
    entries: Arc<Vec<ModelEntry>>,
    meta: CatalogMeta,
}

static CATALOG_STORE: OnceLock<RwLock<CatalogStore>> = OnceLock::new();
static CATALOG_GENERATION: AtomicU64 = AtomicU64::new(0);
static CATALOG_REFRESH_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn initial_store() -> CatalogStore {
    let entries = serde_json::from_str::<Vec<ModelEntry>>(CATALOG_JSON).unwrap_or_else(|err| {
        eprintln!("[model_registry] catalog JSON 解析失败: {}", err);
        Vec::new()
    });
    CatalogStore {
        entries: Arc::new(entries),
        meta: CatalogMeta {
            source: "embedded".to_string(),
            status: "pending".to_string(),
            version: String::new(),
            updated_at: String::new(),
            fetched_at: String::new(),
            error: String::new(),
        },
    }
}

fn catalog_store() -> &'static RwLock<CatalogStore> {
    CATALOG_STORE.get_or_init(|| RwLock::new(initial_store()))
}

fn with_store_write<R>(f: impl FnOnce(&mut CatalogStore) -> R) -> R {
    let mut guard = match catalog_store().write() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    f(&mut guard)
}

/// 当前生效的模型目录快照（启动在线拉取成功后替换为在线清单，失败时保留内嵌兜底）。
pub fn catalog() -> Arc<Vec<ModelEntry>> {
    match catalog_store().read() {
        Ok(guard) => guard.entries.clone(),
        Err(poisoned) => poisoned.into_inner().entries.clone(),
    }
}

/// 原子快照：同一读锁内取得目录条目、目录代次与元信息，保证扫描摘要三者一致。
/// 代次在写锁内递增，因此扫描若与在线清单切换并发，旧条目只会携带旧代次，不会被缓存误用。
pub fn catalog_snapshot() -> (Arc<Vec<ModelEntry>>, u64, Value) {
    let guard = match catalog_store().read() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let generation = CATALOG_GENERATION.load(Ordering::SeqCst);
    let meta = catalog_meta_from_store(&guard);
    (guard.entries.clone(), generation, meta)
}

/// 目录代次：在线清单替换或清单状态/错误变化时递增，供模型扫描缓存判断是否需要重扫。
pub fn catalog_generation() -> u64 {
    CATALOG_GENERATION.load(Ordering::SeqCst)
}

fn catalog_meta_from_store(store: &CatalogStore) -> Value {
    let meta = &store.meta;
    json!({
        "source": meta.source,
        "status": meta.status,
        "version": meta.version,
        "updated_at": meta.updated_at,
        "fetched_at": meta.fetched_at,
        "error": meta.error,
        "count": store.entries.len(),
        "github_url": CATALOG_GITHUB_URL,
        "cnb_url": CATALOG_CNB_URL,
    })
}

/// 当前模型清单来源与状态（供 /api/status、/api/model-catalog/status 与模型库界面展示）。
pub fn catalog_meta_json() -> Value {
    match catalog_store().read() {
        Ok(guard) => catalog_meta_from_store(&guard),
        Err(poisoned) => catalog_meta_from_store(&poisoned.into_inner()),
    }
}

/// 按 id 查找（返回克隆，调用方持有独立条目，不受后续在线清单替换影响）。
pub fn by_id(id: &str) -> Option<ModelEntry> {
    catalog().iter().find(|m| m.id == id).cloned()
}

/// 按 id 批量查找（去重保序，跳过无效 id）。
pub fn resolve_ids(ids: &[String]) -> Vec<ModelEntry> {
    let snapshot = catalog();
    let mut seen = std::collections::HashSet::new();
    ids.iter()
        .filter_map(|id| {
            if seen.insert(id.as_str()) {
                snapshot.iter().find(|m| m.id == *id).cloned()
            } else {
                None
            }
        })
        .collect()
}

fn has_control_chars(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 0x20 || c == '\u{7f}')
}

fn has_html_meta(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '<' | '>' | '"' | '\'' | '&' | '`'))
}

fn valid_model_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'-' | b'.'))
}

fn safe_filename(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && s.ends_with(".safetensors")
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn safe_rel_path(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 300
        && !s.starts_with('/')
        && !s.contains('\\')
        && !s.contains('?')
        && !s.contains('#')
        && s.split('/').all(|seg| {
            !seg.is_empty()
                && seg != "."
                && seg != ".."
                && seg.len() <= 200
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        })
}

fn repo_slug(s: &str) -> bool {
    let mut parts = s.split('/');
    let owner = match parts.next() {
        Some(v) => v,
        None => return false,
    };
    let name = match parts.next() {
        Some(v) => v,
        None => return false,
    };
    if parts.next().is_some() {
        return false;
    }
    [owner, name].iter().all(|p| {
        !p.is_empty()
            && p.len() <= 100
            && !p.contains("..")
            && p.as_bytes()[0].is_ascii_alphanumeric()
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    })
}

fn validate_manifest(manifest: &CatalogManifest) -> Result<(), String> {
    if manifest.schema != CATALOG_MANIFEST_SCHEMA {
        return Err(format!("schema {} 不受支持", manifest.schema));
    }
    for (label, val) in [
        ("version", &manifest.version),
        ("updated_at", &manifest.updated_at),
    ] {
        if val.trim().is_empty() || val.chars().count() > 64 || has_control_chars(val) {
            return Err(format!("{} 字段无效", label));
        }
    }
    if manifest.models.is_empty() || manifest.models.len() > CATALOG_MAX_MODELS {
        return Err(format!("模型条目数须在 1..={} 之间", CATALOG_MAX_MODELS));
    }
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for (idx, m) in manifest.models.iter().enumerate() {
        let who = if m.id.is_empty() {
            format!("models[{}]", idx)
        } else {
            format!("models[{}] ({})", idx, m.id)
        };
        if !valid_model_id(&m.id) {
            return Err(format!("{}: id 非法", who));
        }
        if !seen.insert(m.id.as_str()) {
            return Err(format!("{}: id 重复", who));
        }
        if m.name.trim().is_empty()
            || m.name.chars().count() > 200
            || has_control_chars(&m.name)
            || has_html_meta(&m.name)
        {
            return Err(format!("{}: name 字段无效", who));
        }
        if !CATALOG_CATEGORIES.contains(&m.category.as_str()) {
            return Err(format!("{}: category 不受支持", who));
        }
        if !safe_filename(&m.filename) {
            return Err(format!("{}: filename 非法", who));
        }
        if m.alt_filenames.len() > 20 {
            return Err(format!("{}: alt_filenames 过多", who));
        }
        for alt in &m.alt_filenames {
            if !safe_filename(alt) {
                return Err(format!("{}: alt_filenames 非法", who));
            }
        }
        if !m.size_gb.is_finite() || !(0.0..=1000.0).contains(&m.size_gb) {
            return Err(format!("{}: size_gb 非法", who));
        }
        for (label, val) in [
            ("group", &m.group),
            ("precision", &m.precision),
            ("role", &m.role),
            ("badge", &m.badge),
            ("desc", &m.desc),
        ] {
            let max = if label == "desc" { 500 } else { 64 };
            if val.chars().count() > max || has_control_chars(val) || has_html_meta(val) {
                return Err(format!("{}: {} 字段非法", who, label));
            }
        }
        for (repo_label, repo, path_label, path) in [
            ("ms_repo", &m.ms_repo, "ms_path", &m.ms_path),
            ("hf_repo", &m.hf_repo, "hf_path", &m.hf_path),
        ] {
            if repo.is_some() != path.is_some() {
                return Err(format!("{}: {}/{} 必须成对提供", who, repo_label, path_label));
            }
            if let Some(r) = repo {
                if !repo_slug(r) {
                    return Err(format!("{}: {} 非法", who, repo_label));
                }
            }
            if let Some(p) = path {
                if !safe_rel_path(p) {
                    return Err(format!("{}: {} 非法", who, path_label));
                }
            }
        }
        let extras = match m.extra.as_object() {
            Some(obj) => obj,
            None => return Err(format!("{}: 扩展字段格式非法", who)),
        };
        if extras.len() > 16 {
            return Err(format!("{}: 扩展字段过多", who));
        }
        for (k, v) in extras {
            // 只允许已知的目录扩展字段，防止清单注入运行时字段（installed/path/label 等）。
            let ok = match k.as_str() {
                "is_unpruned" => v.is_boolean(),
                "scale_factor" => v
                    .as_u64()
                    .map(|n| (1..=16).contains(&n))
                    .unwrap_or(false),
                "variant" | "upscaler_family" => match v.as_str() {
                    Some(s) => {
                        !s.is_empty()
                            && s.len() <= 64
                            && s.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
                            })
                    }
                    None => false,
                },
                _ => false,
            };
            if !ok {
                return Err(format!("{}: 不支持的扩展字段 {}", who, k));
            }
        }
    }
    for core in CATALOG_REQUIRED_CORE_IDS {
        if !seen.contains(core) {
            return Err(format!("缺少必需核心模型 id: {}", core));
        }
    }
    Ok(())
}

fn parse_manifest_text(text: &str) -> Result<CatalogManifest, String> {
    if text.len() > CATALOG_MAX_BYTES {
        return Err(format!("清单超过大小上限（{} 字节）", CATALOG_MAX_BYTES));
    }
    let manifest: CatalogManifest =
        serde_json::from_str(text).map_err(|e| format!("JSON 解析失败: {}", e))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

#[derive(Debug, Clone)]
pub struct CatalogRefreshResult {
    pub updated: bool,
    pub source: String,
    pub status: String,
    pub version: String,
    pub count: usize,
    pub error: String,
}

impl CatalogRefreshResult {
    pub fn to_json(&self) -> Value {
        json!({
            "updated": self.updated,
            "source": self.source,
            "status": self.status,
            "version": self.version,
            "count": self.count,
            "error": self.error,
        })
    }
}

fn clip_error(mut error: String) -> String {
    if error.chars().count() > 500 {
        error = error.chars().take(497).collect::<String>() + "...";
    }
    error
}

fn set_catalog_status(status: &str, clear_error: bool) {
    with_store_write(|store| {
        store.meta.status = status.to_string();
        if clear_error {
            store.meta.error.clear();
        }
        // 状态/错误变化同样影响 /api/status.models.catalog_meta，需让扫描摘要缓存失效。
        CATALOG_GENERATION.fetch_add(1, Ordering::SeqCst);
    });
}

async fn fetch_one_manifest(client: &reqwest::Client, url: &str) -> Result<CatalogManifest, String> {
    let mut resp = client.get(url).send().await.map_err(|e| {
        if e.is_timeout() {
            "请求超时".to_string()
        } else if e.is_connect() {
            "连接失败".to_string()
        } else {
            format!("请求失败: {}", e)
        }
    })?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    if let Some(len) = resp.content_length() {
        if len > CATALOG_MAX_BYTES as u64 {
            return Err(format!("响应超过 {} 字节上限", CATALOG_MAX_BYTES));
        }
    }
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        if e.is_timeout() {
            "读取响应超时".to_string()
        } else {
            format!("读取响应失败: {}", e)
        }
    })? {
        if body.len().saturating_add(chunk.len()) > CATALOG_MAX_BYTES {
            return Err(format!("响应超过 {} 字节上限", CATALOG_MAX_BYTES));
        }
        body.extend_from_slice(&chunk);
    }
    let text = String::from_utf8(body).map_err(|_| "响应不是有效 UTF-8".to_string())?;
    parse_manifest_text(&text).map_err(|e| format!("清单校验失败: {}", e))
}

async fn fetch_manifest_from_candidates(
    candidates: &[(&str, &str)],
    timeout: Duration,
    connect_timeout: Duration,
) -> Result<(CatalogManifest, String), String> {
    let client = reqwest::Client::builder()
        .connect_timeout(connect_timeout)
        .timeout(timeout)
        .user_agent(format!("TelaStudio/{}", crate::build_version::BUILD_VERSION))
        .build()
        .map_err(|e| format!("HTTP 客户端初始化失败: {}", e))?;
    let mut errors: Vec<String> = Vec::new();
    for (source, url) in candidates {
        match fetch_one_manifest(&client, url).await {
            Ok(manifest) => return Ok((manifest, (*source).to_string())),
            Err(err) => errors.push(format!("{}: {}", source, err)),
        }
    }
    Err(errors.join("；"))
}

fn apply_online_manifest(manifest: CatalogManifest, source: &str) -> CatalogRefreshResult {
    let version = manifest.version.clone();
    let updated_at = manifest.updated_at.clone();
    let count = manifest.models.len();
    with_store_write(|store| {
        store.entries = Arc::new(manifest.models);
        store.meta = CatalogMeta {
            source: source.to_string(),
            status: "online".to_string(),
            version: version.clone(),
            updated_at,
            fetched_at: now_iso(),
            error: String::new(),
        };
        // 代次在写锁内递增，与 entries/meta 替换构成同一临界区，供 catalog_snapshot 原子配对。
        CATALOG_GENERATION.fetch_add(1, Ordering::SeqCst);
    });
    CatalogRefreshResult {
        updated: true,
        source: source.to_string(),
        status: "online".to_string(),
        version,
        count,
        error: String::new(),
    }
}

fn record_refresh_failure(error: String) -> CatalogRefreshResult {
    let error = clip_error(error);
    let (source, status, version, count) = with_store_write(|store| {
        store.meta.error = error.clone();
        store.meta.fetched_at = now_iso();
        store.meta.status = if store.meta.source == "embedded" {
            "fallback".to_string()
        } else {
            "online".to_string()
        };
        // 失败时保留条目但更新 status/error，递增代次避免并发旧扫描回填带 refreshing 的摘要。
        CATALOG_GENERATION.fetch_add(1, Ordering::SeqCst);
        (
            store.meta.source.clone(),
            store.meta.status.clone(),
            store.meta.version.clone(),
            store.entries.len(),
        )
    });
    CatalogRefreshResult {
        updated: false,
        source,
        status,
        version,
        count,
        error,
    }
}

/// 在线拉取模型清单：GitHub 优先，失败/超时/清单无效时自动切换到 CNB 托底。
/// 两者都失败时保留当前清单（启动阶段为内嵌兜底），并记录失败原因供界面展示。
pub async fn refresh_catalog_online() -> CatalogRefreshResult {
    let lock = CATALOG_REFRESH_LOCK.get_or_init(|| tokio::sync::Mutex::new(()));
    let _guard = lock.lock().await;
    set_catalog_status("refreshing", true);
    let candidates = [("github", CATALOG_GITHUB_URL), ("cnb", CATALOG_CNB_URL)];
    match fetch_manifest_from_candidates(&candidates, CATALOG_FETCH_TIMEOUT, CATALOG_CONNECT_TIMEOUT)
        .await
    {
        Ok((manifest, source)) => apply_online_manifest(manifest, &source),
        Err(err) => record_refresh_failure(err),
    }
}

/// 供启动任务与手动刷新路由调用：刷新后失效模型扫描缓存并广播事件通知前端重载状态。
pub async fn refresh_catalog_for_state(
    state: &crate::app_state::AppState,
) -> CatalogRefreshResult {
    let result = refresh_catalog_online().await;
    // 无论成功/失败都失效摘要缓存：catalog_meta 状态与错误信息也属于 /api/status.models。
    state.invalidate_models_scan();
    state.events.broadcast(crate::events::LogEvent {
        model_catalog_updated: true,
        ..Default::default()
    });
    result
}

/// 组合下载模型 ID（等价 build_bundle_model_ids，:1412-1501）。
pub fn build_bundle_model_ids(precision: &str, playstyles: &[String], gpu_cc: i32) -> Vec<String> {
    let mut prec = precision.trim().to_ascii_lowercase();
    if prec == "nvfp4" && gpu_cc > 0 && gpu_cc < 120 {
        prec = "int4".to_string();
    }
    if !matches!(prec.as_str(), "nvfp4" | "int4" | "int8") {
        prec = if gpu_cc >= 120 { "nvfp4" } else { "int4" }.to_string();
    }

    let text_enc_id = match prec.as_str() {
        "nvfp4" => "qwen3vl_nvfp4_awq",
        "int8" => "qwen3vl_int8",
        _ => "qwen3vl_int4",
    };

    let chosen_owned: std::collections::HashSet<String> = playstyles
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let has = |s: &str| chosen_owned.contains(s);

    let base_styles = ["swap", "image", "video", "remake"];
    let upscale_styles = [
        "upscale",
        "upscale_relayvsr",
        "upscale_relayvsr_x4",
        "upscale_seedvr2_3b",
        "upscale_seedvr2_7b",
    ];
    let addon_styles = ["latent_upscaler", "latent_upscaler_lms", "controlnet_v2"];
    let any_base = base_styles.iter().any(|s| has(s));
    let any_upscale = upscale_styles.iter().any(|s| has(s));
    let any_addon = addon_styles.iter().any(|s| has(s));
    let base_swap_only = !any_base && !any_upscale && !any_addon;

    let mut ids: Vec<String> = Vec::new();
    if any_base || base_swap_only {
        ids.extend([
            text_enc_id.to_string(),
            "video_vae_int8".into(),
            "audio_vae_fp32".into(),
            "image_vae_2d".into(),
        ]);
    }

    if base_swap_only || has("swap") {
        match prec.as_str() {
            "nvfp4" => ids.push("dit_ref2va_nvfp4".into()),
            "int8" => ids.push("dit_singularity_int8".into()),
            _ => ids.push("dit_ref2va_int4".into()),
        }
        ids.push("lora_pika_ref2va_6step".into());
    }
    if has("image") {
        if prec == "nvfp4" && (gpu_cc == 0 || gpu_cc >= 120) {
            ids.push("dit_image_nvfp4".into());
        } else {
            ids.push("dit_image_int4".into());
        }
    }
    if has("video") {
        match prec.as_str() {
            "nvfp4" => ids.push("dit_fl2va_nvfp4".into()),
            "int8" => ids.push("dit_fl2va_int8".into()),
            _ => ids.push("dit_fl2va_int4".into()),
        }
        ids.push("lora_lightx2v_fl2va_8step".into());
    }
    if has("remake") {
        match prec.as_str() {
            "nvfp4" => ids.extend([
                "dit_viggle_remake_swap_nvfp4".into(),
                "dit_viggle_remake_edit_nvfp4".into(),
            ]),
            "int4" => ids.extend([
                "dit_viggle_remake_swap_int4".into(),
                "dit_viggle_remake_edit_int4".into(),
            ]),
            _ => ids.extend([
                "dit_viggle_remake_swap_int8".into(),
                "dit_viggle_remake_edit_int8".into(),
            ]),
        }
    }

    if has("upscale") || has("upscale_relayvsr") {
        ids.extend(["relayvsr_x2_dit".into(), "relayvsr_x2_vae".into()]);
    }
    if has("upscale_relayvsr_x4") {
        ids.extend(["relayvsr_x4_dit".into(), "relayvsr_x4_vae".into()]);
    }
    if has("upscale_seedvr2_3b") {
        ids.extend(["seedvr2_3b_dit".into(), "seedvr2_ema_vae".into()]);
    }
    if has("upscale_seedvr2_7b") {
        ids.extend(["seedvr2_7b_sharp_dit".into(), "seedvr2_ema_vae".into()]);
    }
    if has("latent_upscaler") {
        ids.push("latent_upscaler_3d_conv".into());
    }
    if has("latent_upscaler_lms") {
        ids.push("latent_upscaler_lms_v01".into());
    }
    if has("controlnet_v2") {
        ids.push("controlnet_union_v2_int8".into());
    }

    // 保序去重。
    let mut seen = std::collections::HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

// ===================== safetensors header 检查 =====================

/// 读取 safetensors header（等价 :789-818）：前 8 字节长度 + JSON，含截断校验。
pub fn read_safetensors_header(file_path: &Path) -> Result<Value, String> {
    let size = std::fs::metadata(file_path)
        .map(|m| m.len())
        .map_err(|e| format!("读取文件失败: {}", e))?;
    if size < 16 {
        return Err("文件损坏或未下载完整".to_string());
    }
    let mut file = File::open(file_path).map_err(|e| format!("打开文件失败: {}", e))?;
    let mut len_bytes = [0u8; 8];
    file.read_exact(&mut len_bytes)
        .map_err(|_| "文件损坏或未下载完整".to_string())?;
    let header_len = u64::from_le_bytes(len_bytes);
    if header_len == 0 || header_len > 100 * 1024 * 1024 || 8 + header_len > size {
        return Err("safetensors 文件头损坏或下载残缺".to_string());
    }
    let mut buf = vec![0u8; header_len as usize];
    file.read_exact(&mut buf)
        .map_err(|_| "safetensors 文件头损坏或下载残缺".to_string())?;
    let text = String::from_utf8_lossy(&buf);
    let header: Value =
        serde_json::from_str(&text).map_err(|e| format!("非标准 safetensors 文件头: {}", e))?;
    let obj = header
        .as_object()
        .ok_or_else(|| "非标准 safetensors 文件头".to_string())?;

    // 截断 sanity check：max(data_offsets[1]) <= size - 8 - header_len
    let mut max_end: u64 = 0;
    for (k, meta) in obj {
        if k == "__metadata__" {
            continue;
        }
        if let Some(offs) = meta.get("data_offsets").and_then(|v| v.as_array()) {
            if offs.len() == 2 {
                if let Some(end) = offs[1].as_u64() {
                    if end > max_end {
                        max_end = end;
                    }
                }
            }
        }
    }
    if max_end > 0 && 8 + header_len + max_end > size {
        return Err("文件未下载完整（截断残件，请重新下载）".to_string());
    }
    Ok(header)
}

/// 通用 header 有效性判断：读取成功 + 至少有一个张量键。
fn header_basic_valid(header: &Value) -> bool {
    header
        .as_object()
        .map(|m| m.keys().any(|k| k != "__metadata__"))
        .unwrap_or(false)
}

/// v0.5.2 / PR #47：Kohya 格式 H3 LoRA 张量键判定（不依赖文件名含 h3/minimax）。
fn is_kohya_h3_lora_key(key: &str) -> bool {
    let low = key.to_ascii_lowercase();
    let rest = if let Some(r) = low.strip_prefix("lora_unet_diffusion_model_") {
        r
    } else if let Some(r) = low.strip_prefix("lora_unet_") {
        r
    } else {
        return false;
    };
    if rest.starts_with("audio_patch_proj.") {
        return true;
    }
    let Some(after) = rest.strip_prefix("blocks_") else {
        return false;
    };
    let digits = after.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return false;
    }
    let suffix = &after[digits..];
    suffix.starts_with("_attn_qkv_proj.")
        || suffix.starts_with("_attn_out_proj.")
        || suffix.starts_with("_mlp_fc1.")
        || suffix.starts_with("_mlp_fc2.")
}

/// 等价上游 `is_non_h3_safetensors`：明确识别 SDXL / Flux 等非 H3 LoRA 结构。
pub fn is_non_h3_safetensors(name_low: &str, keys: &[String]) -> bool {
    if is_h3_related_filename(name_low) {
        return false;
    }
    if keys.iter().take(200).any(|k| is_kohya_h3_lora_key(k)) {
        return false;
    }
    keys.iter().any(|k| {
        let l = k.to_ascii_lowercase();
        l.contains("lora_unet_down_blocks_")
            || l.contains("lora_te1_text_model_encoder_layers")
            || l.contains("double_blocks.")
            || l.contains("lora_unet_double_blocks_")
            || l.contains("single_blocks.")
    })
}

/// 检查 LoRA / DWD adapter（等价 inspect_h3_lora_header :820 + PR #47 Kohya 识别）。
pub fn inspect_lora_header(path: &Path) -> Value {
    let name_low = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match read_safetensors_header(path) {
        Ok(h) => {
            let keys: Vec<String> = h
                .as_object()
                .map(|m| {
                    m.keys()
                        .filter(|k| k.as_str() != "__metadata__")
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let has_lora = keys.iter().any(|k| k.to_ascii_lowercase().contains("lora"));
            let non_h3 = is_non_h3_safetensors(&name_low, &keys);
            let kohya_h3 = keys.iter().take(200).any(|k| is_kohya_h3_lora_key(k));
            let is_h3_family = !non_h3 && (kohya_h3 || is_h3_related_filename(&name_low));
            let valid_tela_lora = has_lora && is_h3_family && !keys.is_empty();
            let reason = if non_h3 {
                "非 H3 架构 LoRA（SDXL / Flux 等），Tela 不支持"
            } else if !valid_tela_lora {
                "未识别为可用 H3 LoRA"
            } else {
                ""
            };
            json!({
                "valid": valid_tela_lora,
                "valid_tela_lora": valid_tela_lora,
                "is_dwd_adapter": keys.iter().any(|k| k.contains("dwd") || k.contains("adapter")),
                "is_h3_family": is_h3_family,
                "role": "any",
                "reason": reason,
            })
        }
        Err(e) => json!({"valid": false, "valid_tela_lora": false, "is_h3_family": false, "reason": e}),
    }
}

/// 检查 diffusion model（等价上游 catalog/headers.py::inspect_safetensors_header）。
/// v0.5.0 迁移：新增 `is_unpruned_adaln` 识别（has_time_embedder && !has_adaln_table
/// && precision∉{int4,nvfp4}），对齐 headers.py:204；rank-8 投影由 tela v0.5.21 内核完成（Q6）。
pub fn inspect_diffusion_header(path: &Path, gpu_cc: i32) -> Value {
    let sig = std::fs::metadata(path).ok().map(|m| {
        let mtime_ns = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        (mtime_ns, m.len())
    });
    let key = path.to_string_lossy().to_string();
    if let Some((mtime_ns, size)) = sig {
        if let Some(cache) = DIFFUSION_HEADER_CACHE.get() {
            if let Ok(guard) = cache.lock() {
                if let Some((cm, cs, cg, value)) = guard.get(&key) {
                    if *cm == mtime_ns && *cs == size && *cg == gpu_cc {
                        return value.clone();
                    }
                }
            }
        }
    }
    let value = inspect_diffusion_header_uncached(path, gpu_cc);
    if let Some((mtime_ns, size)) = sig {
        let cache = DIFFUSION_HEADER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= 256 {
                guard.clear();
            }
            guard.insert(key, (mtime_ns, size, gpu_cc, value.clone()));
        }
    }
    value
}

fn inspect_diffusion_header_uncached(path: &Path, gpu_cc: i32) -> Value {
    match read_safetensors_header(path) {
        Ok(h) => {
            let valid = header_basic_valid(&h);
            let keys: Vec<&str> = h
                .as_object()
                .map(|m| m.keys().map(|s| s.as_str()).filter(|k| *k != "__metadata__").collect())
                .unwrap_or_default();
            let has_adaln_table = keys.iter().any(|k| k.contains("adaln_t_table") || k.contains("time_embedder.table"));
            let has_time_embedder = keys.iter().any(|k| k.contains("time_embedder.") && !k.contains("time_embedder.table"));
            let has_nvfp4_scales = keys.iter().take(150).any(|k| k.contains("weight_scale_2"));
            let has_int4_qweight = keys.iter().take(150).any(|k| k.contains("q_weight") || k.contains("qweight"));
            let name_low = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
            let precision = if name_low.contains("fp8") {
                "fp8"
            } else if name_low.contains("nvfp4") || has_nvfp4_scales {
                "nvfp4"
            } else if name_low.contains("int4") || name_low.contains("w4a4") || name_low.contains("w4a8") || has_int4_qweight {
                "int4"
            } else if name_low.contains("int8") || name_low.contains("convrot") {
                "int8"
            } else if name_low.contains("bf16") {
                "bf16"
            } else {
                "other"
            };
            // 未剪枝 AdaLN：含 time_embedder 但无 adaln_t_table，且非 int4/nvfp4 sidecar（headers.py:203-207）。
            let is_unpruned_adaln = has_time_embedder && !has_adaln_table && precision != "int4" && precision != "nvfp4";
            let reason = if !valid {
                "缺少张量"
            } else if is_unpruned_adaln {
                "未剪枝原版（缺 adaln_t_table），需 tela v0.5.21+ 内核加载期 rank-8 AdaLN 投影"
            } else if precision == "nvfp4" && gpu_cc > 0 && gpu_cc < 120 {
                "Blackwell RTX 50 系专属 (sm_120+)，当前显卡无法运行"
            } else {
                ""
            };
            json!({
                "valid": valid,
                "reason": reason,
                "is_unpruned_adaln": is_unpruned_adaln,
                "has_adaln_table": has_adaln_table,
                "precision": precision,
            })
        }
        Err(e) => json!({"valid": false, "reason": e, "is_unpruned_adaln": false}),
    }
}

/// 检查 text encoder（等价 inspect_text_encoder_header :1321 + v0.5.1 分组 W4/W6 拒绝）。
pub fn inspect_text_encoder_header(path: &Path, _gpu_cc: i32, _allow_ampere_nvfp4: bool) -> Value {
    let name_low = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match read_safetensors_header(path) {
        Ok(h) => {
            let valid = header_basic_valid(&h);
            let keys: Vec<&str> = h
                .as_object()
                .map(|m| m.keys().map(|s| s.as_str()).filter(|k| *k != "__metadata__").collect())
                .unwrap_or_default();
            let is_h3 = is_h3_related_filename(&name_low)
                || keys.iter().any(|k| k.to_ascii_lowercase().contains("qwen3vl"));
            if keys.iter().any(|k| k.ends_with(".weight_s_rel")) {
                return json!({
                    "valid": false,
                    "is_h3": is_h3,
                    "precision": "w4_grouped",
                    "reason": "ComfyUI 分组 w4/w6 编码器（weight_s_rel），Tela 暂不支持这种格式",
                });
            }
            let precision = if name_low.contains("nvfp4") || keys.iter().take(200).any(|k| k.contains("weight_scale_2")) {
                "nvfp4"
            } else if name_low.contains("int4") || name_low.contains("w4a8") || keys.iter().take(200).any(|k| k.contains("qweight") || k.contains("q_weight")) {
                "int4"
            } else if name_low.contains("int8") || name_low.contains("convrot") {
                "int8"
            } else {
                "bf16"
            };
            let reason = if !valid { "缺少张量" } else { "" };
            json!({
                "valid": valid,
                "is_h3": is_h3,
                "precision": precision,
                "reason": reason,
            })
        }
        Err(e) => json!({"valid": false, "is_h3": false, "reason": e}),
    }
}

/// 检查 upscaler（等价 inspect_upscaler_header :954）。
pub fn inspect_upscaler_header(path: &Path) -> Value {
    match read_safetensors_header(path) {
        Ok(h) => {
            let valid = header_basic_valid(&h);
            json!({"valid": valid, "reason": if valid { "" } else { "缺少张量" }})
        }
        Err(e) => json!({"valid": false, "reason": e}),
    }
}

/// 检查 upscaler VAE（等价 inspect_upscaler_vae_header :1058）。
pub fn inspect_upscaler_vae_header(path: &Path) -> Value {
    inspect_upscaler_header(path)
}

/// 检查 latent upscaler（等价 inspect_latent_upscaler_header :1098）。
pub fn inspect_latent_upscaler_header(path: &Path) -> Value {
    inspect_upscaler_header(path)
}

/// 检查 ControlNet（等价 inspect_controlnet_header :1159）。
pub fn inspect_controlnet_header(path: &Path) -> Value {
    inspect_upscaler_header(path)
}

/// 检查 dial（等价 inspect_dial_header :1244）：小文件 (>=16B)，仅校验 header 可读。
pub fn inspect_dial_header(path: &Path) -> Value {
    match read_safetensors_header(path) {
        Ok(_) => json!({"valid": true, "reason": ""}),
        Err(e) => json!({"valid": false, "reason": e}),
    }
}

/// 判断已下载模型是否有效（等价 app.py::_is_valid_downloaded_model :11772）。
pub fn is_valid_downloaded_model(path: &Path, category: &str, gpu_cc: i32) -> bool {
    let min_bytes: u64 = if category == "dials" {
        16
    } else {
        5 * 1024 * 1024
    };
    match std::fs::metadata(path) {
        Ok(m) if m.len() >= min_bytes => {}
        _ => return false,
    }
    let valid = match category {
        "diffusion_models" => inspect_diffusion_header(path, gpu_cc)
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "text_encoders" => inspect_text_encoder_header(path, gpu_cc, true)
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "latent_upscale_models" => inspect_latent_upscaler_header(path)
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "model_patches" => inspect_controlnet_header(path)
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "dials" => inspect_dial_header(path)
            .get("valid")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        _ => read_safetensors_header(path).is_ok(),
    };
    valid
}

/// 判断文件名是否 H3 相关（等价 is_h3_related_filename :760）。
pub fn is_h3_related_filename(name_low: &str) -> bool {
    let n = name_low.to_ascii_lowercase();
    n.contains("h3")
        || n.contains("minimax")
        || n.contains("relayvsr")
        || n.contains("seedvr")
        || n.contains("viggle")
        || n.contains("qwen3vl")
        || n.contains("anyflow")
        || n.contains("pi_h3")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_56_entries() {
        // v0.5.0 迁移：新增 4 条未剪枝 DiT 识别条目（40 → 44），均为仅本地识别、无下载源。
        // v0.5.2 迁移：新增 TAEH3 实时预览解码器条目（44 → 45）。
        // 2027-01-02：新增 11 条 MAGI-2 目录条目（45 → 56），含官方检查点、配套编码器 / VAE 与 LoRA。
        let cat = catalog();
        assert_eq!(cat.len(), 56);
        assert!(by_id("taeh3_preview_int8").is_some());
        assert_eq!(by_id("taeh3_preview_int8").unwrap().category, "vae_approx");
        let unpruned: Vec<&str> = cat
            .iter()
            .filter(|e| e.extra.get("is_unpruned").and_then(|v| v.as_bool()) == Some(true))
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(unpruned.len(), 4, "须有 4 条未剪枝条目");
        assert!(unpruned.contains(&"dit_fl2va_unpruned_bf16"));
        assert!(unpruned.contains(&"dit_ref2va_unpruned_int8"));
    }

    #[test]
    fn catalog_includes_magi2_family() {
        let cat = catalog();
        let magi: Vec<&ModelEntry> = cat.iter().filter(|m| m.group == "magi2").collect();
        assert_eq!(magi.len(), 11, "须有 11 条 MAGI-2 条目");
        assert!(by_id("magi2_dynamic_nvfp4").is_some());
        assert!(by_id("magi2_ud_exl3_25").is_some());
        assert!(by_id("magi2_w4a8_convrot").is_some());
        assert!(by_id("magi2_sand_bf16").is_some());
        assert!(by_id("magi2_qwen35_w4a8_int").is_some());
        assert!(by_id("magi2_turbo_vaed").is_some());
        assert!(by_id("magi2_wan22_vae").is_some());
        assert!(by_id("magi2_ear_vae_44k").is_some());
        assert!(by_id("magi2_audio_latent_stats").is_some());
        assert!(by_id("magi2_dmd2_v4_lora").is_some());
        assert!(by_id("magi2_dmd2_v3_lora").is_some());
        // 41 分片主检查点为仅登记条目（不提供单文件一键下载），配套单文件条目保留可用下载映射。
        for id in ["magi2_dynamic_nvfp4", "magi2_ud_exl3_25", "magi2_w4a8_convrot", "magi2_sand_bf16"] {
            let m = by_id(id).unwrap();
            assert_eq!(m.role, "magi2_checkpoint");
            assert!(m.hf_repo.is_none() && m.ms_repo.is_none(), "{} 分片目录不得映射单文件下载源", id);
        }
        let qwen = by_id("magi2_qwen35_w4a8_int").unwrap();
        assert_eq!(qwen.category, "text_encoders");
        assert_eq!(qwen.hf_repo.as_deref(), Some("Alissonerdx/MAGI-2-ComfyUI"));
        assert_eq!(qwen.filename, "qwen3.5_27b_w4a8_int.safetensors");
        let ear = by_id("magi2_ear_vae_44k").unwrap();
        assert_eq!(ear.filename, "ear_vae_44k.safetensors");
        assert_eq!(ear.hf_path.as_deref(), Some("magi2_audio_vae.safetensors"));
        let vae = by_id("magi2_wan22_vae").unwrap();
        assert_eq!(vae.precision, "fp16");
        let conv = by_id("magi2_w4a8_convrot").unwrap();
        assert_eq!(conv.precision, "int4");
    }

    #[test]
    fn qwen3vl_int4_has_no_ms_mapping() {
        let m = by_id("qwen3vl_int4").unwrap();
        assert!(m.ms_repo.is_none());
        assert!(m.source_available(SourceKind::HuggingFace));
        assert!(!m.source_available(SourceKind::ModelScope));
    }

    #[test]
    fn singularity_has_no_hf_mapping() {
        let m = by_id("dit_singularity_int8").unwrap();
        assert!(m.hf_repo.is_none());
        assert!(m.source_available(SourceKind::ModelScope));
    }

    #[test]
    fn bundle_ids_core() {
        let ids = build_bundle_model_ids("int4", &["swap".into()], 89);
        assert!(ids.contains(&"qwen3vl_int4".to_string()));
        assert!(ids.contains(&"dit_ref2va_int4".to_string()));
        assert!(ids.contains(&"lora_pika_ref2va_6step".to_string()));
    }

    #[test]
    fn safetensors_header_parse() {
        // 构造一个最小合法 safetensors：header {"tensor":{"dtype":"F16","shape":[1],"data_offsets":[0,2]}}
        let header = r#"{"tensor":{"dtype":"F16","shape":[1],"data_offsets":[0,2]}}"#;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&[0u8, 0u8]);
        let path =
            std::env::temp_dir().join(format!("tela_st_test_{}.safetensors", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let h = read_safetensors_header(&path).unwrap();
        assert!(h.get("tensor").is_some());
        let _ = std::fs::remove_file(&path);
    }


    #[test]
    fn unpruned_adaln_header_detection() {
        // 未剪枝：含 time_embedder.weight 但无 adaln_t_table → is_unpruned_adaln=true。
        let header = json!({            "time_embedder.weight": {"dtype": "F16", "shape": [1]},            "blocks.0.attn.q": {"dtype": "F16", "shape": [1]}        }).to_string();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        let path = std::env::temp_dir().join(format!("minimax_h3_fl2va_bf16_unpruned_{}.safetensors", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let h = inspect_diffusion_header(&path, 120);
        assert_eq!(h["is_unpruned_adaln"], json!(true), "未剪枝头须识别");
        assert_eq!(h["precision"], json!("bf16"));
        let _ = std::fs::remove_file(&path);
    }

    fn sample_manifest_json() -> String {
        let cat = catalog();
        let models: Vec<Value> = cat
            .iter()
            .map(|m| serde_json::to_value(m).unwrap())
            .collect();
        json!({
            "schema": 1,
            "version": "2027-01-02",
            "updated_at": "2027-01-02T10:00:00+08:00",
            "models": models,
        })
        .to_string()
    }

    #[test]
    fn parse_manifest_accepts_embedded_catalog_shape() {
        let text = sample_manifest_json();
        let manifest = parse_manifest_text(&text).expect("合法清单必须通过校验");
        assert_eq!(manifest.models.len(), 56);
        assert_eq!(manifest.version, "2027-01-02");
    }

    #[test]
    fn parse_manifest_rejects_bad_schema_duplicates_and_unsafe_paths() {
        let base: Value = serde_json::from_str(&sample_manifest_json()).unwrap();
        let mut bad_schema = base.clone();
        bad_schema["schema"] = json!(2);
        assert!(parse_manifest_text(&bad_schema.to_string()).is_err());

        let mut unknown_top = base.clone();
        unknown_top["extra_top"] = json!(true);
        assert!(parse_manifest_text(&unknown_top.to_string()).is_err());

        let mut dup = base.clone();
        let first = dup["models"][0].clone();
        dup["models"].as_array_mut().unwrap().push(first);
        assert!(parse_manifest_text(&dup.to_string()).is_err());

        let mut bad_filename = base.clone();
        bad_filename["models"][0]["filename"] = json!("../evil.safetensors");
        assert!(parse_manifest_text(&bad_filename.to_string()).is_err());

        let mut bad_path = base.clone();
        bad_path["models"][0]["hf_path"] = json!("text_encoders/../../evil.safetensors");
        assert!(parse_manifest_text(&bad_path.to_string()).is_err());

        let mut bad_pair = base.clone();
        bad_pair["models"][0]["ms_repo"] = json!("owner/repo");
        assert!(parse_manifest_text(&bad_pair.to_string()).is_err());

        let mut missing_core = base.clone();
        missing_core["models"] = json!(missing_core["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["id"] != "video_vae_int8")
            .cloned()
            .collect::<Vec<_>>());
        assert!(parse_manifest_text(&missing_core.to_string()).is_err());

        let mut bad_extra = base.clone();
        bad_extra["models"][0]["nested"] = json!({"bad": true});
        assert!(parse_manifest_text(&bad_extra.to_string()).is_err());

        let mut injected_installed = base.clone();
        injected_installed["models"][0]["installed"] = json!(true);
        assert!(parse_manifest_text(&injected_installed.to_string()).is_err());

        let mut injected_path = base.clone();
        injected_path["models"][0]["path"] = json!("C:/Windows/System32/evil.safetensors");
        assert!(parse_manifest_text(&injected_path.to_string()).is_err());

        let mut html_name = base.clone();
        html_name["models"][0]["name"] = json!("<img src=x onerror=alert(1)>");
        assert!(parse_manifest_text(&html_name.to_string()).is_err());
    }

    #[test]
    fn online_manifest_applies_and_updates_meta_with_generation() {
        let text = sample_manifest_json();
        let manifest = parse_manifest_text(&text).unwrap();
        // 持有写锁完成替换与断言，避免并行单测读到中间态。
        let mut guard = catalog_store().write().unwrap();
        let saved_store = guard.clone();
        let saved_gen = CATALOG_GENERATION.load(Ordering::SeqCst);
        let mut manifest = manifest;
        manifest.version = "test-version".to_string();
        guard.entries = Arc::new(manifest.models);
        guard.meta = CatalogMeta {
            source: "github".to_string(),
            status: "online".to_string(),
            version: "test-version".to_string(),
            updated_at: "2027-01-02T10:00:00+08:00".to_string(),
            fetched_at: now_iso(),
            error: String::new(),
        };
        CATALOG_GENERATION.fetch_add(1, Ordering::SeqCst);
        assert_eq!(catalog_generation(), saved_gen + 1);
        let meta = catalog_meta_from_store(&guard);
        assert_eq!(meta["source"], "github");
        assert_eq!(meta["status"], "online");
        assert_eq!(meta["version"], "test-version");
        assert_eq!(meta["count"], 56);
        assert_eq!(meta["github_url"], CATALOG_GITHUB_URL);
        assert_eq!(meta["cnb_url"], CATALOG_CNB_URL);
        assert!(guard.entries.iter().any(|m| m.id == "qwen3vl_int4"));
        *guard = saved_store;
        CATALOG_GENERATION.store(saved_gen, Ordering::SeqCst);
    }

    #[test]
    fn catalog_snapshot_pairs_entries_meta_and_generation() {
        let (entries, gen, meta) = catalog_snapshot();
        assert_eq!(entries.len(), 56);
        assert_eq!(meta["count"].as_u64(), Some(entries.len() as u64));
        assert_eq!(gen, catalog_generation());
        assert!(entries.iter().any(|m| m.id == "qwen3vl_int4"));
    }

    fn sample_manifest_with_version(version: &str) -> String {
        let mut v: Value = serde_json::from_str(&sample_manifest_json()).unwrap();
        v["version"] = json!(version);
        v.to_string()
    }

    async fn spawn_manifest_server(
        status: &'static str,
        body: String,
        delay_ms: u64,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let body = body.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf).await;
                    if delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    }
                    let head = format!(
                        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        status,
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(body.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{}", addr), handle)
    }

    #[tokio::test]
    async fn online_fetch_prefers_github_when_both_available() {
        let (gh_url, gh_h) =
            spawn_manifest_server("200 OK", sample_manifest_with_version("gh-v"), 0).await;
        let (cnb_url, cnb_h) =
            spawn_manifest_server("200 OK", sample_manifest_with_version("cnb-v"), 0).await;
        let candidates = [("github", gh_url.as_str()), ("cnb", cnb_url.as_str())];
        let (manifest, source) = fetch_manifest_from_candidates(
            &candidates,
            Duration::from_secs(2),
            Duration::from_secs(1),
        )
        .await
        .expect("GitHub 可用时不应失败");
        assert_eq!(source, "github");
        assert_eq!(manifest.version, "gh-v");
        gh_h.abort();
        cnb_h.abort();
    }

    #[tokio::test]
    async fn online_fetch_falls_back_to_cnb_on_http_invalid_schema_and_timeout() {
        let (cnb_url, cnb_h) =
            spawn_manifest_server("200 OK", sample_manifest_with_version("cnb-ok"), 0).await;
        let (err_url, err_h) =
            spawn_manifest_server("500 Internal Server Error", "boom".to_string(), 0).await;
        let (json_url, json_h) =
            spawn_manifest_server("200 OK", "not-json".to_string(), 0).await;
        let (schema_url, schema_h) = spawn_manifest_server(
            "200 OK",
            sample_manifest_with_version("gh-bad").replace("\"schema\":1", "\"schema\":2"),
            0,
        )
        .await;
        let (slow_url, slow_h) =
            spawn_manifest_server("200 OK", sample_manifest_with_version("gh-slow"), 600).await;
        let cnb = cnb_url.as_str();
        // 依次验证：HTTP 非 2xx、无效 JSON、schema 不符、慢速超时都切换到 CNB。
        for gh in [err_url.as_str(), json_url.as_str(), schema_url.as_str()] {
            let candidates = [("github", gh), ("cnb", cnb)];
            let (manifest, source) = fetch_manifest_from_candidates(
                &candidates,
                Duration::from_millis(1500),
                Duration::from_millis(800),
            )
            .await
            .unwrap_or_else(|e| panic!("CNB 托底失败 ({gh}): {e}"));
            assert_eq!(source, "cnb");
            assert_eq!(manifest.version, "cnb-ok");
        }
        let candidates = [("github", slow_url.as_str()), ("cnb", cnb)];
        let (manifest, source) = fetch_manifest_from_candidates(
            &candidates,
            Duration::from_millis(150),
            Duration::from_millis(100),
        )
        .await
        .expect("GitHub 超时应切换到 CNB");
        assert_eq!(source, "cnb");
        assert_eq!(manifest.version, "cnb-ok");
        err_h.abort();
        json_h.abort();
        schema_h.abort();
        slow_h.abort();
        cnb_h.abort();
    }

    #[tokio::test]
    async fn online_fetch_reports_both_sources_when_all_fail() {
        let (gh_url, gh_h) =
            spawn_manifest_server("502 Bad Gateway", "bad".to_string(), 0).await;
        let (cnb_url, cnb_h) =
            spawn_manifest_server("503 Service Unavailable", "bad".to_string(), 0).await;
        let candidates = [("github", gh_url.as_str()), ("cnb", cnb_url.as_str())];
        let err = fetch_manifest_from_candidates(
            &candidates,
            Duration::from_secs(2),
            Duration::from_secs(1),
        )
        .await
        .expect_err("两个源都失败时必须返回错误");
        assert!(err.contains("github: HTTP 502"), "err={err}");
        assert!(err.contains("cnb: HTTP 503"), "err={err}");
        gh_h.abort();
        cnb_h.abort();
    }

    #[test]
    fn pruned_adaln_table_is_not_unpruned() {
        // 已剪枝：含 adaln_t_table → 不标未剪枝。
        let header = json!({            "adaln_t_table": {"dtype": "F16", "shape": [1]},            "time_embedder.weight": {"dtype": "F16", "shape": [1]}        }).to_string();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        let path = std::env::temp_dir().join(format!("minimax_h3_fl2va_pruned_int8_convrot_{}.safetensors", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let h = inspect_diffusion_header(&path, 120);
        assert_eq!(h["is_unpruned_adaln"], json!(false), "含 adaln_t_table 不应标未剪枝");
        let _ = std::fs::remove_file(&path);
    }
}
