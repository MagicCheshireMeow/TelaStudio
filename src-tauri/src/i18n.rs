//! 三语字典与消息回退（T02 / 架构 §8.7 / I18N-01/03/04 + 外挂语言文件需求 A/C）。
//!
//! 新路径（需求 A + C 通用化）：
//! - zh-CN 简体中文继续内嵌作兜底：build.rs 用 brotli(q5) 压到 OUT_DIR/i18n_br/zh-CN.json.br，
//!   本模块 include_bytes! 内嵌 + OnceLock 懒解压，始终可用（只拷 exe 也能显示简体）。
//! - 其它任意语言（en/zh-TW/ja/ko/fr/...）不再内嵌，改为外挂文件放 exe 同级 locales/ 目录，
//!   运行期动态扫描目录列出可用语言、从磁盘读取 + 解析（优先 .json.br 回落 .json），按 mtime 缓存。
//!   用户可自行往 locales/ 放 `<locale>.json` 扩展语言（见 deliverables/README-语言包.md）。
//! - `GET /api/i18n/{locale}` 契约零变化；`GET /api/i18n/available` 列可用语言（动态扫描）。
//! - 前端 ready 只载当前语言，setLanguage 按需加载；`message()` 失败降级内置最小字典（不白屏）。
//! 语言回退 zh-TW -> en -> zh-CN（保留三语语义）；任意其它 locale 回退 -> zh-CN。

use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// zh-CN 唯一内嵌字典（build.rs 生成，真源仍是 studio/static/locales/zh-CN.json）。
static ZHCN_BR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/i18n_br/zh-CN.json.br"));

/// zh-CN 懒解压缓存（进程生命周期内永久；Arc 共享，查询文案时不再深拷贝整份字典）。
static ZHCN_DICT: OnceLock<Arc<Map<String, Value>>> = OnceLock::new();

/// 外挂语言缓存：语言 -> (文件 mtime 秒, 共享字典)。mtime 变化自动重读（运行期删/改文件可感知）。
static EXTERNAL_CACHE: OnceLock<std::sync::RwLock<std::collections::HashMap<String, (u64, Arc<Map<String, Value>>)>>> =
    OnceLock::new();

const LOCALES: &[&str] = &["zh-CN", "en", "zh-TW"];

/// exe 同级 locales/ 目录（外挂语言文件约定位置）。
/// `TELA_LOCALES_DIR` 环境变量可覆盖（测试/自定义部署用；生产默认 exe 同级）。
fn external_locales_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("TELA_LOCALES_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("locales")))
        .unwrap_or_else(|| PathBuf::from("locales"))
}

