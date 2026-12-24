use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use image::ImageReader;
use rusqlite::{params, Connection};
use tauri::{AppHandle, State};
use zip::ZipArchive;

use super::task::{TaskKind, TaskRegistry, TaskUpdate};
use crate::error::{AppError, AppResult};
use crate::platform::paths;

/// 缩略图长边像素（T07 验收项）
pub const THUMBNAIL_LONG_EDGE: u32 = 400;

pub(super) fn thumbnail_name(pixiv_id: i64) -> String {
    if pixiv_id < 0 {
        format!("local-{}.jpg", pixiv_id.unsigned_abs())
    } else {
        format!("{pixiv_id}.jpg")
    }
}

pub(super) fn existing_cover(dir: &Path, pixiv_id: i64) -> Option<PathBuf> {
    let path = dir.join(thumbnail_name(pixiv_id));
    if path.is_file() {
        return Some(path);
    }
    if pixiv_id < 0 {
        let legacy = dir.join(format!("{pixiv_id}.jpg"));
        return legacy.is_file().then_some(legacy);
    }
    None
}

/// 读取图片尺寸，不解码整幅像素。
pub fn probe_size(path: &Path) -> Option<(u32, u32)> {
    if super::webm::is_webm(path) {
        return super::webm::dimensions(path);
    }
    ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// 从已读入内存的图片字节中读取尺寸（避免重复打开磁盘文件）。
pub fn probe_size_from_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// 生成 400px 长边 JPEG 缩略图。
///
/// 目标已存在就直接跳过并返回 `false`，所以可重复调用。
/// GIF 只取第一帧——列表不需要动图预览，而且解码全部帧代价太高。
pub fn ensure_thumbnail(source: &Path, target: &Path) -> Result<bool, String> {
    if target.is_file() {
        return Ok(false);
    }
    write_thumbnail(source, target)?;
    Ok(true)
}

/// 无条件重画缩略图，用在「先扫到第 2 页、后补第 1 页」的封面替换上。
///
/// 先写同目录下的唯一临时文件，编码成功后才原子改名覆盖目标；解码/编码/改名
/// 任一步失败都会删掉临时文件并返回 Err，旧封面原样保留。
pub fn replace_thumbnail(source: &Path, target: &Path) -> Result<(), String> {
    write_thumbnail(source, target)
}

/// 把已解码的 `DynamicImage` 缩成 400px 长边 JPEG 并原子写入 `target`。
fn save_resized_thumbnail(decoded: image::DynamicImage, target: &Path) -> Result<(), String> {
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return Err("尺寸为 0".to_string());
    }

    let scale = THUMBNAIL_LONG_EDGE as f32 / width.max(height) as f32;
    let thumbnail = if scale < 1.0 {
        // 400px 列表封面使用 Triangle（双线性）比 Lanczos3 快 3–5 倍，画质几乎无损。
        decoded.resize(
            ((width as f32 * scale).round() as u32).max(1),
            ((height as f32 * scale).round() as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        // 原图本来就小于 400px，直接按原样转存
        decoded
    };

    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("创建目录失败: {error}"))?;
    }

    // 先写同目录的临时文件再改名：崩溃时不会留下半张图，失败时也不会动到旧封面
    let temp = unique_temp_path(target);
    if let Err(error) = thumbnail.save_with_format(&temp, image::ImageFormat::Jpeg) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("编码失败: {error}"));
    }
    if let Err(error) = std::fs::rename(&temp, target) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("改名失败: {error}"));
    }
    Ok(())
}

/// 把 `source` 缩成 400px 长边 JPEG 写到 `target`。
fn write_thumbnail(source: &Path, target: &Path) -> Result<(), String> {
    let decoded = if super::webm::is_webm(source) {
        super::webm::first_frame(source).map_err(|e| e.message)?
    } else {
        ImageReader::open(source)
            .map_err(|error| format!("打开失败: {error}"))?
            .with_guessed_format()
            .map_err(|error| format!("识别格式失败: {error}"))?
            .decode()
            .map_err(|error| format!("解码失败: {error}"))?
    };
    save_resized_thumbnail(decoded, target)
}

