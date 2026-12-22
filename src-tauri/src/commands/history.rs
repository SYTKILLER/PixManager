//! 只在本机保存在线查看器的历史，与可导入、导出的作品库分开。
use crate::error::{AppError, AppResult};
use crate::platform::paths;
use rusqlite::{Connection, params};
use serde_json::Value;

fn init(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS online_history(
        seq INTEGER PRIMARY KEY AUTOINCREMENT, account TEXT NOT NULL,
        illust INTEGER NOT NULL, item TEXT NOT NULL, page INTEGER NOT NULL,
        viewed INTEGER NOT NULL, UNIQUE(account,illust));
        CREATE INDEX IF NOT EXISTS history_recent ON online_history(account,seq DESC);",
    )?;
    Ok(())
}

fn open(account: &str) -> AppResult<Connection> {
    if account.is_empty() || super::settings::view()?.active_account_id.as_deref() != Some(account)
    {
        return Err(AppError::invalid("在线账号已切换，请重新打开浏览历史"));
    }
    let dir = paths::data_dir()?;
    std::fs::create_dir_all(&dir)?;
    let conn = Connection::open(dir.join("online_history.sqlite"))?;
    init(&conn)?;
    Ok(conn)
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HistoryChange {
    Visit { item: Value, page: usize },
    Remove { id: i64 },
    Clear,
}

fn change(conn: &Connection, account: &str, change: HistoryChange) -> AppResult<()> {
    match change {
        HistoryChange::Visit { mut item, page } => {
            let id = item["illust_id"]
                .as_i64()
                .filter(|id| *id > 0)
                .ok_or_else(|| AppError::invalid("无效的作品 ID"))?;
            if let Some(fields) = item.as_object_mut() {
                fields.remove("history_page");
                fields.remove("viewed_at");
            }
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT OR REPLACE INTO online_history(account,illust,item,page,viewed)
                VALUES(?1,?2,?3,?4,unixepoch())",
                params![account, id, item.to_string(), page],
            )?;
            tx.execute("DELETE FROM online_history WHERE account=?1 AND seq <=
                (SELECT seq FROM online_history WHERE account=?1 ORDER BY seq DESC LIMIT 1 OFFSET 1000)",[account])?;
            tx.commit()?;
        }
        HistoryChange::Remove { id } => {
            conn.execute(
                "DELETE FROM online_history WHERE account=?1 AND illust=?2",
                params![account, id],
            )?;
        }
        HistoryChange::Clear => {
            conn.execute("DELETE FROM online_history WHERE account=?1", [account])?;
        }
    }
    Ok(())
}

fn list(conn: &Connection, account: &str) -> AppResult<Vec<Value>> {
    let mut stmt = conn.prepare(
        "SELECT item,page,viewed FROM online_history WHERE account=?1 ORDER BY seq DESC",
    )?;
    let mut rows = stmt.query([account])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let Ok(mut item @ Value::Object(_)) =
            serde_json::from_str::<Value>(&row.get::<_, String>(0)?)
        else {
            continue;
        };
        item["history_page"] = row.get::<_, i64>(1)?.into();
        item["viewed_at"] = row.get::<_, i64>(2)?.into();
        result.push(item);
    }
    Ok(result)
}

#[tauri::command]
pub async fn online_history(account: String) -> AppResult<Vec<Value>> {
    tauri::async_runtime::spawn_blocking(move || list(&open(&account)?, &account))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn change_online_history(account: String, action: HistoryChange) -> AppResult<()> {
    tauri::async_runtime::spawn_blocking(move || change(&open(&account)?, &account, action))
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_is_recent_unique_bounded_and_private() {
        let db = Connection::open_in_memory().unwrap();
        init(&db).unwrap();
        let visit = |account, id, page| {
            change(
                &db,
                account,
                HistoryChange::Visit {
                    item: serde_json::json!({"illust_id":id}),
                    page,
                },
            )
            .unwrap()
        };
        visit("second", 1, 7);
        for i in 1..=1001 {
            visit("first", i, 0);
        }
        visit("first", 2, 4);
        let rows = list(&db, "first").unwrap();
        assert_eq!(rows.len(), 1000);
        assert_eq!(rows[0]["illust_id"], 2);
        assert_eq!(rows[0]["history_page"], 4);
        assert_eq!(rows[1]["illust_id"], 1001);
        assert!(rows.iter().all(|r| r["illust_id"] != 1));
        change(&db, "first", HistoryChange::Remove { id: 2 }).unwrap();
        assert_eq!(list(&db, "first").unwrap().len(), 999);
        change(&db, "first", HistoryChange::Clear).unwrap();
        assert!(list(&db, "first").unwrap().is_empty());
        assert_eq!(list(&db, "second").unwrap()[0]["history_page"], 7);
    }
}
