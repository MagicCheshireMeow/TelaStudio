//! 域 B 提示词/配方（架构 §4.6 / T05）：prompts.json / recipes.json 的 JSON CRUD
//! （原子写 + 文件锁 + ID 白名单），parse-comfy 解析 ComfyUI workflow（忽略 bypass/muted）。
//! 零迁移：旧 JSON 文件可直接读取。

use crate::errors::{AppError, AppResult};
use crate::paths::AppPaths;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;
use std::sync::Mutex;

static PROMPT_IO_LOCK: Mutex<()> = Mutex::new(());
/// 临时提示词仅存内存，进程退出/下次启动自动清空（与前端文案一致），
/// 不再与已保存提示词混写在 prompts.json 里互相挤占上限。
static TEMP_PROMPTS: Mutex<Vec<(String, Value)>> = Mutex::new(Vec::new());
const MAX_ITEMS: usize = 2000;
const MAX_TEMP_ITEMS: usize = 300;

fn prompt_lock() -> std::sync::MutexGuard<'static, ()> {
    PROMPT_IO_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

fn temp_lock() -> std::sync::MutexGuard<'static, Vec<(String, Value)>> {
    TEMP_PROMPTS.lock().unwrap_or_else(|p| p.into_inner())
}

fn temp_scope_key(paths: &AppPaths) -> String {
    paths.prompts_file.to_string_lossy().to_ascii_lowercase()
}

/// ID 白名单：仅安全字符，防路径穿越。
fn safe_id(raw: &str) -> AppResult<String> {
    let id: String = raw
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let id = id.trim_matches('_').chars().take(80).collect::<String>();
    if id.is_empty() {
        return Err(AppError::invalid("ID 非法（清洗后为空）"));
    }
    Ok(id)
}

fn read_array_unlocked(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

/// 仅读取已保存项；旧版本误写入文件的历史临时项在启动后自动忽略（清空）。
fn read_saved_array_unlocked(path: &Path) -> Vec<Value> {
    read_array_unlocked(path)
        .into_iter()
        .filter(|it| it.get("saved").and_then(|v| v.as_bool()).unwrap_or(false))
        .collect()
}

fn write_array_atomic_unlocked(path: &Path, items: &[Value]) -> AppResult<()> {
    let payload = serde_json::to_string_pretty(items)?;
    crate::fsutil::atomic_write_string(path, &payload).map_err(AppError::Io)
}

fn temp_items_for(scope: &str) -> Vec<Value> {
    let guard = temp_lock();
    guard
        .iter()
        .filter(|(s, _)| s == scope)
        .map(|(_, v)| v.clone())
        .collect()
}

fn touch_temp_for(scope: &str, entry: &Value) {
    let kind = entry["kind"].as_str().unwrap_or("");
    let text = entry["text"].as_str().unwrap_or("");
    let mut guard = temp_lock();
    let existing = guard.iter().position(|(s, it)| {
        s == scope && it["kind"].as_str() == Some(kind) && it["text"].as_str() == Some(text)
    });
    if let Some(idx) = existing {
        if let Value::Object(ref mut m) = guard[idx].1 {
            m.insert("ts".to_string(), json!(now_ts()));
        }
        let updated = guard.remove(idx);
        guard.insert(0, updated);
    } else {
        guard.insert(0, (scope.to_string(), entry.clone()));
    }
    // 只淘汰临时区最旧项，已保存提示词不受影响。
    let mut kept = 0usize;
    guard.retain(|(s, _)| {
        if s == scope {
            kept += 1;
            kept <= MAX_TEMP_ITEMS
        } else {
            true
        }
    });
}

fn remove_temp_matching(scope: &str, kind: &str, text: &str) {
    let mut guard = temp_lock();
    guard.retain(|(s, it)| !(s == scope && it["kind"].as_str() == Some(kind) && it["text"].as_str() == Some(text)));
}

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn gen_id(prefix: &str) -> String {
    format!("{}_{}", prefix, uuid::Uuid::new_v4().simple())
}

// ------------------------------------------------------------------ 提示词

/// GET /api/prompts?kind=...（AC-B1）。返回内存临时项 + 磁盘已保存项。
pub fn list_prompts(paths: &AppPaths, kind: Option<&str>) -> AppResult<Value> {
    let _guard = prompt_lock();
    let scope = temp_scope_key(paths);
    let mut items = temp_items_for(&scope);
    for it in read_saved_array_unlocked(&paths.prompts_file) {
        items.push(it);
    }
    let filtered: Vec<Value> = match kind {
        Some(k) if !k.trim().is_empty() => items
            .into_iter()
            .filter(|it| it["kind"].as_str().map(|v| v.eq_ignore_ascii_case(k)).unwrap_or(false))
            .collect(),
        _ => items,
    };
    Ok(json!({"items": filtered, "count": filtered.len()}))
}

fn make_prompt_entry(body: &Value, kind_hint: &str) -> AppResult<Value> {
    let kind = body.get("kind").and_then(|v| v.as_str()).unwrap_or(kind_hint).trim().to_string();
    let text = body.get("text").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if text.is_empty() {
        return Err(AppError::invalid("提示词文本不能为空"));
    }
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().chars().take(80).collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| text.chars().take(30).collect());
    Ok(json!({
        "kind": kind,
        "text": text,
        "title": title,
        "id": gen_id("p"),
        "ts": now_ts(),
    }))
}