/// 内置三语最小字典（内嵌 JSON 加载失败时兜底；仅新增 key）。
fn builtin_messages() -> &'static Map<String, Value> {
    static DICT: OnceLock<Map<String, Value>> = OnceLock::new();
    DICT.get_or_init(|| {
        let mut root = Map::new();
        // zh-CN
        let mut zh = Map::new();
        insert3(&mut zh, "model_source.auto", "自动探测");
        insert3(&mut zh, "model_source.modelscope", "ModelScope 国内源");
        insert3(&mut zh, "model_source.huggingface", "HuggingFace 国际源");
        insert3(&mut zh, "model_source.hf-mirror", "HF-Mirror 镜像");
        insert3(&mut zh, "model_source.strict_missing", "所选源无此模型，请切换到其它下载源");
        insert3(
            &mut zh,
            "model_source.fallback_notice",
            "该模型在所选源不可用，已回退至 {source} 源",
        );
        insert3(
            &mut zh,
            "model_source.probe_failed",
            "源探测均失败，已按默认顺序尝试（请检查代理/SSL）",
        );
        insert3(&mut zh, "err.engine_not_found", "缺少引擎：{what}。怎么补：{where}。{retry}");
        insert3(&mut zh, "err.ffmpeg_missing", "缺少 FFmpeg：{what}。怎么补：{where}。{retry}");
        insert3(&mut zh, "err.network_unavailable", "网络不可用：{what}。怎么补：{where}。{retry}");
        insert3(&mut zh, "err.elevation_required", "需要管理员权限：{what}。怎么补：{where}。{retry}");
        insert3(&mut zh, "err.env_dep_missing", "环境依赖缺失：{what}。怎么补：{where}。{retry}");
        insert3(&mut zh, "err.update_network_unavailable", "更新服务不可用：{what}。怎么补：{where}。{retry}");
        insert3(&mut zh, "err.busy", "系统繁忙：{what}。怎么补：{where}。{retry}");
        insert3(&mut zh, "env.fix.probing", "正在探测运行环境…");
        insert3(&mut zh, "env.fix.downloading", "正在下载 {what}…");
        insert3(&mut zh, "env.fix.verifying", "正在校验 {what}…");
        insert3(&mut zh, "env.fix.path_written", "已将 bin 目录写入用户 PATH");
        insert3(&mut zh, "env.fix.failed", "修复失败：{what}");
        insert3(&mut zh, "update.check.available", "发现新版本 {what}");
        insert3(&mut zh, "update.check.offline", "离线：使用缓存的更新信息");
        insert3(&mut zh, "update.prepare.done", "更新包已暂存并校验通过");
        insert3(&mut zh, "update.restart.message", "即将退出并应用更新…");
        insert3(&mut zh, "update.result.retry", "上次更新未完成，可重试替换");
        insert3(&mut zh, "update.result.rollback", "可回滚到备份版本");
        insert3(&mut zh, "mcp.started", "MCP 服务已启动，端口 {what}");
        insert3(&mut zh, "mcp.token_rotated", "MCP token 已轮换");
        insert3(&mut zh, "mcp.firewall.manual", "请手动配置防火墙规则");
        insert3(&mut zh, "mcp.running", "MCP 服务运行中");
        root.insert("zh-CN".into(), Value::Object(zh));
        // en
        let mut en = Map::new();
        insert3(&mut en, "model_source.auto", "Auto Detect");
        insert3(&mut en, "model_source.modelscope", "ModelScope (China)");
        insert3(&mut en, "model_source.huggingface", "HuggingFace (Global)");
        insert3(&mut en, "model_source.hf-mirror", "HF-Mirror");
        insert3(&mut en, "model_source.strict_missing", "Model unavailable on the selected source; please switch download source");
        insert3(&mut en, "model_source.fallback_notice", "This model is unavailable on the selected source; fell back to {source}");
        insert3(&mut en, "model_source.probe_failed", "All sources failed probing; trying default order (check proxy/SSL)");
        insert3(&mut en, "err.engine_not_found", "Engine missing: {what}. How to fix: {where}. {retry}");
        insert3(&mut en, "err.ffmpeg_missing", "FFmpeg missing: {what}. How to fix: {where}. {retry}");
        insert3(&mut en, "err.network_unavailable", "Network unavailable: {what}. How to fix: {where}. {retry}");
        insert3(&mut en, "err.elevation_required", "Administrator rights required: {what}. How to fix: {where}. {retry}");
        insert3(&mut en, "err.env_dep_missing", "Environment dependency missing: {what}. How to fix: {where}. {retry}");
        insert3(&mut en, "err.update_network_unavailable", "Update service unavailable: {what}. How to fix: {where}. {retry}");
        insert3(&mut en, "err.busy", "System busy: {what}. How to fix: {where}. {retry}");
        insert3(&mut en, "env.fix.probing", "Probing environment…");
        insert3(&mut en, "env.fix.downloading", "Downloading {what}…");
        insert3(&mut en, "env.fix.verifying", "Verifying {what}…");
        insert3(&mut en, "env.fix.path_written", "Added bin directory to user PATH");
        insert3(&mut en, "env.fix.failed", "Fix failed: {what}");
        insert3(&mut en, "update.check.available", "New version {what} available");
        insert3(&mut en, "update.check.offline", "Offline: using cached update info");
        insert3(&mut en, "update.prepare.done", "Update package staged and verified");
        insert3(&mut en, "update.restart.message", "Exiting to apply update…");
        insert3(&mut en, "update.result.retry", "Last update incomplete, you can retry");
        insert3(&mut en, "update.result.rollback", "You can roll back to the backup");
        insert3(&mut en, "mcp.started", "MCP service started on port {what}");
        insert3(&mut en, "mcp.token_rotated", "MCP token rotated");
        insert3(&mut en, "mcp.firewall.manual", "Please configure the firewall rule manually");
        insert3(&mut en, "mcp.running", "MCP service running");
        root.insert("en".into(), Value::Object(en));
        // zh-TW
        let mut tw = Map::new();
        insert3(&mut tw, "model_source.auto", "自動偵測");
        insert3(&mut tw, "model_source.modelscope", "ModelScope 國內源");
        insert3(&mut tw, "model_source.huggingface", "HuggingFace 國際源");
        insert3(&mut tw, "model_source.hf-mirror", "HF-Mirror 鏡像");
        insert3(&mut tw, "model_source.strict_missing", "所選來源無此模型，請切換其它下載來源");
        insert3(&mut tw, "model_source.fallback_notice", "此模型在所選來源不可用，已回退至 {source} 來源");
        insert3(&mut tw, "model_source.probe_failed", "來源探測均失敗，已按預設順序嘗試（請檢查代理/SSL）");
        insert3(&mut tw, "err.engine_not_found", "缺少引擎：{what}。怎麼補：{where}。{retry}");
        insert3(&mut tw, "err.ffmpeg_missing", "缺少 FFmpeg：{what}。怎麼補：{where}。{retry}");
        insert3(&mut tw, "err.network_unavailable", "網路不可用：{what}。怎麼補：{where}。{retry}");
        insert3(&mut tw, "err.elevation_required", "需要管理員權限：{what}。怎麼補：{where}。{retry}");
        insert3(&mut tw, "err.env_dep_missing", "環境依賴缺失：{what}。怎麼補：{where}。{retry}");
        insert3(&mut tw, "err.update_network_unavailable", "更新服務不可用：{what}。怎麼補：{where}。{retry}");
        insert3(&mut tw, "err.busy", "系統繁忙：{what}。怎麼補：{where}。{retry}");
        insert3(&mut tw, "env.fix.probing", "正在探測執行環境…");
        insert3(&mut tw, "env.fix.downloading", "正在下載 {what}…");
        insert3(&mut tw, "env.fix.verifying", "正在校驗 {what}…");
        insert3(&mut tw, "env.fix.path_written", "已將 bin 目錄寫入使用者 PATH");
        insert3(&mut tw, "env.fix.failed", "修復失敗：{what}");
        insert3(&mut tw, "update.check.available", "發現新版本 {what}");
        insert3(&mut tw, "update.check.offline", "離線：使用快取的更新資訊");
        insert3(&mut tw, "update.prepare.done", "更新包已暫存並校驗通過");
        insert3(&mut tw, "update.restart.message", "即將結束並套用更新…");
        insert3(&mut tw, "update.result.retry", "上次更新未完成，可重試替換");
        insert3(&mut tw, "update.result.rollback", "可回滾到備份版本");
        insert3(&mut tw, "mcp.started", "MCP 服務已啟動，埠 {what}");
        insert3(&mut tw, "mcp.token_rotated", "MCP token 已輪替");
        insert3(&mut tw, "mcp.firewall.manual", "請手動設定防火牆規則");
        insert3(&mut tw, "mcp.running", "MCP 服務執行中");
        root.insert("zh-TW".into(), Value::Object(tw));
        root
    })
}

