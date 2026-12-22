use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::future::{Either, select};
use sha2::{Digest, Sha256};
use tauri::ipc::Channel;
use tokio::sync::Notify;

use crate::commands::{download, settings};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::net::pixiv::{
    IllustData, OnlineCommentPage, OnlineDetail, OnlinePage, OnlineUser, OnlineUserPage,
    PixivClient,
};
use crate::platform::paths;

const API_BASE: &str = "https://app-api.pixiv.net";
pub(crate) const CACHE_DIR_NAME: &str = "online_cache";
mod cache;
use cache::{Cache, Kind, Stats};
use std::collections::HashSet;

/// 在线模式共用一个 PixivClient：token 缓存与连接池都复用，
/// 否则每张卡片图片都要重新换一次票。
#[derive(Default)]
pub struct OnlineClient {
    api: Mutex<Option<Arc<PixivClient>>>,
    /// 下载入库串行：SQLite 写 + 磁盘缩略图，同一时间只跑一件
    download: Mutex<Option<Arc<Transfer>>>,
    /// 动图合成占用 CPU，一次只生成一件。排队的同一作品可以复用成品。
    ugoira_preview: tokio::sync::Mutex<()>,
    image_cache: Arc<Mutex<Cache>>,
}

struct Active<'a>(&'a OnlineClient);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.download.lock().unwrap().take();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Phase { Running, Encoding, Importing, Paused, Cancelled, Finished }

pub(super) struct Transfer {
    id: i64,
    attempt: u64,
    phase: Mutex<Phase>,
    pub stop: Arc<AtomicBool>,
    wake: Notify,
    channel: Channel<OnlineDownloadProgress>,
    pub parts: PathBuf,
    pub meter: Mutex<super::download_meter::DownloadMeter>,
}

impl Transfer {
    pub async fn fetch(&self, client: &PixivClient, url: &str, dest: &Path, page: usize) -> AppResult<String> {
        client.fetch_image_with_progress(url, dest, &self.stop, &mut |written, total, delta| {
            self.meter.lock().unwrap().record(page, written, total, delta);
        }).await
    }

    fn send_snapshot(&self) {
        let snapshot = self.meter.lock().unwrap().snapshot(Instant::now());
        if let Some(snapshot) = snapshot {
            let _ = self.channel.send(OnlineDownloadProgress::Transfer(snapshot));
        }
    }

    async fn monitor(&self) {
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if *self.phase.lock().unwrap() == Phase::Running {
                self.send_snapshot();
            }
        }
    }

    pub fn report(&self, progress: OnlineDownloadProgress) -> AppResult<()> {
        let mut phase = self.phase.lock().unwrap();
        if self.stop.load(Ordering::Acquire) {
            return Err(AppError::cancelled());
        }
        *phase = match progress {
            OnlineDownloadProgress::Running => Phase::Running,
            OnlineDownloadProgress::Transfer(_) => unreachable!("字节进度不改变阶段"),
            OnlineDownloadProgress::Encoding => Phase::Encoding,
            OnlineDownloadProgress::Importing => Phase::Importing,
        };
        drop(phase);
        let _ = self.channel.send(progress);
        Ok(())
    }

    fn request(&self, action: DownloadAction) -> bool {
        let mut phase = self.phase.lock().unwrap();
        let running = *phase == Phase::Running;
        *phase = match (action, *phase) {
            (DownloadAction::Pause, Phase::Running) => Phase::Paused,
            (DownloadAction::Cancel, Phase::Running | Phase::Encoding) => Phase::Cancelled,
            _ => return false,
        };
        self.stop.store(true, Ordering::Release);
        // 网络等待可直接中断。转换线程需先退出，避免清理仍在使用的文件。
        if running {
            self.wake.notify_one();
        }
        true
    }
}

fn parts_dir(id: i64) -> AppResult<PathBuf> {
    let root = paths::data_dir()?.join("online_parts");
    let dir = root.join(id.to_string());
    if root.is_symlink() || dir.is_symlink() {
        return Err(AppError::invalid("下载临时目录不能是符号链接"));
    }
    Ok(dir)
}