/// POST /api/prompts/temp（AC-B1）：记录临时提示词（仅本次运行内存，重启自动清空）。
pub fn record_temp(paths: &AppPaths, body: &Value) -> AppResult<Value> {
    let _guard = prompt_lock();
    let scope = temp_scope_key(paths);
    let entry = make_prompt_entry(body, "video")?;
    let text = entry["text"].as_str().unwrap_or("").to_string();
    let kind = entry["kind"].as_str().unwrap_or("").to_string();
    let existing = {
        let guard = temp_lock();
        guard
            .iter()
            .position(|(s, it)| {
                s == &scope && it["kind"].as_str() == Some(kind.as_str()) && it["text"].as_str() == Some(text.as_str())
            })
            .map(|idx| guard[idx].1.clone())
    };
    if let Some(mut updated) = existing {
        if let Value::Object(ref mut m) = updated {
            m.insert("ts".to_string(), json!(now_ts()));
        }
        touch_temp_for(&scope, &updated);
        return Ok(json!({"ok": true, "item": updated, "deduplicated": true}));
    }
    touch_temp_for(&scope, &entry);
    Ok(json!({"ok": true, "item": entry, "deduplicated": false}))
}

/// POST /api/prompts/saved（AC-B1）：收藏提示词（原子写入 prompts.json，并从临时区移除同文本项）。
pub fn save_prompt(paths: &AppPaths, body: &Value) -> AppResult<Value> {
    let _guard = prompt_lock();
    let scope = temp_scope_key(paths);
    let mut entry = make_prompt_entry(body, "video")?;
    if let Value::Object(ref mut m) = entry {
        m.insert("saved".to_string(), json!(true));
    }
    let kind = entry["kind"].as_str().unwrap_or("").to_string();
    let text = entry["text"].as_str().unwrap_or("").to_string();
    let mut items = read_saved_array_unlocked(&paths.prompts_file);
    // 按 (kind, text) 去重，命中则更新为收藏。
    if let Some(idx) = items.iter().position(|it| {
        it["kind"].as_str() == entry["kind"].as_str() && it["text"].as_str() == entry["text"].as_str()
    }) {
        let mut merged = items[idx].clone();
        if let Value::Object(ref mut m) = merged {
            m.insert("saved".to_string(), json!(true));
            m.insert("ts".to_string(), json!(now_ts()));
        }
        items[idx] = merged.clone();
        write_array_atomic_unlocked(&paths.prompts_file, &items)?;
        remove_temp_matching(&scope, &kind, &text);
        return Ok(json!({"ok": true, "item": merged}));
    }
    items.insert(0, entry.clone());
    if items.len() > MAX_ITEMS { items.truncate(MAX_ITEMS); }
    write_array_atomic_unlocked(&paths.prompts_file, &items)?;
    remove_temp_matching(&scope, &kind, &text);
    Ok(json!({"ok": true, "item": entry}))
}