/// 从内存图片字节直接生成 400px 封面缩略图（用于 ZIP 归档封面提取）。
pub fn write_thumbnail_from_bytes(bytes: &[u8], target: &Path) -> Result<(), String> {
    let decoded = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| format!("识别格式失败: {error}"))?
        .decode()
        .map_err(|error| format!("解码失败: {error}"))?;
    save_resized_thumbnail(decoded, target)
}

const ZIP_COVER_EXTS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp"];
const ZIP_COVER_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// 从 ZIP 归档包中提取封面图（优先 `entry_path`，否则取按名称排序的第一张图片）并生成 400px 缩略图。
pub fn ensure_thumbnail_from_zip(
    zip_path: &Path,
    entry_path: Option<&str>,
    target: &Path,
) -> Result<bool, String> {
    if target.is_file() {
        return Ok(false);
    }
    let file = std::fs::File::open(zip_path).map_err(|e| format!("打开 ZIP 失败: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("解析 ZIP 失败: {e}"))?;

    let chosen_name = if let Some(exact) = entry_path.filter(|s| !s.is_empty()) {
        if archive.by_name(exact).is_ok() {
            Some(exact.to_string())
        } else {
            None
        }
    } else {
        None
    }
    .or_else(|| {
        let mut candidates: Vec<String> = (0..archive.len())
            .filter_map(|i| {
                let name = archive.name_for_index(i)?.to_string();
                let ext = Path::new(&name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())?;
                ZIP_COVER_EXTS.contains(&ext.as_str()).then_some(name)
            })
            .collect();
        candidates.sort();
        candidates.into_iter().next()
    });

    let Some(name) = chosen_name else {
        return Err("ZIP 内未找到受支持的封面图片".to_string());
    };
    let mut entry = archive
        .by_name(&name)
        .map_err(|e| format!("读取 ZIP 条目失败: {e}"))?;
    if entry.size() > ZIP_COVER_MAX_BYTES {
        return Err("ZIP 封面条目体积超限".to_string());
    }
    let mut buf = Vec::with_capacity(entry.size().min(4 * 1024 * 1024) as usize);
    entry
        .take(ZIP_COVER_MAX_BYTES)
        .read_to_end(&mut buf)
        .map_err(|e| format!("解压 ZIP 封面失败: {e}"))?;
    write_thumbnail_from_bytes(&buf, target)?;
    Ok(true)
}

/// 同目录、带进程号与序号的临时文件名：并发下载/扫描不会互相踩半成品。
fn unique_temp_path(target: &Path) -> PathBuf {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let name = target
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "thumbnail".to_string());
    target.with_file_name(format!(".{name}.{}-{sequence}.tmp", std::process::id()))
}

/// 感知哈希（dHash）：缩到 9×8 灰度后比较相邻像素，得到 64 位指纹。
///
/// 同一张图换个压缩或尺寸，指纹基本不变，存进 `images.phash` 供后续近似去重。
pub fn dhash(path: &Path) -> Option<String> {
    let decoded = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let small = decoded
        .resize_exact(9, 8, image::imageops::FilterType::Triangle)
        .to_luma8();

    let mut bits: u64 = 0;
    for y in 0..8 {
        for x in 0..8 {
            let left = small.get_pixel(x, y)[0];
            let right = small.get_pixel(x + 1, y)[0];
            bits = (bits << 1) | u64::from(right > left);
        }
    }
    Some(format!("{bits:016x}"))
}

/// 后台任务：缩略图生成 + 感知哈希写库。
///
/// 下载流程只投递路径，解码与编码在独立线程完成——否则大图解码会把下载热路径堵住。
/// 单线程消费是为了避免多个大图同时解码把内存打满；缩略图晚几秒生成不影响浏览。
struct ThumbnailJob {
    source: PathBuf,
    /// 首页才有缩略图目标，其它页只算 phash
    thumb_target: Option<PathBuf>,
    image_id: i64,
}

static THUMBNAIL_QUEUE: OnceLock<Mutex<Sender<ThumbnailJob>>> = OnceLock::new();

fn sender() -> &'static Mutex<Sender<ThumbnailJob>> {
    THUMBNAIL_QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<ThumbnailJob>();
        let spawned = std::thread::Builder::new()
            .name("thumbnail-worker".to_string())
            .spawn(move || {
                for job in rx {
                    process_job(&job);
                }
            });
        // 线程起不来时仍把 sender 返回：投递会失败并被忽略，不影响下载
        let _ = spawned;
        Mutex::new(tx)
    })
}