fn insert3(map: &mut Map<String, Value>, k: &str, v: &str) {
    map.insert(k.to_string(), Value::String(v.to_string()));
}

/// 请求语言解析（等价 i18n.py::request_language）：zh-tw/hant -> zh-TW，en -> en，其余 zh-CN。
/// 用于 Accept-Language 协商 / 无头任务兜底，保留三语语义不变。
pub fn request_language(raw: Option<&str>) -> String {
    match raw.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        s if s.starts_with("zh-tw") || s.starts_with("zh-hant") || s.starts_with("zh_hant") => "zh-TW".to_string(),
        s if s.starts_with("en") => "en".to_string(),
        _ => "zh-CN".to_string(),
    }
}

/// Q7：locale code 安全白名单：必须以 ASCII 字母/数字开头，仅含字母/数字/`-`/`_`，
/// 长度 1..=33，杜绝 `/`、`\`、`..`、`:` 等路径穿越或 ADS 字符。
fn is_valid_locale_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    if bytes.is_empty() || bytes.len() > 33 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
}

/// 需求 C：locale code 规范化（用于字典键 / 外挂文件名匹配）。
/// 已知别名归一（zh-tw/hant -> zh-TW, en-* -> en, zh-cn/zh -> zh-CN）；
/// 其它 code（ja/ko/fr/qa-test/...）原样保留，实现任意外挂语言。
fn canonical_locale(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "zh-CN".to_string();
    }
    match trimmed.to_ascii_lowercase().as_str() {
        s if s.starts_with("zh-tw") || s.starts_with("zh-hant") || s.starts_with("zh_hant") => "zh-TW".to_string(),
        "zh-cn" | "zh" | "zh-hans" | "zh Hans" => "zh-CN".to_string(),
        s if s.starts_with("en") => "en".to_string(),
        _ => trimmed.to_string(),
    }
}

/// Q7：先做白名单校验再规范化；非法输入（`..`、`/`、`\`、`:`、`.` 开头、超长等）返回 None，
/// 避免 `en/../../Cargo` 这类输入被 `starts_with("en")` 归一到合法 `en` 后绕过拦截。
fn canonical_locale_checked(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some("zh-CN".to_string());
    }
    if !is_valid_locale_code(trimmed) {
        return None;
    }
    Some(canonical_locale(trimmed))
}

