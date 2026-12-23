//! 统一下载调度器与批次确认硬门禁（DownloadScheduler）。
//!
//! 解决审查报告 P0-06 / P1-04 / P1-05：
//! - 所有下载来源（manual / text_import / bookmark_batch / auto_sync / subscription / repair）统一入库；
//! - 大批量来源关联 `download_batches`，后端强制校验 `confirmed_at IS NOT NULL` 才允许领取；
//! - 严格按来源、账号、图库根目录隔离，防止订阅任务误吞手动/批量/暂停任务；
//! - 完整状态机与分类退避（429 全局限速、登录失效暂停该账号、磁盘已满暂停写入、打包失败保留散图）。

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueSource {
    Manual,
    TextImport,
    BookmarkBatch,
    AutoSync,
    Subscription,
    Repair,
}

impl QueueSource {
    pub fn as_str(self) -> &'static str {
        match self {
            QueueSource::Manual => "manual",
            QueueSource::TextImport => "text_import",
            QueueSource::BookmarkBatch => "bookmark_batch",
            QueueSource::AutoSync => "auto_sync",
            QueueSource::Subscription => "subscription",
            QueueSource::Repair => "repair",
        }
    }

    pub fn requires_confirmation(self) -> bool {
        matches!(
            self,
            QueueSource::TextImport | QueueSource::BookmarkBatch | QueueSource::AutoSync
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueErrorKind {
    NetworkTimeout,
    RateLimited429,
    AuthExpired,
    NotFound,
    DiskFull,
    FileLocked,
    PackFailed,
    DbError,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItemInput {
    pub pixiv_id: i64,
    pub title: Option<String>,
    pub thumb_url: Option<String>,
    pub is_r18: bool,
    pub remote_page_count: Option<i64>,
    pub missing_pages: Option<Vec<i64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfirmBatchReport {
    pub batch_id: i64,
    pub enqueued: usize,
    pub skipped_existing: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueRow {
    pub id: i64,
    pub pixiv_id: i64,
    pub batch_id: Option<i64>,
    pub source: String,
    pub account_id: Option<String>,
    pub library_root_snapshot: Option<String>,
    pub state: String,
    pub attempts: i64,
    pub next_retry_at: Option<String>,
    pub last_error: Option<String>,
    pub title: Option<String>,
    pub thumb_url: Option<String>,
    pub is_r18: bool,
    pub remote_page_count: Option<i64>,
    pub missing_pages: Option<Vec<i64>>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueueSummary {
    pub total: usize,
    pub pending: usize,
    pub running: usize,
    pub paused: usize,
    pub retry_wait: usize,
    pub failed: usize,
    pub completed: usize,
    pub cancelled: usize,
}

/// 创建一个尚未确认的草稿批次（此时不会向 `download_queue` 写入可执行任务）。
pub fn create_draft_batch(
    conn: &Connection,
    source: QueueSource,
    account_id: Option<&str>,
    library_root: Option<&str>,
    filter_summary: Option<&str>,
    total_items: usize,
) -> AppResult<i64> {
    conn.execute(
        "INSERT INTO download_batches (source, account_id, library_root, filter_summary, total_items, status)
         VALUES (?1, ?2, ?3, ?4, ?5, 'draft')",
        params![
            source.as_str(),
            account_id,
            library_root,
            filter_summary,
            total_items as i64
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// 用户显式确认后创建已确认批次并原子写入 `download_queue`（自动去重）。
pub fn enqueue_confirmed_batch(
    conn: &Connection,
    source: QueueSource,
    account_id: Option<&str>,
    library_root: Option<&str>,
    filter_summary: Option<&str>,
    items: &[BatchItemInput],
) -> AppResult<ConfirmBatchReport> {
    if items.is_empty() {
        return Err(AppError::invalid("没有选中任何待下载作品"));
    }

    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO download_batches
            (source, account_id, library_root, filter_summary, total_items, confirmed_at, status)
         VALUES (?1, ?2, ?3, ?4, ?5, datetime('now'), 'confirmed')",
        params![
            source.as_str(),
            account_id,
            library_root,
            filter_summary,
            items.len() as i64,
        ],
    )?;
    let batch_id = tx.last_insert_rowid();

    let mut seen = HashSet::new();
    let mut enqueued = 0usize;
    let mut skipped_existing = 0usize;

    for item in items {
        if item.pixiv_id <= 0 || !seen.insert(item.pixiv_id) {
            skipped_existing += 1;
            continue;
        }
        let existing_state: Option<String> = tx
            .query_row(
                "SELECT COALESCE(NULLIF(state, ''), status) FROM download_queue WHERE pixiv_id = ?1",
                [item.pixiv_id],
                |r| r.get(0),
            )
            .optional()?;

        if let Some(st) = existing_state {
            if matches!(
                st.as_str(),
                "pending" | "running" | "paused" | "retry_wait" | "verifying" | "packing"
            ) {
                skipped_existing += 1;
                continue;
            }
            // 已完成/取消/失败的旧记录允许重新激活入队
            let missing_json = item
                .missing_pages
                .as_ref()
                .and_then(|v| serde_json::to_string(v).ok());
            tx.execute(
                "UPDATE download_queue
                    SET status = 'pending',
                        state = 'pending',
                        batch_id = ?2,
                        source = ?3,
                        account_id = ?4,
                        library_root_snapshot = ?5,
                        attempts = 0,
                        next_retry_at = NULL,
                        last_error = NULL,
                        missing_pages_json = ?6,
                        title = COALESCE(?7, title),
                        thumb_url = COALESCE(?8, thumb_url),
                        is_r18 = ?9,
                        remote_page_count = COALESCE(?10, remote_page_count),
                        updated_at = datetime('now')
                  WHERE pixiv_id = ?1",
                params![
                    item.pixiv_id,
                    batch_id,
                    source.as_str(),
                    account_id,
                    library_root,
                    missing_json,
                    item.title,
                    item.thumb_url,
                    i64::from(item.is_r18),
                    item.remote_page_count,
                ],
            )?;
            enqueued += 1;
        } else {
            let missing_json = item
                .missing_pages
                .as_ref()
                .and_then(|v| serde_json::to_string(v).ok());
            tx.execute(
                "INSERT INTO download_queue
                    (pixiv_id, status, state, batch_id, source, account_id, library_root_snapshot,
                     missing_pages_json, title, thumb_url, is_r18, remote_page_count)
                 VALUES (?1, 'pending', 'pending', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    item.pixiv_id,
                    batch_id,
                    source.as_str(),
                    account_id,
                    library_root,
                    missing_json,
                    item.title,
                    item.thumb_url,
                    i64::from(item.is_r18),
                    item.remote_page_count,
                ],
            )?;
            enqueued += 1;
        }
    }

    tx.execute(
        "UPDATE download_batches SET total_items = ?2, updated_at = datetime('now') WHERE id = ?1",
        params![batch_id, enqueued as i64],
    )?;
    tx.commit()?;

    Ok(ConfirmBatchReport {
        batch_id,
        enqueued,
        skipped_existing,
    })
}

/// 原子领取下一个可执行任务（防御性校验：拒绝未确认批次、跨账号私密任务及暂停项）。
pub fn claim_next_task(
    conn: &Connection,
    allowed_sources: &[QueueSource],
    active_account_id: Option<&str>,
    active_library_root: Option<&str>,
) -> AppResult<Option<QueueRow>> {
    if allowed_sources.is_empty() {
        return Ok(None);
    }
    let tx = conn.unchecked_transaction()?;
    let src_placeholders = std::iter::repeat_n("?", allowed_sources.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT q.id, q.pixiv_id, q.batch_id, COALESCE(q.source, 'subscription'), q.account_id,
                q.library_root_snapshot, COALESCE(NULLIF(q.state, ''), q.status), q.attempts,
                q.next_retry_at, q.last_error, q.title, q.thumb_url, COALESCE(q.is_r18, 0),
                q.remote_page_count, q.missing_pages_json,
                COALESCE(q.created_at, ''), COALESCE(q.updated_at, '')
           FROM download_queue q
           LEFT JOIN download_batches b ON b.id = q.batch_id
          WHERE COALESCE(q.source, 'subscription') IN ({src_placeholders})
            AND COALESCE(NULLIF(q.state, ''), q.status) IN ('pending', 'retry_wait', 'failed')
            AND (q.next_retry_at IS NULL OR q.next_retry_at <= datetime('now'))
            AND (q.batch_id IS NULL OR b.confirmed_at IS NOT NULL)
            AND (q.account_id IS NULL OR ?{} IS NULL OR q.account_id = ?{})
            AND (q.library_root_snapshot IS NULL OR ?{} IS NULL OR q.library_root_snapshot = ?{})
          ORDER BY CASE COALESCE(NULLIF(q.state, ''), q.status) WHEN 'pending' THEN 0 ELSE 1 END,
                   q.id ASC
          LIMIT 1",
        allowed_sources.len() + 1,
        allowed_sources.len() + 1,
        allowed_sources.len() + 2,
        allowed_sources.len() + 2,
    );

    let mut values: Vec<rusqlite::types::Value> = allowed_sources
        .iter()
        .map(|s| rusqlite::types::Value::Text(s.as_str().to_string()))
        .collect();
    values.push(match active_account_id {
        Some(a) => rusqlite::types::Value::Text(a.to_string()),
        None => rusqlite::types::Value::Null,
    });
    values.push(match active_library_root {
        Some(r) => rusqlite::types::Value::Text(r.to_string()),
        None => rusqlite::types::Value::Null,
    });

    let found = tx
        .query_row(&sql, rusqlite::params_from_iter(values.iter()), map_queue_row)
        .optional()?;
    let Some(mut row) = found else {
        return Ok(None);
    };
    tx.execute(
        "UPDATE download_queue
            SET state = 'running', status = 'running', updated_at = datetime('now')
          WHERE id = ?1",
        [row.id],
    )?;
    tx.commit()?;
    row.state = "running".to_string();
    Ok(Some(row))
}

/// 启动恢复：把崩溃前停留在 `running`/`verifying`/`packing` 的任务重置回 `pending`。
pub fn recover_running_jobs(conn: &Connection) -> AppResult<usize> {
    let changed = conn.execute(
        "UPDATE download_queue
            SET state = 'pending',
                status = 'pending',
                updated_at = datetime('now')
          WHERE COALESCE(NULLIF(state, ''), status) IN ('running', 'verifying', 'packing')",
        [],
    )?;
    Ok(changed)
}

/// 分类失败处理（含指数退避、429 长退避、认证失效暂停账号任务、磁盘满暂停写入）。
pub fn record_job_failure(
    conn: &Connection,
    pixiv_id: i64,
    kind: QueueErrorKind,
    error: &str,
) -> AppResult<()> {
    let msg: String = error.chars().take(300).collect();
    match kind {
        QueueErrorKind::RateLimited429 => {
            conn.execute(
                "UPDATE download_queue
                    SET status = 'failed',
                        state = 'retry_wait',
                        attempts = attempts + 1,
                        last_error = ?2,
                        updated_at = datetime('now'),
                        next_retry_at = datetime('now', '+' || MIN(720, 15 * (1 << MIN(attempts, 4))) || ' minutes')
                  WHERE pixiv_id = ?1",
                params![pixiv_id, msg],
            )?;
        }
        QueueErrorKind::AuthExpired => {
            let account: Option<String> = conn
                .query_row(
                    "SELECT account_id FROM download_queue WHERE pixiv_id = ?1",
                    [pixiv_id],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if let Some(acc) = account {
                conn.execute(
                    "UPDATE download_queue
                        SET status = 'paused', state = 'paused', last_error = ?2, updated_at = datetime('now')
                      WHERE account_id = ?1
                        AND COALESCE(NULLIF(state, ''), status) IN ('pending', 'running', 'retry_wait')",
                    params![acc, msg],
                )?;
            } else {
                conn.execute(
                    "UPDATE download_queue
                        SET status = 'paused', state = 'paused', last_error = ?2, updated_at = datetime('now')
                      WHERE pixiv_id = ?1",
                    params![pixiv_id, msg],
                )?;
            }
        }
        QueueErrorKind::DiskFull => {
            conn.execute(
                "UPDATE download_queue
                    SET status = 'paused', state = 'paused', last_error = ?1, updated_at = datetime('now')
                  WHERE COALESCE(NULLIF(state, ''), status) IN ('pending', 'running')",
                params![msg],
            )?;
        }
        QueueErrorKind::NotFound => {
            conn.execute(
                "UPDATE download_queue
                    SET status = 'cancelled', state = 'cancelled', last_error = ?2, next_retry_at = NULL, updated_at = datetime('now')
                  WHERE pixiv_id = ?1",
                params![pixiv_id, msg],
            )?;
        }
        QueueErrorKind::PackFailed => {
            // 下载已完成但打包失败：保留状态为 failed 供用户单独重试打包，不清空本地已下载文件。
            conn.execute(
                "UPDATE download_queue
                    SET status = 'failed', state = 'failed', last_error = ?2, next_retry_at = NULL, updated_at = datetime('now')
                  WHERE pixiv_id = ?1",
                params![pixiv_id, msg],
            )?;
        }
        _ => {
            conn.execute(
                "UPDATE download_queue
                    SET status = 'failed',
                        state = 'retry_wait',
                        attempts = attempts + 1,
                        last_error = ?2,
                        updated_at = datetime('now'),
                        next_retry_at = datetime('now', '+' || MIN(720, 5 * (1 << MIN(attempts, 4))) || ' minutes')
                  WHERE pixiv_id = ?1",
                params![pixiv_id, msg],
            )?;
        }
    }
    Ok(())
}

/// 批量操作队列状态（pause / resume / cancel / retry / clear_finished）。
pub fn apply_queue_action(
    conn: &Connection,
    action: &str,
    pixiv_ids: Option<&[i64]>,
) -> AppResult<usize> {
    let ids = pixiv_ids.unwrap_or(&[]);
    if action == "clear_finished" {
        let changed = conn.execute(
            "DELETE FROM download_queue
              WHERE COALESCE(NULLIF(state, ''), status) IN ('completed', 'cancelled')",
            [],
        )?;
        return Ok(changed);
    }

    let (target_state, allowed_from): (&str, &[&str]) = match action {
        "pause" => ("paused", &["pending", "retry_wait", "running"]),
        "resume" => ("pending", &["paused"]),
        "cancel" => ("cancelled", &["pending", "paused", "retry_wait", "running", "failed"]),
        "retry" => ("pending", &["failed", "retry_wait", "cancelled"]),
        _ => return Err(AppError::invalid(format!("不支持的队列操作：{action}"))),
    };

    let from_sql = allowed_from
        .iter()
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>()
        .join(",");

    let reset_retry = if matches!(action, "resume" | "retry") {
        ", next_retry_at = NULL, last_error = NULL"
    } else {
        ""
    };

    if ids.is_empty() {
        let sql = format!(
            "UPDATE download_queue
                SET state = ?1, status = ?1{reset_retry}, updated_at = datetime('now')
              WHERE COALESCE(NULLIF(state, ''), status) IN ({from_sql})"
        );
        Ok(conn.execute(&sql, [target_state])?)
    } else {
        let mut total = 0usize;
        for chunk in ids.chunks(500) {
            let ph = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "UPDATE download_queue
                    SET state = ?1, status = ?1{reset_retry}, updated_at = datetime('now')
                  WHERE pixiv_id IN ({ph})
                    AND COALESCE(NULLIF(state, ''), status) IN ({from_sql})"
            );
            let mut vals = Vec::with_capacity(chunk.len() + 1);
            vals.push(rusqlite::types::Value::Text(target_state.to_string()));
            for id in chunk {
                vals.push(rusqlite::types::Value::Integer(*id));
            }
            total += conn.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
        }
        Ok(total)
    }
}

pub fn list_queue(conn: &Connection, limit: usize) -> AppResult<(Vec<QueueRow>, QueueSummary)> {
    let mut stmt = conn.prepare(
        "SELECT id, pixiv_id, batch_id, COALESCE(source, 'subscription'), account_id,
                library_root_snapshot, COALESCE(NULLIF(state, ''), status), attempts,
                next_retry_at, last_error, title, thumb_url, COALESCE(is_r18, 0),
                remote_page_count, missing_pages_json,
                COALESCE(created_at, ''), COALESCE(updated_at, '')
           FROM download_queue
          ORDER BY CASE COALESCE(NULLIF(state, ''), status)
                     WHEN 'running' THEN 0
                     WHEN 'pending' THEN 1
                     WHEN 'retry_wait' THEN 2
                     WHEN 'paused' THEN 3
                     WHEN 'failed' THEN 4
                     ELSE 5
                   END,
                   updated_at DESC,
                   id DESC
          LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([limit as i64], map_queue_row)?
        .collect::<Result<Vec<_>, _>>()?;

    let mut summary = QueueSummary::default();
    let mut cnt_stmt = conn.prepare(
        "SELECT COALESCE(NULLIF(state, ''), status), COUNT(*)
           FROM download_queue
          GROUP BY COALESCE(NULLIF(state, ''), status)",
    )?;
    let cnt_rows = cnt_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    for row in cnt_rows {
        let (st, n) = row?;
        let n = n as usize;
        summary.total += n;
        match st.as_str() {
            "pending" => summary.pending += n,
            "running" | "verifying" | "packing" => summary.running += n,
            "paused" => summary.paused += n,
            "retry_wait" => summary.retry_wait += n,
            "failed" => summary.failed += n,
            "completed" => summary.completed += n,
            "cancelled" => summary.cancelled += n,
            _ => {}
        }
    }
    Ok((rows, summary))
}

fn map_queue_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<QueueRow> {
    let missing_json: Option<String> = r.get(14)?;
    let missing_pages = missing_json.and_then(|s| serde_json::from_str::<Vec<i64>>(&s).ok());
    Ok(QueueRow {
        id: r.get(0)?,
        pixiv_id: r.get(1)?,
        batch_id: r.get(2)?,
        source: r.get(3)?,
        account_id: r.get(4)?,
        library_root_snapshot: r.get(5)?,
        state: r.get(6)?,
        attempts: r.get(7)?,
        next_retry_at: r.get(8)?,
        last_error: r.get(9)?,
        title: r.get(10)?,
        thumb_url: r.get(11)?,
        is_r18: r.get::<_, i64>(12)? != 0,
        remote_page_count: r.get(13)?,
        missing_pages,
        created_at: r.get(15)?,
        updated_at: r.get(16)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn setup() -> db::LibraryConnection {
        let dir = crate::db::tests::temp_dir("scheduler");
        db::init(&dir.join("library.db")).unwrap()
    }

    fn item(id: i64) -> BatchItemInput {
        BatchItemInput {
            pixiv_id: id,
            title: Some(format!("Work {id}")),
            thumb_url: None,
            is_r18: false,
            remote_page_count: Some(3),
            missing_pages: None,
        }
    }

    #[test]
    fn unconfirmed_batch_is_never_claimed_by_scheduler() {
        let conn = setup();
        let draft_id = create_draft_batch(&conn, QueueSource::TextImport, Some("a1"), Some(r"E:\Lib"), None, 1).unwrap();
        conn.execute(
            "INSERT INTO download_queue (pixiv_id, batch_id, source, account_id, library_root_snapshot, status, state)
             VALUES (10001, ?1, 'text_import', 'a1', 'E:\\Lib', 'pending', 'pending')",
            [draft_id],
        ).unwrap();

        let claimed = claim_next_task(&conn, &[QueueSource::TextImport], Some("a1"), Some(r"E:\Lib")).unwrap();
        assert!(claimed.is_none(), "未确认批次绝不允许被调度器领取");
    }

    #[test]
    fn isolates_sources_accounts_and_library_roots() {
        let conn = setup();
        enqueue_confirmed_batch(
            &conn,
            QueueSource::TextImport,
            Some("a1"),
            Some(r"E:\LibA"),
            None,
            &[item(20001), item(20002), item(20001)],
        ).unwrap();

        // 订阅领取器不会误吞 text_import 任务
        assert!(claim_next_task(&conn, &[QueueSource::Subscription], Some("a1"), Some(r"E:\LibA")).unwrap().is_none());
        // 不同账号不会误领
        assert!(claim_next_task(&conn, &[QueueSource::TextImport], Some("a2"), Some(r"E:\LibA")).unwrap().is_none());
        // 不同图库路径不会误领
        assert!(claim_next_task(&conn, &[QueueSource::TextImport], Some("a1"), Some(r"E:\LibB")).unwrap().is_none());
        // 匹配条件后正常领取，且去重生效
        let c1 = claim_next_task(&conn, &[QueueSource::TextImport], Some("a1"), Some(r"E:\LibA")).unwrap().unwrap();
        assert_eq!(c1.pixiv_id, 20001);
        assert_eq!(c1.state, "running");

        // 重启恢复将 running 重置为 pending
        assert_eq!(recover_running_jobs(&conn).unwrap(), 1);
        let (_, summary) = list_queue(&conn, 50).unwrap();
        assert_eq!(summary.pending, 2);
        assert_eq!(summary.running, 0);
    }

    #[test]
    fn auth_failure_pauses_account_and_actions_transition_cleanly() {
        let conn = setup();
        enqueue_confirmed_batch(
            &conn,
            QueueSource::BookmarkBatch,
            Some("a1"),
            Some(r"E:\Lib"),
            None,
            &[item(30001), item(30002)],
        ).unwrap();
        enqueue_confirmed_batch(
            &conn,
            QueueSource::BookmarkBatch,
            Some("a2"),
            Some(r"E:\Lib"),
            None,
            &[item(30003)],
        ).unwrap();

        record_job_failure(&conn, 30001, QueueErrorKind::AuthExpired, "token expired").unwrap();
        let (rows, _) = list_queue(&conn, 50).unwrap();
        assert_eq!(rows.iter().find(|r| r.pixiv_id == 30001).unwrap().state, "paused");
        assert_eq!(rows.iter().find(|r| r.pixiv_id == 30002).unwrap().state, "paused");
        assert_eq!(rows.iter().find(|r| r.pixiv_id == 30003).unwrap().state, "pending");

        // 恢复 a1 全部暂停项
        assert_eq!(apply_queue_action(&conn, "resume", Some(&[30001, 30002])).unwrap(), 2);
        // 取消 30003 后清理已结束项
        assert_eq!(apply_queue_action(&conn, "cancel", Some(&[30003])).unwrap(), 1);
        assert_eq!(apply_queue_action(&conn, "clear_finished", None).unwrap(), 1);
        let (_, summary) = list_queue(&conn, 50).unwrap();
        assert_eq!(summary.total, 2);
    }
}
