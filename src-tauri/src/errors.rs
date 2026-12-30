//! 统一错误类型与 IPC 错误序列化。
//! 约定（架构 §8.1）：命令失败序列化为 `{ code, code_name, message, detail }`，
//! 前端 apiJson 捕获后 `throw new Error(e.detail || e.message)`。
//!
//! P1/P2 新增 7 个外部降级码（1011–1017），detail 强制三要素：
//! “缺什么 + 怎么补 + 补完重试”。既有 1001–1010/1099 文案保持不变（零回归）。

use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

/// 领域错误枚举，覆盖配置/IO/网络/引擎/下载/取消/输入/未找到/未实现/外部降级。
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("配置错误: {0}")]
    Config(String),
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("网络错误: {0}")]
    Http(#[from] reqwest::Error),
    #[error("引擎错误: {0}")]
    Engine(String),
    #[error("下载失败: {0}")]
    Download(String),
    #[error("任务已取消")]
    Cancelled,
    #[error("非法输入: {0}")]
    InvalidInput(String),
    #[error("未找到: {0}")]
    NotFound(String),
    #[error("尚未实现: {0}")]
    NotImplemented(String),
    #[error("JSON 错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("其它错误: {0}")]
    Other(String),
    // ---- P1/P2 四类外部降级码 + 细化码 + BUSY ----
    #[error("引擎不存在: {0}")]
    EngineNotFound(String),
    #[error("缺少 FFmpeg: {0}")]
    FfmpegMissing(String),
    #[error("网络不可用: {0}")]
    NetworkUnavailable(String),
    #[error("需要管理员权限: {0}")]
    ElevationRequired(String),
    #[error("运行环境依赖缺失: {0}")]
    EnvDepMissing(String),
    #[error("更新服务不可用: {0}")]
    UpdateNetworkUnavailable(String),
    #[error("系统繁忙: {0}")]
    Busy(String),
}

impl AppError {
    /// 稳定数字码（向后兼容，既有码保持原值）。
    pub fn code(&self) -> i32 {
        match self {
            AppError::Config(_) => 1001,
            AppError::Io(_) => 1002,
            AppError::Http(_) => 1003,
            AppError::Engine(_) => 1004,
            AppError::Download(_) => 1005,
            AppError::Cancelled => 1006,
            AppError::InvalidInput(_) => 1007,
            AppError::NotFound(_) => 1008,
            AppError::NotImplemented(_) => 1009,
            AppError::Json(_) => 1010,
            AppError::EngineNotFound(_) => 1011,
            AppError::FfmpegMissing(_) => 1012,
            AppError::NetworkUnavailable(_) => 1013,
            AppError::ElevationRequired(_) => 1014,
            AppError::EnvDepMissing(_) => 1015,
            AppError::UpdateNetworkUnavailable(_) => 1016,
            AppError::Busy(_) => 1017,
            AppError::Other(_) => 1099,
        }
    }