fn delete_by_kind_prefix(paths: &AppPaths, id: &str, saved_only: bool) -> AppResult<Value> {
    let _guard = prompt_lock();
    let id = safe_id(id)?;
    if !saved_only {
        let scope = temp_scope_key(paths);
        let mut guard = temp_lock();
        let before = guard.iter().filter(|(s, _)| s == &scope).count();
        guard.retain(|(s, it)| !(s == &scope && it["id"].as_str() == Some(id.as_str())));
        let after = guard.iter().filter(|(s, _)| s == &scope).count();
        return Ok(json!({"ok": true, "deleted": before - after, "id": id}));
    }
    let mut items = read_saved_array_unlocked(&paths.prompts_file);
    let before = items.len();
    items.retain(|it| it["id"].as_str() != Some(id.as_str()));
    let deleted = before - items.len();
    if deleted > 0 {
        write_array_atomic_unlocked(&paths.prompts_file, &items)?;
    }
    Ok(json!({"ok": true, "deleted": deleted, "id": id}))
}

pub fn delete_temp(paths: &AppPaths, id: &str) -> AppResult<Value> {
    delete_by_kind_prefix(paths, id, false)
}

pub fn delete_saved(paths: &AppPaths, id: &str) -> AppResult<Value> {
    delete_by_kind_prefix(paths, id, true)
}

/// POST /api/prompts/delete-batch：批量删除提示词（items:[{scope,id}]，逐项独立加锁，单项失败不阻断）。
pub fn delete_prompts_many(paths: &AppPaths, items: &[Value]) -> AppResult<Value> {
    let mut deleted = 0usize;
    let mut failed: Vec<Value> = Vec::new();
    for item in items {
        let scope_raw = item.get("scope").and_then(|v| v.as_str()).unwrap_or("saved").trim().to_ascii_lowercase();
        let scope = if scope_raw.is_empty() { "saved".to_string() } else { scope_raw };
        let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(scope.as_str(), "saved" | "temp") {
            // Never treat an unknown scope as "saved" — that could silently delete a saved prompt.
            failed.push(json!({"scope": scope, "id": id, "error": "无效的提示词范围"}));
            continue;
        }
        if id.trim().is_empty() {
            failed.push(json!({"scope": scope, "id": id, "error": "缺少提示词 ID"}));
            continue;
        }
        let res = if scope == "temp" { delete_temp(paths, id) } else { delete_saved(paths, id) };
        match res {
            Ok(v) => {
                deleted += v.get("deleted").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
            }
            Err(e) => failed.push(json!({"scope": scope, "id": id, "error": e.detail()})),
        }
    }
    Ok(json!({"ok": true, "deleted": deleted, "failed": failed}))
}

/// POST /api/prompts/clear：一键清空提示词（scope=all|saved|temp；空缺省=all）。
pub fn clear_prompts(paths: &AppPaths, scope_raw: &str) -> AppResult<Value> {
    let _guard = prompt_lock();
    let scope = scope_raw.trim().to_ascii_lowercase();
    if !matches!(scope.as_str(), "" | "all" | "saved" | "temp") {
        return Err(AppError::invalid("无效的提示词范围"));
    }
    let mut removed_saved = 0usize;
    let mut removed_temp = 0usize;
    if scope.is_empty() || scope == "all" || scope == "saved" {
        let items = read_saved_array_unlocked(&paths.prompts_file);
        removed_saved = items.len();
        if removed_saved > 0 {
            write_array_atomic_unlocked(&paths.prompts_file, &[])?;
        }
    }
    if scope.is_empty() || scope == "all" || scope == "temp" {
        let tscope = temp_scope_key(paths);
        let mut guard = temp_lock();
        let before = guard.iter().filter(|(s, _)| s == &tscope).count();
        guard.retain(|(s, _)| s != &tscope);
        removed_temp = before;
    }
    Ok(json!({"ok": true, "saved": removed_saved, "temp": removed_temp}))
}

// ------------------------------------------------------------------ 配方

/// GET /api/recipes（AC-B1/B4）。
pub fn list_recipes(paths: &AppPaths) -> AppResult<Value> {
    let _guard = prompt_lock();
    let items = read_array_unlocked(&paths.recipes_file);
    Ok(json!({"items": items, "count": items.len()}))
}

