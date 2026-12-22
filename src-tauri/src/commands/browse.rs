use std::path::Path;
use std::sync::atomic::Ordering;

use rusqlite::Connection;
use tauri::{AppHandle, State};

use crate::commands::download;
use crate::commands::task::{TaskKind, TaskRegistry, TaskSlot, TaskUpdate};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::models::{ArtworkCover, AuthorRow, BookmarkSub, ListQuery, Page, SubPreview, TagRow};
use crate::net::pixiv::{AuthShape, PixivClient};
use crate::platform::paths;

fn open_library() -> AppResult<db::LibraryConnection> {
    let path = paths::db_path()?;
    if !path.is_file() {
        return Err(AppError::not_found("数据库尚未初始化，请先导入旧数据或扫描目录"));
    }
    db::open(&path)
}

fn like_pattern(q: Option<&str>) -> Option<String> {
    let keyword = q.map(str::trim).filter(|s| !s.is_empty())?;
    Some(format!("%{}%", crate::db::query::escape_like(keyword)))
}

const COVER_R18_SQL: &str = "SELECT EXISTS (
    SELECT 1 FROM artworks w
    JOIN artwork_tags at ON at.artwork_id = w.id
    JOIN tags t ON t.id = at.tag_id
    WHERE w.pixiv_id = ?1 AND t.name IN ('R-18', 'R-18G')
)";

fn artwork_cover(
    rating: &mut rusqlite::Statement<'_>,
    data_dir: &Path,
    pixiv_id: i64,
) -> AppResult<Option<ArtworkCover>> {
    let Some(path) = super::thumbnails::existing_cover(&data_dir.join("thumbnails"), pixiv_id) else {
        return Ok(None);
    };
    let is_r18 = rating.query_row([pixiv_id], |row| row.get(0))?;
    Ok(Some(ArtworkCover {
        path: path.to_string_lossy().into_owned(),
        is_r18,
    }))
}

/// 作者列表。每个作者带上最近 3 件作品的缩略图，供列表卡片做封面条。
///
/// 三个相关子查询都走 `idx_artworks_author_id`，几百个作者的量级可以直接接受；
/// 如果作者数上万再考虑改成窗口函数一次分组。
pub fn list_authors_with(
    conn: &Connection,
    data_dir: &Path,
    q: Option<&str>,
) -> AppResult<Vec<AuthorRow>> {
    let pattern = like_pattern(q);

    let sql = "SELECT au.id, au.pixiv_user_id, au.name, COUNT(a.id) AS artwork_count, au.profile_image,
                      (SELECT w.pixiv_id FROM artworks w WHERE w.author_id = au.id AND COALESCE(w.pixiv_status, 'active') <> 'deleted' ORDER BY w.id DESC LIMIT 1) AS c1,
                      (SELECT w.pixiv_id FROM artworks w WHERE w.author_id = au.id AND COALESCE(w.pixiv_status, 'active') <> 'deleted' ORDER BY w.id DESC LIMIT 1 OFFSET 1) AS c2,
                      (SELECT w.pixiv_id FROM artworks w WHERE w.author_id = au.id AND COALESCE(w.pixiv_status, 'active') <> 'deleted' ORDER BY w.id DESC LIMIT 1 OFFSET 2) AS c3
               FROM authors au
               LEFT JOIN artworks a ON a.author_id = au.id AND COALESCE(a.pixiv_status, 'active') <> 'deleted'
               WHERE (?1 IS NULL OR au.name LIKE ?1 ESCAPE '\\')
               GROUP BY au.id
               HAVING COUNT(a.id) > 0
               ORDER BY artwork_count DESC, au.name";

    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([pattern.as_deref()], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, Option<String>>(4)?,
            [
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, Option<i64>>(7)?,
            ],
        ))
    })?;

    let mut rating = conn.prepare(COVER_R18_SQL)?;
    let mut out = Vec::new();
    for row in rows {
        let (id, pixiv_user_id, name, artwork_count, profile_image, cover_ids) = row?;
        let mut covers = Vec::new();
        for pixiv_id in cover_ids.into_iter().flatten() {
            if let Some(cover) = artwork_cover(&mut rating, data_dir, pixiv_id)? {
                covers.push(cover);
            }
        }

        out.push(AuthorRow {
            id,
            pixiv_user_id,
            name,
            artwork_count,
            avatar_path: download::cached_avatar_path(data_dir, pixiv_user_id)
                .or_else(|| profile_image.filter(|value| !value.trim().is_empty())),
            covers,
        });
    }
    Ok(out)
}

