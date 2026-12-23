use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rusqlite::Connection;
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use super::thumbnails;
use crate::error::{AppError, AppResult};

const SUPPORTED_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "webm"];

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub root: PathBuf,
    pub recursive: bool,
    pub generate_thumbnails: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ScanReport {
    pub scanned: usize,
    pub imported: usize,
    pub duplicates: usize,
    pub unsupported: usize,
    pub thumbnails: usize,
    pub errors: usize,
    pub cancelled: bool,
    pub missing: Vec<super::missing::MissingFile>,
    pub unverified: usize,
    pub relinked: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanProgress {
    pub current: usize,
    pub total: usize,
    pub imported: usize,
    pub message: String,
}

/// 从一段文本里找出第一段长度 7..=10 的连续数字。
///
/// 长度下限是照旧项目 `scanner.py` 的正则 `(\d{7,10})_p(\d+)` 定的：
/// Pixiv 作品 ID 至少 7 位，短数字多半是页码或帧号，不能当 ID。
fn find_pixiv_number(text: &str) -> Option<i64> {
    let mut start: Option<usize> = None;
    for (index, ch) in text.char_indices() {
        if ch.is_ascii_digit() {
            if start.is_none() {
                start = Some(index);
            }
            continue;
        }
        if let Some(begin) = start.take() {
            let len = index - begin;
            if (7..=10).contains(&len) {
                return text[begin..index].parse().ok();
            }
        }
    }
    if let Some(begin) = start {
        let len = text.len() - begin;
        if (7..=10).contains(&len) {
            return text[begin..].parse().ok();
        }
    }
    None
}

/// 找**最后一段**长度 7..=10 的连续数字，等价于旧项目
/// `re.findall(r"\d{7,10}", stem)[-1]`：文件名里同时出现日期之类的数字时，取靠后的那个。
fn find_last_pixiv_number(text: &str) -> Option<i64> {
    let mut last: Option<i64> = None;
    let mut index = 0;
    while index < text.len() {
        if !text.as_bytes()[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let begin = index;
        while index < text.len() && text.as_bytes()[index].is_ascii_digit() {
            index += 1;
        }
        if (7..=10).contains(&(index - begin)) {
            if let Ok(value) = text[begin..index].parse::<i64>() {
                last = Some(value);
            }
        }
    }
    last
}

/// 拆出 `12345678_p0` / `12345678p0` 里的 (作品 ID, 页码)，大小写不敏感。
///
/// 只对 ASCII 做折叠，折叠后的字符串与原文等长，所以可以拿同一个下标切 `stem`。
fn split_page_suffix(stem: &str) -> Option<(i64, i64)> {
    let lower = stem.to_ascii_lowercase();
    for separator in ["_p", "p"] {
        let Some(position) = lower.rfind(separator) else {
            continue;
        };
        let id_part = &stem[..position];
        let page_part = &stem[position + separator.len()..];
        if let (Some(id), Ok(page)) = (find_last_pixiv_number(id_part), page_part.parse::<i64>()) {
            return Some((id, page));
        }
    }
    None
}

/// 解析作品 ID 与页码。
///
/// 顺序对齐旧项目 `app/scanner.py` 的 `extract_pixiv_info`：
/// 1. `[标题] 12345678_p0.jpg` —— 文件名里带 `_p{页码}`
/// 2. `[标题] 12345678p0.jpg` —— 页码前没有下划线
/// 3. `[作者] 112290978.png` —— 文件名里只有 ID，页码按 0 处理
/// 4. `[作者] 138838560\164.jpg` —— 作品 ID 在**父文件夹名**里，文件名只是帧号/页码
///
/// 全都不是就返回 `None`，调用方会跳过该文件。绝不能拿短数字当 ID：
/// 动图帧 `164.jpg` 会被误判成作品 164，一个动图就会炸成上百个"作品"。
fn parse_pixiv_id(path: &Path) -> Option<(i64, i64)> {
    let stem = path.file_stem().and_then(|value| value.to_str())?;

    // 形态 1 / 2：文件名自带 ID 和页码
    if let Some(parsed) = split_page_suffix(stem) {
        return Some(parsed);
    }

    // 形态 3：文件名里只有 ID（如 `[老鼠公爵(MouseKKK)] 112290978.png`），页码按 0
    if let Some(id) = find_last_pixiv_number(stem) {
        return Some((id, 0));
    }

    // 形态 4：文件夹名带 ID，文件名当页码
    if let Some(parent) = path.parent().and_then(|dir| dir.file_name()) {
        if let Some(id) = find_pixiv_number(&parent.to_string_lossy()) {
            let page = stem.parse::<i64>().unwrap_or(0);
            return Some((id, page));
        }
    }

    None
}

/// 给认不出 Pixiv ID 的本地图片派生一个稳定的负数 ID。
///
/// `artworks.pixiv_id` 是 `UNIQUE NOT NULL`，又不能统一填 0（全库只能有一行），
/// 所以取 sha256 前 15 个十六进制位（60 bit）取负再加一。同一张图内容不变，
/// 每次扫描派生的 ID 都一样；真实 Pixiv ID 恒为正，不会撞车。
fn local_pixiv_id(hash: &str) -> i64 {
    let prefix = hash.get(..15).unwrap_or(hash);
    let value = i64::from_str_radix(prefix, 16).unwrap_or(0);
    -(value + 1)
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

fn collect_files(options: &ScanOptions, errors: &mut usize) -> Vec<PathBuf> {
    let walker = if options.recursive {
        WalkDir::new(&options.root)
    } else {
        WalkDir::new(&options.root).max_depth(1)
    };

    let mut files: Vec<_> = walker
        .into_iter()
        .filter_entry(|entry| {
            !entry.file_type().is_dir()
                || !crate::core::storage::is_internal_dir_name(&entry.file_name().to_string_lossy())
        })
        .filter_map(|entry| entry.map_err(|_| *errors += 1).ok())
        .filter(|entry| entry.file_type().is_file())
        .filter(|entry| {
            entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| SUPPORTED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
                .unwrap_or(false)
        })
        .map(|entry| entry.into_path())
        .collect();
    // 同一作品同一页首次同时发现两种归档时优先选择 WebM。
    files.sort_by_key(|path| !super::webm::is_webm(path));
    files
}

/// 每批写入的图片数量。
///
/// 一个事务包 `BATCH_SIZE` 行插入：既避免 2 万张图高频提交 fsync，
/// 又能保证写锁短暂释放、进度平滑更新。
const BATCH_SIZE: usize = 256;

/// 单次整文件读入内存上限（16 MB）：常见 Pixiv 图片一次性读入后同时算 SHA256 与读尺寸，
/// 避免同一文件重复打开读盘；超大文件自动回退流式哈希控制内存峰值。
const SINGLE_READ_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// 扫描并行工作线程数（限制在 2..=8，避免机械硬盘过度随机争抢或解码内存飙升）。
fn scan_worker_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 8)
}

/// 已经读完、等着写库的一张图片。
///
/// 文件名解析、读文件、算哈希、读尺寸与 stat 都在入队之前并行做完，
/// 所以批事务里只剩纯 SQL，不会把解码和磁盘 IO 拖进写锁。
struct PendingImage {
    path: PathBuf,
    display_path: String,
    pixiv_id: i64,
    page: i64,
    hash: String,
    title: String,
    width: Option<u32>,
    height: Option<u32>,
    file_size: Option<i64>,
    mtime: Option<i64>,
}

/// 并行预处理单个新文件的结果。
enum PreparedFile {
    Ready(PendingImage),
    ReadError,
    Cancelled,
}

fn prepare_single_file(path: &Path) -> PreparedFile {
    let display_path = path.to_string_lossy().to_string();
    let (file_size, mtime) = crate::core::storage::file_stat(path);
    let is_webm = super::webm::is_webm(path);

    let (hash, size) = if !is_webm
        && file_size.is_some_and(|s| s >= 0 && (s as u64) <= SINGLE_READ_MAX_BYTES)
    {
        match std::fs::read(path) {
            Ok(bytes) => {
                let mut hasher = Sha256::new();
                hasher.update(&bytes);
                let hash = format!("{:x}", hasher.finalize());
                let dims = thumbnails::probe_size_from_bytes(&bytes);
                (hash, dims)
            }
            Err(_) => return PreparedFile::ReadError,
        }
    } else {
        let hash = match file_sha256(path) {
            Ok(value) => value,
            Err(_) => return PreparedFile::ReadError,
        };
        let dims = thumbnails::probe_size(path);
        (hash, dims)
    };

    let (pixiv_id, page) = match parse_pixiv_id(path) {
        Some(parsed) => parsed,
        None => (local_pixiv_id(&hash), 0),
    };

    let title = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_string();

    PreparedFile::Ready(PendingImage {
        path: path.to_path_buf(),
        display_path,
        pixiv_id,
        page,
        hash,
        title,
        width: size.map(|value| value.0),
        height: size.map(|value| value.1),
        file_size,
        mtime,
    })
}

/// 本批真正插入的图片行，提交之后用它决定封面缩略图。
struct InsertedImage {
    artwork_id: i64,
    pixiv_id: i64,
    page: i64,
    source: PathBuf,
}

/// 把攒着的一批写进库；整批失败就回滚，只记错误，不污染统计。
fn flush_pending(
    conn: &Connection,
    thumbnails_dir: &Path,
    generate_thumbnails: bool,
    pending: &mut Vec<PendingImage>,
    report: &mut ScanReport,
) {
    if pending.is_empty() {
        return;
    }
    let count = pending.len();
    let batch = std::mem::take(pending);
    if flush_batch(conn, thumbnails_dir, generate_thumbnails, &batch, report).is_err() {
        // 整批回滚：这些文件既没入库，也不能算进 imported，只记错误
        report.errors += count;
    }
}

/// 一个短事务：写作品行 + 图片行 + 页数，提交之后多线程并行生成封面缩略图。
fn flush_batch(
    conn: &Connection,
    thumbnails_dir: &Path,
    generate_thumbnails: bool,
    batch: &[PendingImage],
    report: &mut ScanReport,
) -> AppResult<()> {
    let mut inserted: Vec<InsertedImage> = Vec::new();
    let mut touched: Vec<i64> = Vec::new();

    {
        // 调用方只拿到 `&Connection`，用 unchecked_transaction 在借用下开事务；
        // 扫描入口独自占写事务，不会与别的语句嵌套。
        let tx = conn.unchecked_transaction()?;
        for item in batch {
            // 作品行可能已经存在（下一页、或同作品换了张图），所以 OR IGNORE
            tx.execute(
                "INSERT OR IGNORE INTO artworks (pixiv_id, title, page_count, width, height, local_path)
                 VALUES (?1, ?2, 1, ?3, ?4, ?5)",
                rusqlite::params![
                    item.pixiv_id,
                    item.title,
                    item.width,
                    item.height,
                    item.display_path,
                ],
            )?;

            let artwork_id: i64 = tx.query_row(
                "SELECT id FROM artworks WHERE pixiv_id = ?1",
                [item.pixiv_id],
                |row| row.get(0),
            )?;

            // 判重键是 (artwork_id, page)：同作品同页只留一行，
            // 不同作品即便内容一样也各写各的（sha256 不再是唯一键）。
            // 老库可能因历史重复行建不出唯一索引，这里显式查一次兜底；
            // 同一批里两张同页的图也靠这一步挡住。
            let page_taken: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM images WHERE artwork_id = ?1 AND page = ?2)",
                rusqlite::params![artwork_id, item.page],
                |row| row.get(0),
            )?;
            if page_taken {
                continue;
            }

            let inserted_rows = tx.execute(
                "INSERT OR IGNORE INTO images (artwork_id, page, path, width, height, sha256, storage_type, file_size, mtime)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'file', ?7, ?8)",
                rusqlite::params![
                    artwork_id,
                    item.page,
                    item.display_path,
                    item.width,
                    item.height,
                    item.hash,
                    item.file_size,
                    item.mtime,
                ],
            )?;

            if inserted_rows > 0 {
                if !touched.contains(&artwork_id) {
                    touched.push(artwork_id);
                }
                inserted.push(InsertedImage {
                    artwork_id,
                    pixiv_id: item.pixiv_id,
                    page: item.page,
                    source: item.path.clone(),
                });
            }
        }

        // 已同步作品以远端页数为准。旧库可能缺少同步时间，补扫也不能缩小已知总页数。
        for artwork_id in &touched {
            tx.execute(
                "UPDATE artworks SET page_count = MAX(COALESCE(page_count, 1), (
                     SELECT COUNT(DISTINCT page) FROM images WHERE artwork_id = ?1
                 )) WHERE id = ?1 AND (last_synced IS NULL OR last_synced = '' OR page_count IS NULL)",
                [artwork_id],
            )?;
        }

        tx.commit()?;
    }

    // 提交成功之后才动统计：回滚的批次不能留下任何计数
    report.imported += inserted.len();
    report.duplicates += batch.len() - inserted.len();

    if !generate_thumbnails || inserted.is_empty() {
        return Ok(());
    }

    // 每个作品只给页码最小的一张做封面；先在主线程筛出待生成列表，再多线程并行解码缩放。
    let mut thumb_jobs: Vec<(PathBuf, PathBuf)> = Vec::new();
    for artwork_id in &touched {
        let Some(cover) = inserted
            .iter()
            .filter(|item| item.artwork_id == *artwork_id)
            .min_by_key(|item| item.page)
        else {
            continue;
        };

        // 库里已经存在的最小页不是本批插入的那张，说明封面不该换
        let db_min: Option<i64> = conn
            .query_row(
                "SELECT MIN(page) FROM images WHERE artwork_id = ?1",
                [artwork_id],
                |row| row.get(0),
            )
            .unwrap_or(None);
        if db_min != Some(cover.page) {
            continue;
        }

        let target = thumbnails_dir.join(thumbnails::thumbnail_name(cover.pixiv_id));
        thumb_jobs.push((cover.source.clone(), target));
    }

    if thumb_jobs.is_empty() {
        return Ok(());
    }

    let worker_count = scan_worker_count().min(thumb_jobs.len());
    let next_idx = AtomicUsize::new(0);
    let ok_count = AtomicUsize::new(0);
    let err_count = AtomicUsize::new(0);

    std::thread::scope(|s| {
        for _ in 0..worker_count {
            s.spawn(|| loop {
                let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                if idx >= thumb_jobs.len() {
                    break;
                }
                let (ref source, ref target) = thumb_jobs[idx];
                match thumbnails::replace_thumbnail(source, target) {
                    Ok(()) => {
                        ok_count.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) if super::webm::is_webm(source) => {}
                    Err(_) => {
                        err_count.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });

    report.thumbnails += ok_count.load(Ordering::Relaxed);
    report.errors += err_count.load(Ordering::Relaxed);

    Ok(())
}

/// 一次性预加载已入库路径，避免循环内对每张图单独查 SQLite。
fn load_known_paths(conn: &Connection) -> HashSet<String> {
    let mut set = HashSet::new();
    let Ok(mut stmt) = conn.prepare("SELECT path FROM images") else {
        return set;
    };
    if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
        for path in rows.flatten() {
            set.insert(path);
        }
    }
    set
}

/// 扫描目录并入库。
///
/// 判重键是「作品 + 页」，不是「内容」：
/// - 同路径重复扫描走内存 `HashSet` 快路径：零 SQL 查询、零读盘直接跳过；
/// - 新文件按 `BATCH_SIZE` 分块，通过多核线程池并行执行「单次读盘算哈希 + 读尺寸」与「封面缩略图生成」；
/// - 能解析出 Pixiv ID 的图片按 `(pixiv_id, page)` 去重，两个作品下的同内容
///   图片各自入库（`(artwork_id, page)` 唯一索引兜底）；
/// - 认不出 ID 的本地图片用内容哈希派生负数 ID，同内容仍然只入库一次；
/// - 边界：文件改名/移动后旧行仍指向旧路径，扫描不会自动迁移；同路径下的文件被换成
///   别的内容也不会重算哈希（仍按已入库跳过）。这两种情况交给校验/清理去修。
///
/// 写入策略：读文件、算哈希、读尺寸都在事务外并行完成；库里按 `BATCH_SIZE` 张一批提交，
/// 缩略图在提交之后并行生成。封面先写同目录临时文件再原子替换，新图损坏时旧封面保留。
/// 取消或某批失败时，已提交的批次、统计和封面保持一致。
/// 调用方不能在已有事务里调用本函数（分批提交会失败）。
pub fn scan<F>(
    conn: &Connection,
    data_dir: &Path,
    options: &ScanOptions,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> AppResult<ScanReport>
where
    F: FnMut(ScanProgress),
{
    if !options.root.is_dir() {
        return Err(AppError::invalid(format!(
            "目录不存在：{}",
            options.root.display()
        )));
    }

    let mut walk_errors = 0;
    let files = collect_files(options, &mut walk_errors);
    let total = files.len();
    let thumbnails_dir = data_dir.join("thumbnails");

    // 预加载已有路径：2 万张图复扫从 2 万次 SQL 查询降为 1 次全表读取 + O(1) 内存查找
    let known_paths = load_known_paths(conn);
    let has_existing_rows = !known_paths.is_empty();

    let mut report = ScanReport { errors: walk_errors, ..Default::default() };
    let mut pending: Vec<PendingImage> = Vec::with_capacity(BATCH_SIZE);
    let mut new_batch: Vec<(usize, &PathBuf)> = Vec::with_capacity(BATCH_SIZE);

    let mut process_new_batch = |batch_slice: &mut Vec<(usize, &PathBuf)>,
                                 pending: &mut Vec<PendingImage>,
                                 report: &mut ScanReport,
                                 on_progress: &mut F|
     -> AppResult<()> {
        if batch_slice.is_empty() {
            return Ok(());
        }
        let batch_len = batch_slice.len();
        let results: Vec<Mutex<PreparedFile>> = (0..batch_len)
            .map(|_| Mutex::new(PreparedFile::Cancelled))
            .collect();
        let next_idx = AtomicUsize::new(0);
        let worker_count = scan_worker_count().min(batch_len);

        // 并行读文件、算 SHA256 与读尺寸，完成后按原顺序消费，保证行为完全确定性
        std::thread::scope(|s| {
            for _ in 0..worker_count {
                s.spawn(|| loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= batch_len {
                        break;
                    }
                    let prepared = prepare_single_file(batch_slice[idx].1);
                    if let Ok(mut slot) = results[idx].lock() {
                        *slot = prepared;
                    }
                });
            }
        });

        for (local_idx, (orig_index, _)) in batch_slice.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }
            let prepared = match results[local_idx].lock() {
                Ok(mut guard) => std::mem::replace(&mut *guard, PreparedFile::Cancelled),
                Err(_) => PreparedFile::ReadError,
            };
            match prepared {
                PreparedFile::Cancelled => {
                    report.cancelled = true;
                    break;
                }
                PreparedFile::ReadError => {
                    report.scanned += 1;
                    report.errors += 1;
                    emit(on_progress, *orig_index, total, report, "读取失败，跳过");
                }
                PreparedFile::Ready(item) => {
                    report.scanned += 1;
                    if has_existing_rows
                        && super::missing::relink(
                            conn,
                            options,
                            item.pixiv_id,
                            item.page,
                            &item.hash,
                            &item.display_path,
                        )?
                    {
                        report.relinked += 1;
                        emit(on_progress, *orig_index, total, report, "已更新文件位置");
                        continue;
                    }
                    pending.push(item);
                    emit(on_progress, *orig_index, total, report, "导入");
                }
            }
        }

        batch_slice.clear();
        flush_pending(
            conn,
            &thumbnails_dir,
            options.generate_thumbnails,
            pending,
            report,
        );
        Ok(())
    };

    for (index, path) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }

        let display_path = path.to_string_lossy();
        if known_paths.contains(display_path.as_ref()) {
            report.scanned += 1;
            report.duplicates += 1;
            emit(&mut on_progress, index, total, &report, "已存在，跳过");
            continue;
        }

        new_batch.push((index, path));
        if new_batch.len() >= BATCH_SIZE {
            process_new_batch(&mut new_batch, &mut pending, &mut report, &mut on_progress)?;
            if report.cancelled || cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }
        }
    }

    if !new_batch.is_empty() && !report.cancelled && !cancel.load(Ordering::Relaxed) {
        process_new_batch(&mut new_batch, &mut pending, &mut report, &mut on_progress)?;
    }

    // 取消时也把已经读好的这一批写进去：report 里的 imported 必须和库里一致
    flush_pending(
        conn,
        &thumbnails_dir,
        options.generate_thumbnails,
        &mut pending,
        &mut report,
    );

    report.cancelled |= cancel.load(Ordering::Relaxed);
    if !report.cancelled {
        on_progress(ScanProgress { current: total, total, imported: report.imported,
            message: "核对本地文件…".into() });
        super::missing::review(conn, options, &files, cancel, &mut report)?;
    }
    Ok(report)
}