/// POST /api/recipes（AC-B1）：SaveRecipeReq 保真字段。
pub fn save_recipe(paths: &AppPaths, body: &Value) -> AppResult<Value> {
    let _guard = prompt_lock();
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
    if name.is_empty() {
        return Err(AppError::invalid("配方名称不能为空"));
    }
    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(safe_id)
        .transpose()?
        .unwrap_or_else(|| gen_id("r"));
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    let recipe = json!({
        "id": id,
        "name": name.chars().take(80).collect::<String>(),
        "desc": body.get("desc").and_then(|v| v.as_str()).unwrap_or("").chars().take(300).collect::<String>(),
        "badge": body.get("badge").and_then(|v| v.as_str()).unwrap_or("已保存配方"),
        "source": body.get("source").and_then(|v| v.as_str()).unwrap_or("custom"),
        "params": params,
        "ts": now_ts(),
    });
    let mut items = read_array_unlocked(&paths.recipes_file);
    if let Some(idx) = items.iter().position(|it| it["id"].as_str() == Some(id.as_str())) {
        items[idx] = recipe.clone();
    } else {
        items.insert(0, recipe.clone());
    }
    if items.len() > MAX_ITEMS { items.truncate(MAX_ITEMS); }
    write_array_atomic_unlocked(&paths.recipes_file, &items)?;
    Ok(json!({"ok": true, "recipe": recipe}))
}

pub fn delete_recipe(paths: &AppPaths, id: &str) -> AppResult<Value> {
    let _guard = prompt_lock();
    let id = safe_id(id)?;
    let mut items = read_array_unlocked(&paths.recipes_file);
    let before = items.len();
    items.retain(|it| it["id"].as_str() != Some(id.as_str()));
    let deleted = before - items.len();
    write_array_atomic_unlocked(&paths.recipes_file, &items)?;
    Ok(json!({"ok": true, "deleted": deleted, "id": id}))
}

/// POST /api/recipes/parse-comfy（AC-B2/B3）：解析 workflow，忽略 bypass/muted 节点。
pub fn parse_comfy(body: &Value) -> AppResult<Value> {
    let raw = body
        .get("raw_json")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::invalid("缺少 raw_json 参数"))?;
    let workflow: Value = serde_json::from_str(raw)
        .map_err(|e| AppError::invalid(format!("ComfyUI JSON 解析失败: {}", e)))?;
    let nodes = workflow.get("nodes").and_then(|v| v.as_array()).cloned();
    let nodes = match nodes {
        Some(n) => n,
        None => {
            // 兼容 API 格式（顶层以 node_id -> {class_type, inputs}）。
            return parse_comfy_api_format(&workflow);
        }
    };
    let mut params = Map::new();
    let mut unrecognized: Vec<String> = Vec::new();
    for node in &nodes {
        // 忽略 bypass(mode==4) 与 muted。
        let mode = node.get("mode").and_then(|v| v.as_i64()).unwrap_or(0);
        if mode == 4 || node.get("mute").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let class = node.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let widgets = node.get("widgets_values").and_then(|v| v.as_array());
        extract_node(class, widgets, &mut params, &mut unrecognized);
    }
    let name = params
        .get("checkpoint")
        .and_then(|v| v.as_str())
        .map(|s| s.rsplit('/').next().unwrap_or(s).to_string())
        .unwrap_or_else(|| "ComfyUI 配方".to_string());
    Ok(json!({
        "ok": true,
        "recipe": {"id": gen_id("r"), "name": name, "desc": "从 ComfyUI 导入", "badge": "ComfyUI", "source": "comfyui", "params": Value::Object(params)},
        "unrecognized": unrecognized,
    }))
}

fn parse_comfy_api_format(workflow: &Value) -> AppResult<Value> {
    let mut params = Map::new();
    let mut unrecognized = Vec::new();
    if let Value::Object(map) = workflow {
        for (_, node) in map {
            let class = node.get("class_type").and_then(|v| v.as_str()).unwrap_or("");
            let inputs = node.get("inputs").and_then(|v| v.as_object());
            match class {
                "CheckpointLoaderSimple" => {
                    if let Some(v) = inputs.and_then(|m| m.get("ckpt_name")).and_then(|v| v.as_str()) {
                        params.insert("checkpoint".into(), json!(v));
                    }
                }
                "KSampler" => {
                    if let Some(m) = inputs {
                        for (k, target) in [("steps", "steps"), ("cfg", "cfg"), ("seed", "seed"), ("sampler_name", "sampler"), ("scheduler", "scheduler")] {
                            if let Some(v) = m.get(k) { params.insert(target.into(), v.clone()); }
                        }
                    }
                }
                "EmptyLatentImage" => {
                    if let Some(m) = inputs {
                        let w = m.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
                        let h = m.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
                        if w > 0 && h > 0 { params.insert("size".into(), json!(format!("{}x{}", w, h))); }
                    }
                }
                _ => unrecognized.push(class.to_string()),
            }
        }
    }
    Ok(json!({
        "ok": true,
        "recipe": {"id": gen_id("r"), "name": "ComfyUI 配方", "desc": "从 ComfyUI API 导入", "badge": "ComfyUI", "source": "comfyui", "params": Value::Object(params)},
        "unrecognized": unrecognized,
    }))
}

