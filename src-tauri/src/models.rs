//! 模型扫描 / setup-newbie / ComfyUI 关联 / bundle（T03）：
//! 扫描目录（多目录 extra dirs 只读）、精度判定、组合 ID 解析。

use crate::app_state::AppState;
use crate::config::Config;
use crate::errors::{AppError, AppResult};
use crate::model_registry::{self, ModelEntry};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const STRUCTURED_MODEL_SUBDIRS: &[&str] = &[
    "diffusion_models", "text_encoders", "vae", "loras",
    "unet", "checkpoints", "upscale_models", "latent_upscale_models", "controlnet",
];
const FLAT_ELIGIBLE_CATEGORIES: &[&str] = &[
    "diffusion_models", "unet", "checkpoints", "text_encoders", "vae", "loras", "upscale_models",
];

fn is_flat_model_root(root: &std::path::Path) -> bool {
    root.is_dir()
        && !STRUCTURED_MODEL_SUBDIRS
            .iter()
            .any(|d| root.join(d).is_dir())
}

fn cat_base(root: &std::path::Path, category: &str) -> PathBuf {
    if FLAT_ELIGIBLE_CATEGORIES.contains(&category) && is_flat_model_root(root) {
        root.to_path_buf()
    } else {
        root.join(category)
    }
}

/// 目录遍历安全上限（B13）：最大递归深度与单次扫描条目预算。
const MODEL_SCAN_MAX_DEPTH: usize = 16;
const MODEL_SCAN_MAX_ENTRIES: usize = 50_000;

/// 迭代遍历 safetensors 文件（B13）：
/// - 不递归调用，改用显式栈避免深目录栈溢出；
/// - `symlink_metadata` 跳过符号链接/junction 文件与目录；
/// - 目录 canonicalize 后记录 visited，防止 junction/挂载点成环；
/// - 深度上限 16、条目预算 5 万，异常目录不会拖垮扫描。
fn collect_safetensors(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    if let Ok(canon) = fs::canonicalize(dir) {
        visited_dirs.insert(canon);
    }
    let mut stack: Vec<(PathBuf, usize)> = vec![(dir.to_path_buf(), 0)];
    let mut scanned_entries = 0usize;
    while let Some((current, depth)) = stack.pop() {
        if depth > MODEL_SCAN_MAX_DEPTH {
            continue;
        }
        let entries = match std::fs::read_dir(&current) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            scanned_entries += 1;
            if scanned_entries > MODEL_SCAN_MAX_ENTRIES {
                return;
            }
            let path = entry.path();
            let name_low = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if name_low.starts_with('.') || name_low == "_studio_dl_tmp" {
                continue;
            }
            // 不跟随 symlink / junction（避免环与意外越界扫描）。
            let file_type = match fs::symlink_metadata(&path) {
                Ok(meta) => meta.file_type(),
                Err(_) => continue,
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                if depth >= MODEL_SCAN_MAX_DEPTH {
                    continue;
                }
                let canon = match fs::canonicalize(&path) {
                    Ok(c) => c,
                    Err(_) => continue,
                };
                if visited_dirs.insert(canon) {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let is_st = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("safetensors"))
                .unwrap_or(false);
            if is_st {
                out.push(path);
            }
        }
    }
}

/// 目录索引缓存：一次遍历同时构建按小写文件名索引，catalog 查找从 O(条目×文件数) 降为 O(条目)。
struct DirIndex {
    files: Vec<PathBuf>,
    /// 小写文件名 -> 在 files 中的下标列表（保持 files 的原始排序）。
    by_name: HashMap<String, Vec<usize>>,
}

fn files_under(
    base: &Path,
    cache: &mut HashMap<String, Arc<DirIndex>>,
) -> Arc<DirIndex> {
    let key = base.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
    if let Some(v) = cache.get(&key) {
        return v.clone();
    }
    let mut files = Vec::new();
    collect_safetensors(base, &mut files);
    files.sort_by_key(|p| p.components().count());
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, f) in files.iter().enumerate() {
        let fname = f
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        by_name.entry(fname).or_default().push(idx);
    }
    let index = Arc::new(DirIndex { files, by_name });
    cache.insert(key, index.clone());
    index
}

fn path_key(p: &std::path::Path) -> String {
    p.to_string_lossy().replace('\\', "/").to_ascii_lowercase()
}

fn catalog_folders(entry: &ModelEntry) -> Vec<String> {
    if entry.role == "upscaler" {
        vec!["diffusion_models".into(), "upscale_models".into()]
    } else if entry.category == "diffusion_models" {
        vec!["diffusion_models".into(), "unet".into(), "checkpoints".into()]
    } else if entry.category == "vae_approx" {
        vec!["vae_approx".into(), "vae".into()]
    } else {
        vec![entry.category.clone()]
    }
}

/// 在全部根（primary 优先）中查找目录条目对应文件，支持扁平目录与递归子目录。
/// 返回 (路径, 是否来自 extra fallback, 扁平目录下的相对文件名（仅嵌套时返回）)。
fn find_catalog_file(
    entry: &ModelEntry,
    roots: &[PathBuf],
    cache: &mut HashMap<String, Arc<DirIndex>>,
) -> Option<(PathBuf, bool, Option<String>)> {
    let mut candidates: Vec<String> = vec![entry.filename.to_ascii_lowercase()];
    candidates.extend(entry.alt_filenames.iter().map(|s| s.to_ascii_lowercase()));
    for (ri, root) in roots.iter().enumerate() {
        let flat = is_flat_model_root(root);
        let mut seen_bases: HashSet<String> = HashSet::new();
        for folder in catalog_folders(entry) {
            let base = cat_base(root, &folder);
            let bkey = path_key(&base);
            if !seen_bases.insert(bkey) {
                continue;
            }
            let index = files_under(&base, cache);
            // 在所有候选文件名（主名/别名）中取索引最小的文件，保持原有文件顺序优先语义。
            let mut best: Option<usize> = None;
            for c in &candidates {
                if let Some(indices) = index.by_name.get(c) {
                    if let Some(&first) = indices.first() {
                        best = Some(best.map_or(first, |cur| cur.min(first)));
                    }
                }
            }
            if let Some(idx) = best {
                let f = &index.files[idx];
                let nested_rel = if flat {
                    f.strip_prefix(root)
                        .ok()
                        .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                        .filter(|rel| rel.contains('/'))
                } else {
                    None
                };
                return Some((f.clone(), ri > 0, nested_rel));
            }
        }
    }
    None
}

/// 收集扫描根：models_dir + extra_models_dirs（只读扩展）。
pub fn collect_roots(cfg: &Config) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(md) = cfg.models_path() {
        let p = PathBuf::from(md);
        if p.is_dir() {
            roots.push(p);
        }
    }
    for extra in &cfg.extra_models_dirs {
        let p = PathBuf::from(extra);
        if p.is_dir() {
            roots.push(p);
        }
    }
    roots
}

/// 从文件名兜底推断精度；目录条目缺 precision 时保证前端仍拿到非空字符串。
fn infer_precision_from_filename(filename: &str) -> String {
    let lower = filename.to_ascii_lowercase();
    for candidate in ["nvfp4", "int4", "int8", "bf16", "fp16", "fp32"] {
        if lower.contains(candidate) {
            return candidate.to_string();
        }
    }
    "unknown".to_string()
}