fn discard_parts(dir: &Path) -> AppResult<()> {
    if !dir.try_exists()? { return Ok(()); }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let name = name.strip_suffix(".part").unwrap_or(&name);
        if let Some((hash, "img" | "zip")) = name.split_once('.') {
            if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && entry.file_type()?.is_file() {
                std::fs::remove_file(entry.path())?;
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

pub(super) fn client(state: &OnlineClient) -> AppResult<Arc<PixivClient>> {
    let mut guard = state
        .api
        .lock()
        .map_err(|_| AppError::internal("在线客户端锁已损坏"))?;
    if let Some(client) = guard.as_ref() {
        return Ok(Arc::clone(client));
    }
    let client = Arc::new(PixivClient::from_settings()?);
    *guard = Some(Arc::clone(&client));
    Ok(client)
}

fn open_library() -> AppResult<db::LibraryConnection> {
    let path = paths::db_path()?;
    let data_dir = paths::data_dir()?;
    std::fs::create_dir_all(&data_dir)?;
    if !path.is_file() {
        db::init(&path)?;
        return db::open(&path);
    }
    db::open(&path)
}

/// 翻页游标只接受 Pixiv 自己的 API 地址，避免这里变成任意 URL 转发器。
fn safe_cursor(cursor: Option<String>) -> AppResult<Option<String>> {
    let Some(cursor) = cursor
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    if !cursor.starts_with(API_BASE) {
        return Err(AppError::invalid("翻页游标不合法"));
    }
    Ok(Some(cursor))
}

fn page_url(path: &str, cursor: Option<String>) -> AppResult<String> {
    Ok(match safe_cursor(cursor)? {
        Some(cursor) => cursor,
        None => format!("{API_BASE}{path}"),
    })
}

/// 查询串百分号编码：Pixiv 的搜索词常带日文与空格，
/// 游标又是整段 URL，用 reqwest 的 query 反而不好拼。
fn encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

// ── 列表 ──────────────────────────────────────────────────────

fn author_feed_path(id: i64, manga: bool) -> String {
    let kind = if manga { "manga" } else { "illust" };
    format!("/v1/user/illusts?user_id={id}&type={kind}&filter=for_android")
}

#[tauri::command]
pub async fn online_recommended(
    state: tauri::State<'_, OnlineClient>,
    cursor: Option<String>,
) -> AppResult<OnlinePage> {
    let client = client(&state)?;
    let url = page_url("/v1/illust/recommended?content_type=illust&filter=for_android", cursor)?;
    client.online_feed(&url).await
}

/// 网页版发现（推荐页的 R18 发现）使用网页登录保存的会话。
#[tauri::command]
pub async fn online_discovery(
    state: tauri::State<'_, OnlineClient>,
    mode: Option<String>,
    cursor: Option<String>,
) -> AppResult<OnlinePage> {
    let client = client(&state)?;
    let mode = match mode.as_deref() {
        Some("r18") => "r18",
        Some("safe") => "safe",
        _ => "all",
    };
    client.discovery(mode, cursor.as_deref()).await
}

#[tauri::command]
pub async fn online_ranking(
    state: tauri::State<'_, OnlineClient>,
    mode: Option<String>,
    cursor: Option<String>,
) -> AppResult<OnlinePage> {
    let client = client(&state)?;
    // Pixiv 官方榜单模式；不在白名单里的一律回落到日榜，避免把用户输入拼进 URL
    const RANK_MODES: &[&str] = &[
        "day",
        "day_manga",
        "day_male",
        "day_female",
        "week",
        "week_original",
        "week_rookie",
        "month",
        "day_r18",
        "week_r18",
        "week_r18g",
    ];
    let mode = mode
        .as_deref()
        .filter(|value| RANK_MODES.contains(value))
        .unwrap_or("day");
    let url = page_url(&format!("/v1/illust/ranking?mode={mode}&filter=for_android"), cursor)?;
    client.online_feed(&url).await
}

/// 只接受 `YYYY-MM-DD`：日期会直接拼进查询串，不能放任意输入过去。
fn valid_date(value: Option<String>) -> Option<String> {
    let value = value?.trim().to_string();
    let bytes = value.as_bytes();
    let shape_ok = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit());
    shape_ok.then_some(value)
}

/// 搜索结果按收藏数过滤时，同时兼容两代 App API：
/// 新版认 `bookmark_num_min`，旧版只认 `bookmark_num` 枚举（4=100、7=1000、8=5000）。
/// 两个都带上，服务端会忽略不认识的参数，避免某一版里筛选静默失效。
fn bookmark_query_params(min: i64) -> Vec<(&'static str, String)> {
    let bucket = match min {
        0..=100 => 4,
        101..=1000 => 7,
        1001..=5000 => 8,
        _ => 8,
    };
    vec![
        ("bookmark_num_min", min.to_string()),
        ("bookmark_num", bucket.to_string()),
    ]
}

#[tauri::command]
pub async fn online_search_users(
    state: tauri::State<'_, OnlineClient>,
    word: String,
    cursor: Option<String>,
) -> AppResult<OnlineUserPage> {
    let word = word.trim();
    if word.is_empty() {
        return Err(AppError::invalid("请输入作者名"));
    }
    let path = format!("/v1/search/user?word={}&filter=for_android", encode_query(word));
    let url = page_url(&path, cursor)?;
    client(&state)?.user_page(&url).await
}

#[tauri::command]
pub async fn online_tag_suggestions(
    state: tauri::State<'_, OnlineClient>,
    word: String,
) -> AppResult<Vec<(String, Option<String>)>> {
    let word = word.trim();
    if word.is_empty() {
        return Ok(Vec::new());
    }
    let url = format!(
        "{API_BASE}/v2/search/autocomplete?word={}&merge_plain_keyword_results=true&include_translated_tag_results=true",
        encode_query(word)
    );
    client(&state)?.tag_suggestions(&url).await
}

#[tauri::command]
pub async fn online_search(
    state: tauri::State<'_, OnlineClient>,
    word: String,
    sort: Option<String>,
    target: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    bookmark_min: Option<i64>,
    cursor: Option<String>,
) -> AppResult<OnlinePage> {
    let client = client(&state)?;
    let word = word.trim();
    if word.is_empty() {
        return Err(AppError::invalid("搜索词不能为空"));
    }
    let sort = match sort.as_deref() {
        Some("date_asc") => "date_asc",
        Some("popular_desc") => "popular_desc",
        _ => "date_desc",
    };
    // 标签精确匹配 / 标签部分匹配 / 标题与简介
    let search_target = match target.as_deref() {
        Some("exact") => "exact_match_for_tags",
        Some("title") => "title_and_caption",
        _ => "partial_match_for_tags",
    };
    let mut path = format!(
        "/v1/search/illust?word={}&search_target={search_target}&sort={sort}&filter=for_android",
        encode_query(word)
    );
    if let Some(date) = valid_date(start_date) {
        path.push_str(&format!("&start_date={date}"));
    }
    if let Some(date) = valid_date(end_date) {
        path.push_str(&format!("&end_date={date}"));
    }
    if let Some(min) = bookmark_min.filter(|value| *value > 0) {
        for (key, value) in bookmark_query_params(min) {
            path.push_str(&format!("&{key}={value}"));
        }
    }
    let url = page_url(&path, cursor)?;
    client.online_feed(&url).await
}

#[tauri::command]
pub async fn online_following(
    state: tauri::State<'_, OnlineClient>,
    cursor: Option<String>,
    restrict: Option<String>,
) -> AppResult<OnlinePage> {
    let client = client(&state)?;
    // restrict=private 时只返回「私密关注」作者的新作
    let restrict = match restrict.as_deref() {
        Some("private") => "private",
        _ => "public",
    };
    let url = page_url(
        &format!("/v2/illust/follow?restrict={restrict}&filter=for_android"),
        cursor,
    )?;
    client.online_feed(&url).await
}

#[tauri::command]
pub async fn online_bookmarks(
    state: tauri::State<'_, OnlineClient>,
    cursor: Option<String>,
    restrict: Option<String>,
) -> AppResult<OnlinePage> {
    let client = client(&state)?;
    // 收藏列表要带自己的 user_id，顺手复用换票时记住的账号。
    // private 只有当前 token 的账号能读，读别人会 404。
    let (user_id, _) = client.self_user().await?;
    let restrict = match restrict.as_deref() {
        Some("private") => "private",
        _ => "public",
    };
    let url = page_url(
        &format!(
            "/v1/user/bookmarks/illust?user_id={user_id}&restrict={restrict}&filter=for_android"
        ),
        cursor,
    )?;
    client.online_feed(&url).await
}

/// 当前账号关注的作者列表；私密关注只有自己可读。
#[tauri::command]
pub async fn online_following_users(
    state: tauri::State<'_, OnlineClient>,
    user_id: Option<i64>,
    restrict: Option<String>,
    cursor: Option<String>,
) -> AppResult<OnlineUserPage> {
    let client = client(&state)?;
    let user_id = match user_id {
        Some(id) if id > 0 => id,
        _ => client.self_user().await?.0,
    };
    let restrict = match restrict.as_deref() {
        Some("private") => "private",
        _ => "public",
    };
    let cursor = safe_cursor(cursor)?;
    client.user_following(user_id, restrict, cursor.as_deref()).await
}

#[tauri::command]
pub async fn online_user_illusts(
    manga: Option<bool>,
    state: tauri::State<'_, OnlineClient>,
    user_id: i64,
    cursor: Option<String>,
) -> AppResult<OnlinePage> {
    let client = client(&state)?;
    let url = page_url(
        &author_feed_path(user_id, manga.unwrap_or(false)),
        cursor,
    )?;
    client.online_feed(&url).await
}

#[tauri::command]
pub async fn online_follow_user(
    state: tauri::State<'_, OnlineClient>,
    user_id: i64,
    follow: bool,
) -> AppResult<()> {
    client(&state)?.set_follow(user_id, follow).await
}

#[tauri::command]
pub async fn online_user_detail(
    state: tauri::State<'_, OnlineClient>,
    user_id: i64,
) -> AppResult<OnlineUser> {
    client(&state)?.user_detail(user_id).await
}

#[tauri::command]
pub async fn online_user_avatar(
    state: tauri::State<'_, OnlineClient>,
    user_id: i64,
) -> AppResult<Option<String>> {
    client(&state)?.user_avatar_url(user_id).await
}

/// 当前登录账号：在线模式判断「我的主页」显示谁。
#[derive(Debug, Clone, serde::Serialize)]
pub struct OnlineSelf {
    pub user_id: i64,
    pub name: Option<String>,
}

#[tauri::command]
pub async fn online_self(state: tauri::State<'_, OnlineClient>) -> AppResult<OnlineSelf> {
    let (user_id, name) = client(&state)?.self_user().await?;
    Ok(OnlineSelf { user_id, name })
}

/// 在线作品详情：多页作品要拿每页的 1200px 大图，列表接口只给首图。
#[tauri::command]
pub async fn online_illust_detail(
    refresh: Option<bool>,
    state: tauri::State<'_, OnlineClient>,
    illust_id: i64,
) -> AppResult<OnlineDetail> {
    client(&state)?.online_detail(illust_id, refresh.unwrap_or(false)).await
}

/// 一页作品评论。offset 为页偏移（0 起，Pixiv 每页 20 条）。
#[tauri::command]
pub async fn online_illust_comments(
    state: tauri::State<'_, OnlineClient>,
    illust_id: i64,
    offset: Option<i64>,
) -> AppResult<OnlineCommentPage> {
    client(&state)?.illust_comments(illust_id, offset).await
}

/// 一条评论下的回复。offset 为页偏移（0 起，Pixiv 每页 20 条）。
#[tauri::command]
pub async fn online_illust_comment_replies(
    state: tauri::State<'_, OnlineClient>,
    comment_id: i64,
    offset: Option<i64>,
) -> AppResult<OnlineCommentPage> {
    client(&state)?.illust_comment_replies(comment_id, offset).await
}

/// 发布评论：空内容与超长在命令层就挡掉，不发无意义请求。
///
/// `parent_comment_id` 非空表示这是对某条评论的回复。
#[tauri::command]
pub async fn online_add_comment(
    state: tauri::State<'_, OnlineClient>,
    illust_id: i64,
    comment: String,
    parent_comment_id: Option<i64>,
) -> AppResult<()> {
    let text = comment.trim();
    if text.is_empty() {
        return Err(AppError::invalid("评论内容不能为空"));
    }
    if text.chars().count() > 500 {
        return Err(AppError::invalid("评论最多 500 字"));
    }
    client(&state)?
        .add_comment(illust_id, text, parent_comment_id)
        .await
}

/// 删除自己发表的评论。Pixiv 侧会再校验一次归属，前端只对本人评论显示入口。
#[tauri::command]
pub async fn online_delete_comment(
    state: tauri::State<'_, OnlineClient>,
    comment_id: i64,
) -> AppResult<()> {
    client(&state)?.delete_comment(comment_id).await
}

/// 相关推荐作品，翻页时传上一页的 next_url。
#[tauri::command]
pub async fn online_illust_related(
    state: tauri::State<'_, OnlineClient>,
    illust_id: i64,
    cursor: Option<String>,
) -> AppResult<OnlinePage> {
    client(&state)?.illust_related(illust_id, cursor.as_deref()).await
}

#[tauri::command]
pub async fn online_set_bookmark(
    state: tauri::State<'_, OnlineClient>,
    illust_id: i64,
    bookmarked: bool,
) -> AppResult<()> {
    client(&state)?.set_bookmark(illust_id, bookmarked).await
}

/// 设置里的 token / 代理改过之后，丢掉缓存客户端，下次请求重新建。
#[tauri::command]
pub fn online_reset_client(state: tauri::State<'_, OnlineClient>) {
    reset_client(&state);
}

pub(crate) fn reset_client(state: &OnlineClient) {
    if let Ok(mut guard) = state.api.lock() {
        *guard = None;
    }
}

/// 手动刷新列表前清掉在线接口的短期缓存。
///
/// 列表缓存 TTL 是 2–5 分钟（`net::pixiv::cache_ttl`），不清的话用户主动
/// 刷新仍然会拿到旧列表。只清 API 缓存，不重建客户端、不动账号与 token。
#[tauri::command]
pub fn online_api_cache_clear(state: tauri::State<'_, OnlineClient>) {
    if let Ok(client) = client(&state) {
        client.clear_api_cache();
    }
}

/// 在线作品下载进本地资料库的结果。
#[derive(Debug, Clone, serde::Serialize)]
pub struct OnlineDownloadReport {
    pub pixiv_id: i64,
    pub pages: usize,
    pub directory: String,
}

/// 本地作品的全部已知页都入库后，在线查看器才显示已下载。
#[tauri::command]
pub fn online_is_downloaded(illust_id: i64) -> AppResult<bool> {
    let conn = open_library()?;
    let complete = conn.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM artworks a WHERE a.pixiv_id = ?1
            AND (SELECT COUNT(DISTINCT i.page) FROM images i
                WHERE i.artwork_id = a.id AND i.page >= 0
                AND i.page < MAX(1, COALESCE(a.page_count, 1))) >= MAX(1, COALESCE(a.page_count, 1))
        )",
        [illust_id],
        |row| row.get(0),
    )?;
    Ok(complete)
}

