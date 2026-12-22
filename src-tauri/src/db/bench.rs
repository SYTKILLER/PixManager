//! 合成夹具基准：SQLite 查询与扫描入库的前后对比。
//!
//! 只在 `cargo test` 下编译，不进发布产物；夹具与产物全部落在
//! `src-tauri/target/test-tmp/perf-bench/`（构建目录，不碰用户图库）。
//!
//! 运行：
//!   node scripts/test-rust.mjs bench_ --ignored --nocapture --test-threads=1
//!
//! 设计约束：
//! - 夹具完全由下标算术生成，不用随机数，同一个库文件可以反复复用；
//! - 每个场景打印 `BENCH <场景>`：中位数 / 最小值 / 结果摘要（total + id 摘要），
//!   改前改后摘要必须逐字相同，用来证明对外语义没变；
//! - 跨进程跑两次会被机器负载漂移污染（同一份 SQL 能差 2~3 倍），所以
//!   「改前 vs 改后」的判断一律用同一进程内交替计时的 A/B（`AB` / `BA` 行）。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use rusqlite::types::Value;
use rusqlite::Connection;
use sha2::{Digest, Sha256};

use crate::commands::artworks;
use crate::commands::scanner::{self, ScanOptions};
use crate::db;
use crate::models::ListQuery;

/// 合成图库规模：4 万作品 / 约 10 万图片 / 300 标签 / 800 作者 / 8000 收藏关系。
const ARTWORKS: usize = 40_000;
const AUTHORS: usize = 800;
const TAGS: usize = 300;
const FAVORITES: usize = 8;

/// 扫描基准的文件数。
const SCAN_FILES: usize = 1200;

const TITLE_WORDS: [&str; 8] = [
    "猫",
    "风景",
    "少女",
    "オリジナル",
    "landscape",
    "portrait",
    "sky",
    "夜景",
];

fn bench_root() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("test-tmp")
        .join("perf-bench");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 每次调用都清空的临时目录（基准需要「干净库 / 干净缩略图目录」）。
