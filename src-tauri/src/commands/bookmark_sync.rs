//! 双收藏流（public / private）双锚点自动增量同步 IPC 命令。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::commands::{settings, subs};
use crate::core::bookmark_sync::{
    self, DEFAULT_MAX_SYNC_PAGES, DiscoveredBookmark, StreamSyncOutcome, SyncItemView,
    SyncStateView,
};
use crate::core::integrity::{self, ArtworkIntegrityReport};
use crate::core::page_index::PageBasePreference;
use crate::error::{AppError, AppResult};
use crate::net::pixiv::PixivClient;

#[derive(Debug, Clone, Serialize)]
pub struct BookmarkSyncStatusResponse {
    pub initialized: bool,
    pub account_id: Option<String>,
    pub states: Vec<SyncStateView>,
    pub pending_count: usize,
    pub has_circuit_breaker: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BookmarkSyncCheckResponse {
    pub states: Vec<SyncStateView>,
    pub outcomes: Vec<StreamSyncOutcome>,
    pub pending_items: Vec<SyncItemView>,
    pub integrity_reports: Vec<ArtworkIntegrityReport>,
    pub has_circuit_breaker: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetAnchorRequest {
    pub restrict: String,
    pub window_ids: Vec<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResolveSyncItemsRequest {
    #[serde(default)]
    pub queued_ids: Vec<i64>,
    #[serde(default)]
    pub deferred_ids: Vec<i64>,
    #[serde(default)]
    pub ignored_ids: Vec<i64>,
}

fn require_account_id() -> AppResult<String> {
    settings::active_account_id()?
        .ok_or_else(|| AppError::invalid("当前没有已登录的 Pixiv 账号"))
}

#[tauri::command]
pub async fn bookmark_sync_status() -> AppResult<BookmarkSyncStatusResponse> {
    tauri::async_runtime::spawn_blocking(|| {
        let Some(account_id) = settings::active_account_id()? else {
            return Ok(BookmarkSyncStatusResponse {
                initialized: false,
                account_id: None,
                states: Vec::new(),
                pending_count: 0,
                has_circuit_breaker: false,
            });
        };
        let conn = subs::open_library()?;
        let states = bookmark_sync::list_sync_states(&conn, &account_id)?;
        let pending = bookmark_sync::list_pending_sync_items(&conn, &account_id)?;
        let has_cb = states
            .iter()
            .any(|s| s.last_scan_status.as_deref() == Some("circuit_breaker"));
        Ok(BookmarkSyncStatusResponse {
            initialized: !states.is_empty(),
            account_id: Some(account_id),
            states,
            pending_count: pending.len(),
            has_circuit_breaker: has_cb,
        })
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

/// 一键以当前公开+私密收藏顶部前 5 个作品初始化双锚点（不下载任何历史旧收藏）。
#[tauri::command]
pub async fn bookmark_sync_init_top() -> AppResult<BookmarkSyncStatusResponse> {
    let account_id = require_account_id()?;
    let client = PixivClient::from_settings()?;
    let (self_uid, _) = client.self_user().await?;

    let mut states = Vec::new();
    for restrict in ["public", "private"] {
        match client.user_bookmarks(self_uid, restrict, None).await {
            Ok((illusts, _)) => {
                let ids: Vec<i64> = illusts.into_iter().map(|i| i.pixiv_id).collect();
                let label = if ids.is_empty() {
                    "initialized_empty"
                } else {
                    "initialized"
                };
                let conn = subs::open_library()?;
                states.push(bookmark_sync::set_anchor_window(
                    &conn,
                    &account_id,
                    restrict,
                    &ids,
                    label,
                )?);
            }
            Err(err) => {
                let conn = subs::open_library()?;
                if let Some(existing) = bookmark_sync::get_sync_state(&conn, &account_id, restrict)? {
                    states.push(existing);
                } else {
                    return Err(AppError::internal(format!(
                        "初始化{restrict}收藏同步起点失败：{}",
                        err.message
                    )));
                }
            }
        }
    }

    Ok(BookmarkSyncStatusResponse {
        initialized: !states.is_empty(),
        account_id: Some(account_id),
        states,
        pending_count: 0,
        has_circuit_breaker: false,
    })
}

/// 从收藏列表中右键选定的作品及其更早邻近作品设置同步起点。
#[tauri::command]
pub async fn bookmark_sync_set_anchor(request: SetAnchorRequest) -> AppResult<SyncStateView> {
    if request.restrict != "public" && request.restrict != "private" {
        return Err(AppError::invalid("收藏类型必须是 public 或 private"));
    }
    let account_id = require_account_id()?;
    tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        bookmark_sync::set_anchor_window(
            &conn,
            &account_id,
            &request.restrict,
            &request.window_ids,
            "manual_anchor",
        )
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

/// 执行一次公开 + 私密双流独立增量扫描（绝不自动开始下载）。
#[tauri::command]
pub async fn bookmark_sync_check(max_pages: Option<usize>) -> AppResult<BookmarkSyncCheckResponse> {
    let account_id = require_account_id()?;
    let limit_pages = max_pages.unwrap_or(DEFAULT_MAX_SYNC_PAGES).clamp(1, 50);
    let client = PixivClient::from_settings()?;
    let (self_uid, _) = client.self_user().await?;

    let mut outcomes = Vec::new();
    for restrict in ["public", "private"] {
        let existing = {
            let conn = subs::open_library()?;
            bookmark_sync::get_sync_state(&conn, &account_id, restrict)?
        };
        let Some(state) = existing else {
            outcomes.push(StreamSyncOutcome {
                restrict: restrict.to_string(),
                pages_scanned: 0,
                new_discovered: 0,
                hit_anchor: false,
                circuit_breaker_hit: false,
                anchor_advanced: false,
                error: Some("尚未初始化同步起点".to_string()),
            });
            continue;
        };

        let anchor_window = state.anchor_window.clone();
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        let mut collected: Vec<DiscoveredBookmark> = Vec::new();
        let mut new_top_window: Vec<i64> = Vec::new();
        let mut pages_scanned = 0usize;
        let mut hit_anchor = false;
        let mut reached_end = false;
        let mut stream_err: Option<String> = None;

        while pages_scanned < limit_pages {
            match client
                .user_bookmarks(self_uid, restrict, cursor.as_deref())
                .await
            {
                Ok((page, next)) => {
                    pages_scanned += 1;
                    if new_top_window.is_empty() {
                        new_top_window = page.iter().map(|i| i.pixiv_id).collect();
                    }
                    let page_ids: Vec<i64> = page.iter().map(|i| i.pixiv_id).collect();
                    let (newer_ids, matched) =
                        bookmark_sync::evaluate_page_against_anchor(&page_ids, &anchor_window);
                    let newer_set: HashSet<i64> = newer_ids.into_iter().collect();
                    for item in page {
                        if newer_set.contains(&item.pixiv_id) {
                            collected.push(DiscoveredBookmark {
                                pixiv_id: item.pixiv_id,
                                title: item.title,
                                author_name: item.author_name,
                                thumb_url: None,
                                page_count: item.page_count,
                                is_r18: false,
                            });
                        }
                    }
                    if matched {
                        hit_anchor = true;
                        break;
                    }
                    let Some(next_url) = next else {
                        reached_end = true;
                        break;
                    };
                    if !seen_cursors.insert(next_url.clone()) {
                        stream_err = Some("收藏接口返回重复分页游标，已停止扫描".to_string());
                        break;
                    }
                    cursor = Some(next_url);
                }
                Err(err) => {
                    stream_err = Some(err.message);
                    break;
                }
            }
        }

        if let Some(err_msg) = stream_err {
            // 单流失败绝不推进锚点，也不影响另一条收藏流！
            outcomes.push(StreamSyncOutcome {
                restrict: restrict.to_string(),
                pages_scanned,
                new_discovered: 0,
                hit_anchor: false,
                circuit_breaker_hit: false,
                anchor_advanced: false,
                error: Some(err_msg),
            });
            continue;
        }

        let max_pages_hit = pages_scanned >= limit_pages && !hit_anchor && !reached_end;
        let conn = subs::open_library()?;
        let outcome = bookmark_sync::apply_stream_scan_result(
            &conn,
            &account_id,
            restrict,
            &collected,
            &new_top_window,
            hit_anchor,
            reached_end,
            cursor.as_deref(),
            max_pages_hit,
            pages_scanned,
        )?;
        outcomes.push(outcome);
    }

    build_check_response(&account_id, outcomes)
}

#[tauri::command]
pub async fn bookmark_sync_pending() -> AppResult<BookmarkSyncCheckResponse> {
    let account_id = require_account_id()?;
    build_check_response(&account_id, Vec::new())
}

#[tauri::command]
pub async fn bookmark_sync_resolve(request: ResolveSyncItemsRequest) -> AppResult<usize> {
    let account_id = require_account_id()?;
    tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        let mut total = 0usize;
        total += bookmark_sync::mark_sync_items_status(&conn, &account_id, &request.queued_ids, "queued")?;
        total += bookmark_sync::mark_sync_items_status(&conn, &account_id, &request.deferred_ids, "deferred")?;
        total += bookmark_sync::mark_sync_items_status(&conn, &account_id, &request.ignored_ids, "ignored")?;
        Ok(total)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

fn build_check_response(
    account_id: &str,
    outcomes: Vec<StreamSyncOutcome>,
) -> AppResult<BookmarkSyncCheckResponse> {
    let conn = subs::open_library()?;
    let states = bookmark_sync::list_sync_states(&conn, account_id)?;
    let pending_items = bookmark_sync::list_pending_sync_items(&conn, account_id)?;
    let ids: Vec<i64> = pending_items.iter().map(|i| i.pixiv_id).collect();
    let mut known_remote = HashMap::new();
    for item in &pending_items {
        if let Some(pc) = item.page_count.filter(|&c| c > 0) {
            known_remote.insert(item.pixiv_id, pc);
        }
    }
    let library_root = settings::image_source_dir().ok().flatten();
    let integrity_reports = integrity::check_batch_integrity(
        &conn,
        &ids,
        &known_remote,
        library_root.as_deref().map(Path::new),
        PageBasePreference::Unknown,
    )?;
    let has_circuit_breaker = states
        .iter()
        .any(|s| s.last_scan_status.as_deref() == Some("circuit_breaker"));
    Ok(BookmarkSyncCheckResponse {
        states,
        outcomes,
        pending_items,
        integrity_reports,
        has_circuit_breaker,
    })
}