/// 目录条目 → /api/status.models.* 统一形状。
/// 契约等价 studio/model_registry.py::scan_models_directory 的 available_* 记录：
/// filename / label / precision / size_gb / role / variant / installed / path / abs_path。
/// 旧实现只回填 name 字符串，前端读 d.precision.toUpperCase() 会抛 TypeError，
/// 导致 loadStatus 整链中断（toast + 右侧预览空白）。
fn status_entry(item: &Value, installed_path: Option<&PathBuf>) -> Value {
    let mut out = item.clone();
    let Some(obj) = out.as_object_mut() else {
        return json!({});
    };
    let filename = obj
        .get("filename")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            obj.get("name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let raw_precision = obj
        .get("precision")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let precision = if raw_precision.is_empty() {
        infer_precision_from_filename(&filename)
    } else {
        raw_precision
    };
    let size_gb = obj.get("size_gb").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let role = obj.get("role").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let label = obj.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let variant = obj.get("variant").and_then(|v| v.as_str()).unwrap_or("").to_string();
    // 保留调用方已有的 installed/path，使 status_entry 幂等（build_model_summary 会二次归一化）。
    let installed = installed_path.is_some()
        || obj.get("installed").and_then(|v| v.as_bool()) == Some(true);
    let path_value = match installed_path {
        Some(p) => Value::String(p.to_string_lossy().to_string()),
        None => obj.get("path").cloned().unwrap_or(Value::Null),
    };
    obj.insert("filename".to_string(), json!(filename));
    obj.insert("label".to_string(), json!(label));
    obj.insert("precision".to_string(), json!(precision));
    obj.insert("size_gb".to_string(), json!(size_gb));
    obj.insert("role".to_string(), json!(role));
    obj.insert("variant".to_string(), json!(variant));
    obj.insert("installed".to_string(), json!(installed));
    obj.insert("path".to_string(), path_value.clone());
    obj.insert("abs_path".to_string(), path_value);
    // v0.5.0 迁移：未剪枝标识透传（catalog 条目 is_unpruned / 动态头部检测 is_unpruned_adaln）。
    let is_unpruned = obj.get("is_unpruned").and_then(|v| v.as_bool()).unwrap_or(false)
        || obj.get("is_unpruned_adaln").and_then(|v| v.as_bool()).unwrap_or(false);
    obj.insert("is_unpruned".to_string(), json!(is_unpruned));
    // BASE-05③：folder 字段=实际所在子目录（diffusion_models/unet/checkpoints 等）。
    let folder = obj.get("category").and_then(|v| v.as_str()).unwrap_or("").to_string();
    obj.entry("folder".to_string()).or_insert(Value::String(folder));
    out
}

/// 从归一化目录条目中挑出已安装的指定类别条目。
fn installed_where<F>(items: &[Value], predicate: F) -> Vec<Value>
where
    F: Fn(&Value) -> bool,
{
    items
        .iter()
        .filter(|it| it.get("installed").and_then(|v| v.as_bool()) == Some(true) && predicate(it))
        .cloned()
        .collect()
}

fn role_rank(role: &str) -> u8 {
    match role {
        "ref2va" => 0,
        "fl2va" => 1,
        "remake_swap" => 2,
        "remake_edit" => 3,
        "general" => 4,
        "image" => 5,
        _ => 9,
    }
}

fn prec_rank(precision: &str) -> u8 {
    match precision {
        "nvfp4" => 0,
        "int4" => 1,
        "int8" => 2,
        "bf16" => 3,
        "fp16" => 4,
        _ => 9,
    }
}

/// 由目录条目构造 /api/status.models 的 available_* 形状（前端契约）。
fn build_model_summary(catalog_items: &[Value]) -> Value {
    // 本层再归一化一次：无论调用方是否已过 status_entry，available_* 条目都保证
    // 具备 filename / precision / size_gb / role，避免 precision 缺失流到前端。
    let items: Vec<Value> = catalog_items
        .iter()
        .map(|it| status_entry(it, None))
        .collect();
    let is_cat = |item: &Value, cat: &str| {
        item.get("category").and_then(|v| v.as_str()) == Some(cat)
    };
    let role_is = |item: &Value, role: &str| {
        item.get("role").and_then(|v| v.as_str()) == Some(role)
    };

    let mut available_dit = installed_where(&items, |it| {
        is_cat(it, "diffusion_models") && !role_is(it, "upscaler")
    });
    // 与 Python 一致：按 role → precision → filename 稳定排序。
    available_dit.sort_by(|a, b| {
        let unpruned_rank = |v: &Value| -> u8 {
            if v.get("is_unpruned").and_then(|x| x.as_bool()) == Some(true) { 1 } else { 0 }
        };
        let ka = (
            role_rank(a.get("role").and_then(|v| v.as_str()).unwrap_or("")),
            prec_rank(a.get("precision").and_then(|v| v.as_str()).unwrap_or("")),
            unpruned_rank(a), // 未剪枝排在剪枝之后（对齐 scanner.py:314），不破坏既有选择顺序
            a.get("filename")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase(),
        );
        let kb = (
            role_rank(b.get("role").and_then(|v| v.as_str()).unwrap_or("")),
            prec_rank(b.get("precision").and_then(|v| v.as_str()).unwrap_or("")),
            unpruned_rank(b),
            b.get("filename")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase(),
        );
        ka.cmp(&kb)
    });

    json!({
        "catalog": items,
        "total_count": items.len(),
        "available_dit": available_dit,
        "available_upscalers": installed_where(&items, |it| {
            is_cat(it, "diffusion_models") && role_is(it, "upscaler")
        }),
        "available_loras": installed_where(&items, |it| {
            is_cat(it, "loras") && !role_is(it, "dwd_adapter")
        }),
        "available_dwd_adapters": installed_where(&items, |it| {
            is_cat(it, "loras") && role_is(it, "dwd_adapter")
        }),
        "available_text_encoders": installed_where(&items, |it| is_cat(it, "text_encoders")),
        "available_image_vaes": installed_where(&items, |it| {
            is_cat(it, "vae") && it.get("upscaler_family").is_none()
        }),
        "available_upscaler_vaes": installed_where(&items, |it| {
            is_cat(it, "vae")
                && (it.get("upscaler_family").is_some()
                    || it.get("filename").and_then(|v| v.as_str()).map(|s| s.contains("seedvr2") || s.contains("relayvsr")).unwrap_or(false))
        }),
        "available_latent_upscalers": installed_where(&items, |it| {
            is_cat(it, "latent_upscale_models")
        }),
        "available_controlnets": installed_where(&items, |it| role_is(it, "controlnet")),
        "available_refmods": Vec::<Value>::new(),
        "incompatible_dit": Vec::<Value>::new(),
    })
}

/// P1-10 / AC-023：扫描 models_dir/refmods/ 的真实 RefMod 文件（.safetensors），
/// 填充 6 处下拉框数据源。返回 [{name, path, size_mb, mtime}]。
pub fn scan_refmods(roots: &[std::path::PathBuf]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for root in roots {
        let dir = root.join("refmods");
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if ext != "safetensors" && ext != "bin" {
                continue;
            }
            let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("").to_string();
            if name.is_empty() || !seen.insert(name.clone()) {
                continue;
            }
            let meta = std::fs::metadata(&path).ok();
            let size_mb = meta.as_ref().map(|m| m.len() as f64 / 1_048_576.0).unwrap_or(0.0);
            let mtime = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            out.push(json!({
                "name": name,
                "path": path.to_string_lossy(),
                "size_mb": (size_mb * 100.0).round() / 100.0,
                "mtime": mtime,
            }));
        }
    }
    out.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")));
    out
}

