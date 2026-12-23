use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::future::join_all;
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use crate::commands::thumbnails;
use crate::db;
use crate::error::{AppError, AppResult};
use crate::net::pixiv::{IllustData, PixivClient};
use crate::platform::paths;

const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp"];

/// 旧项目 `_safe_name`：非法字符换 `_`，去掉尾部 `.`/空格，限长 150。
pub fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|ch| match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            '\u{0}'..='\u{1f}' => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if trimmed.is_empty() {
        "untitled".to_string()
    } else {
        trimmed.chars().take(150).collect()
    }
}

/// URL 的图片扩展名（只认扫描器支持的格式，其它一律按 jpg 存）。
fn url_extension(url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url);
    let ext = path.rsplit('.').next().unwrap_or("jpg").to_ascii_lowercase();
    match ext.as_str() {
        "jpeg" => ".jpg".to_string(),
        "jpg" | "png" | "gif" | "webp" => format!(".{ext}"),
        _ => ".jpg".to_string(),
    }
}

/// 目标目录与文件名前缀，命名规则与扫描器兼容（见旧项目 `_resolve_dest`）。
fn resolve_dest(author_root: &Path, author_name: &str, data: &IllustData) -> (PathBuf, String) {
    let author = safe_name(author_name);
    if data.page_count > 1 {
        let title = safe_name(&data.title);
        (
            author_root.join(format!("[{author}] {title}")),
            // 多页：目录用标题，文件名前缀用作者名（与旧项目下载路径宏一致）
            format!("[{author}] {}_p", data.pixiv_id),
        )
    } else {
        (author_root.to_path_buf(), format!("[{author}] {}", data.pixiv_id))
    }
}

#[derive(Debug, Clone)]
pub struct DownloadedFile {
    pub path: PathBuf,
    pub page: i64,
    /// 下载时顺带算好的 sha256；已存在的文件为 None，入库时再算
    pub hash: Option<String>,
}

fn missing_original(urls: &[String], count: i64, existing: &std::collections::BTreeMap<i64, DownloadedFile>) -> Option<i64> {
    (0..count).find(|page| {
        !existing.contains_key(page) && urls.get(*page as usize).is_none_or(|url| url.trim().is_empty())
    })
}

/// 下载一个作品的全部页。已完整下载过的直接返回已有文件（幂等）。
///
/// 多页之间并发执行，并发上限由 `PixivClient` 的信号量统一控制；
/// 单页失败不影响其它页：已下好的页返回给调用方，缺页时由调用方按页数决定
/// 是否入库（见 `fetch_and_import`）。
async fn download_illust(
    client: &PixivClient,
    data: &IllustData,
    source_root: &Path,
    cancel: &AtomicBool,
    options: &DownloadOptions<'_>,
) -> AppResult<Vec<DownloadedFile>> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::cancelled());
    }
    if data.is_ugoira {
        return download_ugoira(client, data, source_root, cancel, options).await;
    }

    if data.image_urls.is_empty() {
        return Err(AppError::internal("作品没有可下载的原图地址"));
    }

    let author_root = source_root.join(safe_name(&data.author_name));
    let (dest_dir, prefix) = resolve_dest(&author_root, &data.author_name, data);
    let page_count = data.page_count.max(1);

    let existing = collect_existing(&dest_dir, &prefix, page_count);
    if let Some(page) = missing_original(&data.image_urls, page_count, &existing) {
        return Err(AppError::internal(format!("第 {} 页缺少原图地址，请稍后重试", page + 1)));
    }
    if let Some(t) = options.progress {
        t.meter.lock().unwrap().begin(page_count as usize, existing.len());
    }
    if existing.len() as i64 == page_count {
        return Ok(existing.into_values().collect());
    }

    std::fs::create_dir_all(&dest_dir)?;

    let targets: Vec<(usize, PathBuf)> = data
        .image_urls
        .iter()
        .take(page_count as usize)
        .enumerate()
        .filter(|(page, _)| !existing.contains_key(&(*page as i64)))
        .map(|(page, url)| {
            let ext = url_extension(url);
            let name = if page_count > 1 {
                format!("{prefix}{page}{ext}")
            } else {
                format!("{prefix}{ext}")
            };
            (page, dest_dir.join(name))
        })
        .collect();

    let tasks = targets.iter().map(|(page, dest)| async move {
        let file: AppResult<DownloadedFile> = if cancel.load(Ordering::Relaxed) {
            Err(AppError::cancelled())
        } else if dest.is_file() {
            // 上次中断前已经下好的页：跳过下载，哈希留给入库时算
            Ok(DownloadedFile {
                path: dest.clone(),
                page: *page as i64,
                hash: None,
            })
        } else {
            options.fetch(client, &data.image_urls[*page], dest, cancel, *page).await
                .map(|hash| DownloadedFile {
                    path: dest.clone(),
                    page: *page as i64,
                    hash: Some(hash),
                })
        };
        if file.is_ok() {
            if let Some(t) = options.progress {
                t.meter.lock().unwrap().complete(*page);
            }
        }
        file
    });

    let mut files: Vec<_> = existing.into_values().collect();
    let mut failures = 0usize;
    let mut last_error: Option<AppError> = None;
    for outcome in join_all(tasks).await {
        match outcome {
            Ok(file) => files.push(file),
            Err(error) => {
                failures += 1;
                eprintln!("页面下载失败：{}", error.message);
                last_error = Some(error);
            }
        }
    }

    // 用户取消：不要入库半份，已下好的页留在磁盘上供下次续传
    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::cancelled());
    }

    // 全部失败才算失败；部分成功时把已下的页返回，入库与否由调用方按页数判定
    if files.is_empty() {
        return Err(last_error.unwrap_or_else(|| AppError::internal("没有下载到任何页面")));
    }
    if failures > 0 {
        eprintln!(
            "作品 {} 有 {failures} 页下载失败，将在下次同步时补齐",
            data.pixiv_id
        );
    }
    files.sort_unstable_by_key(|file| file.page);
    Ok(files)
}

