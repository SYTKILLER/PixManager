//! 屏蔽规则：被屏蔽的标签 / 作者在本地画廊与在线列表里都不出现。
//!
//! 规则存在资料库里而不是 settings.json：它们要参与 SQL 查询（分页计数），
//! 也要跟着数据包一起迁移。

use rusqlite::{params, Connection};
use serde::Serialize;

use crate::db;
use crate::error::{AppError, AppResult};
use crate::platform::paths;

#[derive(Debug, Clone, Serialize)]
pub struct MutedUser {
    pub user_id: i64,
    pub name: Option<String>,
}

/// 当前全部屏蔽规则。前端拿它做在线列表的前端过滤（不影响翻页语义）。
#[derive(Debug, Clone, Default, Serialize)]
pub struct MuteRules {
    pub tags: Vec<String>,
    pub users: Vec<MutedUser>,
}

fn open() -> AppResult<db::LibraryConnection> {
    let path = paths::db_path()?;
    std::fs::create_dir_all(paths::data_dir()?)?;
    if !path.is_file() {
        return db::init(&path);
    }
    let conn = db::open(&path)?;
    // 旧库可能还没有这两张表：启动路径会补，但设置面板可能在升级完成前就打开
    conn.execute_batch(db::schema::SCHEMA_SQL)?;
    Ok(conn)
}

pub fn rules_of(conn: &Connection) -> AppResult<MuteRules> {
    let mut tag_stmt = conn.prepare("SELECT name FROM muted_tags ORDER BY name COLLATE NOCASE")?;
    let tags = tag_stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;

    let mut user_stmt = conn
        .prepare("SELECT pixiv_user_id, name FROM muted_users ORDER BY pixiv_user_id")?;
    let users = user_stmt
        .query_map([], |row| {
            Ok(MutedUser {
                user_id: row.get(0)?,
                name: row.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    Ok(MuteRules { tags, users })
}

/// 供其它模块读取（目前查询层用 SQL 直接过滤，这里留给诊断/测试）。
#[allow(dead_code)]
pub fn current() -> AppResult<MuteRules> {
    let conn = open()?;
    rules_of(&conn)
}

#[tauri::command]
pub fn mute_list() -> AppResult<MuteRules> {
    let conn = open()?;
    rules_of(&conn)
}

#[tauri::command]
pub fn mute_add_tag(name: String) -> AppResult<MuteRules> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::invalid("标签不能为空"));
    }
    let conn = open()?;
    conn.execute(
        "INSERT OR IGNORE INTO muted_tags(name) VALUES (?1)",
        params![name],
    )?;
    rules_of(&conn)
}

#[tauri::command]
pub fn mute_remove_tag(name: String) -> AppResult<MuteRules> {
    let conn = open()?;
    conn.execute("DELETE FROM muted_tags WHERE name = ?1", params![name.trim()])?;
    rules_of(&conn)
}

#[tauri::command]
pub fn mute_add_user(user_id: i64, name: Option<String>) -> AppResult<MuteRules> {
    if user_id <= 0 {
        return Err(AppError::invalid("用户 ID 不合法"));
    }
    let conn = open()?;
    conn.execute(
        "INSERT INTO muted_users(pixiv_user_id, name) VALUES (?1, ?2) \
         ON CONFLICT(pixiv_user_id) DO UPDATE SET name = excluded.name",
        params![user_id, name],
    )?;
    rules_of(&conn)
}

#[tauri::command]
pub fn mute_remove_user(user_id: i64) -> AppResult<MuteRules> {
    let conn = open()?;
    conn.execute(
        "DELETE FROM muted_users WHERE pixiv_user_id = ?1",
        params![user_id],
    )?;
    rules_of(&conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(db::schema::SCHEMA_SQL).unwrap();
        conn
    }

    #[test]
    fn add_and_remove_rules() {
        let conn = memory_db();
        conn.execute("INSERT INTO muted_tags(name) VALUES ('R-18')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO muted_users(pixiv_user_id, name) VALUES (42, 'someone')",
            [],
        )
        .unwrap();

        let rules = rules_of(&conn).unwrap();
        assert_eq!(rules.tags, vec!["R-18"]);
        assert_eq!(rules.users.len(), 1);
        assert_eq!(rules.users[0].user_id, 42);
        assert_eq!(rules.users[0].name.as_deref(), Some("someone"));
    }

    #[test]
    fn duplicate_tag_is_ignored() {
        let conn = memory_db();
        for _ in 0..2 {
            let _ = conn.execute("INSERT OR IGNORE INTO muted_tags(name) VALUES ('ai')", []);
        }
        assert_eq!(rules_of(&conn).unwrap().tags, vec!["ai"]);
    }

    #[test]
    fn artwork_query_hides_muted_tag_and_user() {
        let conn = memory_db();
        conn.execute_batch(
            "INSERT INTO authors(id, pixiv_user_id, name) VALUES (1, 100, 'a'), (2, 200, 'b');
             INSERT INTO artworks(id, pixiv_id, title, author_id, author_name) \
               VALUES (1, 11, 'keep', 1, 'a'), (2, 22, 'tagged', 1, 'a'), (3, 33, 'muted', 2, 'b');
             INSERT INTO tags(id, name) VALUES (1, 'ok'), (2, 'spoiler');
             INSERT INTO artwork_tags(artwork_id, tag_id) VALUES (2, 2);
             INSERT INTO muted_tags(name) VALUES ('spoiler');
             INSERT INTO muted_users(pixiv_user_id) VALUES (200);",
        )
        .unwrap();

        let mut stmt = conn
            .prepare(
                "SELECT a.id FROM artworks a WHERE a.pixiv_id > 0 \
                 AND NOT EXISTS (SELECT 1 FROM artwork_tags at_m JOIN tags t_m ON t_m.id = at_m.tag_id \
                     WHERE at_m.artwork_id = a.id AND EXISTS (SELECT 1 FROM muted_tags m \
                         WHERE m.name = t_m.name COLLATE NOCASE OR m.name = t_m.translated_name COLLATE NOCASE)) \
                 AND NOT EXISTS (SELECT 1 FROM authors au_m JOIN muted_users mu \
                     ON mu.pixiv_user_id = au_m.pixiv_user_id WHERE au_m.id = a.author_id) \
                 ORDER BY a.id",
            )
            .unwrap();
        let kept: Vec<i64> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(kept, vec![1]);
    }
}