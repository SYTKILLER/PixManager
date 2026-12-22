mod access;
#[cfg(test)]
mod bench;
pub mod query;
pub mod schema;

pub use access::{ExclusiveLibrary, LibraryConnection};

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::error::AppResult;

/// 打开连接。参数必须与旧项目一致，否则后台任务持写事务时 UI 的并发写会报
/// `database is locked`（旧版踩过，见 `03-数据模型与旧库兼容.md`）。
pub fn open(path: &Path) -> AppResult<LibraryConnection> {
    LibraryConnection::open(path)
}

fn open_connection(path: &Path) -> AppResult<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA foreign_keys=ON;
         PRAGMA busy_timeout=30000;",
    )?;
    Ok(conn)
}

/// 打开并保证 schema 与迁移到位。新库与导入的旧库副本都走这里。
pub fn init(path: &Path) -> AppResult<LibraryConnection> {
    let conn = open(path)?;
    init_connection(&conn, path)?;
    Ok(conn)
}

/// 启动时用：只保证表和列存在，不做去重 / 建唯一索引这类重活。
///
/// 返回 `(连接, 是否修掉了旧库的 sha256 唯一索引)`。后者用于提示用户跑一次
/// 「校验图片」——旧索引曾把跨作品同图的图片行删掉，那些作品可能只剩空壳。
pub fn ensure_ready(path: &Path) -> AppResult<(LibraryConnection, bool)> {
    let conn = open(path)?;
    let current_version = schema::check_version_supported(&conn)?;
    if schema::needs_migration(&conn).unwrap_or(false) && path.is_file() {
        let _ = backup_and_verify(path, &conn, current_version);
    }
    // 必须在 drop_legacy_tables 之前判断
    let legacy = schema::has_legacy_sha256_index(&conn).unwrap_or(false);
    apply_schema_upgrade(&conn, false)?;
    Ok((conn, legacy))
}

fn init_connection(conn: &Connection, path: &Path) -> AppResult<()> {
    let current_version = schema::check_version_supported(conn)?;
    // 有副作用的迁移之前先留一份经过 integrity_check 验证的备份，
    // 出问题时可以直接把 library.db 换回去。
    if schema::needs_migration(conn).unwrap_or(false) {
        let _ = backup_and_verify(path, conn, current_version);
    }
    apply_schema_upgrade(conn, true)
}

/// 顺序很重要：旧库可能还没有 v2 新列，必须先补列，再执行建索引 SQL。
fn apply_schema_upgrade(conn: &Connection, dedup_images: bool) -> AppResult<()> {
    // 1. 先建缺失表与基础结构（暂不含可能引用新增列的索引）
    let (tables_sql, indexes_sql) = split_schema_indexes(schema::SCHEMA_SQL);
    conn.execute_batch(tables_sql)?;
    // 2. 为存量旧表补齐全部列
    schema::ensure_columns(conn)?;
    schema::ensure_bookmark_subs_cols(conn)?;
    schema::drop_legacy_tables(conn)?;
    // 3. 列已就绪后再建全部索引
    conn.execute_batch(indexes_sql)?;
    if dedup_images {
        schema::ensure_unique_indexes(conn)?;
    } else {
        // 老库可能没建过 (artwork_id, page) 唯一索引；建不上（有重复行）就留给全量 init
        let _ = conn.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS uidx_images_artwork_page ON images(artwork_id, page);",
        );
    }
    schema::set_user_version(conn, schema::SCHEMA_VERSION)?;
    Ok(())
}

fn split_schema_indexes(sql: &str) -> (&str, &str) {
    if let Some(pos) = sql.find("CREATE INDEX IF NOT EXISTS") {
        sql.split_at(pos)
    } else {
        (sql, "")
    }
}