/// 动图帧数上限：防止异常文件把内存和 CPU 拖死。
const MAX_UGOIRA_FRAMES: usize = 500;

pub(super) fn validate_ugoira_frame_count(frame_count: usize) -> AppResult<()> {
    if frame_count == 0 {
        return Err(AppError::internal("动图没有帧信息"));
    }
    if frame_count > MAX_UGOIRA_FRAMES {
        return Err(AppError::internal(format!(
            "动图帧数 {frame_count} 超过上限 {MAX_UGOIRA_FRAMES}"
        )));
    }
    Ok(())
}

/// 在作品目录下的临时子目录下载 ZIP 并合成 GIF 或 WebM。
/// 编码成功且未取消时才发布成品，临时目录随任务释放。
async fn download_ugoira(
    client: &PixivClient,
    data: &IllustData,
    source_root: &Path,
    cancel: &AtomicBool,
    options: &DownloadOptions<'_>,
) -> AppResult<Vec<DownloadedFile>> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::cancelled());
    }
    let author_root = source_root.join(safe_name(&data.author_name));
    let dest = author_root.join(format!(
        "[{}] {}.{}",
        safe_name(&data.author_name),
        data.pixiv_id,
        if options.webm { "webm" } else { "gif" }
    ));
    if dest.is_file() {
        return Ok(vec![DownloadedFile {
            path: dest,
            page: 0,
            hash: None,
        }]);
    }

    let meta = client.ugoira_metadata(data.pixiv_id).await?;
    validate_ugoira_frame_count(meta.frames.len())?;

    std::fs::create_dir_all(&author_root)?;
    let work = tempfile::Builder::new().prefix(".pixowo-ugoira-").tempdir_in(&author_root)?;
    let zip_path = match options.progress {
        Some(t) => staged_path(t, &meta.zip_url, "zip")?,
        None => work.path().join("frames.zip"),
    };
    if !zip_path.is_file() {
        if let Some(t) = options.progress {
            t.meter.lock().unwrap().begin(1, 0);
            t.fetch(client, &meta.zip_url, &zip_path, 0).await?;
        } else {
            client.fetch_image_to(&meta.zip_url, &zip_path, Some(cancel)).await?;
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::cancelled());
    }

    options.report(super::online::OnlineDownloadProgress::Encoding)?;
    let stop = options.progress.map(|t| t.stop.clone());
    let webm = options.webm;
    let (_work, output) = tokio::task::spawn_blocking(move || -> AppResult<_> {
        let output = if webm {
            super::webm::encode(&zip_path, &meta.frames, work.path(), stop.as_deref())?
        } else {
            let output = work.path().join("animation.gif");
            encode_gif(&zip_path, &meta.frames, &output, |_| {}, stop.as_deref())?;
            output
        };
        Ok((work, output))
    })
    .await
    .map_err(|error| AppError::internal(format!("动图合成任务失败：{error}")))??;
    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::cancelled());
    }
    std::fs::rename(output, &dest)?;

    Ok(vec![DownloadedFile {
        path: dest,
        page: 0,
        hash: None,
    }])
}