/// 处理一个作业：连接只在用的时候开，用完立刻关。
///
/// 之前线程在收队列前就 `db::open` 并把 `LibraryConnection` 一直拿着，读守卫会
/// 跨作业存在；数据包导入要拿写守卫（`ExclusiveLibrary`）时就永远 DB_BUSY。
/// 现在每个作业现开现关，导入期间开库失败就放弃这个作业（下次同步/下载会补）。
fn process_job(job: &ThumbnailJob) {
    let Some(db_path) = crate::platform::paths::db_path()
        .ok()
        .filter(|path| path.is_file())
    else {
        return;
    };

    let hash = dhash(&job.source);
    let Ok(conn) = crate::db::open(&db_path) else {
        return;
    };
    // 作业排队期间可能已经还原过资料库。校验身份并持有连接直到两个写入
    // 都结束，防止还原在路径校验与发布封面之间发生。
    if !image_matches_source(&conn, job.image_id, &job.source) {
        return;
    }
    if let Some(target) = job.thumb_target.as_ref() {
        let _ = ensure_thumbnail(&job.source, target);
    }
    if let Some(hash) = hash {
        let _ = write_phash(&conn, job.image_id, &job.source, &hash);
    }
}

/// 队列里的行还属于这张源图吗？
fn image_matches_source(conn: &Connection, image_id: i64, source: &Path) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM images WHERE id = ?1 AND path = ?2)",
        params![image_id, source.to_string_lossy().to_string()],
        |row| row.get(0),
    )
    .unwrap_or(false)
}

/// 写感知哈希；UPDATE 的 WHERE 再校验路径，排队期间库被还原也不会写错行。
fn write_phash(
    conn: &Connection,
    image_id: i64,
    source: &Path,
    hash: &str,
) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE images SET phash = ?1 WHERE id = ?2 AND path = ?3",
        params![hash, image_id, source.to_string_lossy().to_string()],
    )
}

/// 投递一张图片的后台任务（不阻塞调用方）。
pub fn queue(source: PathBuf, thumb_target: Option<PathBuf>, image_id: i64) {
    if let Ok(sender) = sender().lock() {
        let _ = sender.send(ThumbnailJob {
            source,
            thumb_target,
            image_id,
        });
    }
}

/// 轻量按需封面补齐任务（画廊浏览时发现缺缩略图自动投递，不卡主线程）。
pub enum CoverSource {
    File(PathBuf),
    Zip {
        archive_path: PathBuf,
        entry_path: Option<String>,
    },
}

struct LazyCoverJob {
    pixiv_id: i64,
    source: CoverSource,
    target: PathBuf,
}

struct LazyCoverPool {
    tx: Mutex<Sender<LazyCoverJob>>,
    inflight: Arc<Mutex<HashSet<i64>>>,
}

static LAZY_COVER_POOL: OnceLock<LazyCoverPool> = OnceLock::new();

