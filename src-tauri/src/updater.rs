//! Tela 引擎兼容性信息（独立项目：不再包含上游版本更新检查 / 在线发布查询）。
//! 应用版本号跟随 TELA_VERSION.marker（tela 基准版本），这里只负责比较本机 tela/bin/tela.exe 版本。

use crate::app_state::AppState;
use serde_json::{json, Value};

pub(crate) const TELA_RELEASES_URL: &str = "https://github.com/sfumato-ai/tela/releases";
pub(crate) const DEFAULT_MIN_TELA: &str = "0.5.1";

/// 解析三段版本号（如 "v0.5.21 build..." -> Some((0,5,21))）；无法解析返回 None。
/// 与 hw_probe::version_at_least 不同：这里"未知"必须显式落到 unknown 状态，不能默认放行。
pub(crate) fn parse_semver3(raw: &str) -> Option<(i32, i32, i32)> {
    let digits: Vec<i32> = raw
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .take(3)
        .filter_map(|s| s.parse::<i32>().ok())
        .collect();
    if digits.len() < 3 {
        None
    } else {
        Some((digits[0], digits[1], digits[2]))
    }
}

/// 纯决策：根据"是否安装 + 本地版本 + 最佳/最低版本"给出状态与明确结论文案。
/// 每条分支都有 summary，杜绝前端永久停在"正在核对"。
pub(crate) fn tela_compat_decision(
    exists: bool,
    local: &str,
    best: &str,
    min: &str,
) -> (&'static str, String) {
    if !exists {
        return (
            "missing",
            format!("未检测到本机 Tela 引擎；建议安装 v{} 或更高版本以获得最佳兼容。", best),
        );
    }
    let Some(v) = parse_semver3(local) else {
        return (
            "unknown",
            "已检测到 tela/bin/tela.exe，但版本读取失败或超时；请重新运行 tela --version 或重启 Studio 后重试。".to_string(),
        );
    };
    let best_tuple = parse_semver3(best).unwrap_or((0, 5, 21));
    let min_tuple = parse_semver3(min).unwrap_or((0, 5, 1));
    if v < min_tuple {
        (
            "upgrade_required",
            format!("本机引擎 v{} 低于最低兼容版本 v{}；建议升级到最佳兼容版本 v{}。", local, min, best),
        )
    } else if v < best_tuple {
        (
            "compatible_upgradable",
            format!("本机引擎 v{} 已兼容；可选升级到最佳兼容版本 v{}。", local, best),
        )
    } else {
        ("optimal", format!("本机引擎 v{} 与当前 Studio 最佳兼容。", local))
    }
}

/// 最佳兼容引擎卡：真实检测 tela/bin/tela.exe 与版本，输出前端期望的完整对象。
/// best 版本 = 当前应用 SEMVER_VERSION（应用版本跟随 tela 基准版本）。
pub fn tela_compat_fields(state: &AppState) -> Value {
    let exists = state.paths.tela_exe.is_file();
    let local = crate::hw::tela_version_cached(state);
    let best = crate::build_version::SEMVER_VERSION.to_string();
    let min = DEFAULT_MIN_TELA.to_string();
    let (status, summary) = tela_compat_decision(exists, &local, &best, &min);

    json!({
        "status": status,
        "tela_exists": exists,
        "local_version": local,
        "best_version": best,
        "min_version": min,
        "summary": summary,
        "releases_url": TELA_RELEASES_URL,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tela_compat_decision_covers_installed_and_degraded_paths() {
        let (st, sum) = tela_compat_decision(true, "0.5.21", "0.5.21", "0.5.1");
        assert_eq!(st, "optimal");
        assert!(sum.contains("0.5.21"), "已装引擎须展示真实版本");
        let (st, _) = tela_compat_decision(true, "0.5.10", "0.5.21", "0.5.1");
        assert_eq!(st, "compatible_upgradable");
        let (st, _) = tela_compat_decision(true, "0.4.9", "0.5.21", "0.5.1");
        assert_eq!(st, "upgrade_required");
        let (st, sum) = tela_compat_decision(true, "", "0.5.21", "0.5.1");
        assert_eq!(st, "unknown");
        assert!(sum.contains("超时"), "探测失败须给明确降级文案");
        let (st, sum) = tela_compat_decision(false, "", "0.5.21", "0.5.1");
        assert_eq!(st, "missing");
        assert!(sum.contains("未检测到"));
    }

    #[test]
    fn tela_compat_fields_returns_object_for_installed_engine() {
        use crate::app_state::AppState;
        use crate::paths::AppPaths;

        let root = std::env::temp_dir().join(format!(
            "tela_compat_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("tela").join("bin")).unwrap();
        // 造一个"已安装"的引擎文件；版本号预置进 60s 缓存，避免真起子进程。
        std::fs::write(root.join("tela").join("bin").join("tela.exe"), b"stub").unwrap();
        let state = AppState::new(AppPaths::from_root(root.clone()));
        state.hw_cache.read().unwrap().put_tela_version("0.5.21".to_string());

        let compat = tela_compat_fields(&state);
        assert!(compat.is_object(), "必须是对象而非字符串占位");
        assert_eq!(compat["tela_exists"], true);
        assert_eq!(compat["local_version"], "0.5.21");
        assert_eq!(compat["best_version"], crate::build_version::SEMVER_VERSION);
        assert_eq!(compat["min_version"], DEFAULT_MIN_TELA);
        assert!(compat["summary"].as_str().unwrap_or("").contains("0.5.21"));
        assert_eq!(compat["releases_url"], TELA_RELEASES_URL);
        let status = compat["status"].as_str().unwrap_or("");
        assert!(matches!(status, "optimal" | "compatible_upgradable"), "status={}", status);

        // 未安装路径也必须产出对象与明确结论。
        let empty = AppState::new(AppPaths::from_root(root.join("empty")));
        let missing = tela_compat_fields(&empty);
        assert_eq!(missing["status"], "missing");
        assert_eq!(missing["tela_exists"], false);
        assert!(missing["summary"].as_str().unwrap_or("").contains("未检测到"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