/// 从 zip 里解一帧，返回 (宽, 高, RGBA 像素, 延时)。
fn decode_ugoira_frame(
    archive: &mut zip::ZipArchive<std::fs::File>,
    frame: &crate::net::pixiv::UgoiraFrame,
) -> AppResult<(u16, u16, Vec<u8>, u16)> {
    let mut entry = archive
        .by_name(&frame.file)
        .map_err(|error| AppError::internal(format!("动图缺少帧 {}：{error}", frame.file)))?;
    let mut buffer = Vec::new();
    entry.read_to_end(&mut buffer)?;
    drop(entry);

    let decoded = image::load_from_memory(&buffer)
        .map_err(|error| AppError::internal(format!("动图帧解码失败：{error}")))?;
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    // GIF 延时以 1/100 秒为单位，低于 20ms 在一些浏览器里会被当成 100ms
    let delay = (frame.delay.max(20) / 10).min(u16::MAX as u64) as u16;
    Ok((width as u16, height as u16, rgba.into_raw(), delay))
}

/// 把 ugoira zip 逐帧写成 GIF（尺寸取第一帧，延时取 frames 元数据）。
///
/// 每帧处理完立刻释放，峰值只有一帧；旧实现会把所有帧 RGBA 都留在内存里。
pub(super) fn build_gif_from_zip(
    zip_path: &Path,
    frames: &[crate::net::pixiv::UgoiraFrame],
    dest: &Path,
    on_frame_processed: impl FnMut(usize),
) -> AppResult<()> {
    encode_gif(zip_path, frames, dest, on_frame_processed, None)
}

fn encode_gif(
    zip_path: &Path,
    frames: &[crate::net::pixiv::UgoiraFrame],
    dest: &Path,
    mut on_frame_processed: impl FnMut(usize),
    stop: Option<&AtomicBool>,
) -> AppResult<()> {
    if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(AppError::cancelled());
    }
    let file = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| AppError::internal(format!("动图压缩包无法读取：{error}")))?;

    let Some(first) = frames.first() else {
        return Err(AppError::internal("动图没有可用的帧"));
    };
    let (width, height, mut pixels, delay) = decode_ugoira_frame(&mut archive, first)?;

    let temp = PathBuf::from(format!("{}.part", dest.display()));
    let mut writer = BufWriter::new(std::fs::File::create(&temp)?);
    let mut encoder = gif::Encoder::new(&mut writer, width, height, &[])
        .map_err(|error| AppError::internal(format!("GIF 编码初始化失败：{error}")))?;
    encoder
        .set_repeat(gif::Repeat::Infinite)
        .map_err(|error| AppError::internal(format!("GIF 循环设置失败：{error}")))?;

    let mut frame = gif::Frame::from_rgba_speed(width, height, &mut pixels, 10);
    frame.delay = delay;
    encoder
        .write_frame(&frame)
        .map_err(|error| AppError::internal(format!("GIF 帧写入失败：{error}")))?;
    on_frame_processed(1);

    for (index, item) in frames.iter().enumerate().skip(1) {
        if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(AppError::cancelled());
        }
        let (frame_width, frame_height, mut pixels, delay) =
            decode_ugoira_frame(&mut archive, item)?;
        if frame_width == width && frame_height == height {
            let mut frame = gif::Frame::from_rgba_speed(width, height, &mut pixels, 10);
            frame.delay = delay;
            encoder
                .write_frame(&frame)
                .map_err(|error| AppError::internal(format!("GIF 帧写入失败：{error}")))?;
        } else {
            eprintln!(
                "动图帧 {} 尺寸 {frame_width}x{frame_height} 与首帧 {width}x{height} 不一致，跳过",
                item.file
            );
        }
        on_frame_processed(index + 1);
    }

    drop(encoder);
    writer.flush()?;

    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    std::fs::rename(&temp, dest).map_err(AppError::io)?;
    Ok(())
}

/// 完整性检查和断点续传共用同一批文件。每页只取一张，同页多版本按扩展名表优先级选取。
fn collect_existing(
    dir: &Path,
    prefix: &str,
    page_count: i64,
) -> std::collections::BTreeMap<i64, DownloadedFile> {
    let mut out = std::collections::BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some((stem, ext)) = name.to_str().and_then(|s| s.rsplit_once('.')) else {
            continue;
        };
        let Some(suffix) = stem.strip_prefix(prefix) else {
            continue;
        };
        let page = if page_count == 1 && suffix.is_empty() {
            0
        } else {
            let Ok(page) = suffix.parse::<i64>() else { continue };
            if page_count <= 1 || !(0..page_count).contains(&page) || suffix != page.to_string() {
                continue;
            }
            page
        };
        let Some(priority) = IMAGE_EXTENSIONS.iter().position(|e| e.eq_ignore_ascii_case(ext)) else {
            continue;
        };
        if entry.file_type().is_ok_and(|kind| kind.is_file()) {
            candidates.push((page, priority, entry.path()));
        }
    }
    candidates.sort_unstable();
    for (page, _, path) in candidates {
        out.entry(page).or_insert(DownloadedFile { path, page, hash: None });
    }
    out
}