/// 扫描模型目录，返回与原 /api/status.models 同构的结构。
pub fn scan_models(cfg: &Config, gpu_cc: i32) -> Value {
    let roots = collect_roots(cfg);
    let mut catalog_items: Vec<Value> = Vec::new();
    let mut installed_count = 0usize;
    let mut used_paths: HashSet<String> = HashSet::new();
    let mut cache: HashMap<String, Arc<DirIndex>> = HashMap::new();
    let mut tae_entry: Option<(String, bool)> = None;

    let (catalog_snapshot, catalog_generation_at_start, catalog_meta_at_start) =
        model_registry::catalog_snapshot();
    for entry in catalog_snapshot.iter() {
        let found = find_catalog_file(entry, &roots, &mut cache);
        let installed_path = found.as_ref().map(|(p, _, _)| p.clone());
        let from_fallback = found.as_ref().map(|(_, fb, _)| *fb).unwrap_or(false);
        if let Some(p) = installed_path.as_ref() {
            installed_count += 1;
            used_paths.insert(path_key(p));
        }
        let raw = serde_json::to_value(entry).unwrap_or(json!({}));
        let mut item = status_entry(&raw, installed_path.as_ref());
        if let Value::Object(ref mut m) = item {
            // v0.5.2：对齐上游 catalog 条目回填字段（from_fallback / matched_file）。
            let matched_file = found
                .as_ref()
                .map(|(_, _, nested)| {
                    nested.clone().unwrap_or_else(|| {
                        installed_path
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_string()
                    })
                })
                .unwrap_or_default();
            m.insert("from_fallback".to_string(), json!(from_fallback));
            m.insert("matched_file".to_string(), json!(matched_file));
        }
        if entry.id == "taeh3_preview_int8" {
            if let Some(p) = installed_path.as_ref() {
                tae_entry = Some((p.to_string_lossy().to_string(), from_fallback));
            }
        }
        // v0.5.0 迁移：已安装的 diffusion_models 走 safetensors 头部动态识别未剪枝结构
        // （对齐上游 scanner.py:294 is_unpruned=h.is_unpruned_adaln）。仅当 catalog 未显式标注时补充。
        if let (Some(path), true) = (
            installed_path.as_ref(),
            entry.category == "diffusion_models" && entry.role != "upscaler",
        ) {
            let catalog_unpruned = entry.extra.get("is_unpruned").and_then(|v| v.as_bool()).unwrap_or(false);
            if !catalog_unpruned {
                let header = crate::model_registry::inspect_diffusion_header(path, gpu_cc);
                if header.get("is_unpruned_adaln").and_then(|v| v.as_bool()) == Some(true) {
                    if let Value::Object(ref mut m) = item {
                        m.insert("is_unpruned".to_string(), json!(true));
                    }
                }
            }
        }
        catalog_items.push(item);
    }

    // v0.5.3：动态识别未入库的自定义 DiT / LoRA（hybrid 底座、ref2v_turbo LoRA 等）。
    let mut custom_idx = 0usize;
    let mut custom_items: Vec<Value> = Vec::new();
    for (ri, root) in roots.iter().enumerate() {
        let from_fb = ri > 0;
        for folder in ["diffusion_models", "unet", "checkpoints"] {
            let base = cat_base(root, folder);
            if !base.is_dir() {
                continue;
            }
            let base_index = files_under(&base, &mut cache);
            for f in &base_index.files {
                let pk = path_key(f);
                if used_paths.contains(&pk) {
                    continue;
                }
                let fname = f
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                let low = fname.to_ascii_lowercase();
                if low.is_empty() || low.starts_with('.') {
                    continue;
                }
                let hdr = crate::model_registry::inspect_diffusion_header(f, gpu_cc);
                if hdr.get("valid").and_then(|v| v.as_bool()) != Some(true) {
                    continue;
                }
                let role = if low.contains("remake") {
                    if low.contains("edit") { "remake_edit" } else { "remake_swap" }
                } else if low.contains("image") {
                    "image"
                } else if low.contains("hybrid") || low.contains("ref2v") || low.contains("ref2va")
                    || low.contains("singularity") || low.contains("omniref")
                {
                    "ref2va"
                } else if low.contains("fl2v") || low.contains("fl2va") || low.contains("t2v") || low.contains("t2va") {
                    "fl2va"
                } else {
                    "ref2va"
                };
                let precision = infer_precision_from_filename(&fname);
                let size_gb = std::fs::metadata(f)
                    .map(|m| ((m.len() as f64 / 1_073_741_824.0) * 10.0).round() / 10.0)
                    .unwrap_or(0.0);
                custom_idx += 1;
                let raw = json!({
                    "id": format!("custom_dit_{}_{}", custom_idx, low.replace(|c: char| !c.is_ascii_alphanumeric(), "_")),
                    "name": fname,
                    "category": "diffusion_models",
                    "filename": fname,
                    "size_gb": size_gb,
                    "group": "custom",
                    "precision": precision,
                    "role": role,
                    "badge": "本地",
                    "desc": "自定义本地权重（自动识别）",
                });
                let mut item = status_entry(&raw, Some(f));
                if let Value::Object(ref mut m) = item {
                    m.insert("from_fallback".into(), json!(from_fb));
                    m.insert("matched_file".into(), json!(fname));
                    m.insert(
                        "is_unpruned".into(),
                        json!(hdr.get("is_unpruned_adaln").and_then(|v| v.as_bool()).unwrap_or(false)),
                    );
                }
                used_paths.insert(pk);
                custom_items.push(item);
            }
        }
        let lbase = cat_base(root, "loras");
        if lbase.is_dir() {
            let lbase_index = files_under(&lbase, &mut cache);
            for f in &lbase_index.files {
                let pk = path_key(f);
                if used_paths.contains(&pk) {
                    continue;
                }
                let fname = f
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                let low = fname.to_ascii_lowercase();
                if low.is_empty() || low.starts_with('.') {
                    continue;
                }
                let hdr = crate::model_registry::inspect_lora_header(f);
                if hdr.get("valid_tela_lora").and_then(|v| v.as_bool()) != Some(true) {
                    continue;
                }
                let is_dwd = low.contains("dwd_adapter")
                    || low.contains("dwd")
                    || hdr.get("is_dwd_adapter").and_then(|v| v.as_bool()) == Some(true);
                let role = if is_dwd {
                    "dwd_adapter"
                } else if low.contains("ref2v") || low.contains("ref2va") || low.contains("pika") {
                    "ref2va"
                } else if low.contains("fl2v") || low.contains("fl2va") || low.contains("t2v") {
                    "fl2va"
                } else {
                    "any"
                };
                let precision = infer_precision_from_filename(&fname);
                let size_gb = std::fs::metadata(f)
                    .map(|m| ((m.len() as f64 / 1_073_741_824.0) * 10.0).round() / 10.0)
                    .unwrap_or(0.0);
                custom_idx += 1;
                let raw = json!({
                    "id": format!("custom_lora_{}_{}", custom_idx, low.replace(|c: char| !c.is_ascii_alphanumeric(), "_")),
                    "name": fname,
                    "category": "loras",
                    "filename": fname,
                    "size_gb": size_gb,
                    "group": "lora",
                    "precision": precision,
                    "role": role,
                    "badge": "本地",
                    "desc": "自定义本地 LoRA（自动识别）",
                });
                let mut item = status_entry(&raw, Some(f));
                if let Value::Object(ref mut m) = item {
                    m.insert("from_fallback".into(), json!(from_fb));
                    m.insert("matched_file".into(), json!(fname));
                }
                used_paths.insert(pk);
                custom_items.push(item);
            }
        }
    }
    for item in custom_items {
        installed_count += 1;
        catalog_items.push(item);
    }

    let mut summary = build_model_summary(&catalog_items);
    if let Value::Object(ref mut m) = summary {
        // P1-10：真实扫描 refmods/ 目录（6 处下拉框数据源）。
        m.insert("available_refmods".to_string(), json!(scan_refmods(&roots)));
        m.insert("installed_count".to_string(), json!(installed_count));
        m.insert("gpu_cc".to_string(), json!(gpu_cc));
        m.insert(
            "recommended_precision".to_string(),
            json!(if gpu_cc >= 120 { "nvfp4" } else { "int4" }),
        );
        m.insert(
            "roots".to_string(),
            json!(roots
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect::<Vec<_>>()),
        );
        // v0.5.2：TAEH3 预览解码权重状态（对齐 scanner.py:787-804）。
        let primary = cfg.models_path().map(PathBuf::from);
        let (has_tae, tae_path, tae_fb) = match tae_entry {
            Some((path, mut fb)) => {
                if !fb {
                    if let (Some(dir), Ok(par)) = (
                        primary.as_ref(),
                        std::fs::canonicalize(&path),
                    ) {
                        let parent = par.parent().unwrap_or(std::path::Path::new(""));
                        let allowed = [
                            cat_base(dir, "vae_approx"),
                            cat_base(dir, "vae"),
                        ];
                        let in_allowed = allowed.iter().any(|a| {
                            std::fs::canonicalize(a).map(|c| c == parent).unwrap_or(false)
                        });
                        if !in_allowed {
                            fb = true;
                        }
                    }
                }
                (true, path, fb)
            }
            None => (false, String::new(), false),
        };
        m.insert("has_preview_taeh3".to_string(), json!(has_tae));
        m.insert("preview_taeh3_path".to_string(), json!(tae_path));
        m.insert("preview_taeh3_from_fallback".to_string(), json!(tae_fb));
        let has_h3_img = m
            .get("available_dit")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().any(|d| d.get("role").and_then(|v| v.as_str()) == Some("image")))
            .unwrap_or(false);
        m.insert("has_h3_image_dit".to_string(), json!(has_h3_img));
        // 在线模型清单状态与代次：使用扫描开始时的同一份原子快照，避免并发在线刷新导致
        // 旧目录条目被贴上最新代次并写入缓存（缓存命中会逐次核对当前代次）。
        m.insert("catalog_meta".to_string(), catalog_meta_at_start);
        m.insert("catalog_generation".to_string(), json!(catalog_generation_at_start));
    }
    summary
}

