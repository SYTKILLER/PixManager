//! 统一持久化下载队列与批量确认 IPC 命令。

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::commands::{settings, subs};
use crate::core::integrity::{self, ArtworkIntegrityReport};
use crate::core::page_index::PageBasePreference;
use crate::core::scheduler::{
    self, BatchItemInput, ConfirmBatchReport, QueueRow, QueueSource, QueueSummary,
};
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueListResponse {
    pub items: Vec<QueueRow>,
    pub summary: QueueSummary,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QueueConfirmBatchRequest {
    pub source: QueueSource,
    pub filter_summary: Option<String>,
    pub items: Vec<BatchItemInput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QueueCheckIntegrityRequest {
    pub pixiv_ids: Vec<i64>,
    #[serde(default)]
    pub known_remote_counts: HashMap<i64, i64>,
}

#[tauri::command]
pub async fn queue_list(limit: Option<usize>) -> AppResult<QueueListResponse> {
    let max_rows = limit.unwrap_or(500).clamp(1, 5000);
    tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        let (items, summary) = scheduler::list_queue(&conn, max_rows)?;
        Ok(QueueListResponse { items, summary })
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn queue_confirm_batch(
    request: QueueConfirmBatchRequest,
) -> AppResult<ConfirmBatchReport> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        let active_account_id = settings::active_account_id().ok().flatten();
        let library_root = settings::image_source_dir().ok().flatten();
        scheduler::enqueue_confirmed_batch(
            &conn,
            request.source,
            active_account_id.as_deref(),
            library_root.as_deref(),
            request.filter_summary.as_deref(),
            &request.items,
        )
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn queue_action(action: String, pixiv_ids: Option<Vec<i64>>) -> AppResult<usize> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        scheduler::apply_queue_action(&conn, &action, pixiv_ids.as_deref())
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn queue_check_integrity(
    request: QueueCheckIntegrityRequest,
) -> AppResult<Vec<ArtworkIntegrityReport>> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        let library_root = settings::image_source_dir().ok().flatten();
        integrity::check_batch_integrity(
            &conn,
            &request.pixiv_ids,
            &request.known_remote_counts,
            library_root.as_deref().map(Path::new),
            PageBasePreference::Unknown,
        )
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}