pub(super) fn cached_avatar_path(data_dir: &Path, pixiv_user_id: i64) -> Option<String> {
    let path = data_dir.join("avatars").join(format!("{pixiv_user_id}.png"));
    path.is_file().then(|| path.to_string_lossy().into_owned())
}

/// 作者头像落到 `data_dir/avatars/<pixiv_user_id>.png`（旧项目同路径）。
///
/// 只有「文件不存在」或「库里的头像地址变了」才重下：作者换头像后要能跟着更新。
/// `stored_url` 由调用方先查 `authors.profile_image` 传入——不能在 async 里直接
/// 传 `&Connection`，那会让整个 command 的 future 失去 `Send`。
pub async fn ensure_avatar(
    client: &PixivClient,
    data_dir: &Path,
    author_id: i64,
    url: Option<&str>,
    stored_url: Option<&str>,
) -> AppResult<bool> {
    let Some(url) = url.filter(|value| !value.is_empty()) else {
        return Ok(false);
    };
    if author_id <= 0 {
        return Ok(false);
    }

    let dir = data_dir.join("avatars");
    let target = dir.join(format!("{author_id}.png"));
    if target.is_file() && stored_url == Some(url) {
        return Ok(false);
    }

    let bytes = client.fetch_image(url).await?;
    std::fs::create_dir_all(&dir)?;
    let temp = dir.join(format!("{author_id}.png.part"));
    std::fs::write(&temp, &bytes)?;
    if target.exists() {
        let _ = std::fs::remove_file(&target);
    }
    std::fs::rename(&temp, &target)?;
    Ok(true)
}

/// 把原始元数据留一份到 `data_dir/raw/<pixiv_id>.json`。
///
/// 以后解析逻辑变了（新字段、新口径）可以离线重放，不必再请求一次 Pixiv。
pub fn save_raw_metadata(data_dir: &Path, data: &IllustData) -> AppResult<()> {
    let dir = data_dir.join("raw");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.json", data.pixiv_id));
    let raw = serde_json::to_string_pretty(data)
        .map_err(|error| AppError::internal(format!("元数据序列化失败：{error}")))?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, raw)?;
    std::fs::rename(&temp, &path)?;
    Ok(())
}

fn file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// 把刚下载的文件写进库：作品行（缺则建）+ 图片行（按 sha256 去重）。
///
/// 整段在一个事务里，中途失败不会留下「有作品行、没有图片行」的空壳。
/// 缩略图不在热路径生成，交给后台队列，下载完成后异步补齐。
pub fn import_downloaded(
    conn: &mut Connection,
    data_dir: &Path,
    data: &IllustData,
    files: &[DownloadedFile],
) -> AppResult<i64> {
    let thumbnails_dir = data_dir.join("thumbnails");
    std::fs::create_dir_all(&thumbnails_dir)?;

    // 哈希在开事务前算好：避免持写锁做整文件读取
    let mut hashes: Vec<String> = Vec::with_capacity(files.len());
    for file in files {
        hashes.push(match &file.hash {
            Some(hash) => hash.clone(),
            None => file_sha256(&file.path)?,
        });
    }

    let sizes: Vec<_> = files.iter().map(|file| thumbnails::probe_size(&file.path)).collect();
    let tx = conn.transaction()?;

    tx.execute(
        "INSERT OR IGNORE INTO artworks (pixiv_id, title, page_count, local_path)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            data.pixiv_id,
            data.title,
            data.page_count.max(1),
            files.first().map(|file| file.path.to_string_lossy().to_string())
        ],
    )?;

    let artwork_id: i64 = tx.query_row(
        "SELECT id FROM artworks WHERE pixiv_id = ?1",
        [data.pixiv_id],
        |row| row.get(0),
    )?;

    // 之前建行时可能是空壳（没有图片），这里补上 local_path
    if let Some(first) = files.first() {
        let _ = tx.execute(
            "UPDATE artworks SET local_path = COALESCE(local_path, ?1) WHERE id = ?2",
            params![first.path.to_string_lossy().to_string(), artwork_id],
        );
    }

    let mut queued: Vec<(PathBuf, Option<PathBuf>, i64)> = Vec::new();

    for ((file, hash), size) in files.iter().zip(hashes.iter()).zip(sizes) {
        // 只按 (artwork_id, page) 去重：同一张图可能被不同作品引用，
        // 按内容跳过会让后一个作品变成「有作品行、没有图片」的空壳。
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO images (artwork_id, page, path, width, height, sha256)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                artwork_id,
                file.page,
                file.path.to_string_lossy().to_string(),
                size.map(|value| value.0),
                size.map(|value| value.1),
                hash
            ],
        )?;
        if inserted == 0 {
            continue;
        }
        let image_id = tx.last_insert_rowid();

        // 只有封面需要缩略图；其它页只算感知哈希
        let thumb_target = if file.page == 0 {
            Some(thumbnails_dir.join(thumbnails::thumbnail_name(data.pixiv_id)))
        } else {
            None
        };
        queued.push((file.path.clone(), thumb_target, image_id));
    }

    // page_count 保持远端语义（新建时写入、之后由元数据同步更新），
    // 不按本地图片数覆盖：否则「图片数 < page_count」的缺页判定会永远失效。
    tx.commit()?;

    // 事务提交后再投递：后台线程写 phash 时行一定已经存在
    for (source, target, image_id) in queued {
        thumbnails::queue(source, target, image_id);
    }

    Ok(artwork_id)
}