fn extract_node(class: &str, widgets: Option<&Vec<Value>>, params: &mut Map<String, Value>, unrecognized: &mut Vec<String>) {
    match class {
        "CheckpointLoaderSimple" | "CheckpointLoader" => {
            if let Some(w) = widgets.and_then(|w| w.first()).and_then(|v| v.as_str()) {
                params.insert("checkpoint".into(), json!(w));
            }
        }
        "LoraLoader" => {
            if let Some(w) = widgets.and_then(|w| w.first()).and_then(|v| v.as_str()) {
                params.insert("lora".into(), json!(w));
            }
            if let Some(strength) = widgets.and_then(|w| w.get(1)).and_then(|v| v.as_f64()) {
                params.insert("lora_strength".into(), json!(strength));
            }
        }
        "KSampler" | "KSamplerAdvanced" => {
            if let Some(w) = widgets {
                if let Some(s) = w.get(1).and_then(|v| v.as_i64()) { params.insert("steps".into(), json!(s)); }
                if let Some(c) = w.get(2).and_then(|v| v.as_f64()) { params.insert("cfg".into(), json!(c)); }
                if let Some(seed) = w.first().and_then(|v| v.as_i64()) { params.insert("seed".into(), json!(seed)); }
                if let Some(sampler) = w.get(3).and_then(|v| v.as_str()) { params.insert("sampler".into(), json!(sampler)); }
                if let Some(sched) = w.get(4).and_then(|v| v.as_str()) { params.insert("scheduler".into(), json!(sched)); }
            }
        }
        "EmptyLatentImage" | "EmptySD3LatentImage" => {
            if let Some(w) = widgets {
                let width = w.first().and_then(|v| v.as_i64()).unwrap_or(0);
                let height = w.get(1).and_then(|v| v.as_i64()).unwrap_or(0);
                if width > 0 && height > 0 {
                    params.insert("size".into(), json!(format!("{}x{}", width, height)));
                }
            }
        }
        "VAELoader" => {
            if let Some(w) = widgets.and_then(|w| w.first()).and_then(|v| v.as_str()) {
                params.insert("vae".into(), json!(w));
            }
        }
        _ => {
            if !class.is_empty() { unrecognized.push(class.to_string()); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_prompts_stay_in_memory_and_saved_survive() {
        let root = std::env::temp_dir().join(format!(
            "tela_prompt_tmp_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        let r1 = record_temp(&paths, &json!({"kind": "video", "text": "临时草稿一"})).unwrap();
        let r2 = record_temp(&paths, &json!({"kind": "video", "text": "临时草稿一"})).unwrap();
        assert_eq!(r2["deduplicated"], true);
        assert_eq!(r1["item"]["id"], r2["item"]["id"]);
        assert!(!paths.prompts_file.exists(), "临时提示词不应写入 prompts.json");
        // 旧版误写到磁盘的临时项（saved != true）在启动后不再展示。
        let legacy = vec![json!({"id": "old_p", "kind": "video", "text": "旧临时", "saved": false})];
        if let Some(parent) = paths.prompts_file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&paths.prompts_file, serde_json::to_string(&legacy).unwrap());
        let listed = list_prompts(&paths, None).unwrap();
        let items = listed["items"].as_array().unwrap();
        assert!(items.iter().any(|x| x["text"] == "临时草稿一" && x["saved"].is_null()));
        assert!(!items.iter().any(|x| x["text"] == "旧临时"), "磁盘旧临时项应被忽略");

        let saved = save_prompt(&paths, &json!({"kind": "video", "text": "临时草稿一"})).unwrap();
        assert_eq!(saved["item"]["saved"], true);
        let disk: Vec<Value> = serde_json::from_str(&fs::read_to_string(&paths.prompts_file).unwrap()).unwrap();
        assert_eq!(disk.len(), 1, "转正后临时区同文本项应移除，磁盘仅保留已保存项");
        assert_eq!(disk[0]["saved"], true);
        let after = list_prompts(&paths, None).unwrap();
        let arr = after["items"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["saved"], true);

        let del = delete_saved(&paths, arr[0]["id"].as_str().unwrap()).unwrap();
        assert_eq!(del["deleted"], 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_delete_and_clear_prompts() {
        let root = std::env::temp_dir().join(format!(
            "tela_prompt_bulk_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        let s1 = save_prompt(&paths, &json!({"kind": "video", "text": "已保存一"})).unwrap();
        let _s2 = save_prompt(&paths, &json!({"kind": "image", "text": "已保存二"})).unwrap();
        let t1 = record_temp(&paths, &json!({"kind": "swap", "text": "临时一"})).unwrap();
        let _t2 = record_temp(&paths, &json!({"kind": "video", "text": "临时二"})).unwrap();
        // 批量删除：saved + temp + 缺 id（失败不阻断）。
        let r = delete_prompts_many(
            &paths,
            &[
                json!({"scope": "saved", "id": s1["item"]["id"]}),
                json!({"scope": "temp", "id": t1["item"]["id"]}),
                json!({"scope": "saved", "id": ""}),
            ],
        )
        .unwrap();
        assert_eq!(r["deleted"], 2, "r={}", r);
        assert_eq!(r["failed"].as_array().unwrap().len(), 1);
        // 仅清空临时区：已保存项保留。
        let c1 = clear_prompts(&paths, "temp").unwrap();
        assert_eq!(c1["temp"], 1);
        assert_eq!(c1["saved"], 0);
        assert_eq!(list_prompts(&paths, None).unwrap()["items"].as_array().unwrap().len(), 1);
        // 清空全部。
        let c2 = clear_prompts(&paths, "all").unwrap();
        assert_eq!(c2["saved"], 1);
        assert_eq!(list_prompts(&paths, None).unwrap()["items"].as_array().unwrap().len(), 0);
        assert!(clear_prompts(&paths, "bogus").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_prompts_many_rejects_unknown_scope_without_touching_saved() {
        let root = std::env::temp_dir().join(format!(
            "tela_prompt_scope_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let paths = AppPaths::from_root(root.clone());
        let s1 = save_prompt(&paths, &json!({"kind": "video", "text": "保留项"})).unwrap();
        let sid = s1["item"]["id"].as_str().unwrap().to_string();
        let r = delete_prompts_many(&paths, &[json!({"scope": "bogus", "id": sid})]).unwrap();
        assert_eq!(r["deleted"], 0, "未知 scope 不得触发删除: {}", r);
        assert_eq!(r["failed"].as_array().unwrap().len(), 1);
        assert_eq!(list_prompts(&paths, None).unwrap()["items"].as_array().unwrap().len(), 1, "已保存提示词必须保留");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn safe_id_filters_traversal() {
        assert_eq!(safe_id("abc-123").unwrap(), "abc-123");
        assert_eq!(safe_id("../evil").unwrap(), "evil");
        assert!(safe_id("...").is_err());
    }

    #[test]
    fn parse_comfy_ignores_bypass() {
        let raw = r#"{"nodes":[
          {"type":"CheckpointLoaderSimple","mode":0,"widgets_values":["model.safetensors"]},
          {"type":"KSampler","mode":4,"widgets_values":[123,20,7.5,"euler","normal"]},
          {"type":"LoraLoader","mode":0,"widgets_values":["lora.safetensors",0.8]},
          {"type":"WeirdNode","mode":0,"widgets_values":[]}
        ]}"#;
        let v = parse_comfy(&json!({"raw_json": raw})).unwrap();
        let params = &v["recipe"]["params"];
        assert_eq!(params["checkpoint"], "model.safetensors");
        assert_eq!(params["lora"], "lora.safetensors");
        assert!(params.get("steps").is_none(), "bypass 节点不应进入结果");
        assert!(v["unrecognized"].as_array().unwrap().iter().any(|x| x == "WeirdNode"));
    }

    #[test]
    fn parse_comfy_malformed() {
        assert!(parse_comfy(&json!({"raw_json": "not json"})).is_err());
        assert!(parse_comfy(&json!({})).is_err());
    }
}
