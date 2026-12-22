/// PixManager 数据库 Schema 版本号（存入 SQLite `PRAGMA user_version`）。
///
/// - 0 / 1: 上游 PixOwO v1.2.5 基础表结构
/// - 2: PixManager 扩展（远端页数分离、ZIP 定位字段、批次/同步/操作日志/冲突表）
pub const SCHEMA_VERSION: i32 = 2;

/// 基础与扩展建表 SQL（全幂等）。
pub const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS authors (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    pixiv_user_id INTEGER UNIQUE NOT NULL,
    name TEXT NOT NULL,
    profile_image TEXT
);

CREATE TABLE IF NOT EXISTS artworks (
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
    first_seen TEXT DEFAULT (datetime('now')),
    last_synced TEXT,
    local_path TEXT,
    -- Pixiv illust_ai_type：1 = 非 AI，2 = AI 生成。存量与未同步行按 1 处理
    ai_type INTEGER DEFAULT 1,
    sync_error TEXT,
    -- 同步失败分类：auth / network / not_found / rate_limited / internal
    sync_error_kind TEXT,
    -- 连续失败次数与下次允许重试的时间（避免坏作品反复占用配额）
    sync_attempts INTEGER DEFAULT 0,
    next_retry_at TEXT,
    -- PixManager v2：远端总页数与本地实存页数彻底分离
    remote_page_count INTEGER,
    page_count_source TEXT DEFAULT 'unknown',
    metadata_checked_at TEXT,
    -- 存储形态：'files'（散图/文件夹）| 'zip'（归档包）
    storage_mode TEXT DEFAULT 'files',
    FOREIGN KEY (author_id) REFERENCES authors(id)
);

CREATE TABLE IF NOT EXISTS tags (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT UNIQUE NOT NULL,
    translated_name TEXT
);

