//! 域 H 存储去重（架构 §4.8 / T05）：SHA-256 流式扫描、重复分组保留 keep、
//! 孤儿 sidecar 清理、队列活跃文件跳过、dry_run、删后重建上传索引。

use crate::app_state::AppState;
use crate::errors::{AppError, AppResult};
use crate::paths::AppPaths;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// 计算文件 SHA-256（流式，8KB 缓冲，不全量入内存）。
fn file_sha256(path: &Path) -> AppResult<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
    }
    let bytes = hasher.finalize();
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    Ok(s)
}

const MAX_STORAGE_WALK_DEPTH: usize = 32;
const MAX_STORAGE_WALK_FILES: usize = 50_000;

fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT：junction / symlink / 挂载点均不跟随，防止目录环。
        (meta.file_attributes() & 0x400) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 收集待扫描文件（scope）。同一真实路径只收集一次，跳过 outputs 顶层 cache（缩略图/外部素材缓存不是作品）。
fn collect_files(paths: &AppPaths, scope: &str) -> AppResult<Vec<PathBuf>> {
    let scope = scope.trim().to_ascii_lowercase();
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut visited_dirs: HashSet<String> = HashSet::new();
    let mut budget = MAX_STORAGE_WALK_FILES;
    match scope.as_str() {
        "uploads" => {
            walk(
                &paths.upload_dir,
                &mut out,
                &mut seen_files,
                &mut visited_dirs,
                0,
                &mut budget,
                &[],
            );
        }
        "outputs" => {
            walk(
                &paths.output_dir,
                &mut out,
                &mut seen_files,
                &mut visited_dirs,
                0,
                &mut budget,
                &["cache"],
            );
        }
        "all" => {
            // 先扫 uploads；若 uploads 位于 outputs 内，后续 outputs 递归到 uploads 时由 visited_dirs 直接跳过，
            // 再配合 seen_files 兜底，绝不会把同一路径重复计数。
            walk(
                &paths.upload_dir,
                &mut out,
                &mut seen_files,
                &mut visited_dirs,
                0,
                &mut budget,
                &[],
            );
            walk(
                &paths.output_dir,
                &mut out,
                &mut seen_files,
                &mut visited_dirs,
                0,
                &mut budget,
                &["cache"],
            );
        }
        _ => return Err(AppError::invalid("scope 必须为 uploads / outputs / all")),
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn walk(
    dir: &Path,
    out: &mut Vec<PathBuf>,
    seen_files: &mut HashSet<String>,
    visited_dirs: &mut HashSet<String>,
    depth: usize,
    budget: &mut usize,
    skip_top: &[&str],
) {
    if depth > MAX_STORAGE_WALK_DEPTH || *budget == 0 {
        return;
    }
    let dir_key = fs::canonicalize(dir)
        .map(|p| crate::paths::path_key(&p))
        .unwrap_or_else(|_| crate::paths::path_key(dir));
    if !visited_dirs.insert(dir_key) {
        return;
    }
    let entries = match fs::read_dir(dir) { Ok(e) => e, Err(_) => return };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        let p = entry.path();
        let name_owned = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        let smeta = match fs::symlink_metadata(&p) { Ok(m) => m, Err(_) => continue };
        if is_link_or_reparse(&smeta) {
            continue;
        }
        if smeta.is_dir() {
            if depth == 0 && skip_top.iter().any(|s| s.eq_ignore_ascii_case(&name_owned)) {
                continue;
            }
            if name_owned.starts_with('.') || name_owned.starts_with('_') {
                continue;
            }
            walk(&p, out, seen_files, visited_dirs, depth + 1, budget, &[]);
            continue;
        }
        if !smeta.is_file() {
            continue;
        }
        *budget = (*budget).saturating_sub(1);
        // 跳过索引/日志/sidecar 元数据。
        if name_owned.starts_with('_') || name_owned.ends_with(".meta.json") || name_owned.ends_with("_orig_ref.mp4") {
            continue;
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if ["png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "avif", "mp4", "mov", "mkv", "webm", "avi", "m4v", "wav", "mp3", "m4a", "flac", "ogg"].contains(&ext.as_str()) {
            let fkey = fs::canonicalize(&p)
                .map(|c| crate::paths::path_key(&c))
                .unwrap_or_else(|_| crate::paths::path_key(&p));
            if seen_files.insert(fkey) {
                out.push(p);
            }
        }
    }
}

/// 队列活跃/失败可重试文件（params 中任意层级的路径）→ 需跳过的规范路径键集合（AC-H6 / R6-04）。
/// 覆盖当前 buildTaskPayload 的 first_frame/last_frame/ref_mask/control_media/extra_ref_images/
/// ref_items/refmods/canvas_path/mask_path/audio_file/shots[].first_frame 等全部字段。
fn collect_active_path_values(value: &Value, set: &mut HashSet<String>) {
    match value {
        Value::String(s) => {
            let raw = s.trim();
            if raw.is_empty() || raw.len() > 2048 || raw.contains('\n') || raw.contains('\r') {
                return;
            }
            let looks_like_path = raw.contains('/')
                || raw.contains('\\')
                || (cfg!(windows) && raw.as_bytes().get(1) == Some(&b':'));
            if !looks_like_path {
                return;
            }
            if let Ok(canon) = fs::canonicalize(raw) {
                if canon.is_file() {
                    set.insert(crate::paths::path_key(&canon));
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_active_path_values(item, set);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                if !key.starts_with('_') {
                    collect_active_path_values(item, set);
                }
            }
        }
        _ => {}
    }
}

fn active_files(state: &AppState) -> HashSet<String> {
    let mut set = HashSet::new();
    let snap = state.queue.snapshot();
    let mut tasks: Vec<Value> = Vec::new();
    if let Some(a) = snap["active"].as_object() { tasks.push(Value::Object(a.clone())); }
    if let Some(p) = snap["pending"].as_array() { tasks.extend(p.iter().cloned()); }
    // 失败项仍可由 /retry 重新入队，其输入素材必须与活跃项同样受保护。
    if let Some(f) = snap["failed"].as_array() { tasks.extend(f.iter().cloned()); }
    for task in tasks {
        if let Some(params) = task.get("params") {
            collect_active_path_values(params, &mut set);
        }
    }
    set
}

fn scan_groups(state: &AppState, scope: &str) -> AppResult<(Vec<Value>, u64)> {
    let files = collect_files(&state.paths, scope)?;
    let active = active_files(state);
    let mut by_hash: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for f in files {
        let canon_str = fs::canonicalize(&f)
            .map(|c| crate::paths::path_key(&c))
            .unwrap_or_else(|_| crate::paths::path_key(&f));
        if active.contains(&canon_str) {
            continue;
        }
        if let Ok(hash) = file_sha256(&f) {
            by_hash.entry(hash).or_default().push(f);
        }
    }
    let mut groups = Vec::new();
    let mut reclaimable = 0u64;
    for (hash, mut paths) in by_hash {
        if paths.len() < 2 { continue; }
        // keep：优先 uploads 中的、mtime 最早的作为保留。
        paths.sort_by(|a, b| {
            let a_upload = a.starts_with(&state.paths.upload_dir);
            let b_upload = b.starts_with(&state.paths.upload_dir);
            b_upload.cmp(&a_upload).then_with(|| {
                let am = fs::metadata(a).and_then(|m| m.modified()).ok();
                let bm = fs::metadata(b).and_then(|m| m.modified()).ok();
                am.cmp(&bm)
            })
        });
        let keep = paths[0].clone();
        let files_list: Vec<Value> = paths.iter().map(|p| json!(p.to_string_lossy())).collect();
        let freed: u64 = paths[1..].iter().filter_map(|p| fs::metadata(p).ok().map(|m| m.len())).sum();
        reclaimable += freed;
        groups.push(json!({
            "sha256": hash,
            "files": files_list,
            "keep": keep.to_string_lossy(),
            "freed_bytes": freed,
        }));
    }
    groups.sort_by(|a, b| b["freed_bytes"].as_u64().unwrap_or(0).cmp(&a["freed_bytes"].as_u64().unwrap_or(0)));
    Ok((groups, reclaimable))
}

/// GET /api/storage/duplicates（AC-H5）：{groups, reclaimable_bytes, scope}。
pub fn scan(state: &AppState, scope: &str) -> AppResult<Value> {
    let (groups, reclaimable) = scan_groups(state, scope)?;
    Ok(json!({
        "groups": groups,
        "reclaimable_bytes": reclaimable,
        "scope": scope,
        "count": groups.len(),
    }))
}

/// POST /api/storage/deduplicate（AC-H5/H6/H7）。
pub fn deduplicate(state: &AppState, body: &Value) -> AppResult<Value> {
    let scope = body.get("scope").and_then(|v| v.as_str()).unwrap_or("uploads");
    let dry_run = body.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
    let (groups, _) = scan_groups(state, scope)?;
    let active = active_files(state);

    let mut deleted_count = 0i32;
    let mut freed_bytes = 0u64;
    let mut skipped_active = 0i32;
    let mut deleted_files: Vec<String> = Vec::new();

    for group in &groups {
        let keep = group["keep"].as_str().unwrap_or("");
        let hash = group["sha256"].as_str().unwrap_or("");
        let files = group["files"].as_array().cloned().unwrap_or_default();
        for fv in files {
            let f = fv.as_str().unwrap_or("");
            if f == keep { continue; }
            let path = PathBuf::from(f);
            // 删除前复算哈希避免竞态。
            let current = match file_sha256(&path) {
                Ok(h) => h,
                Err(_) => continue,
            };
            if current != hash { continue; }
            let canon = fs::canonicalize(&path)
                .map(|c| crate::paths::path_key(&c))
                .unwrap_or_else(|_| crate::paths::path_key(&path));
            if active.contains(&canon) {
                skipped_active += 1;
                continue;
            }
            let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if !dry_run {
                // 删除失败（只读/占用/权限）时不得计入释放量，也不得清掉仍存作品对应的 sidecar。
                if fs::remove_file(&path).is_err() {
                    continue;
                }
                // 清理孤儿 sidecar。
                let meta = path.with_extension("meta.json");
                if meta.is_file() { let _ = fs::remove_file(&meta); }
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                let orig = path.with_file_name(format!("{}_orig_ref.mp4", stem));
                if orig.is_file() { let _ = fs::remove_file(&orig); }
                deleted_files.push(f.to_string());
            }
            deleted_count += 1;
            freed_bytes += size;
        }
    }

    // 删后重建上传哈希索引（_upload_index.json）。
    if !dry_run && !deleted_files.is_empty() {
        rebuild_upload_index(&state.paths);
    }

    Ok(json!({
        "dry_run": dry_run,
        "deleted_count": deleted_count,
        "freed_bytes": freed_bytes,
        "skipped_active": skipped_active,
        "deleted_files": deleted_files,
    }))
}

/// 重建 uploads 的 SHA-256 索引（与 media::handle_upload 使用的索引同构）。
/// 与上传收尾共用 `UPLOAD_INDEX_LOCK`，并原子写入，避免并发上传时索引被旧快照覆盖。
fn rebuild_upload_index(paths: &AppPaths) {
    let _guard = crate::media::UPLOAD_INDEX_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let mut index: Map<String, Value> = Map::new();
    if let Ok(entries) = fs::read_dir(&paths.upload_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_file() { continue; }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with('_') { continue; }
            if let Ok(hash) = file_sha256(&p) {
                index.insert(hash, json!(name));
            }
        }
    }
    let payload = serde_json::to_string_pretty(&Value::Object(index)).unwrap_or_default();
    let _ = crate::fsutil::atomic_write(&paths.upload_index_file, payload.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_sha256_known() {
        let dir = std::env::temp_dir().join(format!("tela_storage_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("a.txt");
        fs::write(&p, b"abc").unwrap();
        let h = file_sha256(&p).unwrap();
        // sha256("abc")
        assert_eq!(h, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dedup_request_defaults() {
        let dir = std::env::temp_dir().join(format!("tela_storage_scope_{}", std::process::id()));
        let state = AppState::new(AppPaths::from_root(dir.clone()));
        let v = deduplicate(&state, &json!({"scope": "uploads"})).unwrap();
        assert_eq!(v["dry_run"], false); // 默认 dry_run=false
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn collect_dedupes_uploads_in_all_and_skips_output_cache() {
        let root = std::env::temp_dir().join(format!(
            "tela_storage_dedupe_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        let uploads = paths.output_dir.join("uploads");
        let videos = paths.output_dir.join("videos");
        let cache_thumbs = paths.output_dir.join("cache").join("thumbs");
        let cache_src = paths.output_dir.join("cache").join("upscale_sources");
        for d in [&uploads, &videos, &cache_thumbs, &cache_src] {
            fs::create_dir_all(d).unwrap();
        }
        let payload = b"same-content-123456";
        fs::write(uploads.join("u1.png"), payload).unwrap();
        fs::write(uploads.join("u2.png"), payload).unwrap();
        fs::write(videos.join("v.mp4"), b"video-unique").unwrap();
        // 缓存目录里与作品同内容的文件不得进入扫描，更不能被当作重复作品删除。
        fs::write(cache_thumbs.join("thumb.png"), payload).unwrap();
        fs::write(cache_src.join("source.png"), payload).unwrap();

        let all = collect_files(&paths, "all").unwrap();
        let mut keys: Vec<String> = all.iter().map(|p| crate::paths::path_key(p)).collect();
        let total_before = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), total_before, "同一路径不得被 uploads+outputs 重复收集");
        assert_eq!(total_before, 3, "uploads 2 个 + videos 1 个，缓存 2 个必须跳过");
        assert!(all.iter().all(|p| !p.to_string_lossy().contains("cache")), "缓存文件不应进入扫描: {:?}", all);
        let out_only = collect_files(&paths, "outputs").unwrap();
        assert!(out_only.iter().all(|p| !p.to_string_lossy().contains("cache")));

        let state = AppState::new(paths);
        let (groups, reclaimable) = scan_groups(&state, "all").unwrap();
        assert_eq!(groups.len(), 1, "仅 uploads 中两份相同素材成组: {:?}", groups);
        assert_eq!(reclaimable, payload.len() as u64);
        let files = groups[0]["files"].as_array().unwrap();
        assert_eq!(files.len(), 2, "同一路径不应自重复成组: {:?}", files);
        assert!(files.iter().all(|f| !f.as_str().unwrap_or("").contains("cache")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn r6_04_active_nested_payload_files_are_protected_from_dedupe() {
        let root = std::env::temp_dir().join(format!(
            "tela_storage_active_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        let uploads = paths.output_dir.join("uploads");
        let images = paths.output_dir.join("images");
        fs::create_dir_all(&uploads).unwrap();
        fs::create_dir_all(&images).unwrap();
        let payload = b"active-first-frame-content";
        let active_input = images.join("first.png");
        let duplicate = uploads.join("same.png");
        fs::write(&active_input, payload).unwrap();
        fs::write(&duplicate, payload).unwrap();

        let state = AppState::new(paths);
        let task = crate::queue::Task::new(
            "active-1".to_string(),
            crate::queue::TaskKind::Video,
            "video".to_string(),
            json!({
                "prompt": "x",
                "shots": [{"first_frame": active_input.to_string_lossy()}],
                "audio_file": active_input.to_string_lossy(),
            }),
        );
        state.queue.enqueue(vec![task]).unwrap();
        let _ = state.queue.begin_next().expect("active task");

        let active = active_files(&state);
        let expected_key = fs::canonicalize(&active_input)
            .map(|p| crate::paths::path_key(&p))
            .unwrap_or_else(|_| crate::paths::path_key(&active_input));
        assert!(active.contains(&expected_key), "嵌套 first_frame/audio_file 必须进入活跃集合");

        let result = deduplicate(&state, &json!({"scope": "all", "dry_run": false})).unwrap();
        assert_eq!(result["deleted_count"], 0, "活跃任务引用的输入文件不得被删除: {}", result);
        assert!(active_input.is_file(), "活跃 first_frame 必须保留");
        assert!(duplicate.is_file(), "唯一另一份副本无重复组也应保留");
        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn failed_task_inputs_are_protected_from_dedupe() {
        let root = std::env::temp_dir().join(format!(
            "tela_storage_failed_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        let uploads = paths.output_dir.join("uploads");
        fs::create_dir_all(&uploads).unwrap();
        let payload = b"failed-retry-input-content";
        let failed_input = uploads.join("failed_input.png");
        let duplicate = uploads.join("same_duplicate.png");
        fs::write(&failed_input, payload).unwrap();
        fs::write(&duplicate, payload).unwrap();

        let state = AppState::new(paths);
        let task = crate::queue::Task::new(
            "failed-1".to_string(),
            crate::queue::TaskKind::Image,
            "image".to_string(),
            json!({"prompt": "x", "first_frame": failed_input.to_string_lossy()}),
        );
        state.queue.enqueue(vec![task]).unwrap();
        let _ = state.queue.begin_next().expect("active task");
        state.queue.finish_active(crate::queue::TaskStatus::Failed, None, Some("boom".into()));
        assert_eq!(state.queue.snapshot()["failed"].as_array().map(|a| a.len()), Some(1));

        let result = deduplicate(&state, &json!({"scope": "uploads", "dry_run": false})).unwrap();
        assert_eq!(result["deleted_count"], 0, "失败可重试任务引用的输入不得被去重删除: {}", result);
        assert!(failed_input.is_file(), "失败任务的输入素材必须保留");
        assert!(duplicate.is_file(), "唯一另一份副本无重复组也应保留");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dedup_scan_includes_webm_and_mkv_media() {
        let root = std::env::temp_dir().join(format!(
            "tela_storage_ext_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        let uploads = paths.output_dir.join("uploads");
        fs::create_dir_all(&uploads).unwrap();
        fs::write(uploads.join("a.webm"), b"same-webm").unwrap();
        fs::write(uploads.join("b.webm"), b"same-webm").unwrap();
        fs::write(uploads.join("a.mkv"), b"same-mkv").unwrap();
        fs::write(uploads.join("b.mkv"), b"same-mkv").unwrap();
        let state = AppState::new(paths);
        let (groups, _) = scan_groups(&state, "uploads").unwrap();
        assert_eq!(groups.len(), 2, "webm/mkv 重复视频应进入去重扫描: {:?}", groups);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn dedup_does_not_count_failed_delete_or_drop_sidecar() {
        let root = std::env::temp_dir().join(format!(
            "tela_storage_ro_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        let uploads = paths.output_dir.join("uploads");
        fs::create_dir_all(&uploads).unwrap();
        let payload = b"readonly-duplicate-content";
        fs::write(uploads.join("a.png"), payload).unwrap();
        fs::write(uploads.join("b.png"), payload).unwrap();
        fs::write(uploads.join("b.meta.json"), b"{\"prompt\":\"keep-meta\"}").unwrap();
        let state = AppState::new(paths.clone());
        let (groups, _) = scan_groups(&state, "uploads").unwrap();
        assert_eq!(groups.len(), 1);
        let keep = PathBuf::from(groups[0]["keep"].as_str().unwrap());
        let victim = if keep == uploads.join("a.png") { uploads.join("b.png") } else { uploads.join("a.png") };
        let meta = victim.with_extension("meta.json");
        // 以独占删除的共享模式持有文件句柄：读取哈希可正常通过，但 DeleteFile 必然因共享冲突失败。
        use std::os::windows::fs::OpenOptionsExt;
        let _lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0x1 | 0x2)
            .open(&victim)
            .unwrap();

        let result = deduplicate(&state, &json!({"scope": "uploads", "dry_run": false})).unwrap();
        assert_eq!(result["deleted_count"], 0, "被占用文件删除失败不得计为已删除: {}", result);
        assert_eq!(result["freed_bytes"], 0);
        assert!(victim.is_file(), "删除失败的文件必须保持原样");
        let meta_text = fs::read_to_string(&meta).unwrap();
        assert!(meta_text.contains("keep-meta"), "主文件未删时不得清理其 sidecar");
        drop(_lock);
        let _ = fs::remove_dir_all(&root);
    }
}