/// 需求 C：已知 locale code 的本地化显示名；未知 code 回 code 本身（由调用方处理）。
fn locale_label(code: &str) -> Option<&'static str> {
    match code {
        "zh-CN" => Some("简体中文"),
        "zh-TW" => Some("繁體中文"),
        "en" => Some("English"),
        "ja" => Some("日本語"),
        "ko" => Some("한국어"),
        "fr" => Some("Français"),
        "de" => Some("Deutsch"),
        "es" => Some("Español"),
        "pt" => Some("Português"),
        "ru" => Some("Русский"),
        "it" => Some("Italiano"),
        _ => None,
    }
}

/// brotli 解压 + serde_json 解析；失败返回 None（上层降级 builtin）。
fn decompress_dict(br: &[u8]) -> Option<Map<String, Value>> {
    let mut decompressor = brotli::Decompressor::new(br, 4096);
    let mut text = String::new();
    decompressor.read_to_string(&mut text).ok()?;
    serde_json::from_str::<Value>(&text).ok()?.as_object().cloned()
}

/// zh-CN 内嵌字典（懒解压 + 永久缓存），始终可用。
fn embedded_zhcn() -> &'static Arc<Map<String, Value>> {
    ZHCN_DICT.get_or_init(|| Arc::new(decompress_dict(ZHCN_BR).unwrap_or_default()))
}

/// 外挂语言文件 mtime（unix 秒）；文件不存在返回 None（用于缓存失效 + available 扫描）。
/// `_in` 变体接收显式目录，便于测试用临时目录验证通用化，不依赖进程全局 env。
fn external_mtime_in(locale: &str, dir: &std::path::Path) -> Option<u64> {
    if !is_valid_locale_code(locale) {
        return None;
    }
    for name in [format!("{}.json.br", locale), format!("{}.json", locale)] {
        let path = dir.join(&name);
        if let Ok(meta) = std::fs::metadata(&path) {
            if let Ok(modified) = meta.modified() {
                if let Ok(d) = modified.duration_since(std::time::UNIX_EPOCH) {
                    return Some(d.as_secs());
                }
            }
        }
    }
    None
}
/// 从外挂文件读字典：优先 .json.br（brotli 解压），回落明文 .json。
fn load_external_dict_in(locale: &str, dir: &std::path::Path) -> Option<Map<String, Value>> {
    if !is_valid_locale_code(locale) {
        return None;
    }
    // 1) 压缩形态。
    let br_path = dir.join(format!("{}.json.br", locale));
    if let Ok(bytes) = std::fs::read(&br_path) {
        if let Some(dict) = decompress_dict(&bytes) {
            return Some(dict);
        }
    }
    // 2) 明文形态。
    let json_path = dir.join(format!("{}.json", locale));
    if let Ok(bytes) = std::fs::read(&json_path) {
        if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) {
            return Some(map);
        }
    }
    None
}
/// 外挂语言缓存访问器。
fn external_cache() -> &'static std::sync::RwLock<std::collections::HashMap<String, (u64, Arc<Map<String, Value>>)>> {
    EXTERNAL_CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()))
}

/// 按语言取字典（规范化 locale）。返回共享 `Arc<Map>`（O4：查询文案不再深拷贝整份字典）：
/// - zh-CN：内嵌 brotli，永久缓存；
/// - 任意其它 locale（en/zh-TW/ja/ko/fr/...）：外挂文件，按 (mtime) 缓存，mtime 变化自动重读；
/// - 外挂文件缺失/损坏/非法 locale：返回 None（上层降级 builtin/简体）。
fn dict_for(locale: &str) -> Option<Arc<Map<String, Value>>> {
    dict_for_in(locale, &external_locales_dir())
}

/// `dict_for` 的显式目录变体（测试用，避免 env 全局状态竞态）。
fn dict_for_in(locale: &str, dir: &std::path::Path) -> Option<Arc<Map<String, Value>>> {
    // Q7：任意外挂 locale 先走白名单校验再规范化，拒绝路径穿越字符。
    let name = canonical_locale_checked(locale)?;
    if name == "zh-CN" {
        return Some(embedded_zhcn().clone());
    }
    // 需求 C：任意 locale 走外挂文件（不再只限 en/zh-TW）。
    let mtime = external_mtime_in(&name, dir)?; // 文件不存在 -> None（降级）
    let cache = external_cache();
    if let Ok(guard) = cache.read() {
        if let Some((cached_mtime, dict)) = guard.get(&name) {
            if *cached_mtime == mtime {
                return Some(dict.clone());
            }
        }
    }
    let loaded = Arc::new(load_external_dict_in(&name, dir)?);
    // O4：并发冷启动时可能多个线程同时 miss；写锁内二次检查，若已有同 mtime 条目
    // 则返回已缓存 Arc，避免后写者覆盖导致调用方拿到不同的 Arc 指针。
    if let Ok(mut guard) = cache.write() {
        if let Some((cached_mtime, existing)) = guard.get(&name) {
            if *cached_mtime == mtime {
                return Some(existing.clone());
            }
        }
        guard.insert(name.clone(), (mtime, loaded.clone()));
    }
    Some(loaded)
}