/// 标签列表。每个标签附一张**随机**作品缩略图做封面。
///
/// 封面子查询必须限定在已 LIMIT 的结果集内，否则几千个标签会各跑一次随机排序。
/// 先用 CTE 排序截断，再对剩下的行取封面。
pub fn list_tags_with(
    conn: &Connection,
    data_dir: &Path,
    query: &ListQuery,
) -> AppResult<Page<TagRow>> {
    let pattern = like_pattern(query.q.as_deref());
    let (page, page_size) = db::query::page_of(query);
    let offset = (page as i64 - 1) * page_size as i64;

    // 先数总数：WHERE / HAVING 必须与下面完全一致，否则页数和实际行数对不上
    let total: i64 = conn.query_row(
        "SELECT COUNT(*) FROM (
             SELECT t.id
             FROM tags t
             JOIN artwork_tags at ON at.tag_id = t.id
             JOIN artworks w ON w.id = at.artwork_id AND COALESCE(w.pixiv_status, 'active') <> 'deleted'
             WHERE (?1 IS NULL OR t.name LIKE ?1 ESCAPE '\\' OR t.translated_name LIKE ?1 ESCAPE '\\')
             GROUP BY t.id
             HAVING COUNT(at.artwork_id) > 0
         )",
        [pattern.as_deref()],
        |row| row.get(0),
    )?;

    let sql = "WITH ranked AS (
                   SELECT t.id, t.name, t.translated_name, COUNT(at.artwork_id) AS usage
                   FROM tags t
                   JOIN artwork_tags at ON at.tag_id = t.id
                   JOIN artworks w ON w.id = at.artwork_id AND COALESCE(w.pixiv_status, 'active') <> 'deleted'
                   WHERE (?1 IS NULL OR t.name LIKE ?1 ESCAPE '\\' OR t.translated_name LIKE ?1 ESCAPE '\\')
                   GROUP BY t.id
                   HAVING COUNT(at.artwork_id) > 0
                   ORDER BY usage DESC, t.name
                   LIMIT ?2 OFFSET ?3
               )
               SELECT r.id, r.name, r.translated_name, r.usage,
                 (SELECT w.pixiv_id
                    FROM artwork_tags at2
                    JOIN artworks w ON w.id = at2.artwork_id AND COALESCE(w.pixiv_status, 'active') <> 'deleted'
                   WHERE at2.tag_id = r.id
                   ORDER BY RANDOM() LIMIT 1) AS cover_pixiv_id
               FROM ranked r
               ORDER BY r.usage DESC, r.name";

    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(
        rusqlite::params![pattern.as_deref(), page_size as i64, offset],
        |row| {
            let cover_pixiv_id: Option<i64> = row.get(4)?;
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                cover_pixiv_id,
            ))
        },
    )?;

    let mut rating = conn.prepare(COVER_R18_SQL)?;
    let mut items = Vec::with_capacity(page_size as usize);
    for row in rows {
        let (id, name, translated_name, count, cover_pixiv_id) = row?;
        let cover = cover_pixiv_id
            .map(|pixiv_id| artwork_cover(&mut rating, data_dir, pixiv_id))
            .transpose()?
            .flatten();
        items.push(TagRow {
            id,
            name,
            translated_name,
            count,
            cover_is_r18: cover.as_ref().is_some_and(|cover| cover.is_r18),
            cover_path: cover.map(|cover| cover.path),
        });
    }

    let total_pages = if total == 0 {
        0
    } else {
        ((total + page_size as i64 - 1) / page_size as i64) as u32
    };

    Ok(Page {
        items,
        total,
        page,
        page_size,
        total_pages,
    })
}

