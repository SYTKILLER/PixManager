//! 双收藏流（public / private）双锚点自动增量同步核心引擎。
//!
//! 严格解决审查报告 P0-05 / P1-06：
//! - 扫描发现与实际下载彻底分离：`bookmark_sync_state` + `bookmark_sync_items`；
//! - 每个流维护 5-ID 锚点窗口，即使前 1–4 个收藏被删稿/取消收藏仍能精准刹车；
//! - 触发安全熔断页数（默认 20 页）且未命中锚点时，**禁止推进锚点**并保存 `resume_cursor`；
//! - 取消勾选默认标记为 `deferred`（下次提醒），只有显式忽略才标记 `ignored`；
//! - 按 `(account_id, restrict)` 严格隔离，切换账号不串号、单流失败不影响另一流。

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::AppResult;

pub const ANCHOR_WINDOW_SIZE: usize = 5;
pub const DEFAULT_MAX_SYNC_PAGES: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStateView {
    pub account_id: String,
    pub restrict: String,
    pub anchor_window: Vec<i64>,
    pub last_synced_at: Option<String>,
    pub last_scan_status: Option<String>,
    pub resume_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredBookmark {
    pub pixiv_id: i64,
    pub title: String,
    pub author_name: String,
    pub thumb_url: Option<String>,
    pub page_count: i64,
    pub is_r18: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncItemView {
    pub pixiv_id: i64,
    pub restrict: String,
    pub title: Option<String>,
    pub author_name: Option<String>,
    pub thumb_url: Option<String>,
    pub page_count: Option<i64>,
    pub is_r18: bool,
    pub status: String,
    pub first_seen_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamSyncOutcome {
    pub restrict: String,
    pub pages_scanned: usize,
    pub new_discovered: usize,
    pub hit_anchor: bool,
    pub circuit_breaker_hit: bool,
    pub anchor_advanced: bool,
    pub error: Option<String>,
}

/// 逐条扫描一页收藏 ID，遇到锚点窗口内任意 ID 即刹车。
/// 返回 `(本页新增 ID 列表, 是否命中锚点)`。
pub fn evaluate_page_against_anchor(page_ids: &[i64], anchor_window: &[i64]) -> (Vec<i64>, bool) {
    let anchors: HashSet<i64> = anchor_window.iter().copied().collect();
    let mut newer = Vec::new();
    for &id in page_ids {
        if anchors.contains(&id) {
            return (newer, true);
        }
        newer.push(id);
    }
    (newer, false)
}

/// 裁剪并去重至最多 `ANCHOR_WINDOW_SIZE` 个 ID（保持原始顺序）。
pub fn normalize_anchor_window(ids: &[i64]) -> Vec<i64> {
    let mut seen = HashSet::new();
    ids.iter()
        .copied()
        .filter(|id| *id > 0 && seen.insert(*id))
        .take(ANCHOR_WINDOW_SIZE)
        .collect()
}

pub fn get_sync_state(
    conn: &Connection,
    account_id: &str,
    restrict: &str,
) -> AppResult<Option<SyncStateView>> {
    let row = conn
        .query_row(
            "SELECT account_id, restrict, anchor_window_json, last_synced_at, last_scan_status, resume_cursor
               FROM bookmark_sync_state
              WHERE account_id = ?1 AND restrict = ?2",
            params![account_id, restrict],
            |r| {
                let json: String = r.get(2)?;
                let anchor_window = serde_json::from_str::<Vec<i64>>(&json).unwrap_or_default();
                Ok(SyncStateView {
                    account_id: r.get(0)?,
                    restrict: r.get(1)?,
                    anchor_window,
                    last_synced_at: r.get(3)?,
                    last_scan_status: r.get(4)?,
                    resume_cursor: r.get(5)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub fn list_sync_states(conn: &Connection, account_id: &str) -> AppResult<Vec<SyncStateView>> {
    let mut stmt = conn.prepare(
        "SELECT account_id, restrict, anchor_window_json, last_synced_at, last_scan_status, resume_cursor
           FROM bookmark_sync_state
          WHERE account_id = ?1
          ORDER BY restrict ASC",
    )?;
    let rows = stmt
        .query_map([account_id], |r| {
            let json: String = r.get(2)?;
            let anchor_window = serde_json::from_str::<Vec<i64>>(&json).unwrap_or_default();
            Ok(SyncStateView {
                account_id: r.get(0)?,
                restrict: r.get(1)?,
                anchor_window,
                last_synced_at: r.get(3)?,
                last_scan_status: r.get(4)?,
                resume_cursor: r.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 显式设置或初始化某条收藏流的锚点窗口（空列表也可正常初始化）。
pub fn set_anchor_window(
    conn: &Connection,
    account_id: &str,
    restrict: &str,
    window_ids: &[i64],
    status_label: &str,
) -> AppResult<SyncStateView> {
    let window = normalize_anchor_window(window_ids);
    let json = serde_json::to_string(&window).unwrap_or_else(|_| "[]".to_string());
    conn.execute(
        "INSERT INTO bookmark_sync_state
            (account_id, restrict, anchor_window_json, last_synced_at, last_scan_status, resume_cursor, updated_at)
         VALUES (?1, ?2, ?3, datetime('now'), ?4, NULL, datetime('now'))
         ON CONFLICT(account_id, restrict) DO UPDATE SET
            anchor_window_json = excluded.anchor_window_json,
            last_synced_at = excluded.last_synced_at,
            last_scan_status = excluded.last_scan_status,
            resume_cursor = NULL,
            updated_at = datetime('now')",
        params![account_id, restrict, json, status_label],
    )?;
    Ok(SyncStateView {
        account_id: account_id.to_string(),
        restrict: restrict.to_string(),
        anchor_window: window,
        last_synced_at: None,
        last_scan_status: Some(status_label.to_string()),
        resume_cursor: None,
    })
}

/// 原子持久化单条收藏流的扫描结果，并严格按收敛条件决定是否推进锚点。
#[allow(clippy::too_many_arguments)]
pub fn apply_stream_scan_result(
    conn: &Connection,
    account_id: &str,
    restrict: &str,
    collected: &[DiscoveredBookmark],
    new_top_window: &[i64],
    hit_anchor: bool,
    reached_end: bool,
    resume_cursor: Option<&str>,
    max_pages_hit: bool,
    pages_scanned: usize,
) -> AppResult<StreamSyncOutcome> {
    let tx = conn.unchecked_transaction()?;
    let mut new_discovered = 0usize;

    for item in collected {
        // 已标记 ignored/queued/completed 的记录不得被重新置回 discovered！
        let existing: Option<String> = tx
            .query_row(
                "SELECT status FROM bookmark_sync_items
                  WHERE account_id = ?1 AND restrict = ?2 AND pixiv_id = ?3",
                params![account_id, restrict, item.pixiv_id],
                |r| r.get(0),
            )
            .optional()?;
        if existing.is_none() {
            tx.execute(
                "INSERT INTO bookmark_sync_items
                    (account_id, restrict, pixiv_id, title, author_name, thumb_url, page_count, is_r18, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'discovered')",
                params![
                    account_id,
                    restrict,
                    item.pixiv_id,
                    item.title,
                    item.author_name,
                    item.thumb_url,
                    item.page_count,
                    i64::from(item.is_r18),
                ],
            )?;
            new_discovered += 1;
        }
    }

    let converged = hit_anchor || reached_end;
    let circuit_breaker_hit = !converged && max_pages_hit;
    let mut anchor_advanced = false;

    if converged {
        let normalized_top = normalize_anchor_window(new_top_window);
        if !normalized_top.is_empty() {
            let json = serde_json::to_string(&normalized_top).unwrap_or_else(|_| "[]".to_string());
            tx.execute(
                "INSERT INTO bookmark_sync_state
                    (account_id, restrict, anchor_window_json, last_synced_at, last_scan_status, resume_cursor, updated_at)
                 VALUES (?1, ?2, ?3, datetime('now'), 'ok', NULL, datetime('now'))
                 ON CONFLICT(account_id, restrict) DO UPDATE SET
                    anchor_window_json = excluded.anchor_window_json,
                    last_synced_at = datetime('now'),
                    last_scan_status = 'ok',
                    resume_cursor = NULL,
                    updated_at = datetime('now')",
                params![account_id, restrict, json],
            )?;
            anchor_advanced = true;
        } else {
            tx.execute(
                "UPDATE bookmark_sync_state
                    SET last_synced_at = datetime('now'),
                        last_scan_status = 'ok',
                        resume_cursor = NULL,
                        updated_at = datetime('now')
                  WHERE account_id = ?1 AND restrict = ?2",
                params![account_id, restrict],
            )?;
        }
    } else if circuit_breaker_hit {
        // 严禁在触发熔断时推进锚点！仅保存断点游标供继续扫描。
        tx.execute(
            "UPDATE bookmark_sync_state
                SET last_scan_status = 'circuit_breaker',
                    resume_cursor = ?3,
                    updated_at = datetime('now')
              WHERE account_id = ?1 AND restrict = ?2",
            params![account_id, restrict, resume_cursor],
        )?;
    }

    tx.commit()?;

    Ok(StreamSyncOutcome {
        restrict: restrict.to_string(),
        pages_scanned,
        new_discovered,
        hit_anchor,
        circuit_breaker_hit,
        anchor_advanced,
        error: if circuit_breaker_hit {
            Some("已达到单次检查安全页数上限且未命中旧节点，已停止推进锚点以避免误下历史收藏。".to_string())
        } else {
            None
        },
    })
}

/// 列出指定账号下所有待确认处理的候选作品（`discovered` + `deferred`）。
pub fn list_pending_sync_items(conn: &Connection, account_id: &str) -> AppResult<Vec<SyncItemView>> {
    let mut stmt = conn.prepare(
        "SELECT pixiv_id, restrict, title, author_name, thumb_url, page_count, COALESCE(is_r18, 0),
                status, first_seen_at
           FROM bookmark_sync_items
          WHERE account_id = ?1
            AND status IN ('discovered', 'deferred')
          ORDER BY first_seen_at DESC, id ASC",
    )?;
    let rows = stmt
        .query_map([account_id], |r| {
            Ok(SyncItemView {
                pixiv_id: r.get(0)?,
                restrict: r.get(1)?,
                title: r.get(2)?,
                author_name: r.get(3)?,
                thumb_url: r.get(4)?,
                page_count: r.get(5)?,
                is_r18: r.get::<_, i64>(6)? != 0,
                status: r.get(7)?,
                first_seen_at: r.get(8)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 批量更新候选作品状态（`queued` / `deferred` / `ignored` / `completed` / `failed` / `unavailable`）。
pub fn mark_sync_items_status(
    conn: &Connection,
    account_id: &str,
    pixiv_ids: &[i64],
    status: &str,
) -> AppResult<usize> {
    if pixiv_ids.is_empty() {
        return Ok(0);
    }
    let mut total = 0usize;
    for chunk in pixiv_ids.chunks(500) {
        let ph = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "UPDATE bookmark_sync_items
                SET status = ?1, updated_at = datetime('now')
              WHERE account_id = ?2
                AND pixiv_id IN ({ph})"
        );
        let mut values = Vec::with_capacity(chunk.len() + 2);
        values.push(rusqlite::types::Value::Text(status.to_string()));
        values.push(rusqlite::types::Value::Text(account_id.to_string()));
        for id in chunk {
            values.push(rusqlite::types::Value::Integer(*id));
        }
        total += conn.execute(&sql, rusqlite::params_from_iter(values.iter()))?;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn setup() -> db::LibraryConnection {
        let dir = crate::db::tests::temp_dir("bookmark-sync");
        db::init(&dir.join("library.db")).unwrap()
    }

    fn item(id: i64) -> DiscoveredBookmark {
        DiscoveredBookmark {
            pixiv_id: id,
            title: format!("Work {id}"),
            author_name: "Artist".into(),
            thumb_url: None,
            page_count: 1,
            is_r18: false,
        }
    }

    #[test]
    fn initializes_empty_and_large_lists_with_5_id_window() {
        let conn = setup();
        let empty = set_anchor_window(&conn, "a1", "public", &[], "initialized_empty").unwrap();
        assert!(empty.anchor_window.is_empty());

        let ids: Vec<i64> = (1000..1010).rev().collect();
        let state = set_anchor_window(&conn, "a1", "public", &ids, "initialized").unwrap();
        assert_eq!(state.anchor_window, vec![1009, 1008, 1007, 1006, 1005]);
        assert!(list_pending_sync_items(&conn, "a1").unwrap().is_empty());
    }

    #[test]
    fn anchor_window_survives_deleting_1_to_4_top_items() {
        let anchor = vec![100, 99, 98, 97, 96];
        // 删除了 100, 99, 98, 97，只剩下第 5 个锚点 96，依然能精准刹车！
        let page = vec![105, 104, 103, 96, 95, 94];
        let (newer, hit) = evaluate_page_against_anchor(&page, &anchor);
        assert!(hit);
        assert_eq!(newer, vec![105, 104, 103]);
    }

    #[test]
    fn circuit_breaker_never_advances_anchor_and_saves_cursor() {
        let conn = setup();
        set_anchor_window(&conn, "a1", "public", &[50, 49, 48, 47, 46], "initialized").unwrap();

        let collected = vec![item(90), item(89)];
        let outcome = apply_stream_scan_result(
            &conn,
            "a1",
            "public",
            &collected,
            &[90, 89, 88, 87, 86],
            false,
            false,
            Some("cursor-page-21"),
            true,
            20,
        )
        .unwrap();
        assert!(outcome.circuit_breaker_hit);
        assert!(!outcome.anchor_advanced);

        let st = get_sync_state(&conn, "a1", "public").unwrap().unwrap();
        assert_eq!(st.anchor_window, vec![50, 49, 48, 47, 46], "触发熔断严禁推进锚点");
        assert_eq!(st.resume_cursor.as_deref(), Some("cursor-page-21"));
        assert_eq!(list_pending_sync_items(&conn, "a1").unwrap().len(), 2);
    }

    #[test]
    fn deferred_items_keep_reminding_while_ignored_stay_silenced_and_accounts_isolated() {
        let conn = setup();
        set_anchor_window(&conn, "a1", "public", &[10, 9, 8, 7, 6], "initialized").unwrap();

        apply_stream_scan_result(
            &conn,
            "a1",
            "public",
            &[item(12), item(11)],
            &[12, 11, 10, 9, 8],
            true,
            false,
            None,
            false,
            1,
        )
        .unwrap();

        // 12 被取消勾选暂缓（deferred），11 被显式永久忽略（ignored）
        mark_sync_items_status(&conn, "a1", &[12], "deferred").unwrap();
        mark_sync_items_status(&conn, "a1", &[11], "ignored").unwrap();

        // 再次扫描即使重新出现 11，也不得恢复提醒；12 仍在待提醒列表里！
        apply_stream_scan_result(
            &conn,
            "a1",
            "public",
            &[item(11), item(13)],
            &[13, 12, 11, 10, 9],
            true,
            false,
            None,
            false,
            1,
        )
        .unwrap();

        let pending_a1: Vec<i64> = list_pending_sync_items(&conn, "a1")
            .unwrap()
            .into_iter()
            .map(|x| x.pixiv_id)
            .collect();
        assert!(pending_a1.contains(&12), "暂缓项下次检查仍须提醒");
        assert!(pending_a1.contains(&13));
        assert!(!pending_a1.contains(&11), "已显式忽略项不得重新提醒");

        // 账号隔离：a2 看不到 a1 的任何状态或候选
        assert!(list_sync_states(&conn, "a2").unwrap().is_empty());
        assert!(list_pending_sync_items(&conn, "a2").unwrap().is_empty());
    }
}
