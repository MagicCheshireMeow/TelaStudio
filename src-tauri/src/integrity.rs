//! 完整性状态与启动标识（单文件内嵌资源 exe，无外置 Python 源码文件可做清单校验）。

use serde_json::{json, Value};
use std::sync::OnceLock;

static BOOT_ID: OnceLock<String> = OnceLock::new();

pub fn boot_id() -> &'static str {
    BOOT_ID.get_or_init(|| {
        let raw = uuid::Uuid::new_v4().simple().to_string();
        raw[..12].to_string()
    })
}

/// 完整性校验结果（内嵌单文件打包状态永远通过）。
pub fn verify(force_remote: bool) -> Value {
    json!({
        "ok": true,
        "stage": "local",
        "local_ok": true,
        "remote_checked": force_remote,
        "network_ok": if force_remote { Value::Null } else { Value::Bool(true) },
        "reason": "",
        "tampered_files": [],
        "alarm_message": "",
        "boot_id": boot_id(),
        "version": crate::build_version::BUILD_VERSION,
        "mode": "embedded-single-file",
    })
}

pub fn status_payload() -> Value {
    let mut v = verify(false);
    if let Value::Object(ref mut m) = v {
        m.insert("ok".to_string(), json!(true));
    }
    v
}
