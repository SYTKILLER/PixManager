//! 本地非结构化图库整理工作台 IPC 命令（Stage 7）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, State};

use crate::commands::{archive as archive_cmd, subs};
use crate::core::journal::{self, ArtworkLocks, UndoReport};
use crate::core::organizer::{
    self, FileConflictRecord, OrganizeExecutionReport, OrganizePlan, OrganizePlanPreview,
    OrganizeRequest,
};
use crate::error::{AppError, AppResult};
use crate::platform::paths;

/// 整理执行实时进度事件名（与 `src/lib/ipc.ts` 的 `EVENT.organizerProgress` 保持一致）。
pub const ORGANIZER_PROGRESS_EVENT: &str = "organizer-progress";

/// 缓存最近冻结的 Dry-Run 计划（按 `plan_id` 索引）与运行中取消令牌。
#[derive(Default)]
pub struct OrganizerState {
    plans: Mutex<HashMap<String, OrganizePlan>>,
    active_cancel: Mutex<Option<Arc<AtomicBool>>>,
}

#[tauri::command]
pub async fn organizer_dry_run(
    state: State<'_, OrganizerState>,
    request: OrganizeRequest,
) -> AppResult<OrganizePlanPreview> {
    let plan = tauri::async_runtime::spawn_blocking(move || {
        let rules = archive_cmd::load_rules()?;
        let conn = subs::open_library().ok();
        let data_dir = paths::data_dir().ok();
        organizer::build_plan(&request, &rules, conn.as_deref(), data_dir.as_deref())
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))??;

    let preview = plan.to_preview();
    if let Ok(mut guard) = state.plans.lock() {
        // 仅保留最近 3 份冻结计划，避免大库多次预演占用过多内存
        if guard.len() >= 3 {
            guard.clear();
        }
        guard.insert(plan.plan_id.clone(), plan);
    }
    Ok(preview)
}

#[tauri::command]
pub async fn organizer_export_plan(
    state: State<'_, OrganizerState>,
    plan_id: String,
    output_path: String,
) -> AppResult<String> {
    let csv = {
        let guard = state
            .plans
            .lock()
            .map_err(|_| AppError::internal("整理状态锁异常"))?;
        let plan = guard
            .get(&plan_id)
            .ok_or_else(|| AppError::not_found("未找到对应的预演计划，请重新执行 Dry-Run"))?;
        plan.to_csv()
    };
    let path = PathBuf::from(output_path.trim());
    if !path.is_absolute() {
        return Err(AppError::invalid("导出路径必须是绝对路径"));
    }
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, csv.as_bytes())?;
        Ok::<String, AppError>(path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn organizer_execute(
    app: AppHandle,
    state: State<'_, OrganizerState>,
    locks: State<'_, ArtworkLocks>,
    plan_id: String,
) -> AppResult<OrganizeExecutionReport> {
    let plan = {
        let guard = state
            .plans
            .lock()
            .map_err(|_| AppError::internal("整理状态锁异常"))?;
        guard
            .get(&plan_id)
            .cloned()
            .ok_or_else(|| AppError::not_found("未找到对应的预演计划，请重新执行 Dry-Run"))?
    };

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut active = state
            .active_cancel
            .lock()
            .map_err(|_| AppError::internal("取消标志锁异常"))?;
        if active.is_some() {
            return Err(AppError::invalid("已有整理任务正在执行，请等待完成或先取消"));
        }
        *active = Some(cancel.clone());
    }

    let locks_cloned = locks.inner().clone();
    let cancel_worker = cancel.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        let last_emit = Mutex::new(Instant::now() - Duration::from_secs(1));
        organizer::execute_plan(&conn, &locks_cloned, &plan, Some(&cancel_worker), |progress| {
            let is_done = progress.phase == "done";
            let should_emit = is_done
                || last_emit
                    .lock()
                    .map(|mut ts| {
                        if ts.elapsed() >= Duration::from_millis(150) {
                            *ts = Instant::now();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(true);
            if should_emit {
                let _ = app.emit(ORGANIZER_PROGRESS_EVENT, &progress);
            }
        })
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))
    .and_then(|r| r);

    if let Ok(mut active) = state.active_cancel.lock() {
        *active = None;
    }
    result
}

#[tauri::command]
pub fn organizer_cancel(state: State<'_, OrganizerState>) -> AppResult<bool> {
    let guard = state
        .active_cancel
        .lock()
        .map_err(|_| AppError::internal("取消标志锁异常"))?;
    if let Some(flag) = guard.as_ref() {
        flag.store(true, Ordering::Relaxed);
        return Ok(true);
    }
    Ok(false)
}

#[tauri::command]
pub async fn organizer_undo_job(job_id: String) -> AppResult<UndoReport> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        journal::undo_job(&conn, &job_id)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn organizer_list_conflicts(
    unresolved_only: Option<bool>,
    limit: Option<usize>,
) -> AppResult<Vec<FileConflictRecord>> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        organizer::list_conflicts(
            &conn,
            unresolved_only.unwrap_or(true),
            limit.unwrap_or(200).clamp(1, 2000),
        )
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn organizer_resolve_conflict(conflict_id: i64, resolution: String) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        organizer::resolve_conflict(&conn, conflict_id, &resolution)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}
