use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::error::{AppError, AppResult};

/// 运行时数据目录名。刻意用下划线风格且与旧项目目录名不同，
/// 避免任何工具把它误当成旧项目的 `Pixiv-Archive` 目录写进去。
pub const APP_DIR_NAME: &str = "pixmanager_desktop";

/// 新库文件名。**不叫 `archive.db`**，见 `03-数据模型与旧库兼容.md`。
pub const DB_FILE_NAME: &str = "library.db";

/// 旧项目目录的默认位置（只读来源）。
pub const DEFAULT_LEGACY_DIR: &str = r"D:\Little Tool\Pixiv-Archive";

/// WebView 授权、缓存和数据库必须在整个进程内使用同一个根目录。
/// run() 在创建 WebView 前首次调用，之后不再探测磁盘或重新选择目录。
pub fn data_dir() -> AppResult<PathBuf> {
    static ROOT: OnceLock<AppResult<PathBuf>> = OnceLock::new();
    resolve_once(&ROOT, || {
        let exe = std::env::current_exe().ok();
        select_data_dir(
            std::env::var("PIXMANAGER_DATA_DIR").ok().as_deref(),
            exe.as_deref().and_then(Path::parent),
            std::env::var_os("APPDATA").map(PathBuf::from),
        )
    })
}

fn resolve_once(
    root: &OnceLock<AppResult<PathBuf>>,
    select: impl FnOnce() -> AppResult<PathBuf>,
) -> AppResult<PathBuf> {
    root.get_or_init(select).clone()
}

fn select_data_dir(
    configured: Option<&str>,
    exe_dir: Option<&Path>,
    appdata: Option<PathBuf>,
) -> AppResult<PathBuf> {
    // 显式指定的目录不可用时直接报告错误，避免打开另一个资料库。
    if let Some(value) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        let dir = std::path::absolute(value)?;
        std::fs::create_dir_all(&dir)?;
        return Ok(dir);
    }

    if let Some(parent) = exe_dir {
        let dir = parent.join("data");
        if probe_writable(&dir).is_ok() {
            return Ok(dir);
        }
    }

    let base = appdata
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| AppError::internal("环境变量 APPDATA 缺失，无法定位数据目录"))?;
    let dir = std::path::absolute(base.join(APP_DIR_NAME))?;
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn probe_writable(dir: &Path) -> std::io::Result<()> {
    use std::io::Write;

    std::fs::create_dir_all(dir)?;
    // 独占创建临时文件，退出作用域时只清理自身，避免多个启动进程互相干扰。
    let mut probe = tempfile::Builder::new()
        .prefix(".write-probe-")
        .tempfile_in(dir)?;
    probe.write_all(b"ok")
}

/// T04 的画廊查询接入后使用。
#[allow(dead_code)]
pub fn db_path() -> AppResult<PathBuf> {
    Ok(data_dir()?.join(DB_FILE_NAME))
}

pub fn thumbnails_dir() -> AppResult<PathBuf> {
    Ok(data_dir()?.join("thumbnails"))
}

pub fn metadata_dir() -> AppResult<PathBuf> {
    Ok(data_dir()?.join("metadata"))
}

pub fn avatars_dir() -> AppResult<PathBuf> {
    Ok(data_dir()?.join("avatars"))
}

pub fn logs_dir() -> AppResult<PathBuf> {
    Ok(data_dir()?.join("logs"))
}

pub fn legacy_dir() -> PathBuf {
    PathBuf::from(DEFAULT_LEGACY_DIR)
}

/// 建齐运行时目录。缺目录时 SQLite 与缩略图都会静默失败，所以启动时先铺好。
pub fn ensure_dirs() -> AppResult<()> {
    for dir in [
        data_dir()?,
        thumbnails_dir()?,
        metadata_dir()?,
        avatars_dir()?,
        logs_dir()?,
    ] {
        std::fs::create_dir_all(&dir)?;
    }
    Ok(())
}

/// 旧库是否存在。用于首启分支判断。
/// 旧库是否存在。用于首启分支判断。
#[allow(dead_code)]
pub fn has_legacy_db(dir: &Path) -> bool {
    dir.join("archive.db").is_file()
}

/// 删除某作品的派生物：缩略图与元数据 JSON。
///
/// 作品记录移除后，旧版元数据和同步时保存的原始详情都不再参与备份。
pub fn remove_side_files(data_dir: &Path, pixiv_id: i64) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    for path in [
        data_dir.join("thumbnails").join(format!("{pixiv_id}.jpg")),
        data_dir.join("metadata").join(format!("{pixiv_id}.json")),
        data_dir.join("raw").join(format!("{pixiv_id}.json")),
    ] {
        if path.is_file() && std::fs::remove_file(&path).is_ok() {
            removed.push(path);
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn configured_root_has_priority_and_never_silently_falls_back() {
        let tmp = tempfile::tempdir().unwrap();
        let configured = tmp.path().join("custom");
        let select = || select_data_dir(configured.to_str(), Some(tmp.path()), None);
        assert_eq!(select().unwrap(), configured);
        fs::remove_dir(&configured).unwrap();
        fs::write(&configured, b"blocked").unwrap();
        assert!(select().is_err());
        assert!(!tmp.path().join("data").exists());
    }

    #[test]
    fn concurrent_portable_probes_leave_existing_files_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path();
        let portable = parent.join("data");
        fs::create_dir(&portable).unwrap();
        let sentinel = portable.join(".write-probe");
        fs::write(&sentinel, b"existing").unwrap();
        std::thread::scope(|scope| {
            for _ in 0..16 {
                scope.spawn(|| {
                    let root = select_data_dir(Some(" "), Some(parent), None).unwrap();
                    assert_eq!(root, portable);
                });
            }
        });
        assert_eq!(fs::read(sentinel).unwrap(), b"existing");
        assert_eq!(fs::read_dir(portable).unwrap().count(), 1);
    }

    #[test]
    fn unavailable_portable_directory_uses_appdata_at_startup() {
        let tmp = tempfile::tempdir().unwrap();
        let fallback = tmp.path().join("roaming");
        fs::write(tmp.path().join("data"), b"blocked").unwrap();
        let selected = select_data_dir(None, Some(tmp.path()), Some(fallback.clone())).unwrap();
        assert_eq!(selected, fallback.join(APP_DIR_NAME));
        assert!(selected.is_dir());
        assert!(select_data_dir(None, Some(tmp.path()), None).is_err());
    }

    #[test]
    fn runtime_paths_stay_pinned_after_write_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let portable = tmp.path().join("data");
        let fallback = tmp.path().join("roaming");
        let root = OnceLock::new();
        let resolve = || {
            resolve_once(&root, || {
                select_data_dir(None, Some(tmp.path()), Some(fallback.clone()))
            })
            .unwrap()
        };
        assert_eq!(resolve(), portable);
        fs::remove_dir(&portable).unwrap();
        fs::write(&portable, b"blocked").unwrap();
        assert!(fs::create_dir_all(resolve().join("online_cache")).is_err());
        assert_eq!(resolve(), portable);
        assert!(!fallback.exists());
    }
}