fn fresh_dir(tag: &str) -> PathBuf {
    let dir = bench_root().join(tag);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn median(mut samples: Vec<Duration>) -> (Duration, Duration) {
    samples.sort();
    let mid = samples.len() / 2;
    (samples[mid], samples[0])
}

/// 卡片摘要：total + 每行的 id / pixiv_id / is_r18 / is_gif。
fn digest_page(page: &crate::models::Page<crate::models::ArtworkCard>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(page.total.to_le_bytes());
    for card in &page.items {
        hasher.update(card.id.to_le_bytes());
        hasher.update(card.pixiv_id.to_le_bytes());
        hasher.update([card.is_r18 as u8]);
        hasher.update([card.is_gif as u8]);
    }
    let digest = format!("{:x}", hasher.finalize());
    digest[..16].to_string()
}

/// 直接从 SQL 结果算同一套卡片摘要（列 0/1 是 id/pixiv_id，17/18 是 is_r18/is_gif）。
fn digest_cards_sql(conn: &Connection, sql: &str, params: &[Value]) -> String {
    let mut hasher = Sha256::new();
    let mut stmt = conn.prepare(sql).unwrap();
    let mut rows = stmt.query(rusqlite::params_from_iter(params.iter())).unwrap();
    while let Some(row) = rows.next().unwrap() {
        hasher.update(row.get::<_, i64>(0).unwrap().to_le_bytes());
        hasher.update(row.get::<_, i64>(1).unwrap().to_le_bytes());
        hasher.update([row.get::<_, i64>(17).unwrap() as u8]);
        hasher.update([row.get::<_, i64>(18).unwrap() as u8]);
    }
    format!("{:x}", hasher.finalize())[..12].to_string()
}

/// 整行摘要：逐列按类型喂进哈希，用来比较两条 SQL 的结果是否逐字相同。
fn digest_sql(conn: &Connection, sql: &str, params: &[Value]) -> String {
    let mut hasher = Sha256::new();
    let mut stmt = conn.prepare(sql).unwrap();
    let mut rows = stmt.query(rusqlite::params_from_iter(params.iter())).unwrap();
    while let Some(row) = rows.next().unwrap() {
        for index in 0..row.as_ref().column_count() {
            match row.get_ref(index).unwrap() {
                rusqlite::types::ValueRef::Null => hasher.update([0u8]),
                rusqlite::types::ValueRef::Integer(value) => hasher.update(value.to_le_bytes()),
                rusqlite::types::ValueRef::Real(value) => hasher.update(value.to_le_bytes()),
                rusqlite::types::ValueRef::Text(value) => hasher.update(value),
                rusqlite::types::ValueRef::Blob(value) => hasher.update(value),
            }
        }
    }
    format!("{:x}", hasher.finalize())[..12].to_string()
}

/// 计时一条 SQL：和线上一致，每次 prepare（不用 prepare_cached，
/// 否则 A/B 会单侧白送一次编译开销）。
fn time_sql(conn: &Connection, sql: &str, params: &[Value]) -> Duration {
    let started = Instant::now();
    let mut stmt = conn.prepare(sql).unwrap();
    let mut rows = stmt.query(rusqlite::params_from_iter(params.iter())).unwrap();
    let mut seen = 0usize;
    while rows.next().unwrap().is_some() {
        seen += 1;
    }
    std::hint::black_box(seen);
    started.elapsed()
}

// ---------------------------------------------------------------------------
// 合成图库
// ---------------------------------------------------------------------------

fn synth_db_path() -> PathBuf {
    bench_root().join("synth-library").join("library.db")
}

/// 建（或复用）合成图库，返回库路径。
///
/// 复用判据是「作品数对得上」：夹具是纯算术生成的，同一个文件就是同一份数据。
fn synth_library() -> PathBuf {
    synth_library_with_size(synth_db_path(), ARTWORKS)
}

fn synth_library_with_size(path: PathBuf, count_target: usize) -> PathBuf {
    if path.is_file() {
        if let Ok(conn) = db::open(&path) {
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM artworks WHERE pixiv_id > 0",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(-1);
            if count == count_target as i64 {
                return path;
            }
        }
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    build_synth_library(&path, count_target);
    path
}

fn build_synth_library(path: &Path, count: usize) {
    let started = Instant::now();
    let conn = db::init(path).unwrap();
    // 夹具是派生数据，丢了能重建：关掉 fsync 把建库时间压到秒级
    conn.execute_batch("PRAGMA synchronous=OFF;").unwrap();

    let tx = conn.unchecked_transaction().unwrap();
    let base = chrono::NaiveDate::from_ymd_opt(2019, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();

    {
        let mut stmt = tx
            .prepare("INSERT INTO authors (pixiv_user_id, name) VALUES (?1, ?2)")
            .unwrap();
        for a in 0..AUTHORS {
            stmt.execute(rusqlite::params![
                1_000_000 + a as i64,
                format!("画师{a:03}")
            ])
            .unwrap();
        }
    }
    {
        let mut stmt = tx
            .prepare("INSERT INTO tags (name, translated_name) VALUES (?1, ?2)")
            .unwrap();
        for t in 0..TAGS {
            let name = match t {
                0 => "R-18".to_string(),
                1 => "R-18G".to_string(),
                2 => "风景".to_string(),
                3 => "猫".to_string(),
                _ => format!("标签{t:03}"),
            };
            // 一部分标签带译名，覆盖「按译名搜索」的路径
            let translated = if t % 3 == 0 {
                Some(format!("translated {t:03}"))
            } else {
                None
            };
            stmt.execute(rusqlite::params![name, translated]).unwrap();
        }
    }
    {
        let mut stmt = tx.prepare("INSERT INTO favorites (name) VALUES (?1)").unwrap();
        for f in 0..FAVORITES {
            stmt.execute(rusqlite::params![format!("收藏夹{f}")]).unwrap();
        }
    }

    let tag_ids: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM tags ORDER BY id").unwrap();
        let rows = stmt.query_map([], |row| row.get::<_, i64>(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };

    let mut art_stmt = tx
        .prepare(
            "INSERT INTO artworks
             (pixiv_id, title, description, author_id, author_name, create_date,
              page_count, width, height, pixiv_status, first_seen, ai_type)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )
        .unwrap();
    let mut tag_stmt = tx
        .prepare("INSERT OR IGNORE INTO artwork_tags (artwork_id, tag_id) VALUES (?1, ?2)")
        .unwrap();
    let mut image_stmt = tx
        .prepare(
            "INSERT INTO images (artwork_id, page, path, width, height, sha256)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .unwrap();
    let mut fav_stmt = tx
        .prepare("INSERT OR IGNORE INTO favorite_artworks (favorite_id, artwork_id) VALUES (?1, ?2)")
        .unwrap();

    for i in 0..count {
        let pixiv_id = 10_000_000 + i as i64 * 3 + 1;
        let title = format!(
            "{} {} #{i}",
            TITLE_WORDS[i % TITLE_WORDS.len()],
            TITLE_WORDS[(i / 8) % TITLE_WORDS.len()]
        );
        let description = format!(
            "合成作品 {i}：{} イラスト タグ{}",
            TITLE_WORDS[(i / 3) % TITLE_WORDS.len()],
            i % 97
        );
        let page_count = 1 + (i % 4) as i64;
        let author_index = i % AUTHORS;
        let first_seen = (base + chrono::Duration::seconds(i as i64 * 37))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let create_date = (base + chrono::Duration::seconds(i as i64 * 97))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let status = if i % 101 == 0 { "deleted" } else { "active" };
        let ai_type = if i % 7 == 0 { 2 } else { 1 };

        art_stmt
            .execute(rusqlite::params![
                pixiv_id,
                title,
                description,
                1 + author_index as i64,
                format!("画师{author_index:03}"),
                create_date,
                page_count,
                1200,
                1600,
                status,
                first_seen,
                ai_type,
            ])
            .unwrap();
        let artwork_id = tx.last_insert_rowid();

        // 标签：R-18 / R-18G 各占一部分，外加两个通用标签保证基线有标签可筛
        if i % 8 == 0 {
            tag_stmt
                .execute(rusqlite::params![artwork_id, tag_ids[0]])
                .unwrap();
        }
        if i % 97 == 0 {
            tag_stmt
                .execute(rusqlite::params![artwork_id, tag_ids[1]])
                .unwrap();
        }
        if i % 3 == 0 {
            tag_stmt
                .execute(rusqlite::params![artwork_id, tag_ids[2]])
                .unwrap();
        }
        if i % 11 == 0 {
            tag_stmt
                .execute(rusqlite::params![artwork_id, tag_ids[3]])
                .unwrap();
        }
        tag_stmt
            .execute(rusqlite::params![
                artwork_id,
                tag_ids[4 + (i * 13) % (TAGS - 4)]
            ])
            .unwrap();
        tag_stmt
            .execute(rusqlite::params![
                artwork_id,
                tag_ids[4 + (i * 29) % (TAGS - 4)]
            ])
            .unwrap();

        for page in 0..page_count {
            // 5% 的作品第 1 页是 GIF，覆盖 is_gif / gif 筛选
            let extension = if i % 20 == 0 && page == 0 { "gif" } else { "jpg" };
            let path = format!(r"D:\synth\pix\{pixiv_id}_p{page}.{extension}");
            let hash = format!("{:064x}", (i as u64) * 131 + page as u64 * 7 + 1);
            image_stmt
                .execute(rusqlite::params![
                    artwork_id,
                    page,
                    path,
                    1200,
                    1600,
                    hash
                ])
                .unwrap();
        }

        if i % 5 == 0 {
            fav_stmt
                .execute(rusqlite::params![1 + (i % FAVORITES) as i64, artwork_id])
                .unwrap();
        }
    }

    // 本地图片：负数 ID，只出现在「本地作品」视图里
    for i in 0..200 {
        let pixiv_id = -(1_000_000 + i as i64);
        tx.execute(
            "INSERT INTO artworks (pixiv_id, title, page_count, local_path)
             VALUES (?1, ?2, 1, ?3)",
            rusqlite::params![
                pixiv_id,
                format!("本地图片 {i}"),
                format!(r"D:\synth\local\{i}.png")
            ],
        )
        .unwrap();
        let artwork_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO images (artwork_id, page, path) VALUES (?1, 0, ?2)",
            rusqlite::params![artwork_id, format!(r"D:\synth\local\{i}.png")],
        )
        .unwrap();
    }

    drop(art_stmt);
    drop(tag_stmt);
    drop(image_stmt);
    drop(fav_stmt);

    tx.commit().unwrap();
    drop(conn);
    eprintln!(
        "[bench] 合成图库建好：{} 作品，用时 {:?}",
        count,
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------
// 场景
// ---------------------------------------------------------------------------

fn scenarios() -> Vec<(&'static str, ListQuery)> {
    let q = |text: &str| ListQuery {
        q: Some(text.to_string()),
        ..Default::default()
    };
    vec![
        ("page1_default", ListQuery::default()),
        (
            "page1_id_desc",
            ListQuery {
                sort: Some("id".into()),
                ..Default::default()
            },
        ),
        (
            "page1_create_date",
            ListQuery {
                sort: Some("create_date".into()),
                ..Default::default()
            },
        ),
        ("search_cjk", q("猫")),
        ("search_japanese_substring", q("リジナル")),
        ("search_ascii", q("landscape")),
        (
            "search_cjk_r18hide",
            ListQuery {
                q: Some("猫".into()),
                r18: Some("hide".into()),
                ..Default::default()
            },
        ),
        ("search_missing_pixiv_id", q("10000015")),
        ("search_partial_pixiv_id", q("10001")),
        (
            "tag_filter",
            ListQuery {
                tag: Some("风景".into()),
                ..Default::default()
            },
        ),
        (
            "author_filter",
            ListQuery {
                author_id: Some(71),
                ..Default::default()
            },
        ),
        (
            "deep_page",
            ListQuery {
                page: Some(300),
                ..Default::default()
            },
        ),
        (
            "deep_page_search",
            ListQuery {
                page: Some(20),
                ..q("猫")
            },
        ),
        (
            "gif_only",
            ListQuery {
                gif: Some("only".into()),
                ..Default::default()
            },
        ),
        (
            "r18_only",
            ListQuery {
                r18: Some("only".into()),
                ..Default::default()
            },
        ),
        (
            "r18_gif_hide",
            ListQuery {
                r18: Some("hide".into()),
                gif: Some("hide".into()),
                ..Default::default()
            },
        ),
        (
            "random_p1",
            ListQuery {
                sort: Some("random".into()),
                seed: Some(20260101),
                ..Default::default()
            },
        ),
        (
            "random_p4",
            ListQuery {
                sort: Some("random".into()),
                seed: Some(20260101),
                page: Some(4),
                ..Default::default()
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// 当前实现的绝对耗时（单进程单次运行，仅供量级参考）
// ---------------------------------------------------------------------------

#[test]
#[ignore = "合成库入库刷新对照，手动运行"]
fn bench_import_refresh() {
    compare_refresh(&synth_library());
}

#[test]
#[ignore = "十万件合成图库，手动运行"]
fn bench_large_import_refresh() {
    let path = bench_root().join("synth-library-100k").join("library.db");
    compare_refresh(&synth_library_with_size(path, 100_000));
}

fn compare_refresh(path: &Path) {
    let conn = db::open(path).unwrap();
    for (label, depth, keyword) in [
        ("default", 1, None),
        ("default", 5, None),
        ("default", 15, None),
        ("default", 30, None),
        ("default", 50, None),
        ("default", 100, None),
        ("search", 15, Some("猫")),
    ] {
        let run = |batch: u32| {
            let start = Instant::now();
            let mut query = ListQuery {
                page_size: Some(60), q: keyword.map(String::from), ..Default::default()
            };
            let mut ids = Vec::new();
            let mut first = 1;
            loop {
                query.page = Some(first);
                let page = if batch == 1 {
                    artworks::list_page_with(&conn, &query).unwrap()
                } else {
                    artworks::refresh_pages_with(&conn, &query, batch.min(depth - first + 1)).unwrap()
                };
                ids.extend(page.items.iter().map(|card| card.id));
                if page.page >= depth.min(page.total_pages) {
                    return (start.elapsed(), (page.total, ids));
                }
                first = page.page + 1;
            }
        };
        let mut old = Vec::new();
        let mut new = Vec::new();
        for i in 0..6 {
            let (a, b) = if i % 2 == 0 { (run(1), run(30)) } else {
                let b = run(30);
                (run(1), b)
            };
            assert_eq!(a.1, b.1);
            old.push(a.0);
            new.push(b.0);
        }
        eprintln!("refresh {label} pages={depth} median_us {} -> {}",
            median(old).0.as_micros(), median(new).0.as_micros());
    }
}

#[test]
#[ignore = "性能基准，手动运行"]
fn bench_query_suite() {
    let path = synth_library();
    let conn = db::open(&path).unwrap();

    let counts: String = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM artworks) || '/' ||
                    (SELECT COUNT(*) FROM images) || '/' ||
                    (SELECT COUNT(*) FROM artwork_tags) || '/' ||
                    (SELECT COUNT(*) FROM favorite_artworks)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    eprintln!("[bench] 作品/图片/作品标签/收藏关系 = {counts}");

    for (label, query) in scenarios() {
        for _ in 0..2 {
            let _ = artworks::list_page_with(&conn, &query).unwrap();
        }
        let mut samples = Vec::with_capacity(15);
        let mut digest = String::new();
        let mut total = 0;
        let mut items = 0;
        for _ in 0..15 {
            let started = Instant::now();
            let page = artworks::list_page_with(&conn, &query).unwrap();
            samples.push(started.elapsed());
            digest = digest_page(&page);
            total = page.total;
            items = page.items.len();
        }
        let (mid, best) = median(samples);
        eprintln!(
            "BENCH query {label} median_us={} min_us={} total={total} items={items} digest={digest}",
            mid.as_micros(),
            best.as_micros()
        );
    }

    {
        for _ in 0..2 {
            let _ = artworks::stats_with(&conn).unwrap();
        }
        let mut samples = Vec::new();
        let mut digest = String::new();
        for _ in 0..15 {
            let started = Instant::now();
            let stats = artworks::stats_with(&conn).unwrap();
            samples.push(started.elapsed());
            let mut hasher = Sha256::new();
            for value in [
                stats.artworks,
                stats.images,
                stats.authors,
                stats.tags,
                stats.favorites,
                stats.deleted,
                stats.r18,
                stats.ai,
                stats.gif,
            ] {
                hasher.update(value.to_le_bytes());
            }
            digest = format!("{:x}", hasher.finalize())[..16].to_string();
        }
        let (mid, best) = median(samples);
        eprintln!(
            "BENCH query stats median_us={} min_us={} digest={digest}",
            mid.as_micros(),
            best.as_micros()
        );
    }

    {
        let deeper: i64 = conn
            .query_row(
                "SELECT id FROM artworks WHERE pixiv_id > 0 ORDER BY id DESC LIMIT 1 OFFSET 15000",
                [],
                |row| row.get(0),
            )
            .unwrap();
        for _ in 0..2 {
            let _ = artworks::get_artwork_with(&conn, deeper).unwrap();
        }
        let mut samples = Vec::new();
        for _ in 0..15 {
            let started = Instant::now();
            let detail = artworks::get_artwork_with(&conn, deeper).unwrap();
            samples.push(started.elapsed());
            std::hint::black_box(detail);
        }
        let (mid, best) = median(samples);
        eprintln!(
            "BENCH query detail median_us={} min_us={}",
            mid.as_micros(),
            best.as_micros()
        );
    }

    // 查询计划：两条语句各打一份，便于解释改动为什么有效
    for (label, query) in scenarios() {
        for line in artworks::explain_list_page(&conn, &query).unwrap() {
            eprintln!("PLAN {label} {line}");
        }
    }
}

// ---------------------------------------------------------------------------
// 扫描基准
// ---------------------------------------------------------------------------

fn scan_images_dir() -> PathBuf {
    let dir = bench_root().join("scan-images-v2");
    let marker = dir.join(format!("{SCAN_FILES}.done"));
    if marker.is_file() {
        return dir;
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    for i in 0..SCAN_FILES {
        // 一半带 Pixiv ID，一半认不出 ID（走内容哈希派生负数 ID 的路径）
        let name = if i % 2 == 0 {
            format!("{}-p0.png", 20_000_000 + i as i64 * 7)
        } else {
            format!("无ID图片 {i}.png")
        };
        // 每个文件的像素都必须唯一：否则旧实现（全局 sha256 判重）会把这些文件
        // 当成重复内容跳过，两个实现做的活不一样，耗时就没法比。
        let low = (i % 251) as u8;
        let high = (i / 251) as u8;
        let image = image::RgbImage::from_fn(13, 11, |x, y| {
            image::Rgb([
                (x as u8).wrapping_mul(7).wrapping_add(low),
                (y as u8).wrapping_mul(11).wrapping_add(high),
                low.wrapping_mul(3).wrapping_add(high).wrapping_add(x as u8),
            ])
        });
        image.save(dir.join(name)).unwrap();
    }
    std::fs::write(&marker, b"ok").unwrap();
    dir
}

/// 一次扫描（当前实现），返回 (首扫, 重扫) 耗时与两次的报告。
fn timed_scan_run(thumbs: bool) -> (Duration, Duration, scanner::ScanReport, scanner::ScanReport) {
    let root = scan_images_dir();
    let dir = fresh_dir(if thumbs {
        "scan-db-thumbs"
    } else {
        "scan-db-plain"
    });
    let db_path = dir.join("library.db");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let conn = db::init(&db_path).unwrap();
    let cancel = AtomicBool::new(false);
    let options = ScanOptions {
        root,
        recursive: true,
        generate_thumbnails: thumbs,
    };

    let started = Instant::now();
    let first = scanner::scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
    let first_elapsed = started.elapsed();

    let started = Instant::now();
    let again = scanner::scan(&conn, &data, &options, &cancel, |_| {}).unwrap();
    let rescan_elapsed = started.elapsed();

    (first_elapsed, rescan_elapsed, first, again)
}

/// 逐字复刻第二批（35b6cfb）的扫描循环，用于同进程对比。
///
/// 与当前实现的关键差别（`git diff 35b6cfb 557f891 -- src-tauri/src/commands/scanner.rs`）：
/// - 每张图 5~6 条语句各自自动提交，没有分批事务；
/// - 新路径还要再查一次全局 `images.sha256` 判重；
/// - 每张图都 `UPDATE artworks SET page_count`；
/// - `probe_size` + `metadata` 各读一次文件头。
///
/// 只复刻与耗时/写库相关的部分；统计口径与返回值不影响性能对比。
fn legacy_scan_35b6cfb(conn: &Connection, data_dir: &Path, options: &ScanOptions) -> (usize, usize) {
    use std::io::Read;

    let mut imported = 0usize;
    let mut duplicates = 0usize;
    let thumbnails_dir = data_dir.join("thumbnails");

    let walker = if options.recursive {
        walkdir::WalkDir::new(&options.root)
    } else {
        walkdir::WalkDir::new(&options.root).max_depth(1)
    };
    let files: Vec<PathBuf> = walker
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .filter(|entry| {
            entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ["jpg", "jpeg", "png", "gif", "webp"].contains(&ext.to_ascii_lowercase().as_str()))
                .unwrap_or(false)
        })
        .map(|entry| entry.into_path())
        .collect();

    for path in &files {
        let display_path = path.to_string_lossy().to_string();
        let known_path: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM images WHERE path = ?1)",
                [&display_path],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if known_path {
            duplicates += 1;
            continue;
        }

        let mut hasher = Sha256::new();
        {
            let mut file = std::fs::File::open(path).unwrap();
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let read = file.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
            }
        }
        let hash = format!("{:x}", hasher.finalize());

        let (pixiv_id, page) = match scanner::parse_for_bench(path) {
            Some(parsed) => parsed,
            None => (scanner::local_id_for_bench(&hash), 0),
        };

        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM images WHERE sha256 = ?1)",
                [&hash],
                |row| row.get(0),
            )
            .unwrap_or(false);
        if exists {
            duplicates += 1;
            continue;
        }

        let stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_string();
        let size = crate::commands::thumbnails::probe_size(path);
        let _metadata = std::fs::metadata(path).ok();

        conn.execute(
            "INSERT OR IGNORE INTO artworks (pixiv_id, title, page_count, width, height, local_path)
             VALUES (?1, ?2, 1, ?3, ?4, ?5)",
            rusqlite::params![
                pixiv_id,
                stem,
                size.map(|value| value.0),
                size.map(|value| value.1),
                display_path,
            ],
        )
        .unwrap();

        let artwork_id: i64 = conn
            .query_row("SELECT id FROM artworks WHERE pixiv_id = ?1", [pixiv_id], |row| {
                row.get(0)
            })
            .unwrap();

        let inserted_rows = conn
            .execute(
                "INSERT OR IGNORE INTO images (artwork_id, page, path, width, height, sha256)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    artwork_id,
                    page,
                    display_path,
                    size.map(|value| value.0),
                    size.map(|value| value.1),
                    hash,
                ],
            )
            .unwrap();
        if inserted_rows > 0 {
            imported += 1;
        }

        let _ = conn.execute(
            "UPDATE artworks SET page_count = (
                 SELECT COUNT(*) FROM images WHERE artwork_id = artworks.id
             ) WHERE id = ?1",
            [artwork_id],
        );

        if options.generate_thumbnails {
            let thumb_name = if pixiv_id < 0 {
                format!("local-{}.jpg", -pixiv_id)
            } else {
                format!("{pixiv_id}.jpg")
            };
            let target = thumbnails_dir.join(thumb_name);
            let has_earlier_page = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM images WHERE artwork_id = ?1 AND page < ?2)",
                    rusqlite::params![artwork_id, page],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap_or(false);
            if !has_earlier_page {
                let _ = crate::commands::thumbnails::ensure_thumbnail(path, &target);
            }
        }
    }

    (imported, duplicates)
}

fn timed_legacy_scan(thumbs: bool) -> (Duration, Duration, usize, usize) {
    let root = scan_images_dir();
    let dir = fresh_dir(if thumbs {
        "legacy-db-thumbs"
    } else {
        "legacy-db-plain"
    });
    let db_path = dir.join("library.db");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let conn = db::init(&db_path).unwrap();
    let options = ScanOptions {
        root,
        recursive: true,
        generate_thumbnails: thumbs,
    };

    let started = Instant::now();
    let (imported, _) = legacy_scan_35b6cfb(&conn, &data, &options);
    let first = started.elapsed();

    let started = Instant::now();
    let (_, duplicates) = legacy_scan_35b6cfb(&conn, &data, &options);
    let rescan = started.elapsed();

    (first, rescan, imported, duplicates)
}

#[test]
#[ignore = "性能基准，手动运行"]
fn bench_scan_suite() {
    let root = scan_images_dir();
    eprintln!("[bench] 扫描夹具目录：{}", root.display());

    for thumbs in [false, true] {
        let mut firsts = Vec::new();
        let mut rescans = Vec::new();
        let mut summary = String::new();
        for _ in 0..3 {
            let (first, rescan, report, again) = timed_scan_run(thumbs);
            firsts.push(first);
            rescans.push(rescan);
            summary = format!(
                "scanned={} imported={} duplicates={} thumbnails={} errors={} rescan_imported={} rescan_duplicates={}",
                report.scanned,
                report.imported,
                report.duplicates,
                report.thumbnails,
                report.errors,
                again.imported,
                again.duplicates
            );
        }
        let (first_mid, first_best) = median(firsts);
        let (rescan_mid, rescan_best) = median(rescans);
        eprintln!(
            "BENCH scan current thumbs={thumbs} first_ms={} first_min_ms={} rescan_ms={} rescan_min_ms={} {summary}",
            first_mid.as_millis(),
            first_best.as_millis(),
            rescan_mid.as_millis(),
            rescan_best.as_millis()
        );

        let mut legacy_firsts = Vec::new();
        let mut legacy_rescans = Vec::new();
        let mut legacy_summary = String::new();
        for _ in 0..3 {
            let (first, rescan, imported, duplicates) = timed_legacy_scan(thumbs);
            legacy_firsts.push(first);
            legacy_rescans.push(rescan);
            legacy_summary = format!("imported={imported} rescan_duplicates={duplicates}");
        }
        let (legacy_first_mid, legacy_first_best) = median(legacy_firsts);
        let (legacy_rescan_mid, legacy_rescan_best) = median(legacy_rescans);
        eprintln!(
            "BENCH scan legacy35b6cfb thumbs={thumbs} first_ms={} first_min_ms={} rescan_ms={} rescan_min_ms={} {legacy_summary}",
            legacy_first_mid.as_millis(),
            legacy_first_best.as_millis(),
            legacy_rescan_mid.as_millis(),
            legacy_rescan_best.as_millis()
        );
    }
}

// ---------------------------------------------------------------------------
// 逐项 A/B（同一进程交替计时）
// ---------------------------------------------------------------------------

/// 旧版卡片列（6 条相关标量子查询，逐字来自 557f891 的 `CARD_COLUMNS`）。
const OLD_CARD_COLUMNS: &str = "
  a.id, a.pixiv_id, a.title, a.author_name, a.author_id,
  COALESCE(a.page_count, 1) AS page_count, a.create_date, a.width, a.height,
  COALESCE(a.pixiv_status, 'active') AS pixiv_status, COALESCE(a.ai_type, 1) AS ai_type,
  EXISTS(SELECT 1 FROM favorite_artworks fa WHERE fa.artwork_id = a.id) AS is_favorited,
  (SELECT i.path FROM images i WHERE i.artwork_id = a.id ORDER BY i.page LIMIT 1) AS cover_path,
  (SELECT i.id   FROM images i WHERE i.artwork_id = a.id ORDER BY i.page LIMIT 1) AS cover_image_id,
  (SELECT i.width  FROM images i WHERE i.artwork_id = a.id ORDER BY i.page LIMIT 1) AS cover_width,
  (SELECT i.height FROM images i WHERE i.artwork_id = a.id ORDER BY i.page LIMIT 1) AS cover_height,
  COALESCE(
    (SELECT i.path FROM images i WHERE i.artwork_id = a.id ORDER BY i.page LIMIT 1),
    a.local_path
  ) AS source_path,
  EXISTS(SELECT 1 FROM artwork_tags at JOIN tags t ON t.id = at.tag_id
         WHERE at.artwork_id = a.id AND t.name IN ('R-18','R-18G')) AS is_r18,
  EXISTS(SELECT 1 FROM images i WHERE i.artwork_id = a.id AND lower(i.path) LIKE '%.gif') AS is_gif
";

/// JOIN 形态的卡片列（未合入的候选写法，仅用于 A/B 留证）。
const JOIN_CARD_COLUMNS: &str = "
  a.id, a.pixiv_id, a.title, a.author_name, a.author_id,
  COALESCE(a.page_count, 1) AS page_count, a.create_date, a.width, a.height,
  COALESCE(a.pixiv_status, 'active') AS pixiv_status, COALESCE(a.ai_type, 1) AS ai_type,
  EXISTS(SELECT 1 FROM favorite_artworks fa WHERE fa.artwork_id = a.id) AS is_favorited,
  cover.path AS cover_path,
  cover.id AS cover_image_id,
  cover.width AS cover_width,
  cover.height AS cover_height,
  COALESCE(cover.path, a.local_path) AS source_path,
  EXISTS(SELECT 1 FROM artwork_tags at JOIN tags t ON t.id = at.tag_id
         WHERE at.artwork_id = a.id AND t.name IN ('R-18','R-18G')) AS is_r18,
  EXISTS(SELECT 1 FROM images i WHERE i.artwork_id = a.id AND i.path LIKE '%.gif') AS is_gif
";

const JOIN_COVER: &str = "LEFT JOIN images cover ON cover.id = (
  SELECT i.id FROM images i WHERE i.artwork_id = a.id ORDER BY i.page LIMIT 1
)";

/// 改前（557f891）的侧栏统计：R18 与 GIF 两项各是一条逐行相关子查询。
const BEFORE_STATS: &str = "SELECT
       (SELECT COUNT(*) FROM artworks WHERE pixiv_id > 0 AND COALESCE(pixiv_status, 'active') <> 'deleted'),
       (SELECT COUNT(*) FROM images i JOIN artworks a ON a.id = i.artwork_id \
        WHERE a.pixiv_id > 0 AND COALESCE(a.pixiv_status, 'active') <> 'deleted'),
       (SELECT COUNT(*) FROM authors au WHERE EXISTS (
            SELECT 1 FROM artworks a WHERE a.author_id = au.id AND COALESCE(a.pixiv_status, 'active') <> 'deleted')),
       (SELECT COUNT(*) FROM tags t WHERE EXISTS (
            SELECT 1 FROM artwork_tags at
            JOIN artworks w ON w.id = at.artwork_id AND COALESCE(w.pixiv_status, 'active') <> 'deleted'
            WHERE at.tag_id = t.id)),
       (SELECT COUNT(*) FROM favorites),
       (SELECT COUNT(*) FROM artworks \
        WHERE COALESCE(pixiv_status,'active') = 'deleted' AND pixiv_id > 0),
       (SELECT COUNT(*) FROM artworks a WHERE EXISTS (
            SELECT 1 FROM artwork_tags at JOIN tags t ON t.id = at.tag_id
            WHERE at.artwork_id = a.id AND t.name IN ('R-18','R-18G'))
          AND a.pixiv_id > 0 AND COALESCE(a.pixiv_status, 'active') <> 'deleted'),
       (SELECT COUNT(*) FROM artworks \
        WHERE COALESCE(ai_type,1) = 2 AND pixiv_id > 0 AND COALESCE(pixiv_status, 'active') <> 'deleted'),
       (SELECT COUNT(*) FROM artworks a WHERE EXISTS (
            SELECT 1 FROM images i WHERE i.artwork_id = a.id AND lower(i.path) LIKE '%.gif')
          AND a.pixiv_id > 0 AND COALESCE(a.pixiv_status, 'active') <> 'deleted')";

/// 按 `artworks::map_card` 的取列量读一遍卡片行（19 个字段、含两个可选字符串），
/// 让「改前」侧也付同样的读列成本，A/B 才只差 SQL。
fn read_cards_like_card_mapping(conn: &Connection, sql: &str, params: &[Value]) -> Vec<(i64, i64, i64, i64)> {
    let mut out = Vec::new();
    let mut stmt = conn.prepare(sql).unwrap();
    let mut rows = stmt.query(rusqlite::params_from_iter(params.iter())).unwrap();
    while let Some(row) = rows.next().unwrap() {
        let id: i64 = row.get(0).unwrap();
        let pixiv_id: i64 = row.get(1).unwrap();
        let title: Option<String> = row.get(2).unwrap();
        let author_name: Option<String> = row.get(3).unwrap();
        let author_id: Option<i64> = row.get(4).unwrap();
        let page_count: i64 = row.get(5).unwrap();
        let create_date: Option<String> = row.get(6).unwrap();
        let width: Option<i64> = row.get(7).unwrap();
        let height: Option<i64> = row.get(8).unwrap();
        let status: String = row.get(9).unwrap();
        let ai_type: i64 = row.get(10).unwrap();
        let favorited: i64 = row.get(11).unwrap();
        let cover_path: Option<String> = row.get(12).unwrap();
        let cover_id: Option<i64> = row.get(13).unwrap();
        let cover_width: Option<i64> = row.get(14).unwrap();
        let cover_height: Option<i64> = row.get(15).unwrap();
        let source_path: Option<String> = row.get(16).unwrap();
        let r18: i64 = row.get(17).unwrap();
        let gif: i64 = row.get(18).unwrap();
        out.push((id, pixiv_id, r18, gif));
        std::hint::black_box((
            title,
            author_name,
            author_id,
            page_count,
            create_date,
            width,
            height,
            status,
            ai_type,
            favorited,
            cover_path,
            cover_id,
            cover_width,
            cover_height,
            source_path,
        ));
    }
    out
}

fn bench_ab(conn: &Connection, label: &str, old: (&str, Vec<Value>), new: (&str, Vec<Value>)) {
    for _ in 0..2 {
        let _ = time_sql(conn, old.0, &old.1);
        let _ = time_sql(conn, new.0, &new.1);
    }
    let mut old_samples = Vec::new();
    let mut new_samples = Vec::new();
    for rep in 0..11 {
        if rep % 2 == 0 {
            old_samples.push(time_sql(conn, old.0, &old.1));
            new_samples.push(time_sql(conn, new.0, &new.1));
        } else {
            new_samples.push(time_sql(conn, new.0, &new.1));
            old_samples.push(time_sql(conn, old.0, &old.1));
        }
    }
    let old_digest = digest_sql(conn, old.0, &old.1);
    let new_digest = digest_sql(conn, new.0, &new.1);
    let (old_mid, old_best) = median(old_samples);
    let (new_mid, new_best) = median(new_samples);
    let verdict = if old_digest != new_digest {
        "结果不一致!"
    } else if new_mid.as_micros() * 100 < old_mid.as_micros() * 95 {
        "新写法更快"
    } else if new_mid.as_micros() > old_mid.as_micros() * 105 / 100 {
        "新写法更慢"
    } else {
        "基本持平"
    };
    eprintln!(
        "AB {label} old_us={} old_min_us={} new_us={} new_min_us={} digest={} {}",
        old_mid.as_micros(),
        old_best.as_micros(),
        new_mid.as_micros(),
        new_best.as_micros(),
        if old_digest == new_digest { "same" } else { "DIFF" },
        verdict
    );
}

#[test]
#[ignore = "性能基准，手动运行"]
fn bench_variants() {
    let path = synth_library();
    let conn = db::open(&path).unwrap();
    let none: Vec<Value> = Vec::new();

    // 1) 卡片列：6 条标量子查询 vs 一次 LEFT JOIN
    //    JOIN 形态最终没有合入：page1 快 38%，但随机排序 / 深页慢 4~6 倍
    //    （ON 子查询对每个候选行都要算一次，而结果列只对最终行算）
    let page_old = |tail: &str| format!("SELECT {OLD_CARD_COLUMNS} FROM artworks a WHERE a.pixiv_id > 0 {tail}");
    let page_join =
        |tail: &str| format!("SELECT {JOIN_CARD_COLUMNS} FROM artworks a {JOIN_COVER} WHERE a.pixiv_id > 0 {tail}");
    bench_ab(
        &conn,
        "card_page1",
        (&page_old("ORDER BY a.first_seen DESC LIMIT 60"), none.clone()),
        (&page_join("ORDER BY a.first_seen DESC LIMIT 60"), none.clone()),
    );
    bench_ab(
        &conn,
        "card_random",
        (
            &page_old("ORDER BY (a.id * 20260102 * 1103515245 + 12345) % 2147483647 LIMIT 60"),
            none.clone(),
        ),
        (
            &page_join("ORDER BY (a.id * 20260102 * 1103515245 + 12345) % 2147483647 LIMIT 60"),
            none.clone(),
        ),
    );
    bench_ab(
        &conn,
        "card_deep_offset",
        (
            &page_old("ORDER BY a.first_seen DESC LIMIT 60 OFFSET 17940"),
            none.clone(),
        ),
        (
            &page_join("ORDER BY a.first_seen DESC LIMIT 60 OFFSET 17940"),
            none.clone(),
        ),
    );

    // 2) GIF 判定：lower(path) vs path（同一相关 EXISTS 形态）
    bench_ab(
        &conn,
        "gif_lower_vs_plain",
        (
            "SELECT a.id, EXISTS(SELECT 1 FROM images i WHERE i.artwork_id = a.id AND lower(i.path) LIKE '%.gif')
             FROM artworks a WHERE a.pixiv_id > 0 LIMIT 60",
            none.clone(),
        ),
        (
            "SELECT a.id, EXISTS(SELECT 1 FROM images i WHERE i.artwork_id = a.id AND i.path LIKE '%.gif')
             FROM artworks a WHERE a.pixiv_id > 0 LIMIT 60",
            none.clone(),
        ),
    );

    // 3) 筛选条件：相关 EXISTS vs 非相关 IN 子查询
    let count_of = |clause: &str| format!("SELECT COUNT(*) FROM artworks a WHERE a.pixiv_id > 0 AND {clause}");
    let page_of = |clause: &str| {
        format!("SELECT a.id FROM artworks a WHERE a.pixiv_id > 0 AND {clause} ORDER BY a.first_seen DESC LIMIT 60")
    };
    let tag_old = "EXISTS (SELECT 1 FROM artwork_tags at JOIN tags t ON t.id = at.tag_id \
                   WHERE at.artwork_id = a.id AND t.name = ?)";
    let tag_new = "a.id IN (SELECT at.artwork_id FROM artwork_tags at JOIN tags t ON t.id = at.tag_id \
                   WHERE t.name = ?)";
    let tag_param = vec![Value::Text("风景".to_string())];
    bench_ab(
        &conn,
        "filter_tag_count",
        (&count_of(tag_old), tag_param.clone()),
        (&count_of(tag_new), tag_param.clone()),
    );
    bench_ab(
        &conn,
        "filter_tag_page",
        (&page_of(tag_old), tag_param.clone()),
        (&page_of(tag_new), tag_param.clone()),
    );

    let gif_old = "EXISTS (SELECT 1 FROM images i WHERE i.artwork_id = a.id AND lower(i.path) LIKE '%.gif')";
    let gif_new = "a.id IN (SELECT i.artwork_id FROM images i WHERE i.path LIKE '%.gif')";
    bench_ab(
        &conn,
        "filter_gif_count",
        (&count_of(gif_old), none.clone()),
        (&count_of(gif_new), none.clone()),
    );
    bench_ab(
        &conn,
        "filter_gif_page",
        (&page_of(gif_old), none.clone()),
        (&page_of(gif_new), none.clone()),
    );

    let r18_old = "EXISTS (SELECT 1 FROM artwork_tags at JOIN tags t ON t.id = at.tag_id \
                    WHERE at.artwork_id = a.id AND t.name IN ('R-18','R-18G'))";
    let r18_new = "a.id IN (SELECT at.artwork_id FROM artwork_tags at JOIN tags t ON t.id = at.tag_id \
                    WHERE t.name IN ('R-18','R-18G'))";
    bench_ab(
        &conn,
        "filter_r18_count",
        (&count_of(r18_old), none.clone()),
        (&count_of(r18_new), none.clone()),
    );

    // 4) 关键词：标签段相关 EXISTS vs 非相关 IN
    let kw_old = "(a.title LIKE ?1 ESCAPE '\\' OR a.description LIKE ?1 ESCAPE '\\' \
                   OR a.author_name LIKE ?1 ESCAPE '\\' OR CAST(a.pixiv_id AS TEXT) LIKE ?1 ESCAPE '\\' \
                   OR EXISTS (SELECT 1 FROM artwork_tags at JOIN tags t ON t.id = at.tag_id \
                              WHERE at.artwork_id = a.id \
                                AND (t.name LIKE ?1 ESCAPE '\\' OR t.translated_name LIKE ?1 ESCAPE '\\')))";
    let kw_new = "(a.title LIKE ?1 ESCAPE '\\' OR a.description LIKE ?1 ESCAPE '\\' \
                   OR a.author_name LIKE ?1 ESCAPE '\\' OR CAST(a.pixiv_id AS TEXT) LIKE ?1 ESCAPE '\\' \
                   OR a.id IN (SELECT at.artwork_id FROM artwork_tags at JOIN tags t ON t.id = at.tag_id \
                               WHERE t.name LIKE ?1 ESCAPE '\\' OR t.translated_name LIKE ?1 ESCAPE '\\'))";
    let kw_param = vec![Value::Text("%猫%".to_string())];
    bench_ab(
        &conn,
        "keyword_count",
        (&count_of(kw_old), kw_param.clone()),
        (&count_of(kw_new), kw_param.clone()),
    );
    // 零命中的关键词（按 Pixiv ID 搜一个不存在的号）：EXISTS 逐行短路，
    // 而 IN 形态要先把 10 万条标签关系全部物化一遍
    let kw_zero = vec![Value::Text("%10000015%".to_string())];
    bench_ab(
        &conn,
        "keyword_count_zero_hits",
        (&count_of(kw_old), kw_zero.clone()),
        (&count_of(kw_new), kw_zero.clone()),
    );

    // 5) 统计：相关子查询 vs COUNT(DISTINCT)，逐项对比
    let stats_item = |label: &str, old: &str, new: &str| {
        bench_ab(&conn, label, (old, none.clone()), (new, none.clone()));
    };
    stats_item(
        "stats_authors",
        "SELECT COUNT(*) FROM authors au WHERE EXISTS (
             SELECT 1 FROM artworks a WHERE a.author_id = au.id AND COALESCE(a.pixiv_status, 'active') <> 'deleted')",
        "SELECT COUNT(DISTINCT a.author_id) FROM artworks a JOIN authors au ON au.id = a.author_id \
         WHERE COALESCE(a.pixiv_status, 'active') <> 'deleted'",
    );
    stats_item(
        "stats_tags",
        "SELECT COUNT(*) FROM tags t WHERE EXISTS (
             SELECT 1 FROM artwork_tags at
             JOIN artworks w ON w.id = at.artwork_id AND COALESCE(w.pixiv_status, 'active') <> 'deleted'
             WHERE at.tag_id = t.id)",
        "SELECT COUNT(DISTINCT at.tag_id) FROM artwork_tags at \
         JOIN tags t ON t.id = at.tag_id JOIN artworks w ON w.id = at.artwork_id \
         WHERE COALESCE(w.pixiv_status, 'active') <> 'deleted'",
    );
    stats_item(
        "stats_r18",
        "SELECT COUNT(*) FROM artworks a WHERE EXISTS (
             SELECT 1 FROM artwork_tags at JOIN tags t ON t.id = at.tag_id
             WHERE at.artwork_id = a.id AND t.name IN ('R-18','R-18G'))
           AND a.pixiv_id > 0 AND COALESCE(a.pixiv_status, 'active') <> 'deleted'",
        "SELECT COUNT(DISTINCT at.artwork_id) FROM artwork_tags at \
         JOIN tags t ON t.id = at.tag_id JOIN artworks a ON a.id = at.artwork_id \
         WHERE t.name IN ('R-18','R-18G') AND a.pixiv_id > 0 \
           AND COALESCE(a.pixiv_status, 'active') <> 'deleted'",
    );
    stats_item(
        "stats_gif",
        "SELECT COUNT(*) FROM artworks a WHERE EXISTS (
             SELECT 1 FROM images i WHERE i.artwork_id = a.id AND lower(i.path) LIKE '%.gif')
           AND a.pixiv_id > 0 AND COALESCE(a.pixiv_status, 'active') <> 'deleted'",
        "SELECT COUNT(DISTINCT i.artwork_id) FROM images i JOIN artworks a ON a.id = i.artwork_id \
         WHERE a.pixiv_id > 0 AND COALESCE(a.pixiv_status, 'active') <> 'deleted' \
           AND i.path LIKE '%.gif'",
    );
    stats_item(
        "stats_gif_plain_vs_lower",
        "SELECT COUNT(*) FROM artworks a WHERE EXISTS (
             SELECT 1 FROM images i WHERE i.artwork_id = a.id AND lower(i.path) LIKE '%.gif')
           AND a.pixiv_id > 0 AND COALESCE(a.pixiv_status, 'active') <> 'deleted'",
        "SELECT COUNT(*) FROM artworks a WHERE EXISTS (
             SELECT 1 FROM images i WHERE i.artwork_id = a.id AND i.path LIKE '%.gif')
           AND a.pixiv_id > 0 AND COALESCE(a.pixiv_status, 'active') <> 'deleted'",
    );
}