/// 订阅检查每批从队列取出的件数。这只是进度刷新的粒度，不是下载量上限：
/// 一批处理完会接着取下一批，直到队列里没有可处理项。
pub const QUEUE_CHUNK: i64 = 500;

/// 订阅队列里还没处理掉的总量（严格按 `source = 'subscription'` 隔离，解决 P0-06）。
pub fn queue_len(conn: &Connection) -> AppResult<usize> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM download_queue
          WHERE COALESCE(source, 'subscription') = 'subscription'
            AND COALESCE(NULLIF(state, ''), status) NOT IN ('completed', 'cancelled')",
        [],
        |row| row.get(0),
    )?;
    Ok(count as usize)
}

/// 把订阅作品加入下载队列（显式标记 `source = 'subscription'`，已存在则忽略）。
pub fn enqueue(conn: &Connection, pixiv_id: i64) -> AppResult<()> {
    conn.execute(
        "INSERT OR IGNORE INTO download_queue (pixiv_id, source, status, state)
         VALUES (?1, 'subscription', 'pending', 'pending')",
        [pixiv_id],
    )?;
    Ok(())
}

/// 取出订阅流程可以立即处理的作品（严格隔离来源，绝不吞掉手动/导入/收藏批次或已暂停项）。
pub fn pending_queue(conn: &Connection, limit: i64) -> AppResult<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT q.pixiv_id
           FROM download_queue q
           LEFT JOIN download_batches b ON b.id = q.batch_id
          WHERE COALESCE(q.source, 'subscription') = 'subscription'
            AND COALESCE(NULLIF(q.state, ''), q.status) IN ('pending', 'failed', 'retry_wait')
            AND (q.next_retry_at IS NULL OR q.next_retry_at <= datetime('now'))
            AND (q.batch_id IS NULL OR b.confirmed_at IS NOT NULL)
          ORDER BY CASE COALESCE(NULLIF(q.state, ''), q.status) WHEN 'pending' THEN 0 ELSE 1 END, q.id ASC
          LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |row| row.get::<_, i64>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// 成功或确认已删除：移出队列。
pub fn complete_queue_item(conn: &Connection, pixiv_id: i64) -> AppResult<()> {
    conn.execute("DELETE FROM download_queue WHERE pixiv_id = ?1", [pixiv_id])?;
    Ok(())
}

/// 失败：记次数与退避时间（5 分钟起、指数增长、封顶 12 小时）。
pub fn fail_queue_item(conn: &Connection, pixiv_id: i64, error: &str) -> AppResult<()> {
    let message: String = error.chars().take(300).collect();
    conn.execute(
        "UPDATE download_queue SET
            status = 'failed',
            state = 'retry_wait',
            attempts = attempts + 1,
            last_error = ?2,
            updated_at = datetime('now'),
            next_retry_at = datetime('now', '+' || MIN(720, 5 * (1 << MIN(attempts, 4))) || ' minutes')
         WHERE pixiv_id = ?1",
        params![pixiv_id, message],
    )?;
    Ok(())
}

pub(super) struct DownloadOptions<'a> {
    pub subscription: Option<i64>,
    pub webm: bool,
    pub progress: Option<&'a super::online::Transfer>,
}