    /// 稳定字符串码（前端可按此分类处理）。
    pub fn code_name(&self) -> &'static str {
        match self {
            AppError::Config(_) => "CONFIG",
            AppError::Io(_) => "IO",
            AppError::Http(_) => "HTTP",
            AppError::Engine(_) => "ENGINE",
            AppError::Download(_) => "DOWNLOAD",
            AppError::Cancelled => "CANCELLED",
            AppError::InvalidInput(_) => "INVALID_INPUT",
            AppError::NotFound(_) => "NOT_FOUND",
            AppError::NotImplemented(_) => "NOT_IMPLEMENTED",
            AppError::Json(_) => "JSON",
            AppError::EngineNotFound(_) => "ENGINE_NOT_FOUND",
            AppError::FfmpegMissing(_) => "FFMPEG_MISSING",
            AppError::NetworkUnavailable(_) => "NETWORK_UNAVAILABLE",
            AppError::ElevationRequired(_) => "ELEVATION_REQUIRED",
            AppError::EnvDepMissing(_) => "ENV_DEP_MISSING",
            AppError::UpdateNetworkUnavailable(_) => "UPDATE_NETWORK_UNAVAILABLE",
            AppError::Busy(_) => "BUSY",
            AppError::Other(_) => "OTHER",
        }
    }

    /// 面向用户的错误文案（detail），前端直接展示。
    /// 外部降级码的 detail 在构造时已拼好三要素，此处原样返回。
    pub fn detail(&self) -> String {
        self.to_string()
    }

    /// 序列化为统一 IPC 错误对象（新增 code_name，前端只读 detail，兼容）。
    pub fn to_ipc_value(&self) -> serde_json::Value {
        serde_json::json!({
            "code": self.code(),
            "code_name": self.code_name(),
            "message": self.to_string(),
            "detail": self.detail(),
        })
    }

    /// 构造非法输入错误。
    pub fn invalid<S: Into<String>>(msg: S) -> Self {
        AppError::InvalidInput(msg.into())
    }

    /// 构造未实现错误（router 未接通路由使用）。
    pub fn unimplemented<S: Into<String>>(route: S) -> Self {
        AppError::NotImplemented(format!("路由 {} 尚未在 Rust 后端实现", route.into()))
    }

    /// 构造“系统繁忙”错误（409 等价），供更新/修复等互斥场景使用。
    pub fn busy<S: Into<String>>(what: S) -> Self {
        AppError::Busy(format!(
            "当前有任务正在运行（{}），暂时无法执行此操作。怎么补：等待当前任务完成，或在任务面板停止任务。补完请重试当前操作。",
            what.into()
        ))
    }

    /// 构造细粒度资源冲突错误（Bug I / I-2）。
    ///
    /// 复用 BUSY code（1017）保持前端兼容，仅在 detail 中精确到「谁占用了哪个资源」，
    /// 避免旧文案笼统地把所有系统任务都当成同一互斥组。
    pub fn resource_conflict<W: Into<String>, H: Into<String>, R: Into<String>>(
        what: W,
        holder: H,
        resource: R,
    ) -> Self {
        AppError::Busy(format!(
            "无法启动「{}」：资源 {} 正被「{}」占用，两者需串行，请等待当前任务完成或在任务面板取消该任务后重试。",
            what.into(),
            resource.into(),
            holder.into()
        ))
    }

    /// 无 tela.exe：缺什么 + 装到哪 + 重试。
    pub fn engine_not_found<S: Into<String>>(what: S) -> Self {
        AppError::EngineNotFound(format!(
            "缺少 Tela 引擎（{}）。怎么补：将 tela.exe 放到 exe 同级 tela/bin/ 目录，或在『模型管家』中配置引擎路径。安装完成请重试当前操作。",
            what.into()
        ))
    }

    /// 无 FFmpeg：缺什么 + 修复入口/下载地址 + 重试。
    pub fn ffmpeg_missing<S: Into<String>>(what: S) -> Self {
        AppError::FfmpegMissing(format!(
            "缺少完整 FFmpeg（{}）。怎么补：点击『模型管家 → 修复环境 → 更新 FFmpeg』自动下载安装，或访问 https://www.gyan.dev/ffmpeg/builds/ 下载完整版放入 ffmpeg/。安装完成请重试当前操作。",
            what.into()
        ))
    }

    /// 通用网络不可用：缺什么 + 排查方向 + 重试。
    pub fn network_unavailable<S: Into<String>>(what: S) -> Self {
        AppError::NetworkUnavailable(format!(
            "当前无法访问网络（{}）。怎么补：检查代理 / VPN / SSL 证书设置，确认可访问目标站点。网络恢复后请重试当前操作。",
            what.into()
        ))
    }

    /// 需要管理员权限：缺什么 + 可复制命令 + 重试。
    pub fn elevation_required<S: Into<String>>(what: S, command: &str) -> Self {
        AppError::ElevationRequired(format!(
            "需要管理员权限（{}）。怎么补：右键以管理员身份运行 Tela Studio，或手动执行：{} 。获得权限后请重试当前操作。",
            what.into(),
            command
        ))
    }

    /// 环境依赖缺失：缺什么 + 怎么补 + 重试。
    pub fn env_dep_missing<S: Into<String>, H: Into<String>>(what: S, how: H) -> Self {
        AppError::EnvDepMissing(format!(
            "缺少运行环境依赖：{}。怎么补：{}。安装完成后请重试当前操作。",
            what.into(),
            how.into()
        ))
    }

    /// 更新服务不可用（无网络且无缓存）。
    pub fn update_network_unavailable<S: Into<String>>(what: S) -> Self {
        AppError::UpdateNetworkUnavailable(format!(
            "无法获取更新信息且本机没有可用缓存（{}）。怎么补：检查网络后重试，或访问 https://github.com/ 的项目 Releases 页面手动下载。网络恢复后请重试当前操作。",
            what.into()
        ))
    }
}

impl Serialize for AppError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut state = serializer.serialize_struct("AppError", 4)?;
        state.serialize_field("code", &self.code())?;
        state.serialize_field("code_name", &self.code_name())?;
        state.serialize_field("message", &self.to_string())?;
        state.serialize_field("detail", &self.detail())?;
        state.end()
    }
}

impl From<anyhow::Error> for AppError {
    fn from(err: anyhow::Error) -> Self {
        AppError::Other(err.to_string())
    }
}

/// 统一 Result 别名。
pub type AppResult<T> = Result<T, AppError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_table_is_stable() {
        assert_eq!(AppError::Config("x".into()).code(), 1001);
        assert_eq!(AppError::Json(serde_json::from_str::<Value>("").unwrap_err()).code(), 1010);
        assert_eq!(AppError::engine_not_found("tela").code(), 1011);
        assert_eq!(AppError::ffmpeg_missing("抽帧").code(), 1012);
        assert_eq!(AppError::network_unavailable("LLM").code(), 1013);
        assert_eq!(AppError::elevation_required("防火墙", "netsh x").code(), 1014);
        assert_eq!(AppError::env_dep_missing("cuBLAS", "安装运行库").code(), 1015);
        assert_eq!(AppError::update_network_unavailable("check").code(), 1016);
        assert_eq!(AppError::busy("更新").code(), 1017);
        assert_eq!(AppError::resource_conflict("cuBLAS", "修复 FFmpeg", "bin/").code(), 1017);
        assert_eq!(AppError::Other("x".into()).code(), 1099);
    }

    #[test]
    fn code_name_mapping() {
        assert_eq!(AppError::ffmpeg_missing("x").code_name(), "FFMPEG_MISSING");
        assert_eq!(AppError::busy("x").code_name(), "BUSY");
        assert_eq!(AppError::engine_not_found("x").code_name(), "ENGINE_NOT_FOUND");
    }

    #[test]
    fn degraded_detail_has_three_parts() {
        let e = AppError::ffmpeg_missing("切镜检测");
        let d = e.detail();
        assert!(d.contains("缺少"), "detail 需说明缺什么: {}", d);
        assert!(d.contains("怎么补"), "detail 需说明怎么补: {}", d);
        assert!(d.contains("重试"), "detail 需说明补完重试: {}", d);
        let ipc = e.to_ipc_value();
        assert_eq!(ipc["code_name"], "FFMPEG_MISSING");
        assert!(ipc.get("detail").is_some());
    }

    use serde_json::Value;
}