/// 把在线作品存进本地库：下载原图 → 入库 → 缩略图 → 元数据。
///
/// 复用「收藏订阅」同一条链路，所以下载目录、命名规则、去重、
/// 动态图合成都和订阅下载完全一致，下完就能在本地画廊看到。
#[tauri::command]
pub async fn online_download(
    state: tauri::State<'_, OnlineClient>,
    illust_id: i64,
    attempt: u64,
    on_progress: Channel<OnlineDownloadProgress>,
) -> AppResult<OnlineDownloadReport> {
    let transfer = Arc::new(Transfer {
        id: illust_id, attempt, phase: Mutex::new(Phase::Running),
        stop: Arc::default(), wake: Notify::new(), channel: on_progress,
        parts: parts_dir(illust_id)?, meter: Mutex::default(),
    });
    {
        let mut slot = state.download.lock().unwrap();
        if slot.is_some() { return Err(AppError::invalid("已有作品正在下载")); }
        *slot = Some(transfer.clone());
    }
    let _active = Active(&state);
    transfer.report(OnlineDownloadProgress::Running)?;
    let result = {
        let job = std::pin::pin!(run_download(&state, &transfer));
        // 与传输共享生命周期，结束或取消后不保留定时任务。
        let signal = std::pin::pin!(select(
            Box::pin(transfer.wake.notified()),
            Box::pin(transfer.monitor()),
        ));
        match select(signal, job).await {
            Either::Right((result, _)) => result,
            Either::Left(_) => Err(AppError::cancelled()),
        }
    };
    let phase = std::mem::replace(&mut *transfer.phase.lock().unwrap(), Phase::Finished);
    if phase == Phase::Paused {
        transfer.send_snapshot();
        return Err(AppError { code: "PAUSED".into(), message: "下载已暂停".into() });
    }
    if let Err(error) = discard_parts(&transfer.parts) {
        if phase == Phase::Cancelled { return Err(error); }
        eprintln!("临时文件清理失败：{}", error.message);
    }
    if phase == Phase::Cancelled { return Err(AppError::cancelled()); }
    result
}

