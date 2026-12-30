//! include_dir! 内联 skills / 默认模板（架构 §1.3 单文件方案）。
//! U-01 已核实：studio/skills/h3-prompt-writing/references/{base-en,ref-en}.txt 均在工作树，
//! 故直接 include_dir! 引用；如未来目录缺失，编译期报错即提示补齐，避免静默降级。

use include_dir::{include_dir, Dir};

/// 完整 skills 目录（编译期内联进 exe）。
pub static SKILLS_DIR: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../studio/skills");

/// H3 Prompt Skill 常量（等价 h3_prompt_skill.py:15-19）。
pub const SKILL_ID: &str = "h3-prompt-writing";
pub const BASE_GUIDE_PATH: &str = "h3-prompt-writing/references/base-en.txt";
pub const REF_GUIDE_PATH: &str = "h3-prompt-writing/references/ref-en.txt";
pub const H3_MAX_TOKENS: usize = 3000;

/// 读取内嵌 guide 文本；缺失时返回空串（运行时降级，不 panic）。
pub fn guide(kind: &str) -> String {
    let path = if kind == "ref" {
        REF_GUIDE_PATH
    } else {
        BASE_GUIDE_PATH
    };
    SKILLS_DIR
        .get_file(path)
        .and_then(|f| f.contents_utf8())
        .unwrap_or("")
        .to_string()
}

/// SKILL.md 正文。
pub fn skill_md() -> String {
    SKILLS_DIR
        .get_file("h3-prompt-writing/SKILL.md")
        .and_then(|f| f.contents_utf8())
        .unwrap_or("")
        .to_string()
}

/// 判断生成任务路由到哪份 guide（等价 h3_prompt_skill.py:62-150）。
/// T2VA/I2VA/FL2VA/L2VA -> base-en；Ref2VA/H3 Swap -> ref-en。
pub fn route_guide(task_hint: &str) -> &'static str {
    let h = task_hint.to_ascii_lowercase();
    if h.contains("ref2va") || h.contains("swap") || h.contains("remake") || h.contains("edit") {
        "ref"
    } else {
        "base"
    }
}