/// 迁移前备份并执行 SQLite `PRAGMA integrity_check` 校验。
fn backup_and_verify(path: &Path, conn: &Connection, from_version: i32) -> Option<PathBuf> {
    if !path.is_file() {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() == 0 {
        return None;
    }
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let target = path.with_extension(format!("db.bak-v{from_version}-{stamp}"));
    std::fs::copy(path, &target).ok()?;
    // 校验备份副本完整性
    let check_conn = Connection::open(&target).ok()?;
    let check: String = check_conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .ok()?;
    if check.eq_ignore_ascii_case("ok") {
        Some(target)
    } else {
        let _ = std::fs::remove_file(&target);
        None
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 每个测试独占一个临时目录，避免相互踩数据。
    /// 用 `target/` 而不是系统 TEMP：本机受控环境里 TEMP 不可写。
    pub fn temp_dir(tag: &str) -> PathBuf {
        let unique = format!(
            "{}-{}-{:?}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(unique);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn creates_all_tables_with_required_columns() {
        let dir = temp_dir("schema");
        let db = dir.join("library.db");
        let conn = init(&db).unwrap();

        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();

        for expected in [
            "artwork_tags",
            "artworks",
            "authors",
            "bookmark_subs",
            "favorite_artworks",
            "favorites",
            "images",
            "tags",
        ] {
            assert!(tables.iter().any(|t| t == expected), "缺少表 {expected}");
        }

        let columns = schema::table_columns(&conn, "artworks").unwrap();
        assert!(columns.iter().any(|c| c == "sync_error"), "artworks 缺 sync_error");
        assert!(columns.iter().any(|c| c == "ai_type"), "artworks 缺 ai_type");

        // 收藏订阅的收藏类型列：新库直接建出来，默认 public
        let sub_columns = schema::table_columns(&conn, "bookmark_subs").unwrap();
        assert!(
            sub_columns.iter().any(|c| c == "restrict"),
            "bookmark_subs 缺 restrict"
        );
        conn.execute("INSERT INTO bookmark_subs (pixiv_user_id) VALUES (42)", [])
            .unwrap();
        let restrict: String = conn
            .query_row(
                "SELECT restrict FROM bookmark_subs WHERE pixiv_user_id = 42",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(restrict, "public");
    }

    #[test]
    fn ensure_ready_drops_legacy_sha256_index() {
        let dir = temp_dir("legacy-index");
        let db = dir.join("library.db");

        {
            let conn = init(&db).unwrap();
            // 造出旧版本的结构：按图片内容唯一的索引
            conn.execute("DROP INDEX IF EXISTS uidx_images_artwork_page", [])
                .unwrap();
            conn.execute("CREATE UNIQUE INDEX uidx_images_sha256 ON images(sha256)", [])
                .unwrap();
        }

        let (conn, legacy) = ensure_ready(&db).unwrap();
        assert!(legacy, "老库应该被识别出来");

        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='uidx_images_sha256')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!exists, "旧索引应被删掉");

        drop(conn);
        let (_conn, legacy) = ensure_ready(&db).unwrap();
        assert!(!legacy, "已升级的库不该再报旧结构");
    }

    #[test]
    fn backfills_columns_on_legacy_schema() {
        let dir = temp_dir("legacy-cols");
        let db = dir.join("library.db");
        {
            // 模拟一个早期版本的库：artworks 有全部业务列但没有 sync_error / ai_type，
            // bookmark_subs 用 last_bid，且残留 v1.2.1 之前的 subscriptions 表。
            let legacy_schema = r#"
CREATE TABLE artworks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    pixiv_id INTEGER UNIQUE NOT NULL,
    title TEXT,
    description TEXT,
    author_id INTEGER,
    author_name TEXT,
    create_date TEXT,
    page_count INTEGER DEFAULT 1,
    width INTEGER,
    height INTEGER,
    pixiv_status TEXT DEFAULT 'active',
    first_seen TEXT,
    last_synced TEXT,
    local_path TEXT
);
CREATE TABLE bookmark_subs (
    pixiv_user_id INTEGER PRIMARY KEY,
    name TEXT,
    last_bid INTEGER,
    auto_download INTEGER DEFAULT 1,
    last_checked TEXT,
    last_result TEXT,
    created_at TEXT
);
CREATE TABLE subscriptions (id INTEGER PRIMARY KEY);
"#;
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(legacy_schema).unwrap();
        }

        let conn = init(&db).unwrap();

        let columns = schema::table_columns(&conn, "artworks").unwrap();
        assert!(columns.iter().any(|c| c == "sync_error"));
        assert!(columns.iter().any(|c| c == "ai_type"));

        let sub_cols = schema::table_columns(&conn, "bookmark_subs").unwrap();
        assert!(sub_cols.iter().any(|c| c == "last_pid"));
        assert!(!sub_cols.iter().any(|c| c == "last_bid"));
        assert!(sub_cols.iter().any(|c| c == "restrict"), "老库应补上 restrict 列");

        let gone: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='subscriptions'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(gone, 0, "subscriptions 旧表应被丢弃");
    }

    #[test]
    fn init_is_idempotent() {
        let dir = temp_dir("idempotent");
        let db = dir.join("library.db");
        {
            let conn = init(&db).unwrap();
            conn.execute(
                "INSERT INTO artworks (pixiv_id, title) VALUES (1, 'x')",
                [],
            )
            .unwrap();
        }
        let conn = init(&db).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM artworks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1, "重复 init 不应丢数据");
    }

    #[test]
    fn refuses_future_schema_version() {
        let dir = temp_dir("future-ver");
        let db = dir.join("library.db");
        {
            let conn = init(&db).unwrap();
            schema::set_user_version(&conn, schema::SCHEMA_VERSION + 10).unwrap();
        }
        let err = match init(&db) {
            Ok(_) => panic!("应拒绝更高版本的数据库"),
            Err(e) => e,
        };
        assert!(err.message.contains("高于当前程序支持的版本"));
        let err2 = match ensure_ready(&db) {
            Ok(_) => panic!("应拒绝更高版本的数据库"),
            Err(e) => e,
        };
        assert!(err2.message.contains("高于当前程序支持的版本"));
    }

    #[test]
    fn upgrades_v1_schema_with_verified_backup_and_preserves_unknown_remote_count() {
        let dir = temp_dir("upgrade-v2");
        let db = dir.join("library.db");
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                r#"
CREATE TABLE artworks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    pixiv_id INTEGER UNIQUE NOT NULL,
    title TEXT,
    author_id INTEGER,
    create_date TEXT,
    first_seen TEXT,
    page_count INTEGER DEFAULT 1,
    last_synced TEXT
);
CREATE TABLE images (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    artwork_id INTEGER NOT NULL,
    page INTEGER NOT NULL,
    path TEXT NOT NULL,
    sha256 TEXT
);
CREATE TABLE download_queue (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    pixiv_id INTEGER NOT NULL UNIQUE,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at TEXT,
    last_error TEXT,
    created_at TEXT DEFAULT (datetime('now')),
    updated_at TEXT DEFAULT (datetime('now'))
);
CREATE TABLE bookmark_subs (
    pixiv_user_id INTEGER PRIMARY KEY,
    name TEXT,
    last_pid INTEGER,
    auto_download INTEGER DEFAULT 1,
    restrict TEXT DEFAULT 'public',
    last_checked TEXT,
    last_result TEXT,
    created_at TEXT DEFAULT (datetime('now'))
);
INSERT INTO artworks (pixiv_id, title, page_count, last_synced) VALUES (1, 'unsynced', 1, NULL);
INSERT INTO artworks (pixiv_id, title, page_count, last_synced) VALUES (2, 'synced', 5, '2026-01-01');
"#,
            )
            .unwrap();
        }

        let conn = init(&db).unwrap();
        assert_eq!(schema::user_version(&conn).unwrap(), schema::SCHEMA_VERSION);

        // 验证已生成并通过校验的迁移前备份
        let backups: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".bak-v0-"))
            .collect();
        assert_eq!(backups.len(), 1, "迁移前应生成一份备份");

        // 未同步的作品不得把默认 page_count=1 当成 remote_page_count
        let r1: Option<i64> = conn
            .query_row("SELECT remote_page_count FROM artworks WHERE pixiv_id = 1", [], |r| r.get(0))
            .unwrap();
        let r2: Option<i64> = conn
            .query_row("SELECT remote_page_count FROM artworks WHERE pixiv_id = 2", [], |r| r.get(0))
            .unwrap();
        assert_eq!(r1, None);
        assert_eq!(r2, Some(5));

        for table in [
            "download_batches",
            "bookmark_sync_state",
            "bookmark_sync_items",
            "file_ops_journal",
            "file_conflicts",
        ] {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                    [table],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(exists, "缺少 v2 表 {table}");
        }
    }
}