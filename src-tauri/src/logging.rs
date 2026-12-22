//! 运行日志：每次启动在 data/logs 下新建一个文件，保留最近 N 个。
//! 只记录诊断信息，绝不写入 token、密码等敏感字段。

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static LOG: OnceLock<Mutex<File>> = OnceLock::new();
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

const KEEP_FILES: usize = 20;

/// 初始化日志文件。失败时静默降级为仅 stderr，不影响应用启动。
pub fn init() -> Option<PathBuf> {
    let dir = crate::platform::paths::data_dir().ok()?.join("logs");
    std::fs::create_dir_all(&dir).ok()?;

    let name = format!("pixmanager-{}.log", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let path = dir.join(name);
    let file = OpenOptions::new().create(true).append(true).open(&path).ok()?;
    let _ = LOG_PATH.set(path.clone());
    let _ = LOG.set(Mutex::new(file));
    // 先建本次文件再清理：文件名按时间排序，本次一定是最新的，
    // 这样目录里始终最多 20 个（含本次），不会变成「保留 20 个旧的 + 本次」。
    prune_old(&dir, KEEP_FILES);

    write(
        "INFO",
        "app",
        &format!(
            "启动 v{} | data={} | debug={}",
            env!("CARGO_PKG_VERSION"),
            dir.display(),
            cfg!(debug_assertions)
        ),
    );
    Some(path)
}

/// 写一行日志：文件 + stderr。未初始化时只写 stderr。
pub fn write(level: &str, tag: &str, message: &str) {
    let line = format!(
        "[{}] [{}] [{}] {}\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
        level,
        tag,
        message
    );
    if let Some(lock) = LOG.get() {
        if let Ok(mut file) = lock.lock() {
            let _ = file.write_all(line.as_bytes());
            let _ = file.flush();
        }
    }
    eprint!("{line}");
}

pub fn path() -> Option<PathBuf> {
    LOG_PATH.get().cloned()
}

/// 只保留按文件名排序最新的 keep 个 .log
fn prune_old(dir: &Path, keep: usize) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = read
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("log"))
        .collect();
    files.sort();
    if files.len() > keep {
        for path in &files[..files.len() - keep] {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pixowo-log-test-{tag}-{}-{}",
            std::process::id(),
            chrono::Local::now().format("%Y%m%d%H%M%S%f")
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    /// 超过上限时只保留文件名排序靠后的 keep 个。
    #[test]
    fn prune_old_keeps_latest_files() {
        let dir = unique_dir("prune");
        for index in 0..25 {
            std::fs::write(dir.join(format!("pixowo-20240101-0000{index:02}.log")), b"x")
                .expect("write log");
        }
        std::fs::write(dir.join("notes.txt"), b"not a log").expect("write txt");

        prune_old(&dir, KEEP_FILES);

        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        assert_eq!(left.len(), KEEP_FILES + 1, "20 个日志 + 1 个非日志文件");
        assert!(
            !left.iter().any(|name| name.ends_with("000000.log")),
            "最旧的日志应被删除：{left:?}"
        );
        assert!(left.contains(&"notes.txt".to_string()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}