fn emit<F>(on_progress: &mut F, index: usize, total: usize, report: &ScanReport, message: &str)
where
    F: FnMut(ScanProgress),
{
    on_progress(ScanProgress {
        current: index + 1,
        total,
        imported: report.imported,
        message: message.to_string(),
    });
}

/// 基准用：把私有的文件名解析逻辑暴露给 `db::bench`（只在 `cargo test` 下编译）。
#[cfg(test)]
pub(crate) fn parse_for_bench(path: &Path) -> Option<(i64, i64)> {
    parse_pixiv_id(path)
}

/// 基准用：本地图片负数 ID 的派生函数。
#[cfg(test)]
pub(crate) fn local_id_for_bench(hash: &str) -> i64 {
    local_pixiv_id(hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::schema;

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(schema::SCHEMA_SQL).unwrap();
        // 生产库由 init / ensure_ready 建这个唯一索引，内存库也要补上，
        // 否则「同作品同页」的判重根本不会被触发
        schema::ensure_unique_indexes(&conn).unwrap();
        conn
    }

    /// 老库有历史重复行时建不出 `uidx_images_artwork_page`：扫描必须自己兜底。
    fn memory_db_without_unique_index() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(schema::SCHEMA_SQL).unwrap();
        conn
    }

    fn index_exists(conn: &Connection, name: &str) -> bool {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name = ?1)",
            [name],
            |row| row.get(0),
        )
        .unwrap()
    }

    /// 每个测试用独立子目录，并且每次从空目录开始——
    /// 残留的缩略图或图片会让「导入数 / 缩略图数」这类计数对不上。
    fn fixture_dir(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("scan-fixture")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 写一张内容可复现的小 PNG：同 (width, height, seed) 得到完全相同的字节。
    fn write_png(path: &Path, width: u32, height: u32, seed: u8) {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([
                (x as u8).wrapping_mul(7).wrapping_add(seed),
                (y as u8).wrapping_mul(11).wrapping_add(seed),
                seed.wrapping_mul(3),
            ])
        });
        image.save(path).unwrap();
    }

    /// 按插入顺序取出 (artwork_id, page, sha256)，方便断言判重结果。
    fn image_rows(conn: &Connection) -> Vec<(i64, i64, String)> {
        conn.prepare("SELECT artwork_id, page, sha256 FROM images ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn parses_pixiv_ids_from_common_names() {
        let parse = |raw: &str| parse_pixiv_id(Path::new(raw));

        // 形态 1：文件名里带 ID 和页码
        assert_eq!(parse("12345678_p0.jpg"), Some((12345678, 0)));
        assert_eq!(parse("[标题] 12345678_p3.jpg"), Some((12345678, 3)));
        assert_eq!(parse("12345678_ugoira_p0.jpg"), Some((12345678, 0)));

        // 形态 2：页码前没有下划线，大小写不敏感
        assert_eq!(parse("12345678p0.jpg"), Some((12345678, 0)));
        assert_eq!(parse("12345678P2.JPG"), Some((12345678, 2)));

        // 形态 3：文件名里只有 ID（真实遇到过的命名），页码按 0
        assert_eq!(
            parse("[老鼠公爵(MouseKKK)] 112290978.png"),
            Some((112290978, 0))
        );
        assert_eq!(parse("12345678.jpg"), Some((12345678, 0)));

        // 形态 4：作品 ID 在父文件夹，文件名只是帧号/页码
        assert_eq!(
            parse("[作者名] 138838560/164.jpg"),
            Some((138838560, 164))
        );
        assert_eq!(parse("[作者名] 138838560/0.jpg"), Some((138838560, 0)));

        // 认不出来的必须拒绝——绝不能把 164.jpg 当成作品 164
        assert_eq!(parse("随机图片.png"), None);
        assert_eq!(parse("164.jpg"), None);
        assert_eq!(parse("1234_p0.jpg"), None, "不足 7 位的数字不是作品 ID");
    }

    #[test]
    fn long_number_requires_seven_digits() {
        assert_eq!(find_pixiv_number("123456"), None);
        assert_eq!(find_pixiv_number("1234567"), Some(1234567));
        assert_eq!(find_pixiv_number("1234567890"), Some(1234567890));
        assert_eq!(find_pixiv_number("12345678901"), None, "超过 10 位不是作品 ID");
        assert_eq!(find_pixiv_number("[作者] 138838560 合集"), Some(138838560));

        // 取最后一个合法数字，和旧项目 `findall(...)[-1]` 一致
        assert_eq!(find_last_pixiv_number("112290978_20230101"), Some(20230101));
        assert_eq!(find_last_pixiv_number("164"), None);
        assert_eq!(find_last_pixiv_number("123456"), None);
    }

    #[test]
    fn local_ids_are_stable_and_negative() {
        let hash = "a3f5c9d1e7b2468a".to_string() + &"0".repeat(48);
        let first = local_pixiv_id(&hash);
        assert_eq!(first, local_pixiv_id(&hash), "同一内容必须派生出同一个 ID");
        assert!(first < 0, "本地 ID 用负数，和真实 Pixiv ID 分开");
        assert_ne!(first, local_pixiv_id(&("b".repeat(64))));
    }

    #[test]
    fn scan_prefers_webm_on_first_import_and_keeps_local_ids_stable() {
        let dir = fixture_dir("webm");
        let root = dir.join("root");
        std::fs::create_dir_all(&root).unwrap();
        for name in ["99887766.gif", "99887766.WEBM", "动画.webm"] {
            std::fs::write(root.join(name), name.as_bytes()).unwrap();
        }
        let conn = memory_db();
        let cancel = AtomicBool::new(false);
        let options = ScanOptions { root, recursive: true, generate_thumbnails: false };
        let run = || scan(&conn, &dir, &options, &cancel, |_| {}).unwrap();
        assert_eq!(run().imported, 2);
        assert_eq!(run().imported, 0);
        let paths: i64 = conn.query_row(
            "SELECT count(*) FROM images WHERE path LIKE '%.webm'", [], |row| row.get(0)
        ).unwrap();
        assert_eq!(paths, 2);
        let id: i64 = conn.query_row(
            "SELECT pixiv_id FROM artworks WHERE pixiv_id < 0", [], |row| row.get(0)
        ).unwrap();
        assert!(id < 0);
    }

    #[test]
    fn scans_png_and_skips_duplicates() {
        let dir = fixture_dir("scan");
        let root = dir.join("root");
        let data = dir.join("data");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        // 造两张内容不同的 PNG：一张正常命名，一张无 ID
        let first_image = image::RgbImage::from_fn(8, 6, |x, y| {
            image::Rgb([(x * 30) as u8, (y * 40) as u8, 128])
        });
        let first = root.join("99887766_p0.png");
        first_image.save(&first).unwrap();

        // 换个内容，避免和第一张图混淆（不同作品的同内容现在允许各自入库）
        let second_image = image::RgbImage::from_fn(6, 9, |x, y| {
            image::Rgb([(y * 20) as u8, (x * 50) as u8, 60])
        });
        let second = root.join("无ID图片.png");
        second_image.save(&second).unwrap();

        let conn = memory_db();
        let cancel = AtomicBool::new(false);
        let options = ScanOptions {
            root: root.clone(),
            recursive: true,
            generate_thumbnails: true,
        };

        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.scanned, 2);
        assert_eq!(report.imported, 2, "认不出 ID 的本地图片也要入库");
        assert_eq!(report.unsupported, 0);
        assert_eq!(report.duplicates, 0);
        assert_eq!(report.thumbnails, 2);

        // 无 ID 的那张应当以负数本地 ID 入库，标题取文件名
        let local_id: i64 = conn
            .query_row(
                "SELECT pixiv_id FROM artworks WHERE pixiv_id < 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(local_id < 0);
        let local_title: String = conn
            .query_row(
                "SELECT title FROM artworks WHERE pixiv_id = ?1",
                [local_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(local_title, "无ID图片");
        assert!(
            data.join("thumbnails")
                .join(format!("local-{}.jpg", -local_id))
                .is_file(),
            "本地图片的缩略图应落在 local-<id>.jpg"
        );

        // 缩略图长边应为 400 以内
        let thumb = data.join("thumbnails").join("99887766.jpg");
        assert!(thumb.is_file(), "应生成缩略图");
        let (width, height) = thumbnails::probe_size(&thumb).unwrap();
        assert!(width.max(height) <= 400);

        // 再扫一次：两张都命中哈希去重
        let again = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(again.imported, 0);
        assert_eq!(again.duplicates, 2);
        assert_eq!(again.unsupported, 0);

        // 边界：同一路径下的文件被换成别的内容也不会重算，仍按「已入库」跳过
        let stored_before: String = conn
            .query_row(
                "SELECT sha256 FROM images WHERE path = ?1",
                [first.to_string_lossy().to_string()],
                |row| row.get(0),
            )
            .unwrap();
        write_png(&first, 10, 10, 7);
        let after_edit = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(after_edit.imported, 0);
        assert_eq!(after_edit.duplicates, 2);
        let stored_after: String = conn
            .query_row(
                "SELECT sha256 FROM images WHERE path = ?1",
                [first.to_string_lossy().to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored_before, stored_after, "同路径走快路径，不重算哈希");

        // 取消：一开始就置位，应该什么都不导入
        let fresh = memory_db();
        let cancelled = AtomicBool::new(true);
        let report = scan(&fresh, &data, &options, &cancelled, |_| {}).unwrap();
        assert!(report.cancelled);
        assert_eq!(report.imported, 0);
    }

    /// 两个作品共用同一张图时各自入库：判重键是 (作品, 页码)，不是内容。
    #[test]
    fn imports_same_content_under_different_artworks() {
        let dir = fixture_dir("cross-artwork");
        let root = dir.join("root");
        let data = dir.join("data");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let original = root.join("11111111_p0.png");
        write_png(&original, 12, 8, 5);
        std::fs::copy(&original, root.join("[作者B] 22222222_p0.png")).unwrap();

        let conn = memory_db();
        let cancel = AtomicBool::new(false);
        let options = ScanOptions {
            root: root.clone(),
            recursive: false,
            generate_thumbnails: true,
        };
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();

        assert_eq!(report.imported, 2, "同内容的两个作品都要入库");
        assert_eq!(report.duplicates, 0);
        assert_eq!(report.thumbnails, 2);

        let rows = image_rows(&conn);
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].0, rows[1].0, "两行分属不同作品");
        assert_eq!(rows[0].2, rows[1].2, "内容哈希相同，但不再跨作品判重");
        let artworks: i64 = conn
            .query_row("SELECT COUNT(*) FROM artworks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(artworks, 2);

        // 再扫一次：同路径命中快路径，不新增行
        let again = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(again.imported, 0);
        assert_eq!(again.duplicates, 2);
        assert_eq!(image_rows(&conn).len(), 2);
    }

    #[test]
    fn rescan_keeps_remote_page_count_until_missing_pages_are_repaired() {
        let dir = fixture_dir("remote-page-count");
        let options = ScanOptions {
            root: dir.clone(),
            recursive: false,
            generate_thumbnails: false,
        };
        let conn = memory_db();
        let cancel = AtomicBool::new(false);
        let add_page = |page: u8| {
            write_png(&dir.join(format!("55555555_p{page}.png")), 10, 10, page);
            let report = scan(&conn, &dir, &options, &cancel, |_| {}).unwrap();
            assert_eq!(report.imported, 1);
        };
        let check = |missing: bool| {
            let count: i64 = conn
                .query_row("SELECT page_count FROM artworks", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 5);
            let targets = crate::commands::subs::repair_targets(&conn).unwrap();
            assert_eq!(targets, if missing { vec![55555555] } else { vec![] });
        };
        add_page(0);
        conn.execute("UPDATE artworks SET page_count = 5", []).unwrap();
        add_page(1);
        check(true);
        conn.execute("UPDATE artworks SET last_synced = datetime('now')", []).unwrap();
        add_page(2);
        add_page(3);
        add_page(5);
        check(true);
        add_page(4);
        check(false);
    }

    /// 同一作品同一页换个路径也不能多入库；不同页照常入库，封面仍是页码最小的那张。
    #[test]
    fn deduplicates_by_artwork_and_page_identity() {
        let dir = fixture_dir("same-page");
        let root = dir.join("root");
        let data = dir.join("data");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        write_png(&root.join("55555555_p0.png"), 10, 10, 1);
        write_png(&root.join("55555555_p1.png"), 10, 12, 2);

        let conn = memory_db();
        let cancel = AtomicBool::new(false);
        let options = ScanOptions {
            root: root.clone(),
            recursive: false,
            generate_thumbnails: true,
        };
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.imported, 2);
        assert_eq!(report.thumbnails, 1, "只有页码最小的那张做封面");

        // 同作品同页、不同路径、内容也不同：不能多插入一行
        write_png(&root.join("55555555_p0 副本.png"), 10, 10, 9);
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.imported, 0);
        assert_eq!(report.duplicates, 3, "两张已知路径 + 一张同作品同页");
        assert_eq!(image_rows(&conn).len(), 2);

        let page_count: i64 = conn
            .query_row(
                "SELECT page_count FROM artworks WHERE pixiv_id = 55555555",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(page_count, 2);

        let thumb = data.join("thumbnails").join("55555555.jpg");
        assert_eq!(
            thumbnails::probe_size(&thumb).unwrap(),
            (10, 10),
            "封面仍是第 1 页"
        );
    }

    /// 认不出 ID 的本地图仍然按内容判重：同内容只有一页，不同内容各自成作品。
    #[test]
    fn local_images_keep_content_derived_identity() {
        let dir = fixture_dir("local-identity");
        let root = dir.join("root");
        let data = dir.join("data");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        write_png(&root.join("本地图一.png"), 9, 7, 1);
        std::fs::copy(root.join("本地图一.png"), root.join("本地图二.png")).unwrap();

        let conn = memory_db();
        let cancel = AtomicBool::new(false);
        let options = ScanOptions {
            root: root.clone(),
            recursive: false,
            generate_thumbnails: true,
        };
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.imported, 1, "同内容的本地图只入库一次");
        assert_eq!(report.duplicates, 1);
        let local_id: i64 = conn
            .query_row("SELECT pixiv_id FROM artworks", [], |row| row.get(0))
            .unwrap();
        assert!(local_id < 0, "认不出 ID 的本地图用内容派生的负数 ID");

        // 内容不同的本地图各自成作品
        write_png(&root.join("本地图三.png"), 9, 7, 4);
        let _ = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        let locals: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM artworks WHERE pixiv_id < 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(locals, 2);
        assert_eq!(image_rows(&conn).len(), 2);
    }

    /// 封面跟着页码最小的一页走：先扫到后面的页，之后补上首页要重画封面。
    #[test]
    fn cover_follows_lowest_page() {
        let dir = fixture_dir("cover");
        let root = dir.join("root");
        let data = dir.join("data");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let conn = memory_db();
        let cancel = AtomicBool::new(false);
        let options = ScanOptions {
            root: root.clone(),
            recursive: false,
            generate_thumbnails: true,
        };
        let thumbnails_dir = data.join("thumbnails");

        // 先只有第 2 页：它暂时当封面
        write_png(&root.join("33333333_p1.png"), 10, 30, 1);
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.imported, 1);
        assert_eq!(report.thumbnails, 1);
        let thumb = thumbnails_dir.join("33333333.jpg");
        assert_eq!(thumbnails::probe_size(&thumb).unwrap(), (10, 30));

        // 补上第 1 页：封面必须换成页码更小的那张
        write_png(&root.join("33333333_p0.png"), 30, 10, 2);
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.imported, 1);
        assert_eq!(report.thumbnails, 1, "旧封面来自后面的页，要重画");
        assert_eq!(thumbnails::probe_size(&thumb).unwrap(), (30, 10));

        // 反向：先有第 1 页，再补第 2 页，封面不能被后补的页覆盖
        write_png(&root.join("44444444_p0.png"), 40, 20, 3);
        let _ = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        write_png(&root.join("44444444_p1.png"), 20, 40, 4);
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.imported, 1);
        assert_eq!(report.thumbnails, 0, "后补的页不能覆盖封面");
        let thumb = thumbnails_dir.join("44444444.jpg");
        assert_eq!(thumbnails::probe_size(&thumb).unwrap(), (40, 20));
    }

    /// 取消发生在第二批之前：已提交的批次、统计和缩略图必须互相对得上。
    #[test]
    fn cancellation_keeps_committed_batches_consistent() {
        let dir = fixture_dir("cancel-batch");
        let root = dir.join("root");
        let data = dir.join("data");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let total = BATCH_SIZE + 3;
        for index in 0..total {
            write_png(
                &root.join(format!("{:08}.png", 40_000_000 + index)),
                4,
                4,
                index as u8,
            );
        }

        let conn = memory_db();
        let cancel = AtomicBool::new(false);
        let options = ScanOptions {
            root: root.clone(),
            recursive: false,
            generate_thumbnails: true,
        };

        // 第一批提交完、处理到第 BATCH_SIZE + 1 张时请求取消
        let report = scan(&conn, &data, &options, &cancel, |progress| {
            if progress.current == BATCH_SIZE + 1 {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();

        assert!(report.cancelled);
        assert_eq!(report.scanned, BATCH_SIZE + 1);
        assert_eq!(report.imported, BATCH_SIZE + 1);
        assert_eq!(report.thumbnails, BATCH_SIZE + 1);
        let committed: i64 = conn
            .query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            committed as usize, report.imported,
            "统计必须等于已提交的数据"
        );
        assert!(report.imported < total, "取消之后不能再继续扫完");
    }

    /// 新封面损坏时旧封面必须保留：替换失败只记错误，不能删掉有效封面。
    #[test]
    fn keeps_old_cover_when_new_page_cannot_be_rendered() {
        let dir = fixture_dir("cover-broken");
        let root = dir.join("root");
        let data = dir.join("data");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let conn = memory_db();
        let cancel = AtomicBool::new(false);
        let options = ScanOptions {
            root: root.clone(),
            recursive: false,
            generate_thumbnails: true,
        };
        let thumb = data.join("thumbnails").join("33333333.jpg");

        // 先只有第 2 页，它暂时是封面
        write_png(&root.join("33333333_p1.png"), 10, 30, 1);
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.thumbnails, 1);
        assert_eq!(thumbnails::probe_size(&thumb).unwrap(), (10, 30));

        // 补一张损坏的第 1 页：行能入库，但缩略图生成失败
        std::fs::write(root.join("33333333_p0.png"), b"not really a png").unwrap();
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.imported, 1, "内容可读的坏图仍然入库（与旧行为一致）");
        assert_eq!(report.errors, 1, "缩略图生成失败计入 errors");
        assert_eq!(report.thumbnails, 0);
        assert_eq!(
            thumbnails::probe_size(&thumb).unwrap(),
            (10, 30),
            "失败时旧封面必须原样保留"
        );

        // 重扫同一目录：坏页路径已入库，不会再次尝试覆盖封面，旧图继续有效
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.duplicates, 2);
        assert_eq!(report.thumbnails, 0);
        assert_eq!(thumbnails::probe_size(&thumb).unwrap(), (10, 30));
    }

    /// 建不出 (artwork_id, page) 唯一索引的老库，扫描也不能新增同页重复。
    #[test]
    fn avoids_duplicate_pages_without_unique_index() {
        let dir = fixture_dir("no-unique-index");
        let root = dir.join("root");
        let data = dir.join("data");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let conn = memory_db_without_unique_index();
        assert!(
            !index_exists(&conn, "uidx_images_artwork_page"),
            "这个库故意没有唯一索引"
        );

        write_png(&root.join("66666666_p0.png"), 10, 10, 1);
        let cancel = AtomicBool::new(false);
        let options = ScanOptions {
            root: root.clone(),
            recursive: false,
            generate_thumbnails: false,
        };
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.imported, 1);

        // 同作品同页换路径、换内容：没有唯一索引也必须被显式条件挡住
        write_png(&root.join("66666666 副本.png"), 12, 12, 5);
        let report = scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
        assert_eq!(report.imported, 0);
        assert_eq!(report.duplicates, 2);
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1, "无唯一索引时不能多出同页行");
    }

    #[test]
    fn rejects_missing_directory() {
        let conn = memory_db();
        let cancel = AtomicBool::new(false);
        let options = ScanOptions {
            root: PathBuf::from("Z:\\definitely-not-here"),
            recursive: false,
            generate_thumbnails: false,
        };
        let error = scan(&conn, &fixture_dir("missing"), &options, &cancel, |_| {}).unwrap_err();
        assert_eq!(error.code, "INVALID_INPUT");
    }

    #[test]
    fn thumbnails_helper_is_idempotent() {
        let dir = fixture_dir("thumb");
        let source = dir.join("thumb-source.png");
        let target = dir.join("thumb-out.jpg");
        let _ = std::fs::remove_file(&target);

        let image = image::RgbImage::from_fn(40, 20, |_, _| image::Rgb([200, 120, 60]));
        image.save(&source).unwrap();

        assert!(thumbnails::ensure_thumbnail(&source, &target).unwrap());
        // 第二次应该跳过
        assert!(!thumbnails::ensure_thumbnail(&source, &target).unwrap());

        let (width, height) = thumbnails::probe_size(&target).unwrap();
        assert_eq!(width.max(height), 40, "原图小于 400 时不放大");
    }
}