use std::path::PathBuf;
use std::time::{Duration, Instant};

use tauri::{AppHandle, State};

use super::scanner::{self, ScanOptions, ScanReport};
use super::task::{TaskKind, TaskRegistry, TaskUpdate};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::platform::paths;

/// 进度节流间隔：扫描很快时没必要每张都发一次 IPC
const PROGRESS_THROTTLE: Duration = Duration::from_millis(100);

fn open_library() -> AppResult<db::LibraryConnection> {
    let path = paths::db_path()?;
    let data_dir = paths::data_dir()?;
    std::fs::create_dir_all(&data_dir)?;

    if !path.is_file() {
        // 首次扫描：建库并写入 schema
        db::init(&path)?;
        return db::open(&path);
    }

    let conn = db::open(&path)?;
    // 老库可能没有 images.path 索引：扫描按路径判重前先补上（幂等）
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_images_path ON images(path)",
        [],
    );
    Ok(conn)
}

/// 扫描目录入库，边扫边推 `task-progress` 进度。
///
/// 阻塞工作放在 `spawn_blocking` 里，避免 SQLite 与解码把 UI 线程占住；
/// 取消只需把共享标志置位，已入库的数据保留。
#[tauri::command]
pub async fn scan_directory(
    app: AppHandle,
    state: State<'_, TaskRegistry>,
    path: String,
    recursive: bool,
    generate_thumbnails: bool,
) -> AppResult<ScanReport> {
    // 每次执行都是一个独立任务：唯一 id 进注册表，同类扫描仍然互斥。
    // 守卫占位：正常返回、`?` 早退、panic 展开都会在 Drop 时落终态并释放槽位。
    let Some(slot) = state.begin_with_app(TaskKind::Scan, "准备扫描…", &app) else {
        return Err(AppError::invalid("已有任务在运行"));
    };

    let cancel = slot.cancel();
    let progress_task = slot.handle();
    let root = PathBuf::from(path);

    let result = match tauri::async_runtime::spawn_blocking(move || -> AppResult<ScanReport> {
        let conn = open_library()?;
        let data_dir = paths::data_dir()?;

        let options = ScanOptions {
            root,
            recursive,
            generate_thumbnails,
        };

        let mut last_emit = Instant::now() - PROGRESS_THROTTLE;

        scanner::scan(&conn, &data_dir, &options, &cancel, |update| {
            if last_emit.elapsed() < PROGRESS_THROTTLE {
                return;
            }
            progress_task.report(
                TaskUpdate::default()
                    .current(update.current)
                    .total(update.total)
                    .imported(update.imported)
                    .message(update.message),
            );
            last_emit = Instant::now();
        })
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(AppError::internal(format!("扫描任务异常退出: {error}"))),
    };

    match &result {
        // 取消是正常结束路径：已入库的数据保留，任务记「已取消」而不是失败
        Ok(report) if report.cancelled || slot.is_cancelled() => slot.cancelled(format!(
            "扫描已取消：入库 {} · 重复 {} · 失败 {}",
            report.imported, report.duplicates, report.errors
        )),
        Ok(report) => {
            slot.report(
                TaskUpdate::default()
                    .current(report.scanned)
                    .total(report.scanned)
                    .imported(report.imported)
                    .message("扫描完成"),
            );
            slot.succeed(format!(
                "扫描完成：入库 {} · 重复 {} · 失败 {}",
                report.imported, report.duplicates, report.errors
            ));
        }
        Err(error) => slot.fail(error.message.clone()),
    }

    result
}

/// 仅清理确认过的数据库记录，绝不调用删除源文件的流程。
#[tauri::command]
pub async fn clean_missing_images(
    app: AppHandle,
    state: State<'_, TaskRegistry>,
    entries: Vec<super::missing::MissingFile>,
) -> AppResult<()> {
    let Some(slot) = state.begin_with_app(TaskKind::Scan, "核对缺失文件…", &app) else {
        return Err(AppError::invalid("已有扫描任务在运行"));
    };
    let cancel = slot.cancel();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let root = default_scan_root()?.ok_or_else(|| AppError::invalid("未设置图片目录"))?;
        let options = ScanOptions { root: root.into(), recursive: true, generate_thumbnails: true };
        let conn = db::open(&paths::db_path()?)?;
        super::missing::cleanup(&conn, &paths::data_dir()?, &options, &entries, &cancel)
    }).await.map_err(|e| AppError::internal(format!("清理任务异常退出：{e}")))?;
    match &result {
        Ok(()) => slot.succeed("已清理缺失记录"),
        Err(error) if error.code == "CANCELLED" => slot.cancelled("已取消清理"),
        Err(error) => slot.fail(error.message.clone()),
    }
    result
}

/// 在资源管理器里定位文件，或者直接打开一个目录。
///
/// 文件用 `explorer /select,"path"`：它会打开父目录并选中目标文件。
/// 路径里如果带引号会破坏参数解析，先剔掉；目标不存在就直接报错，
/// 否则 explorer 会静默打开「此电脑」，用户以为按钮没生效。
#[tauri::command]
pub fn open_in_folder(path: String) -> AppResult<()> {
    let target = PathBuf::from(&path);
    // 目录也要支持：设置页「打开日志目录」是直接把目录本身打开。
    let is_dir = target.is_dir();
    if !is_dir && !target.is_file() {
        return Err(AppError::not_found(format!("文件不存在：{path}")));
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;

        // 必须用 raw_arg 手动拼：`Command::arg` 会给含空格的参数自动加引号，
        // 变成 `"/select,C:\My Files\a.jpg"`，explorer 认不出这个开关，
        // 于是退回到默认目录（文档）——正是"只定位到文档文件夹"的症状。
        // raw_arg 不转义，生成的命令行是 `explorer /select,"C:\My Files\a.jpg"`。
        let cleaned = path.replace('"', "");
        let arg = if is_dir {
            // 目录：直接打开它自己
            format!("\"{cleaned}\"")
        } else {
            format!("/select,\"{cleaned}\"")
        };
        std::process::Command::new("explorer")
            .raw_arg(arg)
            .spawn()
            .map_err(|error| AppError::internal(format!("调用资源管理器失败：{error}")))?;
        return Ok(());
    }

    #[cfg(not(target_os = "windows"))]
    {
        Err(AppError::internal("当前平台暂不支持在文件夹中定位"))
    }
}

/// 扫描对话框打开时预填的目录：用户在设置里配置的那一个。
/// 没配置就返回 None，前端据此提示「先去设置图片目录」。
#[tauri::command]
pub fn default_scan_root() -> AppResult<Option<String>> {
    super::settings::image_source_dir()
}

/// 打开系统文件选择器（数据包导入用）。
#[tauri::command]
pub async fn pick_file(app: AppHandle) -> AppResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt;

    let picked = app
        .dialog()
        .file()
        .add_filter("数据包", &["zip"])
        .blocking_pick_file();
    Ok(picked
        .and_then(|path| path.into_path().ok())
        .map(|path| path.to_string_lossy().to_string()))
}

/// 打开系统目录选择器。用 async 命令 + blocking 调用：blocking 版不能在
/// 主线程跑，async command 会落到 tokio 线程，正好满足。
#[tauri::command]
pub async fn pick_directory(app: AppHandle) -> AppResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt;

    let picked = app.dialog().file().blocking_pick_folder();
    Ok(picked
        .and_then(|path| path.into_path().ok())
        .map(|path| path.to_string_lossy().to_string()))
}