async fn run_download(state: &OnlineClient, transfer: &Transfer) -> AppResult<OnlineDownloadReport> {
    let illust_id = transfer.id;
    let settings = settings::view()?;
    let source_root = settings.image_source_dir
        .ok_or_else(|| AppError::invalid("还没设置图片目录（设置 → 通用）"))?;
    let source_root = PathBuf::from(source_root);
    if !source_root.is_dir() {
        return Err(AppError::invalid("图片目录不存在，请先在设置里重新选择"));
    }

    let mut conn = open_library()?;
    let pages = if online_is_downloaded(illust_id)? {
        conn.query_row(
            "SELECT MAX(1, COALESCE(page_count, 1)) FROM artworks WHERE pixiv_id = ?1",
            [illust_id], |row| row.get(0),
        )?
    } else {
        let client = client(state)?;
        let data: IllustData = client.illust_detail(illust_id).await?;
        download::fetch_and_import(
            &client, &mut conn, &paths::data_dir()?, &source_root, &data, &transfer.stop,
            &download::DownloadOptions { webm: settings.ugoira_webm, progress: Some(transfer), subscription: None },
        ).await?
    };

    if pages == 0 {
        return Err(AppError::not_found("作品已删除或非公开，无法下载"));
    }

    let first_file = conn
        .query_row(
            "SELECT i.path FROM images i JOIN artworks a ON a.id = i.artwork_id
             WHERE a.pixiv_id = ?1 ORDER BY i.page LIMIT 1",
            [illust_id],
            |row| row.get::<_, String>(0),
        )
        .ok();
    let directory = first_file
        .as_deref()
        .and_then(|path| Path::new(path).parent())
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(&source_root);
    Ok(OnlineDownloadReport {
        pixiv_id: illust_id,
        pages,
        directory: directory.to_string_lossy().into_owned(),
    })
}