// 手动下载的断点独立于订阅的 <dest>.part，临时目录由后端按 PID 决定。
fn staged_path(t: &super::online::Transfer, url: &str, ext: &str) -> AppResult<PathBuf> {
    std::fs::create_dir_all(&t.parts)?;
    let hash = Sha256::digest(url.split('?').next().unwrap_or(url).as_bytes());
    Ok(t.parts.join(format!("{hash:x}.{ext}")))
}

impl DownloadOptions<'_> {
    async fn fetch(&self, client: &PixivClient, url: &str, dest: &Path, cancel: &AtomicBool, page: usize) -> AppResult<String> {
        let Some(t) = self.progress else {
            return client.fetch_image_to(url, dest, Some(cancel)).await;
        };
        let staged = staged_path(t, url, "img")?;
        let hash = t.fetch(client, url, &staged, page).await?;
        if cancel.load(Ordering::Acquire) { return Err(AppError::cancelled()); }
        // 数据目录与图库可能跨盘，先复制到目标目录再原子发布。
        let mut temp = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
        std::io::copy(&mut std::fs::File::open(&staged)?, &mut temp)?;
        if cancel.load(Ordering::Acquire) { return Err(AppError::cancelled()); }
        temp.persist_noclobber(dest).map_err(|e| AppError::io(e.error))?;
        std::fs::remove_file(staged)?;
        Ok(hash)
    }

    fn report(&self, status: super::online::OnlineDownloadProgress) -> AppResult<()> {
        if let Some(id) = self.subscription {
            use super::online::OnlineDownloadProgress::*;
            super::sub_downloads::phase(id, match &status {
                Encoding => "encoding",
                Importing => "importing",
                _ => "running",
            });
        }
        if let Some(transfer) = self.progress {
            transfer.report(status)?;
        }
        Ok(())
    }
}

// 手动与订阅使用不同队列。同一 PID 的并发请求共用本次成功结果，失败时允许下一位重试。
// 仅保留弱引用，不把已完成作品永久视为已下载。
type SharedDownload = tokio::sync::Mutex<Option<usize>>;

fn download_slot(id: i64) -> std::sync::Arc<SharedDownload> {
    use std::collections::HashMap;
    use std::sync::{Arc, LazyLock, Mutex, Weak};
    static SLOTS: LazyLock<Mutex<HashMap<i64, Weak<SharedDownload>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut slots = SLOTS.lock().unwrap();
    slots.retain(|_, slot| slot.strong_count() > 0);
    if let Some(shared) = slots.get(&id).and_then(Weak::upgrade) {
        return shared;
    }
    let shared = Arc::new(SharedDownload::new(None));
    slots.insert(id, Arc::downgrade(&shared));
    shared
}

#[test]
fn simultaneous_downloads_share_only_the_current_work() {
    use std::sync::Arc;
    let slot = download_slot(101);
    assert!(Arc::ptr_eq(&slot, &download_slot(101)));
    assert!(!Arc::ptr_eq(&slot, &download_slot(102)));
    *slot.try_lock().unwrap() = Some(2);
    assert_eq!(*download_slot(101).try_lock().unwrap(), Some(2));
    drop(slot);
    assert_eq!(*download_slot(101).try_lock().unwrap(), None);
}