/// /api/status 用的精简扫描摘要。
pub fn scan_summary(cfg: &Config, gpu_cc: i32) -> Value {
    scan_models(cfg, gpu_cc)
}

/// 摘要是否与当前运行时模型目录代次一致（在线清单替换后旧缓存立即失效）。
fn scan_catalog_generation_ok(summary: &Value) -> bool {
    summary.get("catalog_generation").and_then(|v| v.as_u64())
        == Some(model_registry::catalog_generation())
}

/// 供 preview-cmd/任务编译读取的扫描摘要：优先复用 8s 模型扫描缓存（不依赖 gpu_cc），
/// 避免每次预览都重复遍历模型目录。
pub fn scan_summary_for_preview(state: &AppState, cfg: &Config) -> Value {
    let key_dirs = {
        let mut parts = vec![cfg.models_dir.clone()];
        parts.extend(cfg.extra_models_dirs.iter().cloned());
        parts.join("|")
    };
    if let Ok(guard) = state.models_scan_cache.read() {
        if let Some((at, key, _, summary)) = guard.as_ref() {
            if at.elapsed() < std::time::Duration::from_secs(8)
                && *key == key_dirs
                && scan_catalog_generation_ok(summary)
            {
                return summary.clone();
            }
        }
    }
    // P-9-1: preview scans are hardware-agnostic; when refreshing an expired entry, preserve
    // the cached gpu_cc so /api/status can reuse the fresh summary without a second full scan.
    let cached_cc = state
        .models_scan_cache
        .read()
        .ok()
        .and_then(|g| g.as_ref().filter(|(_, k, _, _)| *k == key_dirs).map(|(_, _, cc, _)| *cc))
        .unwrap_or(0);
    scan_summary_cached(state, cfg, cached_cc)
}

/// P1-3：带短缓存的模型扫描摘要（TTL 8s，key=(models_dir, extra_models_dirs, gpu_cc)）。
/// 落盘扫描是 /api/status 最大可控开销；命中缓存直接复用，避免每次 loadStatus 都遍历目录。
/// 缓存失效由 `AppState::invalidate_models_scan` 在模型安装/删除/扫描目录变更时显式触发。
pub fn scan_summary_cached(state: &AppState, cfg: &Config, gpu_cc: i32) -> Value {
    const TTL: std::time::Duration = std::time::Duration::from_secs(8);
    // 缓存 key：models_dir + extra dirs + gpu_cc（决定摘要内容的全部输入）。
    let key_dirs = {
        let mut parts = vec![cfg.models_dir.clone()];
        parts.extend(cfg.extra_models_dirs.iter().cloned());
        parts.join("|")
    };
    if let Ok(guard) = state.models_scan_cache.read() {
        if let Some((at, key, cached_cc, summary)) = guard.as_ref() {
            if at.elapsed() < TTL
                && *key == key_dirs
                && *cached_cc == gpu_cc
                && scan_catalog_generation_ok(summary)
            {
                return summary.clone();
            }
        }
    }
    let summary = scan_models(cfg, gpu_cc);
    if let Ok(mut guard) = state.models_scan_cache.write() {
        *guard = Some((std::time::Instant::now(), key_dirs, gpu_cc, summary.clone()));
    }
    summary
}

/// /api/scan-model-directory：扫描指定目录并回写 models_dir 到配置。
pub fn scan_directory(state: &crate::app_state::AppState, path: &str) -> AppResult<Value> {
    let p = PathBuf::from(path.trim());
    if !p.is_dir() {
        return Err(AppError::invalid("目录不存在或不是文件夹"));
    }
    {
        let mut cfg = state
            .config
            .write()
            .map_err(|_| AppError::Other("配置锁失败".into()))?;
        cfg.models_dir = p.to_string_lossy().to_string();
        cfg.save_atomic(&state.paths.config_file)?;
    }
    let cfg = state.config_snapshot();
    let scan = scan_models(&cfg, 0);
    // P2-02：三字段同构，消除前端 undefined（checkpoint_count = 已安装 DiT 数）。
    let checkpoint_count = scan
        .get("available_dit")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    Ok(json!({
        "ok": true,
        "models_dir": cfg.models_dir,
        "checkpoint_count": checkpoint_count,
        "catalog": scan.get("catalog").cloned().unwrap_or(json!([])),
        "scan": scan,
    }))
}