fn lazy_cover_pool() -> &'static LazyCoverPool {
    LAZY_COVER_POOL.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<LazyCoverJob>();
        let rx = Arc::new(Mutex::new(rx));
        let inflight = Arc::new(Mutex::new(HashSet::<i64>::new()));
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 4);
        for idx in 0..workers {
            let rx_w = Arc::clone(&rx);
            let inflight_w = Arc::clone(&inflight);
            let _ = std::thread::Builder::new()
                .name(format!("cover-worker-{idx}"))
                .spawn(move || loop {
                    let job = {
                        let Ok(guard) = rx_w.lock() else { break };
                        guard.recv().ok()
                    };
                    let Some(job) = job else { break };
                    match &job.source {
                        CoverSource::File(p) => {
                            let _ = ensure_thumbnail(p, &job.target);
                        }
                        CoverSource::Zip {
                            archive_path,
                            entry_path,
                        } => {
                            let _ = ensure_thumbnail_from_zip(
                                archive_path,
                                entry_path.as_deref(),
                                &job.target,
                            );
                        }
                    }
                    if let Ok(mut set) = inflight_w.lock() {
                        set.remove(&job.pixiv_id);
                    }
                });
        }
        LazyCoverPool {
            tx: Mutex::new(tx),
            inflight,
        }
    })
}