/// `GET /api/i18n/{locale}` 响应的 data：该语言完整字典对象。
/// 契约不变：支持 locale 返回对象，未支持返回 None（路由层 400）。
/// zh-CN 走内嵌；en/zh-TW 走外挂文件，失败降级 builtin 子集。
pub fn locale_json(locale: &str) -> Option<Value> {
    let name = canonical_locale_checked(locale)?;
    if !is_supported_locale(&name) {
        return None;
    }
    if let Some(dict) = dict_for(&name) {
        if !dict.is_empty() {
            return Some(Value::Object((*dict).clone()));
        }
    }
    // 需求 C：只有 zh-CN（内嵌兜底语言）在解压失败时回内置最小字典。
    // 任意外挂语言（en/zh-TW/ja/...）文件存在但损坏/解析失败 -> 返回 None（router 400），
    // 让前端 setLanguage 的降级逻辑回简体；绝不返回 code=0 子集造成"假成功"。
    if name == "zh-CN" {
        return builtin_messages().get("zh-CN").cloned();
    }
    None
}

/// 需求 C：可用语言列表（下拉菜单数据源）——动态扫描 exe 同级 locales/ 目录。
/// zh-CN 恒在（embedded）排第一；其余从所有 `*.json` / `*.json.br` 文件名提取 locale code，
/// 规范化后按文件名排序；已知 code 用本地化名称，未知 code 用 code 本身。
pub fn available_locales() -> Vec<Value> {
    available_locales_in(&external_locales_dir())
}

/// `available_locales` 的显式目录变体（测试通用化用）。
fn available_locales_in(dir: &std::path::Path) -> Vec<Value> {
    let mut out = Vec::new();
    out.push(json!({"locale": "zh-CN", "label": locale_label("zh-CN").unwrap_or("简体中文"), "source": "embedded"}));

    let mut codes: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name().to_string_lossy().to_string();
            let code = if let Some(rest) = file_name.strip_suffix(".json.br") {
                rest.to_string()
            } else if let Some(rest) = file_name.strip_suffix(".json") {
                rest.to_string()
            } else {
                continue;
            };
            if code.is_empty() || code == "zh-CN" || code.eq_ignore_ascii_case("zh-cn") {
                continue; // zh-CN 内嵌，避免重复项
            }
            // Q7：文件名提取出的 code 先做白名单校验，再规范化（避免 en.evil 被归一到 en）。
            if !is_valid_locale_code(&code) {
                continue;
            }
            let code = canonical_locale(&code);
            if code == "zh-CN" || !is_valid_locale_code(&code) {
                continue;
            }
            if !codes.contains(&code) {
                codes.push(code);
            }
        }
    }
    codes.sort();
    for code in codes {
        // 损坏文件（JSON 解析失败/brotli 非法）不进下拉：扫到但加载失败 -> 跳过。
        // 这样下拉只显示可用语言；即便运行期损坏被切换，locale_json 返回 None -> 前端降级回简体。
        if load_external_dict_in(&code, dir).is_none() {
            continue;
        }
        let label = locale_label(&code).unwrap_or(&code).to_string();
        out.push(json!({"locale": code, "label": label, "source": "external"}));
    }
    out
}

/// 消息查找，优先懒解压完整字典 -> builtin；三语回退 zh-TW -> en -> zh-CN 保留，
/// 任意其它 locale 回退 -> zh-CN（不白屏）。
pub fn message(key: &str, lang: &str) -> String {
    let candidates = fallback_chain(lang);
    let builtin = builtin_messages();
    for l in &candidates {
        if let Some(m) = dict_for(l) {
            if let Some(Value::String(s)) = m.get(key) {
                return s.clone();
            }
        }
        if let Some(Value::Object(m)) = builtin.get(l.as_str()) {
            if let Some(Value::String(s)) = m.get(key) {
                return s.clone();
            }
        }
    }
    // 未命中返回 key 本身，避免空文案。
    key.to_string()
}