/// /api/setup-newbie：创建目录结构并设为 models_dir。
pub fn setup_newbie(state: &crate::app_state::AppState, path: &str) -> AppResult<Value> {
    let base = PathBuf::from(path.trim());
    if path.trim().is_empty() {
        return Err(AppError::invalid("请先指定模型存放目录"));
    }
    let categories = [
        "text_encoders",
        "vae",
        "diffusion_models",
        "loras",
        "model_patches",
        "latent_upscale_models",
    ];
    for cat in categories {
        fs::create_dir_all(base.join(cat))?;
    }
    fs::create_dir_all(base.join("_studio_dl_tmp").join("modelscope"))?;
    fs::create_dir_all(base.join("_studio_dl_tmp").join("hf"))?;
    {
        let mut cfg = state
            .config
            .write()
            .map_err(|_| AppError::Other("配置锁失败".into()))?;
        cfg.models_dir = base.to_string_lossy().to_string();
        cfg.onboarding_done = true;
        cfg.save_atomic(&state.paths.config_file)?;
    }
    Ok(json!({
        "ok": true,
        "models_dir": base.to_string_lossy().to_string(),
        "created": categories,
    }))
}

/// /api/setup-comfyui：关联 ComfyUI models 目录（只读复用）。
pub fn setup_comfyui(state: &crate::app_state::AppState, path: &str) -> AppResult<Value> {
    let p = PathBuf::from(path.trim());
    if !p.is_dir() {
        return Err(AppError::invalid("ComfyUI 模型目录不存在"));
    }
    {
        let mut cfg = state
            .config
            .write()
            .map_err(|_| AppError::Other("配置锁失败".into()))?;
        cfg.models_dir = p.to_string_lossy().to_string();
        cfg.comfyui_fallback = true;
        cfg.save_atomic(&state.paths.config_file)?;
    }
    let cfg = state.config_snapshot();
    Ok(json!({
        "ok": true,
        "models_dir": p.to_string_lossy().to_string(),
        "scan": scan_models(&cfg, 0),
    }))
}

/// /api/download-bundle（旧）：仅解析功能组合为模型 ID 列表，保留供既有调用方兼容。
pub fn resolve_bundle(precision: &str, playstyles: &[String], gpu_cc: i32) -> Value {
    let ids = model_registry::build_bundle_model_ids(precision, playstyles, gpu_cc);
    json!({"ok": true, "model_ids": ids})
}

/// 从扫描结果的 catalog 中挑出真正缺失的目标 ID（等价 app.py:11970-11971）。
///
/// catalog 条目由 `status_entry` 归一化，必带 `id` 与 `installed` 字段；
/// 缺字段/字段类型异常一律按"未安装"处理，保证诚实重试而非静默漏下。
/// 输出保持 target_ids 原序并去重，便于前端稳定显示进度。
pub fn missing_bundle_ids(target_ids: &[String], scan: &Value) -> Vec<String> {
    let installed: HashSet<&str> = scan
        .get("catalog")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter(|it| it.get("installed").and_then(|v| v.as_bool()) == Some(true))
                .filter_map(|it| it.get("id").and_then(|v| v.as_str()))
                .collect()
        })
        .unwrap_or_default();
    let mut seen: HashSet<&str> = HashSet::new();
    target_ids
        .iter()
        .filter(|id| !installed.contains(id.as_str()) && seen.insert(id.as_str()))
        .cloned()
        .collect()
}