CREATE TABLE IF NOT EXISTS artwork_tags (
    artwork_id INTEGER NOT NULL,
    tag_id INTEGER NOT NULL,
    PRIMARY KEY (artwork_id, tag_id),
    FOREIGN KEY (artwork_id) REFERENCES artworks(id) ON DELETE CASCADE,
    FOREIGN KEY (tag_id) REFERENCES tags(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS images (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    artwork_id INTEGER NOT NULL,
    page INTEGER NOT NULL,
    path TEXT NOT NULL,
    width INTEGER,
    height INTEGER,
    sha256 TEXT,
    phash TEXT,
    -- PixManager v2：逐页物理存储定位（兼容普通文件与 ZIP 条目）
    storage_type TEXT DEFAULT 'file',
    archive_path TEXT,
    entry_path TEXT,
    file_size INTEGER,
    mtime INTEGER,
    FOREIGN KEY (artwork_id) REFERENCES artworks(id) ON DELETE CASCADE
);

-- 下载批次记录：大批量入口必须经用户确认（confirmed_at 非空）后才可执行。
CREATE TABLE IF NOT EXISTS download_batches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL,
    account_id TEXT,
    library_root TEXT,
    filter_summary TEXT,
    total_items INTEGER NOT NULL DEFAULT 0,
    confirmed_at TEXT,
    status TEXT NOT NULL DEFAULT 'draft',
    created_at TEXT DEFAULT (datetime('now')),
    updated_at TEXT DEFAULT (datetime('now'))
);

-- 持久化下载队列（作品级）：兼容现有订阅流程，并扩展来源/批次/状态机字段。
CREATE TABLE IF NOT EXISTS download_queue (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    pixiv_id INTEGER NOT NULL UNIQUE,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry_at TEXT,
    last_error TEXT,
    created_at TEXT DEFAULT (datetime('now')),
    updated_at TEXT DEFAULT (datetime('now')),
    -- PixManager v2 扩展字段
    batch_id INTEGER,
    source TEXT DEFAULT 'subscription',
    account_id TEXT,
    library_root_snapshot TEXT,
    state TEXT DEFAULT 'pending',
    missing_pages_json TEXT,
    title TEXT,
    thumb_url TEXT,
    is_r18 INTEGER DEFAULT 0,
    remote_page_count INTEGER,
    FOREIGN KEY (batch_id) REFERENCES download_batches(id) ON DELETE SET NULL
);

CREATE TABLE IF NOT EXISTS favorites (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    create_date TEXT DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS favorite_artworks (
    favorite_id INTEGER NOT NULL,
    artwork_id INTEGER NOT NULL,
    added_date TEXT DEFAULT (datetime('now')),
    PRIMARY KEY (favorite_id, artwork_id),
    FOREIGN KEY (favorite_id) REFERENCES favorites(id) ON DELETE CASCADE,
    FOREIGN KEY (artwork_id) REFERENCES artworks(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS bookmark_subs (
    pixiv_user_id INTEGER PRIMARY KEY,
    name TEXT,
    last_pid INTEGER,
    auto_download INTEGER DEFAULT 1,
    restrict TEXT DEFAULT 'public',
    last_checked TEXT,
    last_result TEXT,
    created_at TEXT DEFAULT (datetime('now'))
);

-- 收藏自动同步节点状态：按 (账号, public/private) 独立维护锚点窗口。
CREATE TABLE IF NOT EXISTS bookmark_sync_state (
    account_id TEXT NOT NULL,
    restrict TEXT NOT NULL,
    anchor_window_json TEXT NOT NULL DEFAULT '[]',
    last_synced_at TEXT,
    last_scan_status TEXT,
    resume_cursor TEXT,
    updated_at TEXT DEFAULT (datetime('now')),
    PRIMARY KEY (account_id, restrict)
);

-- 收藏自动同步候选记录：发现状态与实际下载状态分离，防止取消勾选造成永久漏同步。
CREATE TABLE IF NOT EXISTS bookmark_sync_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id TEXT NOT NULL,
    restrict TEXT NOT NULL,
    pixiv_id INTEGER NOT NULL,
    title TEXT,
    author_name TEXT,
    thumb_url TEXT,
    page_count INTEGER,
    is_r18 INTEGER DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'discovered',
    first_seen_at TEXT DEFAULT (datetime('now')),
    updated_at TEXT DEFAULT (datetime('now')),
    UNIQUE(account_id, restrict, pixiv_id)
);

-- 文件操作崩溃恢复日志：所有移动/重命名/打包/解包/淘汰均分阶段落盘。
CREATE TABLE IF NOT EXISTS file_ops_journal (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id TEXT NOT NULL,
    op_type TEXT NOT NULL,
    pixiv_id INTEGER,
    src_path TEXT NOT NULL,
    staging_path TEXT,
    dst_path TEXT,
    recovery_path TEXT,
    expected_sha256 TEXT,
    state TEXT NOT NULL DEFAULT 'planned',
    error_message TEXT,
    created_at TEXT DEFAULT (datetime('now')),
    updated_at TEXT DEFAULT (datetime('now'))
);

-- 冲突清单：页码歧义、同页不同内容、异常 ZIP、命名冲突等均保留现场待人工确认。
CREATE TABLE IF NOT EXISTS file_conflicts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id TEXT,
    pixiv_id INTEGER,
    conflict_type TEXT NOT NULL,
    page INTEGER,
    paths_json TEXT NOT NULL,
    detail TEXT,
    resolution TEXT,
    created_at TEXT DEFAULT (datetime('now')),
    resolved_at TEXT
);

-- 屏蔽规则：本地画廊查询与在线列表共用。
-- 标签按原名或译名匹配；用户按 Pixiv 用户 ID（不是库内自增 id）。
CREATE TABLE IF NOT EXISTS muted_tags (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT UNIQUE NOT NULL,
    created_at TEXT DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS muted_users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    pixiv_user_id INTEGER UNIQUE NOT NULL,
    name TEXT,
    created_at TEXT DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_artworks_pixiv_id ON artworks(pixiv_id);
CREATE INDEX IF NOT EXISTS idx_artworks_author_id ON artworks(author_id);
CREATE INDEX IF NOT EXISTS idx_artworks_title ON artworks(title);
CREATE INDEX IF NOT EXISTS idx_artworks_create_date ON artworks(create_date);
CREATE INDEX IF NOT EXISTS idx_artworks_first_seen ON artworks(first_seen);
CREATE INDEX IF NOT EXISTS idx_images_artwork_id ON images(artwork_id);
CREATE INDEX IF NOT EXISTS idx_images_sha256 ON images(sha256);
/* 扫描判重按 path 查（命中就不读文件），没有索引会退化成全表扫 */
CREATE INDEX IF NOT EXISTS idx_images_path ON images(path);
CREATE INDEX IF NOT EXISTS idx_images_archive_path ON images(archive_path);
CREATE INDEX IF NOT EXISTS idx_artwork_tags_artwork_id ON artwork_tags(artwork_id);
CREATE INDEX IF NOT EXISTS idx_artwork_tags_tag_id ON artwork_tags(tag_id);
CREATE INDEX IF NOT EXISTS idx_tags_name ON tags(name);
CREATE INDEX IF NOT EXISTS idx_download_queue_status ON download_queue(status, next_retry_at);
CREATE INDEX IF NOT EXISTS idx_download_queue_batch ON download_queue(batch_id);
CREATE INDEX IF NOT EXISTS idx_favorite_artworks_favorite ON favorite_artworks(favorite_id);
CREATE INDEX IF NOT EXISTS idx_favorite_artworks_artwork ON favorite_artworks(artwork_id);
CREATE INDEX IF NOT EXISTS idx_bookmark_sync_items_status ON bookmark_sync_items(account_id, restrict, status);
CREATE INDEX IF NOT EXISTS idx_file_ops_journal_job ON file_ops_journal(job_id);
CREATE INDEX IF NOT EXISTS idx_file_ops_journal_state ON file_ops_journal(state);
CREATE INDEX IF NOT EXISTS idx_file_conflicts_open ON file_conflicts(resolution, conflict_type);
"#;

pub fn user_version(conn: &rusqlite::Connection) -> crate::error::AppResult<i32> {
    let v: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(v)
}

pub fn set_user_version(conn: &rusqlite::Connection, version: i32) -> crate::error::AppResult<()> {
    conn.execute_batch(&format!("PRAGMA user_version = {version};"))?;
    Ok(())
}

/// 保护：若数据库版本高于当前程序支持的版本，拒绝写入，避免破坏新版本数据。
pub fn check_version_supported(conn: &rusqlite::Connection) -> crate::error::AppResult<i32> {
    let version = user_version(conn)?;
    if version > SCHEMA_VERSION {
        return Err(crate::error::AppError::invalid(format!(
            "数据库版本（v{version}）高于当前程序支持的版本（v{SCHEMA_VERSION}），已拒绝打开以避免破坏数据，请升级 PixManager。"
        )));
    }
    Ok(version)
}

/// 读取某张表的列名集合。
pub fn table_columns(conn: &rusqlite::Connection, table: &str) -> crate::error::AppResult<Vec<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    let mut columns = Vec::new();
    for row in rows {
        columns.push(row?);
    }
    Ok(columns)
}

fn add_column_if_missing(
    conn: &rusqlite::Connection,
    table: &str,
    columns: &[String],
    name: &str,
    definition: &str,
) -> crate::error::AppResult<()> {
    if !columns.iter().any(|c| c == name) {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {name} {definition}"),
            [],
        )?;
    }
    Ok(())
}

/// 补齐旧库缺少的全部扩展列（幂等）。
pub fn ensure_columns(conn: &rusqlite::Connection) -> crate::error::AppResult<()> {
    let artworks = table_columns(conn, "artworks")?;
    add_column_if_missing(conn, "artworks", &artworks, "sync_error", "TEXT")?;
    add_column_if_missing(conn, "artworks", &artworks, "ai_type", "INTEGER DEFAULT 1")?;
    add_column_if_missing(conn, "artworks", &artworks, "sync_error_kind", "TEXT")?;
    add_column_if_missing(conn, "artworks", &artworks, "sync_attempts", "INTEGER DEFAULT 0")?;
    add_column_if_missing(conn, "artworks", &artworks, "next_retry_at", "TEXT")?;
    // v2 扩展
    add_column_if_missing(conn, "artworks", &artworks, "remote_page_count", "INTEGER")?;
    add_column_if_missing(
        conn,
        "artworks",
        &artworks,
        "page_count_source",
        "TEXT DEFAULT 'unknown'",
    )?;
    add_column_if_missing(conn, "artworks", &artworks, "metadata_checked_at", "TEXT")?;
    add_column_if_missing(
        conn,
        "artworks",
        &artworks,
        "storage_mode",
        "TEXT DEFAULT 'files'",
    )?;

    let images = table_columns(conn, "images")?;
    if !images.is_empty() {
        add_column_if_missing(conn, "images", &images, "storage_type", "TEXT DEFAULT 'file'")?;
        add_column_if_missing(conn, "images", &images, "archive_path", "TEXT")?;
        add_column_if_missing(conn, "images", &images, "entry_path", "TEXT")?;
        add_column_if_missing(conn, "images", &images, "file_size", "INTEGER")?;
        add_column_if_missing(conn, "images", &images, "mtime", "INTEGER")?;
    }

    let queue = table_columns(conn, "download_queue")?;
    if !queue.is_empty() {
        add_column_if_missing(conn, "download_queue", &queue, "batch_id", "INTEGER")?;
        add_column_if_missing(
            conn,
            "download_queue",
            &queue,
            "source",
            "TEXT DEFAULT 'subscription'",
        )?;
        add_column_if_missing(conn, "download_queue", &queue, "account_id", "TEXT")?;
        add_column_if_missing(
            conn,
            "download_queue",
            &queue,
            "library_root_snapshot",
            "TEXT",
        )?;
        add_column_if_missing(conn, "download_queue", &queue, "state", "TEXT DEFAULT 'pending'")?;
        add_column_if_missing(conn, "download_queue", &queue, "missing_pages_json", "TEXT")?;
        add_column_if_missing(conn, "download_queue", &queue, "title", "TEXT")?;
        add_column_if_missing(conn, "download_queue", &queue, "thumb_url", "TEXT")?;
        add_column_if_missing(conn, "download_queue", &queue, "is_r18", "INTEGER DEFAULT 0")?;
        add_column_if_missing(conn, "download_queue", &queue, "remote_page_count", "INTEGER")?;
    }

    // 针对已同步过 Pixiv 详情的存量作品，若 remote_page_count 尚空则安全回填（仅限 last_synced 非空的行）。
    conn.execute(
        "UPDATE artworks
            SET remote_page_count = page_count,
                page_count_source = 'remote'
          WHERE remote_page_count IS NULL
            AND last_synced IS NOT NULL
            AND TRIM(COALESCE(last_synced, '')) != ''
            AND page_count IS NOT NULL
            AND page_count >= 1",
        [],
    )?;

    Ok(())
}

/// 补齐旧库的 `bookmark_subs` 列（幂等）。
pub fn ensure_bookmark_subs_cols(conn: &rusqlite::Connection) -> crate::error::AppResult<()> {
    let columns = table_columns(conn, "bookmark_subs")?;
    let has_bid = columns.iter().any(|c| c == "last_bid");
    let has_pid = columns.iter().any(|c| c == "last_pid");
    if has_bid && !has_pid {
        conn.execute(
            "ALTER TABLE bookmark_subs RENAME COLUMN last_bid TO last_pid",
            [],
        )?;
    }
    if !columns.iter().any(|c| c == "restrict") {
        conn.execute(
            "ALTER TABLE bookmark_subs ADD COLUMN restrict TEXT DEFAULT 'public'",
            [],
        )?;
    }
    Ok(())
}

/// 丢弃旧表与危险的全局 sha256 唯一索引。
pub fn drop_legacy_tables(conn: &rusqlite::Connection) -> crate::error::AppResult<()> {
    conn.execute("DROP TABLE IF EXISTS subscriptions", [])?;
    conn.execute("DROP INDEX IF EXISTS uidx_images_sha256", [])?;
    Ok(())
}

/// 旧库是否还带着 `uidx_images_sha256` 唯一索引（启动时据此提示用户跑校验）。
pub fn has_legacy_sha256_index(conn: &rusqlite::Connection) -> crate::error::AppResult<bool> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='uidx_images_sha256')",
        [],
        |row| row.get(0),
    )?;
    Ok(exists)
}

