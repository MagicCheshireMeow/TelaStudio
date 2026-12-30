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
        // 压缩失败不阻断构建：i18n.rs 有 builtin_messages 兜底，且旧路径仍可回退。
        println!("cargo:warning=i18n brotli 预压缩失败，将依赖运行时兜底: {}", err);
    }
    tauri_build::build()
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