/// /api/download-bundle：一键配齐所选组合（对齐 app.py:11939-11981 五步）。
///
/// 1. 归一化 path（strip + 去引号），为空回落 cfg.models_dir，仍为空返回可操作错误；
/// 2. 创建 diffusion_models/text_encoders/vae/loras 子目录；
/// 3. 回写 models_dir + onboarding_done 并原子保存配置；
/// 4. doctor → gpu_cc / recommended_precision（auto 时采用推荐精度，兜底 int4）；
/// 5. build_bundle_model_ids → scan_models → missing_ids → 后台启动下载任务并立即返回。
///
/// 下载在 `tokio::spawn` 中执行，IPC 不被大文件下载阻塞；系统任务互斥锁在
/// 启动前获取、在后台任务结束时释放，`/api/task` 可实时观察到 running/download。
pub fn download_bundle(
    state: &AppState,
    path: &str,
    precision: &str,
    playstyles: &[String],
) -> AppResult<Value> {
    // --- 1. 目录归一化与校验（Python: req.path.strip().strip('"')） ---
    let trimmed = path.trim().trim_matches('"').trim();
    let chosen = if trimmed.is_empty() {
        state.config_snapshot().models_dir
    } else {
        trimmed.to_string()
    };
    let chosen = chosen.trim().trim_matches('"').trim().to_string();
    if chosen.is_empty() {
        return Err(AppError::invalid(
            "请先选择模型存放目录。怎么补：在『模型库 → 模型存放目录』点击选择文件夹，或在输入框粘贴已有目录的绝对路径。补完请重试当前操作。",
        ));
    }
    let models_dir = PathBuf::from(&chosen);

    // --- 2. 建目录（无权限/只读盘返回可操作的 IO 错误） ---
    for sub in ["diffusion_models", "text_encoders", "vae", "loras"] {
        fs::create_dir_all(models_dir.join(sub)).map_err(|err| {
            AppError::invalid(format!(
                "无法创建目录 {}：{}。怎么补：检查该路径是否存在、是否有写入权限，或改选其它磁盘目录后重试。",
                models_dir.display(),
                err
            ))
        })?;
    }

    // --- 3. 持久化配置（set_persistent_env_models 的 Rust 等价：配置即权威来源） ---
    {
        let mut cfg = state
            .config
            .write()
            .map_err(|_| AppError::Other("配置锁失败".into()))?;
        cfg.models_dir = chosen.clone();
        cfg.onboarding_done = true;
        cfg.save_atomic(&state.paths.config_file)?;
    }

    // --- 4. gpu_cc / precision（P0-1：轻量探测摘要，避免完整 /api/status 聚合） ---
    let probe = crate::hw::probe_digest(state);
    let gpu_cc = probe.gpu_cc;
    let raw_prec = precision.trim();
    let prec = if raw_prec.is_empty() || raw_prec.eq_ignore_ascii_case("auto") {
        if probe.recommended_precision.trim().is_empty() {
            "int4".to_string()
        } else {
            probe.recommended_precision.to_ascii_lowercase()
        }
    } else {
        raw_prec.to_ascii_lowercase()
    };

    // --- 5. 目标 ID → 缺失 ID（配置已回写，scan_models 会扫描新建目录） ---
    let cfg = state.config_snapshot();
    let target_ids = model_registry::build_bundle_model_ids(&prec, playstyles, gpu_cc);
    let scan = scan_models(&cfg, gpu_cc);
    let missing_ids = missing_bundle_ids(&target_ids, &scan);
    // R7-07：全部模型已齐备时直接返回，不创建 0 项待下载的系统任务/协程。
    if missing_ids.is_empty() {
        crate::download::broadcast_download_line(&state.events, "✓ 所选模型已全部齐备！");
        return Ok(json!({
            "ok": true,
            "already_installed": true,
            "models_dir": models_dir.to_string_lossy().to_string(),
            "precision": prec,
            "queued_models": 0,
            "model_ids": [],
            "queued": false,
        }));
    }

    // --- 6. 后台启动下载（不阻塞 IPC；/api/task 轮询可见） ---
    let title = format!(
        "一键配齐 ({} · {} 项待下载)",
        prec.to_ascii_uppercase(),
        missing_ids.len()
    );
    // Bug I / T05：一键配齐只写 models/，与 B/C/D 的 bin/ 写无冲突。
    let handle = match state.queue.acquire_task(
        &title,
        crate::queue::SystemTaskKind::Download,
        &[crate::queue::ResourceKey::Models],
    ) {
        Ok(h) => h,
        Err(AppError::Busy(_)) | Err(AppError::Engine(_)) => {
            let info = crate::download::enqueue_download_job(
                state,
                title.clone(),
                missing_ids.clone(),
                cfg.clone(),
                models_dir.clone(),
                state.language(),
            );
            return Ok(json!({
                "ok": true,
                "models_dir": models_dir.to_string_lossy().to_string(),
                "precision": prec,
                "queued_models": missing_ids.len(),
                "model_ids": missing_ids,
                "queued": true,
                "queue_id": info["id"],
                "queue_position": info["position"],
            }));
        }
        Err(e) => return Err(e),
    };
    state.register_cancel_token(&handle.id, handle.cancel_token.clone());
    let handle_id = handle.id.clone();

    let worker_state = AppState::clone(state);
    let worker_cfg = cfg;
    let worker_dir = models_dir.clone();
    let worker_ids = missing_ids.clone();
    let worker_token = handle.cancel_token.clone();
    // 全局标志仅服务渲染任务，不再重置它，避免并行时误清其它任务的取消意图。
    tokio::spawn(async move {
        let total = worker_ids.len();
        let worker_lang = worker_state.language();
        match crate::download::download_models(
            &worker_ids,
            &worker_cfg,
            &worker_dir,
            &worker_state,
            &worker_lang,
            Some(worker_token),
        )
        .await
        {
            Ok(result) => {
                let completed = result
                    .get("completed")
                    .and_then(|v| v.as_array())
                    .map(|items| items.len())
                    .unwrap_or(0);
                crate::download::broadcast_download_line(
                    &worker_state.events,
                    format!("✓ 一键配齐结束：{} / {} 项模型已就位", completed, total),
                );
            }
            Err(err) => {
                crate::download::broadcast_download_line(
                    &worker_state.events,
                    format!("✗ 一键配齐失败：{}", err.detail()),
                );
            }
        }
        worker_state.unregister_cancel_token(&handle_id);
        worker_state.queue.release_task(&handle_id);
        crate::task::wake_worker_after_system_task(&worker_state);
    });

    Ok(json!({
        "ok": true,
        "models_dir": models_dir.to_string_lossy().to_string(),
        "precision": prec,
        "queued_models": missing_ids.len(),
        "model_ids": missing_ids,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infer_precision_from_filename_covers_known_tokens() {
        assert_eq!(infer_precision_from_filename("minimax-h3-ref2va-nvfp4.safetensors"), "nvfp4");
        assert_eq!(infer_precision_from_filename("MINIMAX_H3_INT4.safetensors"), "int4");
        assert_eq!(infer_precision_from_filename("dit_int8_convrot.safetensors"), "int8");
        assert_eq!(infer_precision_from_filename("no_precision_here.safetensors"), "unknown");
    }

    #[test]
    fn status_entry_fills_precision_and_size_gb_when_missing() {
        let raw = json!({
            "category": "diffusion_models",
            "name": "显示名（无 filename）",
            "filename": "minimax_h3_int4.safetensors",
            "role": "ref2va",
            "installed": true,
        });
        let out = status_entry(&raw, None);
        assert_eq!(out["precision"], "int4", "缺失 precision 时应从文件名推断");
        assert_eq!(out["size_gb"], 0.0, "缺失 size_gb 时应给数值兜底");
        assert_eq!(out["label"], "显示名（无 filename）");
        assert_eq!(out["role"], "ref2va");
        assert_eq!(out["filename"], "minimax_h3_int4.safetensors");
    }

    #[test]
    fn available_dit_entries_always_have_precision() {
        let items = vec![
            // 无 precision：回归用户实测的 TypeError 触发形状。
            json!({
                "category": "diffusion_models",
                "filename": "dit_without_precision.safetensors",
                "role": "ref2va",
                "installed": true,
                "precision": "",
                "size_gb": 12.0,
            }),
            json!({
                "category": "diffusion_models",
                "filename": "dit_nvfp4.safetensors",
                "role": "fl2va",
                "installed": true,
                "precision": "nvfp4",
                "size_gb": 12.83,
            }),
            // 未安装：不应进入 available_dit。
            json!({
                "category": "diffusion_models",
                "filename": "dit_not_installed.safetensors",
                "role": "image",
                "installed": false,
                "precision": "int4",
            }),
        ];
        let summary = build_model_summary(&items);
        let dits = summary["available_dit"]
            .as_array()
            .expect("available_dit 必须是对象数组");
        assert_eq!(dits.len(), 2, "只有已安装条目进入 available_dit");
        for dit in dits {
            let precision = dit.get("precision").and_then(|v| v.as_str()).unwrap_or("");
            assert!(!precision.is_empty(), "available_dit 条目必须始终有 precision");
            assert!(
                dit.get("filename").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false),
                "available_dit 条目必须始终有 filename"
            );
        }
        assert_eq!(dits[0]["precision"], "unknown");
        assert_eq!(dits[1]["precision"], "nvfp4");
    }

    #[test]
    fn scan_models_emits_structured_available_dit() {
        let root = std::env::temp_dir().join(format!("tela_models_contract_{}", std::process::id()));
        let dit_dir = root.join("diffusion_models");
        std::fs::create_dir_all(&dit_dir).expect("创建临时模型目录");
        std::fs::write(dit_dir.join("minimax-h3-ref2va-int4.safetensors"), b"fake-weights")
            .expect("写入临时权重文件");
        let mut cfg = Config::default();
        cfg.models_dir = root.to_string_lossy().to_string();
        let summary = scan_models(&cfg, 120);
        let _ = std::fs::remove_dir_all(&root);

        let dits = summary["available_dit"].as_array().expect("available_dit 必须是数组");
        assert_eq!(dits.len(), 1, "已安装 1 个 diffusion 模型");
        assert!(dits[0].is_object(), "available_dit 条目必须是对象而非字符串（用户实测 Bug 根因）");
        assert_eq!(dits[0]["filename"], "minimax-h3-ref2va-int4.safetensors");
        assert_eq!(dits[0]["precision"], "int4");
        assert_eq!(dits[0]["role"], "ref2va");
        assert!(dits[0]["size_gb"].is_number());
        assert_eq!(summary["installed_count"], 1);
    }

    #[test]
    fn scans_unet_and_checkpoints_dirs() {
        // BASE-05：diffusion_models 模型放入 unet/ 或 checkpoints/ 也识别为已安装。
        let root = std::env::temp_dir().join(format!("tela_unet_scan_{}", std::process::id()));
        let unet = root.join("unet");
        std::fs::create_dir_all(&unet).unwrap();
        std::fs::write(unet.join("minimax-h3-ref2va-int4.safetensors"), b"weights").unwrap();
        let mut cfg = Config::default();
        cfg.models_dir = root.to_string_lossy().to_string();
        let summary = scan_models(&cfg, 120);
        let _ = std::fs::remove_dir_all(&root);
        let dit = summary["available_dit"].as_array().unwrap();
        assert!(dit.iter().any(|d| d["filename"] == "minimax-h3-ref2va-int4.safetensors"
            && d["installed"] == true), "unet/ 目录下的 DiT 应被识别");
    }

    #[test]
    fn catalog_entries_expose_full_contract() {
        let catalog_snapshot = model_registry::catalog();
        let items: Vec<Value> = catalog_snapshot
            .iter()
            .map(|entry| status_entry(&serde_json::to_value(entry).unwrap_or(json!({})), None))
            .collect();
        let summary = build_model_summary(&items);
        for key in [
            "available_dit",
            "available_loras",
            "available_text_encoders",
            "available_image_vaes",
            "available_dwd_adapters",
            "available_latent_upscalers",
            "available_controlnets",
            "available_upscalers",
            "available_refmods",
        ] {
            assert!(summary.get(key).and_then(|v| v.as_array()).is_some(), "models.{} 必须是数组", key);
        }
    }

    #[test]
    fn missing_bundle_ids_filters_installed_preserves_order_and_dedups() {
        let scan = json!({"catalog": [
            {"id": "installed_one", "installed": true},
            {"id": "missing_one", "installed": false},
            {"id": "installed_two", "installed": true},
            {"id": "no_installed_flag"},
            {"id": "wrong_flag_type", "installed": "yes"}
        ]});
        let targets = vec![
            "installed_one".to_string(),
            "missing_one".to_string(),
            "missing_one".to_string(),
            "no_installed_flag".to_string(),
            "wrong_flag_type".to_string(),
            "never_in_catalog".to_string(),
        ];
        let missing = missing_bundle_ids(&targets, &scan);
        assert_eq!(
            missing,
            vec!["missing_one", "no_installed_flag", "wrong_flag_type", "never_in_catalog"],
            "只保留未安装目标，保序去重；缺字段/类型异常按未安装处理"
        );
        assert!(missing_bundle_ids(&targets, &json!({})).len() == targets.len() - 1);
    }

    #[test]
    fn bundle_targets_minus_scanned_installed_catalog() {
        // 真实落一个已安装权重，验证 build_bundle_model_ids + scan_models + missing 过滤三者联动。
        let root = std::env::temp_dir().join(format!("tela_bundle_missing_{}", std::process::id()));
        let dit_dir = root.join("diffusion_models");
        std::fs::create_dir_all(&dit_dir).expect("创建临时 diffusion_models 目录");
        std::fs::write(
            dit_dir.join("minimax-h3-ref2va-int4.safetensors"),
            b"fake-weights",
        )
        .expect("写入临时权重文件");
        let mut cfg = Config::default();
        cfg.models_dir = root.to_string_lossy().to_string();

        let targets = model_registry::build_bundle_model_ids("int4", &["swap".to_string()], 120);
        let scan = scan_models(&cfg, 120);
        let missing = missing_bundle_ids(&targets, &scan);
        let _ = std::fs::remove_dir_all(&root);

        assert!(targets.contains(&"dit_ref2va_int4".to_string()));
        assert!(
            !missing.contains(&"dit_ref2va_int4".to_string()),
            "磁盘上已存在的模型不应重复下载（用户实测一键组合 Bug 的关键过滤）"
        );
        assert!(
            missing.contains(&"qwen3vl_int4".to_string())
                && missing.contains(&"lora_pika_ref2va_6step".to_string()),
            "其余未安装模型必须仍需下载"
        );
        assert_eq!(missing.len(), targets.len() - 1);
    }

    #[tokio::test]
    async fn download_bundle_response_contract_without_real_download() {
        // 预置全部目标文件 → missing_ids 为空 → 后台任务不会触网，可安全断言返回契约。
        let root = std::env::temp_dir().join(format!("tela_bundle_api_{}", std::process::id()));
        let targets = model_registry::build_bundle_model_ids("int4", &["swap".to_string()], 120);
        assert!(!targets.is_empty());
        for id in &targets {
            let entry = model_registry::by_id(id).expect("目标 ID 必须在注册表中");
            let dst = root.join(entry.category_dir()).join(&entry.filename);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).expect("创建预置模型目录");
            }
            std::fs::write(&dst, b"fake-weights").expect("预置模型文件");
        }

        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        let response = download_bundle(
            &state,
            &format!("\"{}\"", root.to_string_lossy()),
            "int4",
            &["swap".to_string()],
        )
        .expect("一键组合请求应成功");
        // 让后台空任务有机会释放系统锁，再清理临时目录。
        tokio::task::yield_now().await;
        let saved = Config::from_file(&root.join("TelaStudio.conf"));
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(response["ok"], true);
        assert_eq!(response["models_dir"], root.to_string_lossy().to_string(), "路径需去引号回写");
        assert_eq!(response["precision"], "int4");
        assert!(response["queued_models"].is_number(), "前端读取 queued_models 必须为数字");
        assert_eq!(response["queued_models"], 0);
        assert_eq!(response["already_installed"], true, "全部齐备应直接返回 already_installed");
        assert_eq!(response["queued"], false, "R7-07: 0 项待下载不得创建后台任务");
        assert!(
            response["model_ids"].as_array().map(|a| a.is_empty()).unwrap_or(false),
            "model_ids 必须是数组"
        );
        // R7-07：零缺失不得占用系统任务位。
        assert_eq!(
            state.queue.task_state()["running"].as_bool(),
            Some(false),
            "全部齐备时 /api/task 不应显示新的系统下载任务"
        );
        assert!(saved.onboarding_done, "onboarding_done 应原子落盘");
        assert_eq!(saved.models_dir, root.to_string_lossy().to_string());
    }

    #[test]
    fn download_bundle_rejects_empty_dir_with_actionable_detail() {
        let root = std::env::temp_dir().join(format!("tela_bundle_empty_{}", std::process::id()));
        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));
        {
            let mut cfg = state.config.write().expect("配置锁可用");
            cfg.models_dir.clear();
        }
        let err = download_bundle(&state, "   ", "auto", &[]).unwrap_err();
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(err.code(), 1007, "无目录应返回 INVALID_INPUT（HTTP 400 等价）");
        let detail = err.detail();
        assert!(detail.contains("怎么补") && detail.contains("重试"), "detail 需可操作: {}", detail);
    }

    /// R7-07：全部目标已齐备时，download_bundle 必须直接返回“已全部齐备”，
    /// 不 acquire 系统任务、不启动后台下载协程、不留下 running 状态。
    #[tokio::test]
    async fn r7_07_download_bundle_all_ready_creates_no_system_task() {
        let root = std::env::temp_dir().join(format!("tela_bundle_spawn_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let targets = model_registry::build_bundle_model_ids("int4", &["swap".to_string()], 120);
        assert!(!targets.is_empty());
        for id in &targets {
            let entry = model_registry::by_id(id).expect("目标 ID 必须在注册表");
            let dst = root.join(entry.category_dir()).join(&entry.filename);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).expect("创建预置模型目录");
            }
            std::fs::write(&dst, b"fake-weights").expect("预置模型文件");
        }

        let state = AppState::new(crate::paths::AppPaths::from_root(root.clone()));

        let resp = download_bundle(
            &state,
            &root.to_string_lossy(),
            "int4",
            &["swap".to_string()],
        )
        .expect("一键组合请求应成功");
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["queued_models"], 0, "预置全部目标后缺失数应为 0");
        assert_eq!(resp["already_installed"], true);
        assert_eq!(resp["queued"], false);
        let during = state.queue.task_state();
        assert_eq!(
            during["running"].as_bool(),
            Some(false),
            "R7-07: 全部齐备时不得 acquire 系统任务"
        );
        assert_eq!(
            state.queue.system_tasks_public().len(),
            0,
            "R7-07: 不得留下 0 项待下载的系统任务"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn flat_model_root_and_taeh3_discovery() {
        // v0.5.2：扁平模型目录（无 ComfyUI 分类子目录）应直接识别分类根中的权重。
        let root = std::env::temp_dir().join(format!("tela_flat_models_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("minimax-h3-ref2va-int4.safetensors"), b"dit").unwrap();
        std::fs::write(root.join("taeh3_decoder_int8.safetensors"), b"tae").unwrap();
        let mut cfg = Config::default();
        cfg.models_dir = root.to_string_lossy().to_string();
        let summary = scan_models(&cfg, 120);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(summary["has_preview_taeh3"], true);
        assert!(
            summary["preview_taeh3_path"].as_str().unwrap_or("").contains("taeh3_decoder_int8.safetensors"),
            "原生 vae_approx 目录中的 taeh3 不应标记 fallback"
        );
        assert_eq!(summary["preview_taeh3_from_fallback"], false);
        let dits = summary["available_dit"].as_array().unwrap();
        assert!(dits.iter().any(|d| d["filename"] == "minimax-h3-ref2va-int4.safetensors"), "扁平目录 DiT 应被识别");
    }

    #[test]
    fn taeh3_fallback_root_and_alt_filename() {
        let root = std::env::temp_dir().join(format!("tela_tae_primary_{}", std::process::id()));
        let fb = std::env::temp_dir().join(format!("tela_tae_fb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&fb);
        std::fs::create_dir_all(root.join("vae_approx")).unwrap();
        // 主目录中只有 alt 文件名 taeh3.safetensors
        std::fs::write(root.join("vae_approx").join("taeh3.safetensors"), b"tae").unwrap();
        let mut cfg = Config::default();
        cfg.models_dir = root.to_string_lossy().to_string();
        let summary = scan_models(&cfg, 120);
        assert_eq!(summary["has_preview_taeh3"], true);
        assert_eq!(summary["preview_taeh3_from_fallback"], false);

        // 主目录不含 TAEH3，extra 根提供 -> fallback 标记为 true
        std::fs::remove_file(root.join("vae_approx").join("taeh3.safetensors")).unwrap();
        std::fs::create_dir_all(fb.join("vae_approx")).unwrap();
        std::fs::write(fb.join("vae_approx").join("taeh3_decoder_int8.safetensors"), b"tae").unwrap();
        cfg.extra_models_dirs = vec![fb.to_string_lossy().to_string()];
        let summary_fb = scan_models(&cfg, 120);
        assert_eq!(summary_fb["has_preview_taeh3"], true);
        assert_eq!(summary_fb["preview_taeh3_from_fallback"], true);
        assert!(
            summary_fb["preview_taeh3_path"].as_str().unwrap_or("").contains("taeh3_decoder_int8.safetensors")
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&fb);
    }

    fn write_fake_safetensors(path: &std::path::Path, header: &str) {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        let hb = header.as_bytes();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(hb.len() as u64).to_le_bytes());
        bytes.extend_from_slice(hb);
        bytes.extend_from_slice(&[0u8; 16]);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn custom_hybrid_dit_and_ref2v_turbo_lora_are_discovered() {
        let root = std::env::temp_dir().join(format!("tela_custom_models_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write_fake_safetensors(
            &root.join("diffusion_models").join("minimax_h3_hybrid_fl2va_ref2va_b25-49-int8.safetensors"),
            r#"{"weight":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#,
        );
        write_fake_safetensors(
            &root.join("loras").join("minimax_h3_ref2v_turbo_8step_v1.0_768p_comfyui_bf16.safetensors"),
            r#"{"lora_unet_blocks_0_attn_qkv_proj.lora_A.weight":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}"#,
        );
        let mut cfg = Config::default();
        cfg.models_dir = root.to_string_lossy().to_string();
        let summary = scan_models(&cfg, 86);
        let dits = summary["available_dit"].as_array().unwrap();
        assert!(
            dits.iter().any(|d| d["filename"].as_str().unwrap_or("").contains("hybrid_fl2va_ref2va")
                && d["role"] == "ref2va"),
            "hybrid 底座应动态识别为 ref2va: {:?}", dits
        );
        let loras = summary["available_loras"].as_array().unwrap();
        assert!(
            loras.iter().any(|l| l["filename"].as_str().unwrap_or("").contains("ref2v_turbo_8step")
                && l["role"] == "ref2va"),
            "ref2v_turbo LoRA 应动态识别为 ref2va: {:?}", loras
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_summary_exposes_catalog_meta_and_generation() {
        let root = std::env::temp_dir().join(format!("tela_catalog_meta_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);
        let mut cfg = Config::default();
        cfg.models_dir = root.to_string_lossy().to_string();
        let summary = scan_models(&cfg, 86);
        assert_eq!(
            summary["catalog_meta"]["github_url"],
            crate::model_registry::CATALOG_GITHUB_URL
        );
        assert_eq!(
            summary["catalog_meta"]["cnb_url"],
            crate::model_registry::CATALOG_CNB_URL
        );
        assert_eq!(
            summary["catalog_generation"].as_u64(),
            Some(crate::model_registry::catalog_generation())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn p9_preview_scan_preserves_cached_gpu_cc() {
        let root = std::env::temp_dir().join(format!("tela_p901_models_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::create_dir_all(&root);
        let mut cfg = Config::default();
        cfg.models_dir = root.to_string_lossy().to_string();
        let paths = crate::paths::AppPaths::from_root(root.clone());
        let state = crate::AppState::new(paths);
        let stale = std::time::Instant::now() - std::time::Duration::from_secs(30);
        {
            let mut g = state.models_scan_cache.write().unwrap();
            *g = Some((stale, cfg.models_dir.clone(), 120, json!({})));
        }
        let _ = scan_summary_for_preview(&state, &cfg);
        {
            let g = state.models_scan_cache.read().unwrap();
            let (_, _, cc, _) = g.as_ref().expect("preview must refresh cache");
            assert_eq!(*cc, 120, "preview refresh must keep cached gpu_cc");
        }
        let at_before = state.models_scan_cache.read().unwrap().as_ref().unwrap().0;
        let _ = scan_summary_cached(&state, &cfg, 120);
        let at_after = state.models_scan_cache.read().unwrap().as_ref().unwrap().0;
        assert_eq!(at_before, at_after, "status must hit the fresh preview summary");
        let _ = std::fs::remove_dir_all(&root);
    }
}