/// 头像优先取 `data_dir/avatars/<pixiv_user_id>.png`，
/// 回退到 `authors.profile_image`（旧库可能存了本地路径）。
pub fn author_avatar_with(
    conn: &Connection,
    data_dir: &Path,
    author_id: i64,
) -> AppResult<Option<String>> {
    let (pixiv_user_id, profile_image): (i64, Option<String>) = conn
        .query_row(
            "SELECT pixiv_user_id, profile_image FROM authors WHERE id = ?1",
            [author_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| AppError::not_found(format!("作者 {author_id} 不存在")))?;

    if let Some(path) = download::cached_avatar_path(data_dir, pixiv_user_id) {
        return Ok(Some(path));
    }

    if let Some(path) = profile_image.filter(|p| !p.is_empty()) {
        if Path::new(&path).is_file() {
            return Ok(Some(path));
        }
    }

    Ok(None)
}

fn sub_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BookmarkSub> {
    Ok(BookmarkSub {
        pixiv_user_id: row.get(0)?,
        name: row.get(1)?,
        avatar_path: None,
        last_pid: row.get(2)?,
        auto_download: row.get::<_, i64>(3)? != 0,
        last_checked: row.get(4)?,
        last_result: row.get(5)?,
        created_at: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
        restrict: row
            .get::<_, Option<String>>(7)?
            .unwrap_or_else(|| "public".to_string()),
    })
}

const SUB_COLUMNS: &str = "pixiv_user_id, name, last_pid, COALESCE(auto_download, 1), last_checked, last_result, created_at, COALESCE(restrict, 'public')";

pub fn list_subs_with(conn: &Connection) -> AppResult<Vec<BookmarkSub>> {
    let mut stmt =
        conn.prepare(&format!("SELECT {SUB_COLUMNS} FROM bookmark_subs ORDER BY created_at DESC"))?;
    let rows = stmt.query_map([], sub_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn sub_of(conn: &Connection, pixiv_user_id: i64) -> AppResult<BookmarkSub> {
    conn.query_row(
        &format!("SELECT {SUB_COLUMNS} FROM bookmark_subs WHERE pixiv_user_id = ?1"),
        [pixiv_user_id],
        sub_row,
    )
    .map_err(|_| AppError::not_found(format!("订阅 {pixiv_user_id} 不存在")))
}

pub fn add_sub_with(conn: &Connection, pixiv_user_id: i64, restrict: &str) -> AppResult<BookmarkSub> {
    if pixiv_user_id <= 0 {
        return Err(AppError::invalid("Pixiv 用户 ID 必须是正整数"));
    }
    // 已存在时不覆盖：用户可能手动改过自动下载开关
    conn.execute(
        "INSERT OR IGNORE INTO bookmark_subs (pixiv_user_id, auto_download, restrict)
         VALUES (?1, 1, ?2)",
        rusqlite::params![pixiv_user_id, restrict],
    )?;
    // 之前识别不出「自己」时可能是按 public 加的；现在确认是本账号就升级成 private，
    // 否则私密收藏永远拉不到。
    if restrict == "private" {
        let _ = conn.execute(
            "UPDATE bookmark_subs SET restrict = 'private'
             WHERE pixiv_user_id = ?1 AND COALESCE(restrict, 'public') <> 'private'",
            [pixiv_user_id],
        );
    }
    sub_of(conn, pixiv_user_id)
}

/// 保存 Refresh Token 后调用：把当前账号加进「收藏订阅」（私密收藏）。
///
/// 已存在时保持原状：不覆盖用户改过的自动下载开关，也不把它降级成 public。
/// 返回是否新建了一条。
pub fn ensure_self_sub(conn: &Connection, pixiv_user_id: i64, name: Option<&str>) -> AppResult<bool> {
    if pixiv_user_id <= 0 {
        return Ok(false);
    }
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO bookmark_subs (pixiv_user_id, name, restrict, auto_download)
         VALUES (?1, ?2, 'private', 1)",
        rusqlite::params![pixiv_user_id, name],
    )?;
    if inserted == 0 {
        // 已存在：确保是 private（旧版本可能按 public 加过），并补上缺失的昵称。
        let _ = conn.execute(
            "UPDATE bookmark_subs SET restrict = 'private'
             WHERE pixiv_user_id = ?1 AND COALESCE(restrict, 'public') <> 'private'",
            [pixiv_user_id],
        );
        if let Some(name) = name.map(str::trim).filter(|value| !value.is_empty()) {
            let _ = conn.execute(
                "UPDATE bookmark_subs SET name = ?1
                 WHERE pixiv_user_id = ?2 AND COALESCE(TRIM(name), '') = ''",
                rusqlite::params![name, pixiv_user_id],
            );
        }
    }
    Ok(inserted > 0)
}

/// 保存 token 后调用：识别当前账号，确保「收藏订阅」里有它的一条私密订阅。
///
/// 识别失败（token 无效 / 网络不通 / 库还没初始化）返回 false，调用方静默吞掉。
pub async fn ensure_self_subscription(
    app: &tauri::AppHandle,
    identity: Option<(i64, Option<String>)>,
) -> AppResult<()> {
    use tauri::Emitter;

    let (user_id, name) = match identity {
        Some(identity) => identity,
        None => PixivClient::from_settings()?.self_user().await?,
    };
    let conn = open_library()?;
    if ensure_self_sub(&conn, user_id, name.as_deref())? {
        let _ = app.emit("bookmark-subs-changed", ());
    }
    Ok(())
}

/// 「检查私密收藏」的诊断结果：一次看清是认不出账号，还是接口不给数据。
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SelfBookmarkCheck {
    pub user_id: Option<i64>,
    pub name: Option<String>,
    /// 识别当前账号失败的原因
    pub error: Option<String>,
    pub private_count: Option<usize>,
    pub private_error: Option<String>,
    pub public_count: Option<usize>,
    pub public_error: Option<String>,
    /// 现有订阅（含 restrict），用来确认自己的那条有没有被识别成 private
    pub subs: Vec<BookmarkSub>,
    /// 换票响应骨架：账号识别失败时看它缺了什么
    pub auth_shape: Option<AuthShape>,
}

/// 诊断「我的私密收藏」链路：我是谁、私密/公开各能读到多少件。
#[tauri::command]
pub async fn diagnose_bookmarks() -> AppResult<SelfBookmarkCheck> {
    let client = PixivClient::from_settings()?;
    let mut out = SelfBookmarkCheck::default();

    if let Ok(conn) = open_library() {
        out.subs = list_subs_with(&conn).unwrap_or_default();
    }

    let (user_id, name) = match client.self_user().await {
        Ok(user) => user,
        Err(error) => {
            out.error = Some(error.message);
            out.auth_shape = client.auth_shape();
            return Ok(out);
        }
    };
    out.user_id = Some(user_id);
    out.name = name;
    out.auth_shape = client.auth_shape();

    // 各拉一页即可：能读到数据就说明链路通，读不到就带出 Pixiv 的报错
    match client.user_bookmarks(user_id, "private", None).await {
        Ok((items, _)) => out.private_count = Some(items.len()),
        Err(error) => out.private_error = Some(error.message),
    }
    match client.user_bookmarks(user_id, "public", None).await {
        Ok((items, _)) => out.public_count = Some(items.len()),
        Err(error) => out.public_error = Some(error.message),
    }

    Ok(out)
}

pub fn remove_sub_with(conn: &Connection, pixiv_user_id: i64) -> AppResult<bool> {
    // 只删订阅记录，已下载的作品保留（01-范围与功能清单.md §8）
    let affected = conn.execute(
        "DELETE FROM bookmark_subs WHERE pixiv_user_id = ?1",
        [pixiv_user_id],
    )?;
    Ok(affected > 0)
}

pub fn toggle_sub_auto_with(conn: &Connection, pixiv_user_id: i64) -> AppResult<BookmarkSub> {
    conn.execute(
        "UPDATE bookmark_subs SET auto_download = 1 - COALESCE(auto_download, 1) WHERE pixiv_user_id = ?1",
        [pixiv_user_id],
    )?;
    sub_of(conn, pixiv_user_id)
}

fn store_sub_name(conn: &Connection, pixiv_user_id: i64, name: &str) {
    let _ = conn.execute(
        "UPDATE bookmark_subs SET name = ?1 WHERE pixiv_user_id = ?2",
        rusqlite::params![name.trim(), pixiv_user_id],
    );
}

#[tauri::command]
pub fn list_authors(q: Option<String>) -> AppResult<Vec<AuthorRow>> {
    let conn = open_library()?;
    let data_dir = paths::data_dir()?;
    list_authors_with(&conn, &data_dir, q.as_deref())
}

#[tauri::command]
pub fn list_tags(query: ListQuery) -> AppResult<Page<TagRow>> {
    let conn = open_library()?;
    let data_dir = paths::data_dir()?;
    list_tags_with(&conn, &data_dir, &query)
}

#[tauri::command]
pub fn get_author_avatar(author_id: i64) -> AppResult<Option<String>> {
    let conn = open_library()?;
    let data_dir = paths::data_dir()?;
    author_avatar_with(&conn, &data_dir, author_id)
}

/// 库里还没有昵称的行（老数据 / 订阅时离线）。空字符串也算缺失。
fn needs_name(name: Option<&str>) -> bool {
    name.map(|value| value.trim().is_empty()).unwrap_or(true)
}

#[tauri::command]
pub async fn list_bookmark_subs() -> AppResult<Vec<BookmarkSub>> {
    // 老数据（以及订阅时离线的情况）name 是空的：逐个补一次昵称，成功后写回库。
    let missing: Vec<i64> = {
        let conn = open_library()?;
        list_subs_with(&conn)?
            .into_iter()
            .filter(|sub| needs_name(sub.name.as_deref()))
            .map(|sub| sub.pixiv_user_id)
            .collect()
    };

    if !missing.is_empty() {
        // 补昵称只是锦上添花，不能把订阅列表卡在网络上：没有 token 直接跳过，
        // 有 token 时整段最多等 8 秒，超时就先显示「未知用户」，下次再补。
        let has_token = crate::commands::settings::view()
            .map(|view| view.has_token)
            .unwrap_or(false);
        if has_token {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                backfill_sub_names(&missing),
            )
            .await;
        }
    }

    let conn = open_library()?;
    let data_dir = paths::data_dir()?;
    let mut subs = list_subs_with(&conn)?;
    for sub in &mut subs {
        sub.avatar_path = download::cached_avatar_path(&data_dir, sub.pixiv_user_id);
    }
    Ok(subs)
}

/// 逐个把缺失的订阅昵称补进库；失败/超时都由调用方吞掉。
async fn backfill_sub_names(ids: &[i64]) {
    let Ok(client) = PixivClient::from_settings() else {
        return;
    };
    for pixiv_user_id in ids {
        let Ok(Some(name)) = client.user_name(*pixiv_user_id).await else {
            continue;
        };
        if let Ok(conn) = open_library() {
            store_sub_name(&conn, *pixiv_user_id, &name);
        }
    }
}

#[tauri::command]
pub async fn add_bookmark_sub(pixiv_user_id: i64, _check_now: bool) -> AppResult<BookmarkSub> {
    // 订阅自己 = 要拉自己的私密收藏；订阅别人只有公开收藏可看。
    // 识别不了当前账号（没填 token / token 失效）时按公开处理，不阻塞订阅本身。
    let client = PixivClient::from_settings().ok();
    let restrict = match client.as_ref() {
        Some(client) => match client.self_user().await {
            Ok((my_id, _)) if my_id == pixiv_user_id => "private",
            _ => "public",
        },
        None => "public",
    };

    {
        let conn = open_library()?;
        add_sub_with(&conn, pixiv_user_id, restrict)?;
    }

    // 订阅本身不依赖网络；能连上 Pixiv 就顺手把昵称补上
    if let Some(client) = client.as_ref() {
        if let Ok(Some(name)) = client.user_name(pixiv_user_id).await {
            if let Ok(conn) = open_library() {
                store_sub_name(&conn, pixiv_user_id, &name);
            }
        }
    }

    let conn = open_library()?;
    sub_of(&conn, pixiv_user_id)
}

#[tauri::command]
pub fn remove_bookmark_sub(pixiv_user_id: i64) -> AppResult<bool> {
    let conn = open_library()?;
    remove_sub_with(&conn, pixiv_user_id)
}

#[tauri::command]
pub fn toggle_bookmark_sub_auto(pixiv_user_id: i64) -> AppResult<BookmarkSub> {
    let conn = open_library()?;
    toggle_sub_auto_with(&conn, pixiv_user_id)
}

#[tauri::command]
pub async fn preview_bookmark_sub(
    state: tauri::State<'_, super::online::OnlineClient>,
    pixiv_user_id: i64,
) -> AppResult<SubPreview> {
    if pixiv_user_id <= 0 {
        return Err(AppError::invalid("Pixiv 用户 ID 必须是正整数"));
    }
    let result = match super::online::client(&state) {
        Ok(client) => client.subscription_name(pixiv_user_id).await,
        Err(error) => Err(error),
    };
    // 明确的 404 阻止提交。断网、未登录等情况仍允许手动按 UID 订阅。
    let name = match result {
        Err(error) if error.code == "NOT_FOUND" => return Err(error),
        other => other.ok().flatten().unwrap_or_default(),
    };
    Ok(SubPreview { pixiv_user_id, name, total_bookmarks: None })
}

/// 重新获取所有作者的头像（按 `pixiv_user_id` 调 `/v1/user/detail`）。
///
/// 会覆盖本地缓存：点这个按钮通常就是因为某个头像缺失或不对。
#[tauri::command]
pub async fn refresh_author_avatars(
    app: AppHandle,
    state: State<'_, TaskRegistry>,
) -> AppResult<usize> {
    let Some(task) = state.begin_with_app(TaskKind::Avatar, "准备更新头像…", &app) else {
        return Err(AppError::invalid("已有任务在运行"));
    };
    let outcome = refresh_avatars_inner(&task).await;
    match &outcome {
        Err(error) => task.fail(error.message.clone()),
        Ok(updated) => {
            if task.is_cancelled() {
                task.cancelled(format!("头像更新已取消：已更新 {updated} 个"));
            } else {
                task.succeed(format!("头像更新完成：{updated} 个"));
            }
        }
    }
    outcome
}

async fn refresh_avatars_inner(task: &TaskSlot<'_>) -> AppResult<usize> {
    let cancel = task.cancel();
    let client = PixivClient::from_settings()?;
    let data_dir = paths::data_dir()?;
    let conn = open_library()?;
    let delay_ms = crate::commands::settings::view()?.sync_delay_ms as u64;

    let authors: Vec<(i64, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT pixiv_user_id, profile_image FROM authors WHERE pixiv_user_id > 0 ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.filter_map(Result::ok).collect()
    };

    let total = authors.len();
    let mut updated = 0usize;

    for (index, (pixiv_user_id, profile_image)) in authors.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        task.report(
            TaskUpdate::default()
                .current(index)
                .total(total)
                .imported(updated)
                .message(format!("更新作者头像 {}/{}", index + 1, total)),
        );

        let url = match client.user_avatar_url(*pixiv_user_id).await {
            Ok(Some(url)) => Some(url),
            _ => profile_image.clone(),
        };
        let Some(url) = url else {
            continue;
        };

        // 覆盖旧文件，保证「更新」真的能换掉不对的头像
        let target = data_dir
            .join("avatars")
            .join(format!("{pixiv_user_id}.png"));
        let _ = std::fs::remove_file(&target);
        if download::ensure_avatar(&client, &data_dir, *pixiv_user_id, Some(url.as_str()), None)
            .await
            .unwrap_or(false)
        {
            updated += 1;
        }
        let _ = conn.execute(
            "UPDATE authors SET profile_image = ?1 WHERE pixiv_user_id = ?2",
            rusqlite::params![url, pixiv_user_id],
        );

        if delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        }
    }

    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema::SCHEMA_SQL).unwrap();
        conn.execute(
            "INSERT INTO authors (pixiv_user_id, name) VALUES (1, '多い作者')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO authors (pixiv_user_id, name) VALUES (2, '少ない作者')",
            [],
        )
        .unwrap();
        for i in 0..3 {
            conn.execute(
                "INSERT INTO artworks (pixiv_id, title, author_id) VALUES (?1, ?2, 1)",
                rusqlite::params![100 + i, format!("多{i}")],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO artworks (pixiv_id, title, author_id) VALUES (200, '少0', 2)",
            [],
        )
        .unwrap();

        conn.execute("INSERT INTO tags (name, translated_name) VALUES ('R-18', '成人')", [])
            .unwrap();
        conn.execute("INSERT INTO tags (name) VALUES ('风景')", []).unwrap();
        conn.execute("INSERT INTO artwork_tags (artwork_id, tag_id) VALUES (1, 1)", [])
            .unwrap();
        conn.execute("INSERT INTO artwork_tags (artwork_id, tag_id) VALUES (2, 1)", [])
            .unwrap();
        conn.execute("INSERT INTO artwork_tags (artwork_id, tag_id) VALUES (3, 2)", [])
            .unwrap();
        conn
    }

    #[test]
    fn hidden_artworks_are_excluded_from_lists_and_stats() {
        let conn = memory_db();
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp");

        let before = crate::commands::artworks::stats_with(&conn).unwrap().artworks;

        // visible=false 的作品会被标记成 deleted（见 fetch_and_import / sync_one）
        conn.execute("UPDATE artworks SET pixiv_status = 'deleted' WHERE id = 4", [])
            .unwrap();

        let authors = list_authors_with(&conn, &dir, None).unwrap();
        assert_eq!(authors.len(), 1, "只剩有可见作品的作者");
        assert_eq!(authors[0].name, "多い作者");

        let stats = crate::commands::artworks::stats_with(&conn).unwrap();
        assert_eq!(stats.artworks, before - 1, "隐藏作品不计入作品总数");
        assert_eq!(stats.deleted, 1, "隐藏数量单独统计");
    }

    #[test]
    fn cover_rating_comes_from_the_artwork_not_the_gallery_tag() {
        let conn = memory_db();
        conn.execute("UPDATE tags SET name = 'R-18G' WHERE id = 1", [])
            .unwrap();
        let dir = std::env::temp_dir().join(format!("pixowo-cover-test-{}", std::process::id()));
        let thumbnails = dir.join("thumbnails");
        std::fs::create_dir_all(&thumbnails).unwrap();
        for pixiv_id in [100, 101, 102] {
            std::fs::write(thumbnails.join(format!("{pixiv_id}.jpg")), []).unwrap();
        }
        let authors = list_authors_with(&conn, &dir, None).unwrap();
        let tags = list_tags_with(&conn, &dir, &ListQuery::default()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            authors[0].covers.iter().map(|cover| cover.is_r18).collect::<Vec<_>>(),
            [false, true, true]
        );
        assert!(tags.items.iter().any(|tag| tag.name == "R-18G" && tag.cover_is_r18));
        assert!(tags.items.iter().any(|tag| tag.name == "风景" && !tag.cover_is_r18));
    }

    #[test]
    fn authors_ordered_by_artwork_count() {
        let conn = memory_db();
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp");
        std::fs::create_dir_all(dir.join("thumbnails")).unwrap();

        let rows = list_authors_with(&conn, &dir, None).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "多い作者");
        assert_eq!(rows[0].artwork_count, 3);
        assert_eq!(rows[1].artwork_count, 1);
    }

    #[test]
    fn authors_and_tags_disappear_after_artworks_deleted() {
        let conn = memory_db();
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp");

        // 只挂在「作者 2 的唯一作品」（artwork id = 4）上的标签
        conn.execute("INSERT INTO tags (name) VALUES ('孤标签')", []).unwrap();
        conn.execute("INSERT INTO artwork_tags (artwork_id, tag_id) VALUES (4, 3)", [])
            .unwrap();

        conn.execute("DELETE FROM artworks WHERE author_id = 2", []).unwrap();

        let authors = list_authors_with(&conn, &dir, None).unwrap();
        assert_eq!(authors.len(), 1, "没有作品的作者不该再出现在列表里");
        assert_eq!(authors[0].name, "多い作者");

        // 残留的 artwork_tags 行（无外键级联时）不能把标签留在列表里
        let tags = list_tags_with(&conn, &dir, &ListQuery::default()).unwrap();
        assert!(
            tags.items.iter().all(|tag| tag.name != "孤标签"),
            "没有作品的标签不该再出现在列表里"
        );
    }

    #[test]
    fn authors_search_filters() {
        let conn = memory_db();
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp");
        let rows = list_authors_with(&conn, &dir, Some("少な")).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "少ない作者");
    }

    #[test]
    fn tags_ordered_by_usage_and_searchable_by_translation() {
        let conn = memory_db();
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp");
        std::fs::create_dir_all(dir.join("thumbnails")).unwrap();

        let rows = list_tags_with(&conn, &dir, &ListQuery::default()).unwrap();
        assert_eq!(rows.items[0].name, "R-18");
        assert_eq!(rows.items[0].count, 2);

        // 译名也要能搜到
        let by_translation = list_tags_with(
            &conn,
            &dir,
            &ListQuery {
                q: Some("成人".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(by_translation.items.len(), 1);
        assert_eq!(by_translation.items[0].name, "R-18");
    }

    #[test]
    fn tags_limit_is_applied() {
        let conn = memory_db();
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp");
        let rows = list_tags_with(
            &conn,
            &dir,
            &ListQuery {
                page_size: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rows.items.len(), 1, "page_size 应限制每页条数");
        assert_eq!(rows.items[0].name, "R-18", "应保留使用次数最高的标签");
        assert!(rows.total > 1, "总数应包含所有标签，不受每页条数影响");
    }

    #[test]
    fn subscriptions_add_toggle_remove() {
        let conn = memory_db();

        let added = add_sub_with(&conn, 777, "public").unwrap();
        assert!(added.auto_download);
        assert_eq!(added.pixiv_user_id, 777);
        assert_eq!(added.restrict, "public");

        // 重复添加同一类型是幂等的
        let again = add_sub_with(&conn, 777, "public").unwrap();
        assert!(again.auto_download);
        assert_eq!(again.restrict, "public", "重复添加不应改变类型");
        assert_eq!(list_subs_with(&conn).unwrap().len(), 1);

        // 确认「这是我自己」后再添加：retrofit 成 private，否则私密收藏拉不到
        let upgraded = add_sub_with(&conn, 777, "private").unwrap();
        assert_eq!(upgraded.restrict, "private");

        let toggled = toggle_sub_auto_with(&conn, 777).unwrap();
        assert!(!toggled.auto_download);

        assert!(remove_sub_with(&conn, 777).unwrap());
        assert!(list_subs_with(&conn).unwrap().is_empty());

        // 退订后作品仍在（这里只是确认不会误删）
        assert!(!remove_sub_with(&conn, 777).unwrap());
    }

    #[test]
    fn rejects_invalid_user_id() {
        let conn = memory_db();
        assert_eq!(
            add_sub_with(&conn, 0, "public").unwrap_err().code,
            "INVALID_INPUT"
        );
    }

    #[test]
    fn ensure_self_sub_creates_private_sub_once() {
        let conn = memory_db();

        assert!(ensure_self_sub(&conn, 4242, Some("我")).unwrap());
        let subs = list_subs_with(&conn).unwrap();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].restrict, "private");
        assert_eq!(subs[0].name.as_deref(), Some("我"));

        // 重复保存 token 不再新建，也不覆盖用户的开关
        toggle_sub_auto_with(&conn, 4242).unwrap();
        assert!(!ensure_self_sub(&conn, 4242, Some("我")).unwrap());
        let subs = list_subs_with(&conn).unwrap();
        assert_eq!(subs.len(), 1);
        assert!(!subs[0].auto_download, "自动下载开关应保留");

        // 旧版本可能按 public 加过节流：ensure 时应升级成 private
        let legacy = memory_db();
        add_sub_with(&legacy, 5555, "public").unwrap();
        assert!(!ensure_self_sub(&legacy, 5555, None).unwrap());
        assert_eq!(list_subs_with(&legacy).unwrap()[0].restrict, "private");
    }

    #[test]
    fn name_backfill_only_targets_blank_rows() {
        assert!(needs_name(None));
        assert!(needs_name(Some("")));
        assert!(needs_name(Some("   ")));
        assert!(!needs_name(Some("Tumber")));
    }
}
