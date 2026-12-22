//! 订阅队列只保留待处理项，另存最近一次下载结果。清空记录不操作队列。
use super::task::{TaskKind, TaskRegistry};
use super::{download, subs, thumbnails};
use crate::{
    error::{AppError, AppResult},
    platform::paths,
};
use rusqlite::{Connection, params};
use std::sync::Mutex;

// 同一时刻最多一个订阅任务。阶段是临时状态，退出后仍按持久化队列判断。
static CURRENT: Mutex<Option<(i64, &'static str)>> = Mutex::new(None);
pub(super) struct Progress;
impl Progress {
    pub(super) fn start(id: i64) -> Self {
        phase(id, "running");
        Self
    }
}
impl Drop for Progress {
    fn drop(&mut self) {
        *CURRENT.lock().unwrap() = None;
    }
}
pub(super) fn phase(id: i64, status: &'static str) {
    *CURRENT.lock().unwrap() = Some((id, status));
}

pub(super) fn init(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sub_downloads (
       pixiv_id INTEGER PRIMARY KEY, source_id INTEGER, source TEXT NOT NULL,
       title TEXT NOT NULL, status TEXT NOT NULL, message TEXT NOT NULL DEFAULT '',
       updated TEXT NOT NULL DEFAULT (datetime('now'))
    ); CREATE INDEX IF NOT EXISTS sub_downloads_recent ON sub_downloads(updated,pixiv_id);",
    )?;
    Ok(())
}

