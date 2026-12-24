use crate::error::AppResult;
use crate::models::AppInfo;
use crate::platform::paths;

/// 「关于」页需要的信息：版本、数据目录、日志目录。
#[tauri::command]
pub fn app_info() -> AppResult<AppInfo> {
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        data_dir: paths::data_dir()?.to_string_lossy().to_string(),
        legacy_dir: Some(paths::legacy_dir().to_string_lossy().to_string()),
        log_path: paths::logs_dir()?.to_string_lossy().to_string(),
        repo_url: String::new(),
    })
}