#[derive(serde::Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum OnlineDownloadProgress {
    Running,
    Transfer(super::download_meter::Snapshot),
    Encoding,
    Importing,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadAction { Pause, Cancel }

#[tauri::command]
pub fn online_control_download(
    state: tauri::State<'_, OnlineClient>,
    illust_id: i64,
    attempt: Option<u64>,
    action: DownloadAction,
) -> AppResult<bool> {
    let slot = state.download.lock().unwrap();
    if let Some(active) = slot.as_ref().filter(|t| t.id == illust_id) {
        return Ok(Some(active.attempt) == attempt && active.request(action));
    }
    if attempt.is_none() && matches!(action, DownloadAction::Cancel) {
        discard_parts(&parts_dir(illust_id)?)?;
        return Ok(true);
    }
    Ok(false)
}

// ── 图片缓存 ──────────────────────────────────────────────────
//
// WebView 直接请求 i.pximg.net 会被 Referer 校验拦掉，只能由后端带着
// Referer 取回来，落盘后走 asset 协议显示。落盘还顺带成了离线缓存。

fn is_pixiv_image(url: &str) -> bool {
    ["https://i.pximg.net/", "https://i-f.pximg.net/", "https://s.pximg.net/"]
        .iter()
        .any(|prefix| url.starts_with(prefix))
}

/// 只认常见图片文件头。代理/风控页有时会返回 HTTP 200 的 HTML，
/// 如果不校验就把 HTML 写进 online_cache，浏览器会显示原生破图。
fn looks_like_image(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) // JPEG
        || bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) // PNG
        || bytes.starts_with(b"GIF8") // GIF
        || bytes.starts_with(b"BM") // BMP
    {
        return true;
    }
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

/// 缓存命中时也验一下文件头，旧版本可能把 HTML 错误页缓存成 .jpg。
fn cached_file_is_image(path: &Path) -> std::io::Result<bool> {
    let mut file = std::fs::File::open(path)?;
    let mut head = [0u8; 12];
    let read = file.read(&mut head)?;
    Ok(read >= 4 && looks_like_image(&head[..read]))
}

fn cache_path(dir: &Path, url: &str) -> PathBuf {
    // 缓存键必须忽略 query：同一张图的 CDN 链接常带不同的签名/尺寸参数，
    // 按整串哈希会让同一张图在磁盘上存好几份。
    let clean = url.split('?').next().unwrap_or(url);
    let mut hasher = Sha256::new();
    hasher.update(clean.as_bytes());
    let key = format!("{:x}", hasher.finalize());

    let extension = clean
        .rsplit('.')
        .next()
        .filter(|ext| matches!(*ext, "jpg" | "jpeg" | "png" | "gif" | "webp"))
        .unwrap_or("jpg");

    dir.join(format!("{}{}.{}", Kind::from_url(clean).prefix(), &key[..32], extension))
}

// 只导出已缓存的当前页。源文件由缓存键定位，目标由系统对话框选择。
#[tauri::command]
pub async fn online_save_image(
    app: tauri::AppHandle,
    url: String,
    illust_id: i64,
    page: u32,
    original: bool,
) -> AppResult<bool> {
    use tauri_plugin_dialog::DialogExt;

    if !is_pixiv_image(&url) || illust_id <= 0 {
        return Err(AppError::invalid("图片地址或作品 ID 无效"));
    }
    let source = cache_path(&online_cache_dir()?, &url);
    let mut file = std::fs::File::open(&source)?;
    let mut head = [0; 12];
    file.read_exact(&mut head)?;
    let ext = match image::guess_format(&head) {
        Ok(image::ImageFormat::Jpeg) => "jpg",
        Ok(image::ImageFormat::Png) => "png",
        Ok(image::ImageFormat::WebP) => "webp",
        Ok(image::ImageFormat::Gif) => "gif",
        _ => return Err(AppError::invalid("缓存图片格式无效")),
    };
    let suffix = if original { "" } else { "_large" };
    let Some(picked) = app.dialog().file()
        .set_title("图片另存为")
        .set_file_name(format!("{illust_id}_p{page}{suffix}.{ext}"))
        .add_filter("图片", &[ext])
        .blocking_save_file()
    else {
        return Ok(false);
    };
    let dest = picked.into_path().map_err(|_| AppError::invalid("请选择本地文件"))?;
    save_cached_image(&mut file, &dest)?;
    Ok(true)
}