/// 下载 → 入库 → 缩略图 → 元数据的完整一段，供订阅检查复用。
pub(super) async fn fetch_and_import(
    client: &PixivClient,
    conn: &mut Connection,
    data_dir: &Path,
    source_root: &Path,
    data: &IllustData,
    cancel: &AtomicBool,
    options: &DownloadOptions<'_>,
) -> AppResult<usize> {
    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::cancelled());
    }
    // Pixiv 对已删除 / 非公开作品返回 visible=false，图片地址是 limit_unknown 占位图。
    // 这种作品不下载、不入库；已经在库里的标记为隐藏（deleted），列表默认不显示。
    if !data.visible {
        conn.execute(
            "UPDATE artworks SET
                pixiv_status = 'deleted', last_synced = datetime('now'),
                sync_error = NULL, sync_error_kind = NULL, next_retry_at = NULL
             WHERE pixiv_id = ?1",
            [data.pixiv_id],
        )?;
        return Ok(0);
    }
    let slot = download_slot(data.pixiv_id);
    let mut completed = slot.lock().await;
    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::cancelled());
    }
    if let Some(count) = *completed {
        return Ok(count);
    }
    let files = download_illust(client, data, source_root, cancel, options).await?;
    options.report(super::online::OnlineDownloadProgress::Importing)?;
    // 和远端页数核对：缺页时不入库，队列保留重试；已下载的页留在磁盘，下次只补缺页。
    let expected = data.page_count.max(1) as usize;
    if !data.is_ugoira && files.len() < expected {
        return Err(AppError::internal(format!(
            "作品 {} 只下载到 {}/{} 页，保留已下载部分，稍后重试",
            data.pixiv_id,
            files.len(),
            expected
        )));
    }
    // 空列表也调用一次：确保作品行存在（手动下过但没入库的情况也能补上）
    import_downloaded(conn, data_dir, data, &files)?;

    let artwork_id: i64 = conn.query_row(
        "SELECT id FROM artworks WHERE pixiv_id = ?1",
        [data.pixiv_id],
        |row| row.get(0),
    )?;
    // 订阅下载的作品顺手把元数据写全（标题/作者/标签/AI），不用再等一次全局同步
    crate::commands::sync::apply_illust(conn, artwork_id, data)?;
    // 同步记录权威远端总页数（与本地实存页数分离，解决 P1-02）
    let _ = conn.execute(
        "UPDATE artworks
            SET remote_page_count = ?2,
                page_count_source = 'remote',
                metadata_checked_at = datetime('now')
          WHERE id = ?1",
        params![artwork_id, data.page_count.max(1)],
    );
    // 若开启自动打包且达到阈值（>= N），自动无损封装为 ZIP；失败时保留完整散图
    if !data.is_ugoira && files.len() >= 2 {
        let rules = crate::commands::archive::load_rules().unwrap_or_default();
        if rules.should_auto_zip(files.len()) {
            let thumb_dir = data_dir.join("thumbnails");
            let _ = std::fs::create_dir_all(&thumb_dir);
            let thumb_target = thumb_dir.join(thumbnails::thumbnail_name(data.pixiv_id));
            if let Some(cover) = files.iter().find(|f| f.page == 0).or_else(|| files.first()) {
                let _ = thumbnails::replace_thumbnail(&cover.path, &thumb_target);
            }
            let locks = crate::core::journal::ArtworkLocks::default();
            if let Err(err) = crate::core::archive::pack_artwork_to_zip(conn, &locks, source_root, &rules, artwork_id) {
                eprintln!("自动打包作品 {} 失败（已保留完整散图）：{}", data.pixiv_id, err.message);
            }
        }
    }
    *completed = Some(files.len());
    Ok(files.len())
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