/// 非阻塞投递画廊缺失封面到多线程后台池（同一 `pixiv_id` 自动去重）。
pub fn queue_lazy_cover(pixiv_id: i64, source: CoverSource, target: PathBuf) {
    if target.is_file() {
        return;
    }
    let pool = lazy_cover_pool();
    let inserted = pool
        .inflight
        .lock()
        .map(|mut set| set.insert(pixiv_id))
        .unwrap_or(false);
    if !inserted {
        return;
    }
    if let Ok(tx) = pool.tx.lock() {
        if tx
            .send(LazyCoverJob {
                pixiv_id,
                source,
                target,
            })
            .is_err()
        {
            if let Ok(mut set) = pool.inflight.lock() {
                set.remove(&pixiv_id);
            }
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct BackfillThumbnailsReport {
    pub total_missing: usize,
    pub generated: usize,
    pub failed: usize,
    pub cancelled: bool,
}

/// 全库多核并行补齐所有缺失的 400px 封面缩略图（同时支持普通图片与 ZIP 归档）。
#[tauri::command]
pub async fn backfill_missing_thumbnails(
    app: AppHandle,
    state: State<'_, TaskRegistry>,
) -> AppResult<BackfillThumbnailsReport> {
    let Some(slot) = state.begin_with_app(TaskKind::Scan, "正在检查缺失缩略图…", &app) else {
        return Err(AppError::invalid("已有扫描或缩略图任务在运行"));
    };
    let cancel = slot.cancel();
    let progress_task = slot.handle();

    let result = tauri::async_runtime::spawn_blocking(move || -> AppResult<BackfillThumbnailsReport> {
        let db_path = paths::db_path()?;
        if !db_path.is_file() {
            return Err(AppError::not_found("数据库尚未初始化"));
        }
        let thumbs_dir = paths::thumbnails_dir()?;
        std::fs::create_dir_all(&thumbs_dir)?;
        let conn = crate::db::open(&db_path)?;

        // 一次查询所有作品的首张图片定位（兼容 file 与 zip）
        let mut stmt = conn.prepare(
            "SELECT a.pixiv_id,
                    i.path,
                    COALESCE(i.storage_type, 'file'),
                    i.archive_path,
                    i.entry_path,
                    a.local_path
               FROM artworks a
               LEFT JOIN images i ON i.id = (
                   SELECT i2.id FROM images i2
                    WHERE i2.artwork_id = a.id
                    ORDER BY i2.page ASC, i2.id ASC
                    LIMIT 1
               )",
        )?;

        let mut jobs: Vec<(i64, CoverSource, PathBuf)> = Vec::new();
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?;
        for row in rows.flatten() {
            let (pixiv_id, img_path, storage_type, archive_path, entry_path, local_path) = row;
            if existing_cover(&thumbs_dir, pixiv_id).is_some() {
                continue;
            }
            let target = thumbs_dir.join(thumbnail_name(pixiv_id));
            let is_zip = storage_type.as_deref() == Some("zip")
                || archive_path.as_deref().is_some_and(|s| !s.is_empty());
            if is_zip {
                if let Some(zip_p) = archive_path
                    .filter(|s| !s.is_empty())
                    .or_else(|| local_path.filter(|s| s.to_ascii_lowercase().ends_with(".zip")))
                {
                    jobs.push((
                        pixiv_id,
                        CoverSource::Zip {
                            archive_path: PathBuf::from(zip_p),
                            entry_path: entry_path.filter(|s| !s.is_empty()),
                        },
                        target,
                    ));
                }
            } else if let Some(file_p) = img_path.filter(|s| !s.is_empty()).or(local_path) {
                jobs.push((pixiv_id, CoverSource::File(PathBuf::from(file_p)), target));
            }
        }
        drop(stmt);
        drop(conn);

        let total = jobs.len();
        if total == 0 {
            return Ok(BackfillThumbnailsReport::default());
        }

        let worker_count = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8)
            .min(total);
        let next_idx = AtomicUsize::new(0);
        let done_count = AtomicUsize::new(0);
        let ok_count = AtomicUsize::new(0);
        let fail_count = AtomicUsize::new(0);
        let last_emit = Mutex::new(Instant::now() - Duration::from_secs(1));

        std::thread::scope(|s| {
            for _ in 0..worker_count {
                s.spawn(|| loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= total {
                        break;
                    }
                    let (_, ref source, ref target) = jobs[idx];
                    let res = match source {
                        CoverSource::File(p) => ensure_thumbnail(p, target),
                        CoverSource::Zip {
                            archive_path,
                            entry_path,
                        } => ensure_thumbnail_from_zip(archive_path, entry_path.as_deref(), target),
                    };
                    match res {
                        Ok(true) => {
                            ok_count.fetch_add(1, Ordering::Relaxed);
                        }
                        Ok(false) => {}
                        Err(_) => {
                            fail_count.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    let done = done_count.fetch_add(1, Ordering::Relaxed) + 1;
                    let should_emit = last_emit
                        .lock()
                        .map(|mut ts| {
                            if ts.elapsed() >= Duration::from_millis(120) {
                                *ts = Instant::now();
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if should_emit {
                        progress_task.report(
                            TaskUpdate::default()
                                .current(done)
                                .total(total)
                                .imported(ok_count.load(Ordering::Relaxed))
                                .message("正在补齐缩略图…"),
                        );
                    }
                });
            }
        });

        Ok(BackfillThumbnailsReport {
            total_missing: total,
            generated: ok_count.load(Ordering::Relaxed),
            failed: fail_count.load(Ordering::Relaxed),
            cancelled: cancel.load(Ordering::Relaxed),
        })
    })
    .await
    .map_err(|e| AppError::internal(format!("补齐缩略图任务异常退出：{e}")))?;

    match &result {
        Ok(rep) if rep.cancelled || slot.is_cancelled() => slot.cancelled(format!(
            "已取消补齐缩略图：已生成 {} / {} · 失败 {}",
            rep.generated, rep.total_missing, rep.failed
        )),
        Ok(rep) => {
            slot.report(
                TaskUpdate::default()
                    .current(rep.total_missing)
                    .total(rep.total_missing)
                    .imported(rep.generated)
                    .message("缩略图补齐完成"),
            );
            slot.succeed(format!(
                "缩略图补齐完成：新增 {} · 失败 {}",
                rep.generated, rep.failed
            ));
        }
        Err(err) => slot.fail(err.message.clone()),
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::schema;

    #[test]
    fn local_cover_prefers_scanner_name_and_accepts_legacy_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert_eq!(existing_cover(dir, -42), None);
        for name in ["-42.jpg", "local-42.jpg"] {
            let path = dir.join(name);
            std::fs::write(&path, []).unwrap();
            assert_eq!(existing_cover(dir, -42), Some(path));
            assert_eq!(existing_cover(dir, 42), None);
        }
        assert_eq!(thumbnail_name(42), "42.jpg");
    }

    fn fixture_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("thumb-fixture")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_png(path: &Path, width: u32, height: u32, seed: u8) {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([
                (x as u8).wrapping_mul(7).wrapping_add(seed),
                (y as u8).wrapping_mul(5).wrapping_add(seed),
                seed,
            ])
        });
        image.save(path).unwrap();
    }

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(schema::SCHEMA_SQL).unwrap();
        conn
    }

    fn leftover_temp_files(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect()
    }

    /// 新封面解码失败时，旧封面必须原样保留，且不能留下半成品临时文件。
    #[test]
    fn replace_thumbnail_keeps_old_cover_on_failure() {
        let dir = fixture_dir("replace-cover");
        let source = dir.join("page1.png");
        let target = dir.join("cover.jpg");
        write_png(&source, 10, 30, 1);
        assert!(ensure_thumbnail(&source, &target).unwrap());
        let before = std::fs::read(&target).unwrap();

        let broken = dir.join("page0.png");
        std::fs::write(&broken, b"not really a png").unwrap();
        assert!(replace_thumbnail(&broken, &target).is_err());

        assert_eq!(std::fs::read(&target).unwrap(), before, "旧封面不能被删或改写");
        assert_eq!(probe_size(&target).unwrap(), (10, 30));
        assert!(
            leftover_temp_files(&dir).is_empty(),
            "失败后不能留下临时文件: {:?}",
            leftover_temp_files(&dir)
        );
    }

    /// 合法的新封面会覆盖旧文件；覆盖后 ensure 仍然跳过已存在的目标。
    #[test]
    fn replace_thumbnail_overwrites_existing_cover() {
        let dir = fixture_dir("replace-ok");
        let first = dir.join("page1.png");
        let second = dir.join("page0.png");
        let target = dir.join("cover.jpg");
        write_png(&first, 10, 30, 1);
        write_png(&second, 30, 10, 2);

        assert!(ensure_thumbnail(&first, &target).unwrap());
        replace_thumbnail(&second, &target).unwrap();
        assert_eq!(probe_size(&target).unwrap(), (30, 10));
        assert!(!ensure_thumbnail(&first, &target).unwrap());
        assert!(leftover_temp_files(&dir).is_empty());
    }

    /// 队列作业按 (id, 原图路径) 校验：备份还原后同 id 换了图，旧作业不能写错行。
    #[test]
    fn stale_queue_job_does_not_touch_another_image() {
        let conn = memory_db();
        conn.execute(
            "INSERT INTO artworks (pixiv_id, title, page_count, local_path)
             VALUES (?1, ?2, ?3, ?4)",
            params![12345678_i64, "t", 1, "D:/old/a.png"],
        )
        .unwrap();
        let artwork_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO images (artwork_id, page, path, sha256) VALUES (?1, 0, ?2, ?3)",
            params![artwork_id, "D:/old/a.png", "hash"],
        )
        .unwrap();
        let image_id = conn.last_insert_rowid();

        // 还原后同 id 指向另一张图：旧作业必须整条跳过
        assert!(!image_matches_source(&conn, image_id, Path::new("D:/old/b.png")));
        let changed = write_phash(&conn, image_id, Path::new("D:/old/b.png"), "bad").unwrap();
        assert_eq!(changed, 0);
        let phash: Option<String> = conn
            .query_row("SELECT phash FROM images WHERE id = ?1", [image_id], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(phash.is_none(), "路径不符时不能写 phash");

        // 路径一致才允许写
        assert!(image_matches_source(&conn, image_id, Path::new("D:/old/a.png")));
        let changed = write_phash(
            &conn,
            image_id,
            Path::new("D:/old/a.png"),
            "0123456789abcdef",
        )
        .unwrap();
        assert_eq!(changed, 1);
        let phash: Option<String> = conn
            .query_row("SELECT phash FROM images WHERE id = ?1", [image_id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(phash.as_deref(), Some("0123456789abcdef"));
    }
}
