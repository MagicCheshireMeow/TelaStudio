//! 构建脚本：Tauri 上下文 + 字典 brotli 预压缩。
//!
//! 只把 studio/static/locales/zh-CN.json 用 brotli(q5) 压到
//! OUT_DIR/i18n_br/zh-CN.json.br，编译期由 i18n.rs include_bytes! 内嵌为兜底语言。
//! en.json / zh-TW.json 不内嵌进 exe，改为外挂文件放 exe 同级 locales/ 目录，
//! 运行期由 i18n.rs 从磁盘读取（GET /api/i18n/{locale} 契约不变）。
//! 字典真源仍是 studio/static/locales/*.json；deliverables/locales/ 为发布外挂副本。

use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

fn main() {
    if let Err(err) = compress_locales() {
        // 事实描述（Q10）：i18n.rs 通过 include_bytes! 在编译期内嵌 OUT_DIR/i18n_br/zh-CN.json.br；
        // 该文件缺失/生成失败会直接导致编译错误（builtin_messages 仅是运行时解压失败后的兜底，
        // 不能替代缺失的内嵌字节）。这里给出明确根因后中止构建，避免出现晦涩的 include_bytes 报错。
        panic!("i18n zh-CN brotli 预压缩失败，无法生成 i18n.rs include_bytes! 所需文件: {err}");
    }
    inject_windows_file_version();
    tauri_build::build()
}

/// 把 `v<semver> build <stamp>` 转成合法 semver build metadata 注入 Tauri 配置，
/// 让 exe 的 Windows 文件属性（FileVersion / ProductVersion）包含版本号与 build 戳。
fn inject_windows_file_version() {
    let manifest = match env::var("CARGO_MANIFEST_DIR") {
        Ok(v) => PathBuf::from(v),
        Err(_) => return,
    };
    let version_rs = manifest.join("src").join("build_version.rs");
    println!("cargo:rerun-if-changed={}", version_rs.display());
    let Ok(text) = fs::read_to_string(&version_rs) else {
        return;
    };
    let Some(raw) = extract_str_const(&text, "BUILD_VERSION") else {
        return;
    };
    let normalized = raw.trim().trim_start_matches(['v', 'V']);
    let Some((semver, stamp)) = normalized.split_once(" build ") else {
        println!("cargo:warning=无法从 BUILD_VERSION 解析 build 戳: {}", raw);
        return;
    };
    let stamp = stamp.trim();
    let semver_ok = semver.split('.').count() == 3
        && semver
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    let stamp_ok = stamp.len() == 10 && stamp.chars().all(|c| c.is_ascii_digit());
    if !semver_ok || !stamp_ok {
        println!("cargo:warning=BUILD_VERSION 格式异常，跳过文件属性版本注入: {}", raw);
        return;
    }
    let pe_version = format!("{}+build.{}", semver, stamp);
    let mut merged: serde_json::Value = env::var("TAURI_CONFIG")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(obj) = merged.as_object_mut() {
        obj.insert(
            "version".to_string(),
            serde_json::Value::String(pe_version.clone()),
        );
        env::set_var("TAURI_CONFIG", merged.to_string());
        println!("cargo:warning=Windows 文件属性版本: {}", pe_version);
    }
}

fn extract_str_const(source: &str, name: &str) -> Option<String> {
    let needle = format!("pub const {}: &str =", name);
    let line = source.lines().find(|line| line.contains(&needle))?;
    let rest = line.split('=').nth(1)?.trim();
    let value = rest.strip_prefix('"')?;
    let end = value.find('"')?;
    Some(value[..end].to_string())
}

/// 仅将简体中文（内嵌兜底语言）压缩到 OUT_DIR/i18n_br/zh-CN.json.br。
/// en / zh-TW 改为外挂文件，不进 exe。
fn compress_locales() -> std::io::Result<()> {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").map_err(io_other)?);
    let locales_dir = manifest
        .join("..")
        .join("studio")
        .join("static")
        .join("locales");
    let out_dir = PathBuf::from(env::var("OUT_DIR").map_err(io_other)?);
    let br_dir = out_dir.join("i18n_br");
    fs::create_dir_all(&br_dir)?;

    // 只内嵌 zh-CN（永远存在的兜底语言）。
    for locale in ["zh-CN"] {
        let src = locales_dir.join(format!("{}.json", locale));
        let dst = br_dir.join(format!("{}.json.br", locale));
        let raw = fs::read(&src)?;
        // brotli 9：CompressorWriter<W>，参数 (writer, buffer_size, quality, lgwin)。
        // quality=5 在体积/构建耗时间折中；lgwin=22 适配 270KB 级字典。
        let mut compressed = Vec::with_capacity(raw.len() / 3);
        {
            let mut writer = brotli::CompressorWriter::new(&mut compressed, 4096, 5, 22);
            writer.write_all(&raw)?;
            writer.flush()?;
        }
        fs::write(&dst, &compressed)?;
        println!("cargo:rerun-if-changed={}", src.display());
        println!(
            "cargo:warning=i18n {}: {} B -> {} B (brotli q5)",
            locale,
            raw.len(),
            compressed.len()
        );
    }
    Ok(())
}

fn io_other(err: env::VarError) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Other, err)
}
