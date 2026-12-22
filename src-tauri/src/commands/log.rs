use std::path::PathBuf;

use crate::logging;

/// 前端把未捕获错误或关键事件写入同一份运行日志。
#[tauri::command]
pub fn log_frontend(level: String, message: String) {
    let level = match level.as_str() {
        "error" => "ERROR",
        "warn" => "WARN",
        _ => "INFO",
    };
    logging::write(level, "frontend", &message);
}

/// 日志目录；尚未创建时返回 None。
#[tauri::command]
pub fn log_directory() -> Option<String> {
    logging::path()
        .and_then(|path| path.parent().map(PathBuf::from))
        .map(|dir| dir.to_string_lossy().to_string())
}