fn save_cached_image(file: &mut std::fs::File, dest: &Path) -> AppResult<()> {
    let dir = dest.parent().ok_or_else(|| AppError::invalid("保存路径无效"))?;
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    file.rewind()?;
    std::io::copy(file, &mut pending)?;
    pending.persist(dest).map_err(|err| AppError::io(err.error))?;
    Ok(())
}

#[cfg(test)]
#[test]
fn save_current_page_preserves_bytes_after_reading_header() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("cache.png");
    let dest = dir.path().join("42_p1.png");
    let bytes = include_bytes!("../../icons/32x32.png");
    std::fs::write(&source, bytes).unwrap();
    let mut file = std::fs::File::open(&source).unwrap();
    file.read_exact(&mut [0; 12]).unwrap();
    save_cached_image(&mut file, &dest).unwrap();
    assert_eq!(std::fs::read(dest).unwrap(), bytes);
}

#[tauri::command]
pub async fn online_image(
    state: tauri::State<'_, OnlineClient>,
    url: String,
    thumbnail_id: Option<i64>,
    manual_retry: Option<bool>,
) -> AppResult<String> {
    let url = url.trim().to_string();
    if !is_pixiv_image(&url) {
        return Err(AppError::invalid("只代理 Pixiv 图片地址"));
    }

    let dir = paths::data_dir()?.join(CACHE_DIR_NAME);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| AppError::internal(format!("创建在线图片缓存目录失败：{error}")))?;

    let report = |level: &str, stage: &str| {
        if let Some(id) = thumbnail_id {
            crate::logging::write(level, "thumbnail", &format!("id={id} {stage}"));
        }
    };
    let file = cache_path(&dir, &url);
    let kind = Kind::from_url(&url);
    let epoch = {
        let mut cache = lock_cache(&state)?;
        // 旧版只有哈希，首次命中时补充分类，不重新下载。
        let name = file.file_name().unwrap().to_string_lossy();
        let old = dir.join(&name[kind.prefix().len()..]);
        if !file.exists() && old.is_file() && !old.is_symlink() {
            let _ = std::fs::rename(old, &file);
        }
        if !file.is_symlink() {
            match cached_file_is_image(&file) {
                Ok(true) => {
                    if manual_retry == Some(true) {
                        report("INFO", "manual_retry cache=hit");
                    }
                    return Ok(cache.handoff(&file));
                }
                Ok(false) => report("WARN", "cache_invalid_header"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => report("WARN", "cache_read_failed"),
            }
        }
        cache.epoch(kind)
    };

    if manual_retry == Some(true) {
        report("INFO", "manual_retry cache=miss");
    }
    let bytes = client(&state)?.fetch_online_image(&url).await
        .inspect_err(|_| report("WARN", "fetch_failed"))?;
    if !looks_like_image(&bytes) {
        report("WARN", "invalid_image_response");
        return Err(AppError::internal("Pixiv 图片响应不是有效图片"));
    }
    // 下载和写临时文件不占用缓存锁。清理期间只会看见完整成品。
    let temp = tempfile::Builder::new().prefix(".image-").tempfile_in(&dir)?.into_temp_path();
    tokio::fs::write(&temp, &bytes).await?;
    let mut cache = lock_cache(&state)?;
    if cache.epoch(kind) != epoch { return Err(AppError::cancelled()); }
    let old = file.metadata().map_or(0, |m| m.len());
    temp.persist(&file).map_err(|e| AppError::io(e.error))?;
    cache.published(old, bytes.len() as u64);
    Ok(cache.handoff(&file))
}

fn cached_preview_is_gif(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 6];
    let mut trailer = [0u8; 1];
    file.read_exact(&mut header).is_ok()
        && matches!(&header, b"GIF87a" | b"GIF89a")
        && file.seek(SeekFrom::End(-1)).is_ok()
        && file.read_exact(&mut trailer).is_ok()
        && trailer == [0x3b]
}

#[derive(serde::Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum OnlineUgoiraProgress {
    Downloading { received: u64, total: Option<u64> },
    Encoding { processed: usize, total: usize },
}