// ---------------------------------------------------------------------------
// 整场景 A/B：改前（557f891 写法）vs 改后（当前实现），同进程交替
// ---------------------------------------------------------------------------

#[test]
#[ignore = "性能基准，手动运行"]
fn bench_before_after() {
    let path = synth_library();
    let conn = db::open(&path).unwrap();

    // 「改前」= 557f891：计数与分页共用同一份相关 EXISTS 子句，
    // 封面用 6 条相关标量子查询，GIF 判定带 lower()。
    // 计时循环里两侧都现建 SQL / 现准备语句，避免把「字符串构建」只算到一侧
    let before_sql = |query: &ListQuery| -> ((String, Vec<Value>), (String, Vec<Value>)) {
        let filter = crate::db::query::build_filter(query);
        let where_sql = filter.where_sql.replace("i.path LIKE '%.gif'", "lower(i.path) LIKE '%.gif'");
        let count = (
            format!("SELECT COUNT(*) FROM artworks a WHERE {where_sql}"),
            filter.params.clone(),
        );
        let (page, page_size) = crate::db::query::page_of(query);
        let page_sql = format!(
            "SELECT {OLD_CARD_COLUMNS} FROM artworks a WHERE {where_sql} {} LIMIT ? OFFSET ?",
            crate::db::query::order_by(query)
        );
        let mut params = filter.params;
        params.push(Value::Integer(page_size as i64));
        params.push(Value::Integer((page as i64 - 1) * page_size as i64));
        (count, (page_sql, params))
    };

    for (label, query) in scenarios() {
        let (probe_count, probe_page) = before_sql(&query);

        for _ in 0..2 {
            let _ = time_sql(&conn, &probe_count.0, &probe_count.1);
            let _ = time_sql(&conn, &probe_page.0, &probe_page.1);
            let _ = artworks::list_page_with(&conn, &query).unwrap();
        }

        let mut before_samples = Vec::new();
        let mut after_samples = Vec::new();
        for rep in 0..11 {
            let mut run_before = |out: &mut Vec<Duration>| {
                let started = Instant::now();
                let (count, page) = before_sql(&query);
                let total: i64 = conn
                    .query_row(
                        &count.0,
                        rusqlite::params_from_iter(count.1.iter()),
                        |row| row.get(0),
                    )
                    .unwrap();
                let cards = read_cards_like_card_mapping(&conn, &page.0, &page.1);
                std::hint::black_box((total, cards));
                out.push(started.elapsed());
            };
            let mut run_after = |out: &mut Vec<Duration>| {
                let started = Instant::now();
                let page = artworks::list_page_with(&conn, &query).unwrap();
                std::hint::black_box(&page);
                out.push(started.elapsed());
            };
            if rep % 2 == 0 {
                run_before(&mut before_samples);
                run_after(&mut after_samples);
            } else {
                run_after(&mut after_samples);
                run_before(&mut before_samples);
            }
        }

        let before_total: i64 = conn.query_row(
            &probe_count.0,
            rusqlite::params_from_iter(&probe_count.1),
            |row| row.get(0),
        ).unwrap();
        let before_digest = digest_cards_sql(&conn, &probe_page.0, &probe_page.1);
        let after_page = artworks::list_page_with(&conn, &query).unwrap();
        assert_eq!(before_total, after_page.total, "{label}: count changed");
        let after_digest = {
            let mut hasher = Sha256::new();
            for card in &after_page.items {
                hasher.update(card.id.to_le_bytes());
                hasher.update(card.pixiv_id.to_le_bytes());
                hasher.update([card.is_r18 as u8]);
                hasher.update([card.is_gif as u8]);
            }
            format!("{:x}", hasher.finalize())[..12].to_string()
        };
        assert_eq!(before_digest, after_digest, "{label}: page results changed");
        let (before_mid, before_best) = median(before_samples);
        let (after_mid, after_best) = median(after_samples);
        eprintln!(
            "BA query {label} before_us={} before_min_us={} after_us={} after_min_us={} total={}",
            before_mid.as_micros(),
            before_best.as_micros(),
            after_mid.as_micros(),
            after_best.as_micros(),
            after_page.total,
        );
    }

    // 侧栏统计：改前整条 SQL vs 当前实现
    for _ in 0..2 {
        let _ = time_sql(&conn, BEFORE_STATS, &[]);
        let _ = artworks::stats_with(&conn).unwrap();
    }
    let mut before_samples = Vec::new();
    let mut after_samples = Vec::new();
    for rep in 0..11 {
        let mut run_before = |out: &mut Vec<Duration>| {
            let started = Instant::now();
            let values: Vec<i64> = conn
                .query_row(BEFORE_STATS, [], |row| {
                    Ok((0..9).map(|index| row.get::<_, i64>(index).unwrap()).collect())
                })
                .unwrap();
            std::hint::black_box(values);
            out.push(started.elapsed());
        };
        let mut run_after = |out: &mut Vec<Duration>| {
            let started = Instant::now();
            let stats = artworks::stats_with(&conn).unwrap();
            std::hint::black_box(stats);
            out.push(started.elapsed());
        };
        if rep % 2 == 0 {
            run_before(&mut before_samples);
            run_after(&mut after_samples);
        } else {
            run_after(&mut after_samples);
            run_before(&mut before_samples);
        }
    }
    let before_values: Vec<i64> = conn
        .query_row(BEFORE_STATS, [], |row| {
            Ok((0..9).map(|index| row.get::<_, i64>(index).unwrap()).collect())
        })
        .unwrap();
    let stats = artworks::stats_with(&conn).unwrap();
    let current_values = vec![
        stats.artworks,
        stats.images,
        stats.authors,
        stats.tags,
        stats.favorites,
        stats.deleted,
        stats.r18,
        stats.ai,
        stats.gif,
    ];
    assert_eq!(before_values, current_values, "sidebar statistics changed");
    let (before_mid, before_best) = median(before_samples);
    let (after_mid, after_best) = median(after_samples);
    eprintln!(
        "BA stats before_us={} before_min_us={} after_us={} after_min_us={} values={current_values:?}",
        before_mid.as_micros(),
        before_best.as_micros(),
        after_mid.as_micros(),
        after_best.as_micros(),
    );
}