/// 只按 (artwork_id, page) 去重并建立唯一索引。
pub fn ensure_unique_indexes(conn: &rusqlite::Connection) -> crate::error::AppResult<()> {
    conn.execute(
        "DELETE FROM images WHERE id NOT IN (
             SELECT MIN(id) FROM images GROUP BY artwork_id, page
         )",
        [],
    )?;
    conn.execute_batch(
        "DROP INDEX IF EXISTS uidx_images_sha256;
         CREATE UNIQUE INDEX IF NOT EXISTS uidx_images_artwork_page ON images(artwork_id, page);",
    )?;
    Ok(())
}

/// 是否存在尚未升级的列、表或索引（用于迁移前自动备份判断）。
pub fn needs_migration(conn: &rusqlite::Connection) -> crate::error::AppResult<bool> {
    let version = user_version(conn)?;
    if version < SCHEMA_VERSION {
        // 全新空库（无 artworks 表）不需要备份。
        let has_artworks: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='artworks')",
            [],
            |row| row.get(0),
        )?;
        if has_artworks {
            return Ok(true);
        }
    }
    let columns = table_columns(conn, "artworks")?;
    if !columns.is_empty()
        && (!columns.iter().any(|c| c == "sync_error_kind")
            || !columns.iter().any(|c| c == "remote_page_count"))
    {
        return Ok(true);
    }
    let images = table_columns(conn, "images")?;
    if !images.is_empty() && !images.iter().any(|c| c == "storage_type") {
        return Ok(true);
    }
    for table in [
        "download_queue",
        "download_batches",
        "bookmark_sync_state",
        "bookmark_sync_items",
        "file_ops_journal",
        "file_conflicts",
    ] {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [table],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(true);
        }
    }
    let has_unique: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='uidx_images_artwork_page')",
        [],
        |row| row.get(0),
    )?;
    Ok(!has_unique)
}