/// 在线查看器按作品 ID 请求循环 GIF，成品和普通在线图片共用缓存目录。
#[tauri::command]
pub async fn online_ugoira_preview(
    state: tauri::State<'_, OnlineClient>,
    illust_id: i64,
    refresh: bool,
    on_progress: Channel<OnlineUgoiraProgress>,
) -> AppResult<String> {
    if illust_id <= 0 {
        return Err(AppError::invalid("作品 ID 必须是正整数"));
    }

    let epoch = lock_cache(&state)?.epoch(Kind::Animation);
    let _guard = state.ugoira_preview.lock().await;
    let dir = online_cache_dir()?;
    let file = dir.join(format!("ugoira-{illust_id}.gif"));
    {
        let mut cache = lock_cache(&state)?;
        if cache.epoch(Kind::Animation) != epoch {
            return Err(AppError::cancelled());
        }
        if !refresh && !file.is_symlink() && cached_preview_is_gif(&file) {
            return Ok(cache.handoff(&file));
        }
    }

    let client = client(&state)?;
    let meta = client.online_ugoira_metadata(illust_id).await?;
    download::validate_ugoira_frame_count(meta.frames.len())?;
    if !is_pixiv_image(&meta.zip_url) {
        return Err(AppError::invalid("动图 ZIP 地址不属于 Pixiv"));
    }

    tokio::fs::create_dir_all(&dir).await?;
    // 独立临时目录里的 ZIP 和半成品由 TempDir 清理。缓存统计与清理只看顶层文件。
    let work = tempfile::Builder::new().prefix(".ugoira-").tempdir_in(&dir)?;
    let archive = work.path().join("frames.zip");
    let mut last_update: Option<Instant> = None;
    let mut send_progress = move |progress, immediate| {
        if immediate || last_update.is_none_or(|last| last.elapsed() >= Duration::from_millis(120)) {
            let _ = on_progress.send(progress);
            last_update = Some(Instant::now());
        }
    };
    send_progress(OnlineUgoiraProgress::Downloading { received: 0, total: None }, true);
    client
        .fetch_online_archive_to(&meta.zip_url, &archive, &mut |received, total| {
            send_progress(
                OnlineUgoiraProgress::Downloading { received, total },
                received == 0 || total == Some(received),
            );
        })
        .await?;

    let (_work, preview) = tauri::async_runtime::spawn_blocking(move || -> AppResult<_> {
        let preview = work.path().join("preview.gif");
        let total = meta.frames.len();
        send_progress(OnlineUgoiraProgress::Encoding { processed: 0, total }, true);
        download::build_gif_from_zip(&archive, &meta.frames, &preview, |processed| {
            send_progress(OnlineUgoiraProgress::Encoding { processed, total }, processed == total);
        })?;
        // 单个 GIF 的解码保护独立于磁盘预算，缩小缓存不妨碍查看大图。
        if preview.metadata()?.len() > 512 * 1024 * 1024 {
            return Err(AppError::internal("单个动图预览不能超过 512 MB"));
        }
        Ok((work, preview))
    })
    .await
    .map_err(|error| AppError::internal(format!("动图预览合成任务失败：{error}")))??;

    {
        let mut cache = lock_cache(&state)?;
        if cache.epoch(Kind::Animation) != epoch {
            return Err(AppError::cancelled());
        }
        let old = file.metadata().map_or(0, |m| m.len());
        let new = preview.metadata()?.len();
        std::fs::rename(preview, &file)?;
        cache.published(old, new);
        Ok(cache.handoff(&file))
    }
}

fn online_cache_dir() -> AppResult<PathBuf> {
    Ok(paths::data_dir()?.join(CACHE_DIR_NAME))
}

impl OnlineClient {
    pub(super) fn set_cache_limit(&self, mb: u32) {
        if let Ok(mut cache) = self.image_cache.lock() {
            cache.limit = Some(u64::from(mb) * 1024 * 1024);
        }
    }
}

fn lock_cache(state: &OnlineClient) -> AppResult<MutexGuard<'_, Cache>> {
    state.image_cache.lock().map_err(|_| AppError::internal("图片缓存锁已损坏"))
}