/// 模板插值：把 `{what}` / `{where}` / `{retry}` / `{source}` / `{n}` 占位替换为给定值。
pub fn render(key: &str, lang: &str, params: &[(&str, &str)]) -> String {
    let mut text = message(key, lang);
    for (k, v) in params {
        text = text.replace(&format!("{{{}}}", k), v);
    }
    text
}

fn fallback_chain(lang: &str) -> Vec<String> {
    match lang {
        "zh-TW" => vec!["zh-TW".into(), "en".into(), "zh-CN".into()],
        "en" => vec!["en".into(), "zh-CN".into()],
        // 需求 C：任意其它 locale 先查自身外挂字典，未命中回 zh-CN（内嵌兜底）。
        other => vec![other.to_string(), "zh-CN".into()],
    }
}

/// 从磁盘 locales/*.json 读取完整字典（仅测试期/工具使用；生产走内嵌）。
pub fn load_locale_file(path: &std::path::Path) -> Option<Map<String, Value>> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&text)
        .ok()?
        .as_object()
        .cloned()
}

/// 可用的语言列表。
pub fn supported_languages() -> &'static [&'static str] {
    LOCALES
}

/// 需求 C：locale 是否受支持——zh-CN（内嵌）恒支持；任意其它 locale 只要 locales/ 下存在
/// 对应外挂文件（.json.br 或 .json）即支持。保留三语代码兼容，同时开放任意外挂语言。
pub fn is_supported_locale(locale: &str) -> bool {
    is_supported_locale_in(locale, &external_locales_dir())
}