pub(super) fn enqueue(
    conn: &Connection,
    id: i64,
    source_id: i64,
    source: &str,
    title: &str,
) -> AppResult<()> {
    let tx = conn.unchecked_transaction()?;
    let pending: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM download_queue WHERE pixiv_id=?1)",
        [id],
        |r| r.get(0),
    )?;
    download::enqueue(&tx, id)?;
    tx.execute(
        "INSERT INTO sub_downloads(pixiv_id,source_id,source,title,status)
        VALUES(?1,?2,?3,?4,'waiting') ON CONFLICT(pixiv_id) DO UPDATE SET
        source_id=excluded.source_id,source=excluded.source,title=excluded.title,
        updated=datetime('now'),status='waiting',message='' WHERE NOT ?5",
        params![id, source_id, source, title, pending],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn finish(conn: &Connection, id: i64, status: &str, message: &str) -> AppResult<()> {
    conn.execute(
        "INSERT INTO sub_downloads(pixiv_id,source,title,status,message)
        VALUES(?1,'历史队列','',?2,?3) ON CONFLICT(pixiv_id) DO UPDATE SET
        status=excluded.status,message=excluded.message,updated=datetime('now')",
        params![id, status, message.chars().take(300).collect::<String>()],
    )?;
    Ok(())
}

fn clear(conn: &Connection) -> AppResult<()> {
    conn.execute(
        "DELETE FROM sub_downloads WHERE status <> 'waiting' AND NOT EXISTS
        (SELECT 1 FROM download_queue q WHERE q.pixiv_id=sub_downloads.pixiv_id)",
        [],
    )?;
    Ok(())
}

#[derive(serde::Serialize)]
pub struct SubDownload {
    id: i64,
    title: String,
    source: String,
    source_id: Option<i64>,
    status: String,
    message: String,
    updated: String,
    path: Option<String>,
    cover: Option<String>,
    r18: bool,
}

#[tauri::command]
pub async fn subscription_downloads(
    query: String,
    offset: usize,
    clear_finished: bool,
) -> AppResult<Vec<SubDownload>> {
    tauri::async_runtime::spawn_blocking(move || {
        let conn = subs::open_library()?;
        init(&conn)?;
        if clear_finished {
            clear(&conn)?;
        }
        list(&conn, &paths::thumbnails_dir()?, &query, offset)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

fn list(
    conn: &Connection,
    dir: &std::path::Path,
    query: &str,
    offset: usize,
) -> AppResult<Vec<SubDownload>> {
    let current = *CURRENT.lock().unwrap();
    let mut stmt=conn.prepare("SELECT d.pixiv_id,COALESCE(a.title,d.title),d.source,d.source_id,
            d.status,d.message,datetime(d.updated,'localtime'),
            (SELECT path FROM images WHERE artwork_id=a.id ORDER BY page LIMIT 1),
            EXISTS(SELECT 1 FROM artwork_tags at JOIN tags t ON at.tag_id=t.id WHERE at.artwork_id=a.id AND t.name IN ('R-18','R-18G'))
            FROM sub_downloads d LEFT JOIN artworks a ON d.pixiv_id=a.pixiv_id
            WHERE instr(lower(d.source || ' ' || coalesce(d.source_id,'') || ' ' || d.pixiv_id || ' ' || COALESCE(a.title,d.title)),lower(?1))>0
            ORDER BY d.pixiv_id IS ?2 DESC,d.updated DESC,d.pixiv_id DESC LIMIT 51 OFFSET ?3")?;
    let rows = stmt.query_map(params![query.trim(), current.map(|c| c.0), offset], |r| {
        let id = r.get(0)?;
        let live = current.filter(|c| c.0 == id);
        Ok(SubDownload {
            id,
            title: r.get(1)?,
            source: r.get(2)?,
            source_id: r.get(3)?,
            status: if let Some((_, stage)) = live {
                stage.into()
            } else {
                r.get(4)?
            },
            message: if live.is_some() {
                String::new()
            } else {
                r.get(5)?
            },
            updated: r.get(6)?,
            path: r.get(7)?,
            r18: r.get(8)?,
            cover: thumbnails::existing_cover(dir, id).map(|p| p.to_string_lossy().into_owned()),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

#[tauri::command]
pub async fn retry_subscription_download(
    app: tauri::AppHandle,
    state: tauri::State<'_, TaskRegistry>,
    id: i64,
) -> AppResult<()> {
    let Some(slot) = state.begin_with_app(TaskKind::Subs, "正在重试订阅下载…", &app)
    else {
        return Err(AppError::invalid("订阅任务正在运行，请稍后重试"));
    };
    let outcome = retry(id, &slot).await;
    match &outcome {
        Ok(()) => slot.succeed("订阅作品已入库"),
        Err(e) if e.code == "CANCELLED" => slot.cancelled("已取消重试"),
        Err(e) => slot.fail(e.message.clone()),
    }
    outcome
}

async fn retry(id: i64, slot: &super::task::TaskSlot<'_>) -> AppResult<()> {
    let mut conn = subs::open_library()?;
    init(&conn)?;
    let retry:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM sub_downloads WHERE pixiv_id=?1 AND status IN ('failed','cancelled','waiting'))",[id],|r|r.get(0))?;
    if !retry {
        return Err(AppError::invalid("下载状态已更新，请刷新列表"));
    }
    let settings = super::settings::view()?;
    let root = settings
        .image_source_dir
        .ok_or_else(|| AppError::invalid("未配置图片目录"))?;
    let root = std::path::Path::new(&root);
    if !root.is_dir() {
        return Err(AppError::invalid("图片目录不可用"));
    }
    let client = crate::net::pixiv::PixivClient::from_settings()?;
    let cancel = slot.cancel();
    let _progress = Progress::start(id);
    let options = download::DownloadOptions {
        webm: settings.ugoira_webm,
        progress: None,
        subscription: Some(id),
    };
    let data_dir = paths::data_dir()?;
    let result = async {
        let data = client.illust_detail(id).await?;
        download::fetch_and_import(
            &client, &mut conn, &data_dir, root, &data, &cancel, &options,
        )
        .await
    }
    .await;
    match result {
        Ok(n) if n > 0 => {
            download::complete_queue_item(&conn, id)?;
            finish(&conn, id, "done", &format!("{n} 页已入库"))
        }
        Ok(_) => {
            download::complete_queue_item(&conn, id)?;
            finish(&conn, id, "failed", "作品已删除或不可见")?;
            Err(AppError::invalid("作品已删除或不可见"))
        }
        Err(e) => {
            if e.code == "NOT_FOUND" {
                download::complete_queue_item(&conn, id)?;
            } else if e.code != "CANCELLED" {
                download::fail_queue_item(&conn, id, &e.message)?;
            }
            finish(
                &conn,
                id,
                if e.code == "CANCELLED" {
                    "cancelled"
                } else {
                    "failed"
                },
                &e.message,
            )?;
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clearing_records_preserves_queue_and_original_source() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(crate::db::schema::SCHEMA_SQL).unwrap();
        init(&db).unwrap();
        enqueue(&db, 123, 1, "first", "one").unwrap();
        finish(&db, 123, "failed", "offline").unwrap();
        enqueue(&db, 123, 2, "second", "two").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let pending = list(&db, dir.path(), "FIRST", 0).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].status, "failed");
        assert!(list(&db, dir.path(), "second", 0).unwrap().is_empty());
        {
            let _progress = Progress::start(123);
            phase(123, "encoding");
            assert_eq!(list(&db, dir.path(), "", 0).unwrap()[0].status, "encoding");
        }
        clear(&db).unwrap();
        let source: String = db
            .query_row("SELECT source FROM sub_downloads", [], |r| r.get(0))
            .unwrap();
        assert_eq!(source, "first");
        assert_eq!(download::queue_len(&db).unwrap(), 1);
        download::complete_queue_item(&db, 123).unwrap();
        finish(&db, 123, "done", "ok").unwrap();
        clear(&db).unwrap();
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM sub_downloads", [], |r| r
                .get::<_, usize>(0))
                .unwrap(),
            0
        );
    }
}