async fn cache_job<T: Send + 'static>(
    state: &OnlineClient,
    job: impl FnOnce(&mut Cache, &Path) -> AppResult<T> + Send + 'static,
) -> AppResult<T> {
    let cache = Arc::clone(&state.image_cache);
    tauri::async_runtime::spawn_blocking(move || {
        let dir = online_cache_dir()?;
        let mut cache = cache.lock().map_err(|_| AppError::internal("图片缓存锁已损坏"))?;
        job(&mut cache, &dir)
    }).await.map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn online_cache_maintain(
    state: tauri::State<'_, OnlineClient>,
    active: HashSet<String>,
    touched: Vec<String>,
) -> AppResult<Vec<String>> {
    cache_job(&state, move |cache, dir| {
        let limit = match cache.limit {
            Some(value) => value,
            None => *cache.limit.insert(u64::from(settings::view()?.online_cache_mb) * 1024 * 1024),
        };
        cache.maintain(dir, limit, &active, touched)
    }).await
}

#[tauri::command]
pub async fn online_cache_stats(state: tauri::State<'_, OnlineClient>) -> AppResult<Stats> {
    cache_job(&state, |cache, dir| cache.inspect(dir, false, None, &HashSet::new())).await
}

#[tauri::command]
pub async fn online_cache_clear(
    state: tauri::State<'_, OnlineClient>,
    category: Option<Kind>,
    active: HashSet<String>,
) -> AppResult<Stats> {
    cache_job(&state, move |cache, dir| cache.inspect(dir, true, category, &active)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_controls_respect_phase_boundaries() {
        for phase in [Phase::Running, Phase::Encoding, Phase::Importing] {
            let t = Transfer {
                id: 1, attempt: 1, phase: Mutex::new(phase), stop: Arc::default(),
                wake: Notify::new(), channel: Channel::new(|_| Ok(())), parts: PathBuf::new(), meter: Mutex::default(),
            };
            assert_eq!(t.request(DownloadAction::Pause), phase == Phase::Running);
            assert_eq!(t.request(DownloadAction::Cancel), phase == Phase::Encoding);
            assert_eq!(t.report(OnlineDownloadProgress::Importing).is_ok(), phase == Phase::Importing);
        }
    }

    #[test]
    fn discard_only_owned_files() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join(format!("{}.img.part", "a".repeat(64)));
        let other = dir.path().join("subscription.jpg.part");
        std::fs::write(&part, []).unwrap();
        std::fs::write(&other, []).unwrap();
        discard_parts(dir.path()).unwrap();
        assert!(!part.exists());
        assert!(other.exists());
    }

    #[test]
    fn rejects_non_pixiv_hosts() {
        assert!(is_pixiv_image("https://i.pximg.net/img-master/a.jpg"));
        assert!(is_pixiv_image("https://i-f.pximg.net/a.png"));
        assert!(!is_pixiv_image("https://example.com/a.jpg"));
        assert!(!is_pixiv_image("i.pximg.net/a.jpg"));
    }

    #[test]
    fn cursor_must_point_at_pixiv_api() {
        assert!(safe_cursor(Some("https://evil.example/next".into())).is_err());
        assert!(safe_cursor(Some("   ".into())).unwrap().is_none());
        assert_eq!(
            safe_cursor(Some("https://app-api.pixiv.net/v1/next".into())).unwrap(),
            Some("https://app-api.pixiv.net/v1/next".to_string())
        );
    }

    #[test]
    fn author_sources_and_next_pages() {
        assert!(author_feed_path(27, true).contains("user_id=27&type=manga&"));
        assert!(author_feed_path(27, false).contains("user_id=27&type=illust&"));
        let next = format!("{API_BASE}{}&offset=30", author_feed_path(27, true));
        assert_eq!(page_url("", Some(next.clone())).unwrap(), next);
    }

    #[test]
    fn cache_key_ignores_query_and_unknown_extension() {
        let dir = Path::new("cache");
        let a = cache_path(dir, "https://i.pximg.net/a.jpg?x=1");
        let b = cache_path(dir, "https://i.pximg.net/a.jpg");
        assert_eq!(a, b);
        assert_eq!(a.extension().and_then(|ext| ext.to_str()), Some("jpg"));

        let odd = cache_path(dir, "https://i.pximg.net/a.php");
        assert_eq!(odd.extension().and_then(|ext| ext.to_str()), Some("jpg"));
    }

    #[test]
    fn encodes_japanese_query() {
        assert_eq!(encode_query("初音ミク"), "%E5%88%9D%E9%9F%B3%E3%83%9F%E3%82%AF");
        assert_eq!(encode_query("blue archive"), "blue%20archive");
    }

    #[test]
    fn bookmark_query_covers_new_and_legacy_api() {
        let params = bookmark_query_params(100);
        assert!(params.contains(&("bookmark_num_min", "100".to_string())));
        assert!(params.contains(&("bookmark_num", "4".to_string())));

        let params = bookmark_query_params(1000);
        assert!(params.contains(&("bookmark_num", "7".to_string())));

        let params = bookmark_query_params(5000);
        assert!(params.contains(&("bookmark_num", "8".to_string())));
    }

    #[test]
    fn ugoira_preview_loops_using_metadata_frame_order_and_delays() {
        use crate::net::pixiv::UgoiraFrame;
        use std::io::{Cursor, Write};

        let work = tempfile::tempdir().unwrap();
        let zip = work.path().join("frames.zip");
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
        let red = [255u8, 0, 0];
        let blue = [0u8, 0, 255];
        for (name, rgb) in [("002.png", blue), ("001.png", red)] {
            let image = image::RgbImage::from_pixel(2, 2, image::Rgb(rgb));
            let mut png = Cursor::new(Vec::new());
            image.write_to(&mut png, image::ImageFormat::Png).unwrap();
            archive
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(png.get_ref()).unwrap();
        }
        drop(archive.finish().unwrap());

        let gif = work.path().join("ugoira-1.gif");
        let frames = [
            UgoiraFrame { file: "001.png".into(), delay: 30 },
            UgoiraFrame { file: "002.png".into(), delay: 80 },
        ];
        let mut processed_frames = Vec::new();
        download::build_gif_from_zip(&zip, &frames, &gif, |processed| {
            processed_frames.push(processed);
        })
        .unwrap();
        assert_eq!(processed_frames, [1, 2]);
        assert!(cached_preview_is_gif(&gif));

        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoded = options.read_info(std::fs::File::open(&gif).unwrap()).unwrap();
        assert_eq!(decoded.repeat(), gif::Repeat::Infinite);
        for (color, delay) in [(red, 3), (blue, 8)] {
            let frame = decoded.read_next_frame().unwrap().unwrap();
            assert_eq!(frame.delay, delay);
            assert_eq!(&frame.buffer[..3], &color);
        }
        assert!(decoded.read_next_frame().unwrap().is_none());
        drop(decoded);

        std::fs::write(&gif, b"GIF89a").unwrap();
        assert!(!cached_preview_is_gif(&gif));
    }

    #[test]
    fn thumbnail_cache_distinguishes_miss_from_bad_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("thumbnail.jpg");
        assert_eq!(cached_file_is_image(&path).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        std::fs::write(&path, b"<html>error").unwrap();
        assert!(!cached_file_is_image(&path).unwrap());
        std::fs::write(&path, b"GIF89a").unwrap();
        assert!(cached_file_is_image(&path).unwrap());
    }

    #[test]
    fn image_signature_check_rejects_error_pages() {
        assert!(looks_like_image(&[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(looks_like_image(b"\x89PNG\r\n\x1a\n"));
        assert!(looks_like_image(b"GIF89a"));
        assert!(looks_like_image(b"RIFFxxxxWEBP"));
        assert!(!looks_like_image(b"<html>error</html>"));
        assert!(!looks_like_image(b""));
    }
}