/// `is_supported_locale` 的显式目录变体（测试用）。
fn is_supported_locale_in(locale: &str, dir: &std::path::Path) -> bool {
    let Some(name) = canonical_locale_checked(locale) else {
        return false;
    };
    if name == "zh-CN" {
        return true;
    }
    external_mtime_in(&name, dir).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_fallback() {
        assert_eq!(request_language(Some("zh-TW")), "zh-TW");
        assert_eq!(request_language(Some("zh-Hant-TW")), "zh-TW");
        assert_eq!(request_language(Some("en-US,en")), "en");
        assert_eq!(request_language(Some("zh-CN")), "zh-CN");
    }

    #[test]
    fn message_lookup_from_builtin() {
        assert_eq!(message("model_source.auto", "en"), "Auto Detect");
        assert_eq!(message("model_source.auto", "zh-CN"), "自动探测");
        assert!(message("model_source.auto", "zh-TW").contains("自動"));
        assert_eq!(message("nonexistent.key.zzz", "en"), "nonexistent.key.zzz");
    }

    /// 源码字典目录（外挂语言测试用）。返回路径，不修改进程全局 env（避免并行测试竞态）。
    fn source_locales_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("studio")
            .join("static")
            .join("locales")
    }

    #[test]
    fn zhcn_embedded_full_dict() {
        // 需求 A：只有 zh-CN 内嵌（brotli 懒解压完整字典），只拷 exe 也能显示简体。
        let zhcn = locale_json("zh-CN").expect("zh-CN 内嵌字典必须可加载");
        let obj = zhcn.as_object().unwrap();
        assert!(obj.len() > 1000, "内嵌 zh-CN 字典 key 数应 >1000，实际 {}", obj.len());
    }

    #[test]
    fn external_dict_loads_from_disk() {
        // 需求 A：en/zh-TW 由外挂文件提供；显式 source 目录应加载完整字典。
        let dir = source_locales_dir();
        let en = dict_for_in("en", &dir).expect("en 外挂字典必须可从磁盘加载");
        assert!(en.len() > 1000, "外挂 en 字典 key 数应 >1000，实际 {}", en.len());
        let zhtw = dict_for_in("zh-TW", &dir).expect("zh-TW 外挂字典必须可从磁盘加载");
        assert!(zhtw.len() > 1000, "外挂 zh-TW 字典 key 数应 >1000，实际 {}", zhtw.len());
    }

    #[test]
    fn locale_key_parity() {
        // 三语 key 集合完全相等（各 5704 key；v0.5.0 基线 5045 + v0.5.2 新增 131 键 + 队尾失败项 4 键 + v0.5.23 65 键 + 双皮肤 3 键 + Instrument Desk 壳层 26 键 + 折叠/展开 2 键 + v0.5.26 引擎自动检测/更新 75 键 + 工作台资产中心 58 键 + 资产中心纵向导航 5 键 + 输出目录失败提示 3 键 + 素材库引用 3 键 + 素材容量提示 6 键 + 队列输出 2 键 + 上游 main 续写锚点/前缀噪声与潜空间片段素材 14 键 + 支持与打赏标签 1 键 + 收款码打赏支持 4 键 + v0.6.1 驻留/单次释放/Spark 预热 12 键 + 关闭确认/托盘与删除确认 19 键 + v0.6.2 批量删除/一键清空/提示词大编辑/创作台布局 82 键 + 时长标签对齐 1 键 + 引擎/确认文案英文与繁中修订 30 键 + 模型目录名称与超分就绪文案 31 键）；zh-CN 内嵌 + en/zh-TW 外挂。
        let dir = source_locales_dir();
        let en = dict_for_in("en", &dir).expect("en");
        let zhcn = dict_for_in("zh-CN", &dir).expect("zh-CN");
        let zhtw = dict_for_in("zh-TW", &dir).expect("zh-TW");
        assert_eq!(en.len(), 5704, "en key 数应为 5704，实际 {}", en.len());
        assert_eq!(zhcn.len(), en.len());
        assert_eq!(zhtw.len(), en.len());
        let en_keys: std::collections::BTreeSet<&String> = en.keys().collect();
        let zhcn_keys: std::collections::BTreeSet<&String> = zhcn.keys().collect();
        let zhtw_keys: std::collections::BTreeSet<&String> = zhtw.keys().collect();
        assert_eq!(en_keys, zhcn_keys, "zh-CN key 集合必须与 en 相等");
        assert_eq!(en_keys, zhtw_keys, "zh-TW key 集合必须与 en 相等");
        // 翻译质量回归：en 不得残留历史占位翻译（UI text xxxx），也不得漏掉前端实际引用的多参上限提示。
        assert!(
            en.values().all(|v| v.as_str().map(|s| !s.trim_start().to_ascii_lowercase().starts_with("ui text ")).unwrap_or(true)),
            "en.json 不得包含 UI text 占位翻译"
        );
        assert!(en.contains_key("多参模式最多支持 9 张参考图片"), "缺少多参考图上限英文翻译");
        assert!(en.contains_key("多参模式最多支持 16 个参考音频"), "缺少多参考音频上限英文翻译");
        assert!(zhcn.contains_key("多参模式最多支持 9 张参考图片"));
        assert!(zhtw.contains_key("多参模式最多支持 9 张参考图片"));
    }

    #[test]
    fn missing_external_returns_none_for_frontend_degrade() {
        // 需求 C 降级：外挂目录不存在时 en 字典加载为 None（router 400 -> 前端回简体），
        // 绝不返回 code=0 的 builtin 子集造成假成功；zh-CN 内嵌仍完整。
        let empty = std::env::temp_dir().join("tela_no_such_locales_dir");
        assert!(dict_for_in("en", &empty).is_none(), "外挂缺失时 en 应为 None（触发前端降级）");
        assert!(dict_for_in("ja", &empty).is_none(), "任意外挂语言缺失时也应 None");
        assert!(dict_for_in("zh-CN", &empty).is_some(), "zh-CN 内嵌始终可用");
    }

    #[test]
    fn arbitrary_locale_generic_scan_and_load() {
        // 需求 C 核心：用测试语言 qa-test（非 en/zh-TW）证明通用化真生效。
        let root = std::env::temp_dir().join(format!("tela_i18n_generic_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // 复制 en.json 作为 qa-test.json（完整 5704 key）。
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..").join("studio").join("static").join("locales").join("en.json");
        let dict_bytes = std::fs::read(&src).unwrap();
        std::fs::write(root.join("qa-test.json"), &dict_bytes).unwrap();

        // ① 动态扫描发现 qa-test（label 未知 code 回 code 本身，source=external）。
        let list = available_locales_in(&root);
        assert_eq!(list[0]["locale"], "zh-CN");
        assert!(list.iter().any(|x| x["locale"] == "qa-test" && x["source"] == "external"
            && x["label"] == "qa-test"), "qa-test 应出现在可用列表: {:?}", list);

        // ② 任意 locale 可加载完整字典。
        let dict = load_external_dict_in("qa-test", &root).expect("qa-test 字典应可加载");
        assert_eq!(dict.len(), 5704, "qa-test 应有完整 5704 key");
        assert!(is_supported_locale_in("qa-test", &root));

        // ③ 删除文件后：扫描不再出现、支持判定为 false（前端下拉消失 + 切换降级）。
        std::fs::remove_file(root.join("qa-test.json")).unwrap();
        let list2 = available_locales_in(&root);
        assert!(!list2.iter().any(|x| x["locale"] == "qa-test"), "删除后 qa-test 不应再出现");
        assert!(!is_supported_locale_in("qa-test", &root));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_external_locale_is_hidden_and_degrades() {
        // 需求 C + QA 边界：外挂文件存在但 JSON 损坏 -> 不进下拉、加载失败 -> 前端降级回简体。
        let root = std::env::temp_dir().join(format!("tela_i18n_corrupt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("broken.json"), b"{ this is not valid json ]").unwrap();

        let list = available_locales_in(&root);
        assert!(!list.iter().any(|x| x["locale"] == "broken"), "损坏文件不应出现在下拉: {:?}", list);
        assert!(load_external_dict_in("broken", &root).is_none(), "损坏文件加载应失败");

        // 损坏文件在 locales/ 但 is_supported_locale 仍按存在性返回 true（mtime 存在）；
        // 真正的降级由 locale_json 返回 None（router 400）驱动——用显式目录无法直接测 locale_json（走全局），
        // 故此处验证「加载失败 -> 不进下拉 + None」即可，前端降级另由 QA 覆盖。
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn available_locales_embedded_plus_external() {
        // 需求 A：可用语言列表含恒在 zh-CN(embedded) + 检测到的外挂语言。
        let dir = source_locales_dir();
        let list = available_locales_in(&dir);
        assert_eq!(list.len(), 3, "source locales 目录含三语时应列出 3 项");
        assert_eq!(list[0]["locale"], "zh-CN");
        assert_eq!(list[0]["source"], "embedded");
        assert!(list.iter().any(|x| x["locale"] == "en" && x["source"] == "external"));
        assert!(list.iter().any(|x| x["locale"] == "zh-TW" && x["source"] == "external"));
    }

    #[test]
    fn request_language_normalizes_locale_for_route() {
        assert_eq!(request_language(Some("zh-tw")), "zh-TW");
        assert_eq!(request_language(Some("EN")), "en");
        let dir = source_locales_dir();
        assert!(is_supported_locale_in("en", &dir));
        assert!(!is_supported_locale_in("fr", &dir));
    }

    #[test]
    fn external_brotli_dict_is_preferred_and_scanned() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("tela_i18n_br_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let src = source_locales_dir().join("en.json");
        let raw = std::fs::read(&src).unwrap();
        let mut compressed = Vec::with_capacity(raw.len() / 3);
        {
            let mut w = brotli::CompressorWriter::new(&mut compressed, 4096, 5, 22);
            w.write_all(&raw).unwrap();
            w.flush().unwrap();
        }
        std::fs::write(root.join("qa-br.json.br"), &compressed).unwrap();
        // 明文损坏副本不应影响优先读取 .json.br。
        std::fs::write(root.join("qa-br.json"), b"{ broken json").unwrap();
        let dict = load_external_dict_in("qa-br", &root).expect("qa-br.json.br 应可加载");
        assert_eq!(dict.len(), 5704);
        let list = available_locales_in(&root);
        assert!(list.iter().any(|x| x["locale"] == "qa-br" && x["source"] == "external"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn q7_locale_path_traversal_is_rejected() {
        let dir = source_locales_dir();
        let long_code = "a".repeat(40);
        let bad = [
            "../en",
            "..\\en",
            "en/../../Cargo",
            "en\\..\\..\\Cargo",
            "..",
            ".hidden",
            "en:stream",
            long_code.as_str(),
        ];
        for code in bad {
            assert!(!is_valid_locale_code(code), "非法 locale code 必须拒绝: {}", code);
            assert!(!is_supported_locale_in(code, &dir), "非法 locale 不得视为受支持: {}", code);
            assert!(dict_for_in(code, &dir).is_none(), "非法 locale 不得读取任何字典文件: {}", code);
            assert!(locale_json(code).is_none(), "locale_json 对非法 locale 必须返回 None: {}", code);
        }
        assert!(is_valid_locale_code("zh-CN"));
        assert!(is_valid_locale_code("qa-test"));
        assert!(is_supported_locale_in("en", &dir));
    }

    #[test]
    fn o4_dict_cache_returns_shared_arc_without_deep_clone() {
        let dir = source_locales_dir();
        let en_a = dict_for_in("en", &dir).expect("en");
        let en_b = dict_for_in("en", &dir).expect("en cached");
        assert!(Arc::ptr_eq(&en_a, &en_b), "外挂字典命中缓存必须复用同一 Arc，避免 message() 深拷贝");
        let zh_a = dict_for_in("zh-CN", &dir).expect("zh-CN");
        let zh_b = dict_for_in("zh-CN", &dir).expect("zh-CN cached");
        assert!(Arc::ptr_eq(&zh_a, &zh_b), "内嵌字典必须共享同一 Arc");
    }

    #[test]
    fn render_interpolates_placeholders() {
        let s = render("env.fix.downloading", "en", &[("what", "FFmpeg")]);
        assert_eq!(s, "Downloading FFmpeg…");
    }
}
