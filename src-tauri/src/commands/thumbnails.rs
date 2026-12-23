use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};

use image::ImageReader;
use rusqlite::{params, Connection};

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