/// 重新生成缩略图（覆盖已有文件）。本地作品沿用 `local-<id>.jpg` 命名。
#[tauri::command]
pub fn regenerate_thumbnails(artwork_ids: Vec<i64>) -> AppResult<usize> {
    let conn = open_library()?;
    let data_dir = paths::data_dir()?;
    let thumbnails_dir = data_dir.join("thumbnails");
    std::fs::create_dir_all(&thumbnails_dir)?;

    let mut regenerated = 0usize;
    for artwork_id in artwork_ids {
        let row: Option<(i64, Option<String>)> = conn
            .query_row(
                "SELECT pixiv_id,
                        (SELECT i.path FROM images i WHERE i.artwork_id = artworks.id
                         ORDER BY i.page ASC, i.id ASC LIMIT 1)
                 FROM artworks WHERE id = ?1",
                [artwork_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        let Some((pixiv_id, Some(source))) = row else {
            continue;
        };

        let target = thumbnails_dir.join(thumbnails::thumbnail_name(pixiv_id));
        if thumbnails::replace_thumbnail(std::path::Path::new(&source), &target).is_ok() {
            regenerated += 1;
        }
    }
    Ok(regenerated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manga_download_checks_gaps_and_resumes_existing_pages() {
        let urls = ["p0".to_string(), String::new(), "p2".to_string()];
        let mut existing = std::collections::BTreeMap::new();
        assert_eq!(missing_original(&urls, 3, &existing), Some(1));
        existing.insert(1, DownloadedFile { page: 1, path: "p1.png".into(), hash: None });
        assert_eq!(missing_original(&urls, 3, &existing), None);
        assert_eq!(missing_original(&urls, 4, &existing), Some(3));
    }

    #[test]
    fn safe_name_strips_illegal_chars() {
        assert_eq!(safe_name("a/b:c*?\"<>|d"), "a_b_c______d");
        assert_eq!(safe_name("  trailing.  "), "trailing");
        assert_eq!(safe_name(""), "untitled");
        assert!(safe_name(&"x".repeat(300)).len() == 150);
    }

    #[test]
    fn resolve_dest_matches_old_layout() {
        let data = IllustData {
            pixiv_id: 12345678,
            title: "标题".to_string(),
            description: String::new(),
            author_id: 1,
            author_name: "作者".to_string(),
            author_avatar: None,
            create_date: None,
            page_count: 2,
            visible: true,
            width: None,
            height: None,
            ai_type: 1,
            tags: Vec::new(),
            image_urls: Vec::new(),
            is_ugoira: false,
        };
        let root = Path::new("D:\\pics").join("作者");
        let (dir, prefix) = resolve_dest(&root, "作者", &data);
        assert_eq!(dir, Path::new("D:\\pics\\作者\\[作者] 标题"));
        assert_eq!(prefix, "[作者] 12345678_p");
    }

    #[test]
    fn existing_files_match_exact_work_and_page() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-tmp")
            .join(format!("existing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefix = "[画师_p8] 12345678";
        for suffix in [
            ".PNG", ".txt", ".jpg.part", "9.jpg", " 副本.jpg", "_p0.jpg", "_p0.png",
            "_p1.JPEG", "_p2.jpg.part", "_p2.txt", "_p02.jpg", "_p+2.jpg", "_p-1.jpg",
            "_p3.webp", "_p10.gif", "_p.jpg", "_p1 extra.png",
        ] {
            std::fs::write(dir.join(format!("{prefix}{suffix}")), b"image").unwrap();
        }
        std::fs::create_dir_all(dir.join(format!("{prefix}_p2.png"))).unwrap();
        let single = collect_existing(&dir, prefix, 1);
        assert_eq!(single.len(), 1);
        assert_eq!(single[&0].path, dir.join(format!("{prefix}.PNG")));
        let multi = collect_existing(&dir, &format!("{prefix}_p"), 3);
        assert_eq!(multi.keys().copied().collect::<Vec<_>>(), [0, 1]);
        assert_eq!(multi[&0].path, dir.join(format!("{prefix}_p0.jpg")));
        assert_eq!(multi[&1].path, dir.join(format!("{prefix}_p1.JPEG")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn url_extension_is_normalised() {
        assert_eq!(url_extension("https://i.pximg.net/a/b_p0.jpg"), ".jpg");
        assert_eq!(url_extension("https://i.pximg.net/a/b_p0.jpeg"), ".jpg");
        assert_eq!(url_extension("https://i.pximg.net/a/b_p0.png?x=1"), ".png");
        assert_eq!(url_extension("https://i.pximg.net/a/b"), ".jpg");
    }

    #[test]
    fn same_image_can_belong_to_two_artworks() {
        let unique = format!(
            "same-image-{}-{}",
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
        let db = dir.join("library.db");
        let mut conn = crate::db::init(&db).unwrap();
        let data_dir = dir.join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        // 两个作品共用同一份图片内容（跨作品同图）
        let first = dir.join("a.jpg");
        let second = dir.join("b.jpg");
        std::fs::write(&first, b"same-bytes").unwrap();
        std::fs::write(&second, b"same-bytes").unwrap();

        let make = |pixiv_id: i64| IllustData {
            pixiv_id,
            title: format!("作品 {pixiv_id}"),
            description: String::new(),
            author_id: 1,
            author_name: "作者".to_string(),
            author_avatar: None,
            create_date: None,
            page_count: 1,
            visible: true,
            width: None,
            height: None,
            ai_type: 1,
            tags: Vec::new(),
            image_urls: Vec::new(),
            is_ugoira: false,
        };

        import_downloaded(
            &mut conn,
            &data_dir,
            &make(1),
            &[DownloadedFile {
                path: first,
                page: 0,
                hash: None,
            }],
        )
        .unwrap();
        import_downloaded(
            &mut conn,
            &data_dir,
            &make(2),
            &[DownloadedFile {
                path: second,
                page: 0,
                hash: None,
            }],
        )
        .unwrap();

        let images: i64 = conn
            .query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))
            .unwrap();
        assert_eq!(images, 2, "跨作品同图不应被跳过");
        let artworks: i64 = conn
            .query_row("SELECT COUNT(*) FROM artworks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(artworks, 2);
    }

    #[test]
    fn subscription_queue_ignores_other_sources_paused_and_unconfirmed() {
        let dir = crate::db::tests::temp_dir("sub-isolation");
        let conn = crate::db::init(&dir.join("library.db")).unwrap();
        enqueue(&conn, 101).unwrap();
        conn.execute(
            "INSERT INTO download_queue (pixiv_id, source, status, state) VALUES (102, 'text_import', 'pending', 'pending')",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO download_queue (pixiv_id, source, status, state) VALUES (103, 'subscription', 'paused', 'paused')",
            [],
        ).unwrap();
        assert_eq!(queue_len(&conn).unwrap(), 2, "仅统计 subscription 来源未结束项");
        let picked = pending_queue(&conn, 50).unwrap();
        assert_eq!(picked, vec![101], "订阅消费器绝不能吞掉 text_import 或已暂停任务");
    }
}