use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use super::scanner::{ScanOptions, ScanReport};
use super::thumbnails;
use crate::error::{AppError, AppResult};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct MissingFile {
    id: i64,
    artwork_id: i64,
    page: i64,
    path: String,
    total: usize,
}

fn in_scope(path: &Path, options: &ScanOptions) -> bool {
    crate::core::storage::is_physical_path_in_scope(path, &options.root, options.recursive)
}

// 父目录无法读取时不能把整批记录视为已删除，例如移动磁盘离线或目录权限变化。
fn absent(path: &Path) -> std::io::Result<bool> {
    crate::core::storage::is_physical_absent(path)
}

pub(super) fn review(
    conn: &Connection,
    options: &ScanOptions,
    files: &[PathBuf],
    cancel: &AtomicBool,
    report: &mut ScanReport,
) -> AppResult<()> {
    let seen: HashSet<_> = files.iter().map(PathBuf::as_path).collect();
    let mut stmt = conn.prepare(
        "SELECT id, artwork_id, page, path, storage_type, archive_path, entry_path
           FROM images
          ORDER BY artwork_id, page",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            report.missing.clear();
            return Ok(());
        }
        let raw = row
            .get_ref(3)?
            .as_str()
            .map_err(|_| AppError::invalid("图片路径无效"))?;
        let storage_type: Option<String> = row.get(4)?;
        let archive_path: Option<String> = row.get(5)?;
        let entry_path: Option<String> = row.get(6)?;
        let location = crate::core::storage::ImageLocation::from_row(
            raw,
            storage_type.as_deref(),
            archive_path.as_deref(),
            entry_path.as_deref(),
        );
        let physical = location.physical_path();
        if seen.contains(physical) || !in_scope(physical, options) {
            continue;
        }
        match absent(physical) {
            Ok(true) => report.missing.push(MissingFile {
                id: row.get(0)?,
                artwork_id: row.get(1)?,
                page: row.get(2)?,
                path: raw.to_owned(),
                total: 0,
            }),
            Ok(false) => (),
            Err(_) => report.unverified += 1,
        }
    }
    let mut counts = HashMap::new();
    for item in &mut report.missing {
        let count = counts.entry(item.artwork_id).or_insert(0);
        if *count == 0 {
            *count = conn.query_row(
                "SELECT COUNT(*) FROM images WHERE artwork_id=?1",
                [item.artwork_id],
                |r| r.get::<_, usize>(0),
            )?;
        }
        item.total = *count;
    }
    Ok(())
}

// 只有作品、页码及内容都相符且原路径已失效时才重连，保留原记录与收藏关系。
pub(super) fn relink(
    conn: &Connection,
    options: &ScanOptions,
    pixiv_id: i64,
    page: i64,
    hash: &str,
    new_path: &str,
) -> AppResult<bool> {
    let old: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT i.id, a.id, i.path FROM artworks a JOIN images i ON i.artwork_id=a.id
         WHERE a.pixiv_id=?1 AND i.page=?2 AND i.sha256=?3 AND COALESCE(i.storage_type, 'file') = 'file'",
            params![pixiv_id, page, hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((id, artwork, path)) = old else {
        return Ok(false);
    };
    let path = Path::new(&path);
    if !in_scope(path, options) || !matches!(path.try_exists(), Ok(false)) {
        return Ok(false);
    }
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE images SET path=?1 WHERE id=?2 AND path=?3 AND sha256=?4 AND artwork_id=?5",
        params![new_path, id, path.to_string_lossy(), hash, artwork],
    )?;
    if changed == 1 {
        tx.execute(
            "UPDATE artworks SET local_path=?1 WHERE id=?2 AND local_path=?3",
            params![new_path, artwork, path.to_string_lossy()],
        )?;
    }
    tx.commit()?;
    Ok(changed == 1)
}

pub(super) fn cleanup(
    conn: &Connection,
    data_dir: &Path,
    options: &ScanOptions,
    entries: &[MissingFile],
    cancel: &AtomicBool,
) -> AppResult<()> {
    let stale = || AppError::invalid("文件或资料库已变化，未清理任何记录，请重新扫描");
    if entries.is_empty() || !options.root.is_dir() {
        return Err(stale());
    }
    let mut groups = HashMap::new();
    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::cancelled());
        }
        let stored: Option<(Option<String>, Option<String>, Option<String>)> = conn
            .query_row(
                "SELECT storage_type, archive_path, entry_path FROM images WHERE id=?1 AND artwork_id=?2",
                params![entry.id, entry.artwork_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((storage_type, archive_path, entry_path)) = stored else {
            return Err(stale());
        };
        let location = crate::core::storage::ImageLocation::from_row(
            &entry.path,
            storage_type.as_deref(),
            archive_path.as_deref(),
            entry_path.as_deref(),
        );
        let physical = location.physical_path();
        if !in_scope(physical, options) || !matches!(absent(physical), Ok(true)) {
            return Err(stale());
        }
        groups
            .entry(entry.artwork_id)
            .or_insert_with(Vec::new)
            .push(entry);
    }

    let mut covers = Vec::new();
    let tx = conn.unchecked_transaction()?;
    for (artwork, missing) in groups {
        let (pixiv_id, count, cover): (i64, usize, i64) = tx
            .query_row(
                "SELECT a.pixiv_id, (SELECT COUNT(*) FROM images WHERE artwork_id=a.id),
                (SELECT id FROM images WHERE artwork_id=a.id ORDER BY page LIMIT 1)
             FROM artworks a WHERE a.id=?1",
                [artwork],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or_else(stale)?;
        let lost_cover = missing.iter().any(|item| item.id == cover);
        for item in &missing {
            if cancel.load(Ordering::Relaxed) {
                return Err(AppError::cancelled());
            }
            if item.total != count
                || tx.execute(
                    "DELETE FROM images WHERE id=?1 AND artwork_id=?2 AND path=?3 AND page=?4",
                    params![item.id, artwork, item.path, item.page],
                )? != 1
            {
                return Err(stale());
            }
        }
        if missing.len() == count {
            tx.execute("DELETE FROM artwork_tags WHERE artwork_id=?1", [artwork])?;
            tx.execute(
                "DELETE FROM favorite_artworks WHERE artwork_id=?1",
                [artwork],
            )?;
            tx.execute("DELETE FROM artworks WHERE id=?1", [artwork])?;
        } else {
            // page_count 保留远端总页数，供缺页修复使用。
            let first: String = tx.query_row(
                "SELECT path FROM images WHERE artwork_id=?1 ORDER BY page LIMIT 1",
                [artwork],
                |r| r.get(0),
            )?;
            tx.execute(
                "UPDATE artworks SET local_path=?1 WHERE id=?2",
                params![first, artwork],
            )?;
            if lost_cover {
                covers.push((pixiv_id, first));
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(AppError::cancelled());
    }
    tx.commit()?;
    for (id, path) in covers {
        let target = data_dir
            .join("thumbnails")
            .join(thumbnails::thumbnail_name(id));
        let _ = thumbnails::replace_thumbnail(Path::new(&path), &target);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::scanner::scan;
    use super::*;

    fn fixture() -> (tempfile::TempDir, Connection, ScanOptions) {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::schema::SCHEMA_SQL).unwrap();
        let root = dir.path().join("gallery");
        std::fs::create_dir(&root).unwrap();
        (
            dir,
            conn,
            ScanOptions {
                root,
                recursive: true,
                generate_thumbnails: false,
            },
        )
    }

    fn run(conn: &Connection, options: &ScanOptions) -> ScanReport {
        scan(
            conn,
            options.root.parent().unwrap(),
            options,
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap()
    }

    fn write(options: &ScanOptions, name: &str, seed: u8) -> PathBuf {
        let path = options.root.join(name);
        image::RgbImage::from_pixel(3, 2, image::Rgb([seed, 9, 0]))
            .save(&path)
            .unwrap();
        path
    }

    fn count(conn: &Connection, table: &str) -> usize {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn review_then_clean_whole_and_partial_with_rollback() {
        let (dir, conn, options) = fixture();
        let first = write(&options, "11111111_p0.png", 1);
        let second = write(&options, "11111111_p1.png", 2);
        let local = write(&options, "local.png", 3);
        assert_eq!(run(&conn, &options).imported, 3);
        std::fs::remove_file(&first).unwrap();
        std::fs::remove_file(&local).unwrap();
        let review = run(&conn, &options);
        assert_eq!(review.missing.len(), 2);
        assert_eq!(count(&conn, "images"), 3);
        assert_eq!(
            cleanup(
                &conn,
                dir.path(),
                &options,
                &review.missing,
                &AtomicBool::new(true)
            )
            .unwrap_err()
            .code,
            "CANCELLED"
        );
        let mut stale = review.missing.clone();
        stale[1].page = 99;
        assert!(cleanup(&conn, dir.path(), &options, &stale, &AtomicBool::new(false)).is_err());
        assert_eq!(count(&conn, "images"), 3);
        write(&options, "local.png", 3);
        assert!(
            cleanup(
                &conn,
                dir.path(),
                &options,
                &review.missing,
                &AtomicBool::new(false)
            )
            .is_err()
        );
        assert_eq!(count(&conn, "images"), 3);
        std::fs::remove_file(&local).unwrap();
        cleanup(
            &conn,
            dir.path(),
            &options,
            &review.missing,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(second.is_file());
        assert_eq!(count(&conn, "images"), 1);
        assert_eq!(count(&conn, "artworks"), 1);
        let (page,total,path):(i64,i64,String)=conn.query_row(
            "SELECT i.page,a.page_count,a.local_path FROM images i JOIN artworks a ON a.id=i.artwork_id",[],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!((page, total), (1, 2));
        assert_eq!(PathBuf::from(path), second);
        assert!(run(&conn, &options).missing.is_empty());
    }

    #[test]
    fn zip_archived_pages_are_never_falsely_reported_missing() {
        let (_dir, conn, options) = fixture();
        let archive = options.root.join("sample_99999999.zip");
        std::fs::write(&archive, b"zip-bytes").unwrap();
        conn.execute(
            "INSERT INTO artworks (pixiv_id, title, storage_mode, local_path) VALUES (99999999, 'zip', 'zip', ?1)",
            [archive.to_string_lossy().to_string()],
        )
        .unwrap();
        let aid: i64 = conn
            .query_row("SELECT id FROM artworks WHERE pixiv_id = 99999999", [], |r| r.get(0))
            .unwrap();
        conn.execute(
            "INSERT INTO images (artwork_id, page, path, storage_type, archive_path, entry_path)
             VALUES (?1, 0, 'zip:99999999_p0.jpg', 'zip', ?2, '99999999_p0.jpg')",
            params![aid, archive.to_string_lossy().to_string()],
        )
        .unwrap();

        let report = run(&conn, &options);
        assert!(report.missing.is_empty(), "存在的 ZIP 归档不应被误报为丢失");

        // ZIP 文件本身被移走后才报告丢失
        std::fs::remove_file(&archive).unwrap();
        let report2 = run(&conn, &options);
        assert_eq!(report2.missing.len(), 1);
    }

    #[test]
    fn relink_only_identical_content_and_respect_scope() {
        let (dir, conn, mut options) = fixture();
        let original = write(&options, "12345678.png", 1);
        let sub = options.root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let hidden = write(&options, "sub/hidden.png", 2);
        run(&conn, &options);
        std::fs::remove_file(hidden).unwrap();
        std::fs::rename(original, options.root.join("12345678_p0.png")).unwrap();
        options.recursive = false;
        let report = run(&conn, &options);
        assert_eq!(report.relinked, 1);
        assert!(report.missing.is_empty());
        std::fs::remove_file(options.root.join("12345678_p0.png")).unwrap();
        let different = write(&options, "12345678.png", 9);
        let report = run(&conn, &options);
        assert_eq!(report.relinked, 0);
        assert_eq!(report.missing.len(), 1);
        options.recursive = true;
        std::fs::remove_dir(sub).unwrap();
        let report = run(&conn, &options);
        assert_eq!(report.unverified, 1);
        assert_eq!(report.missing.len(), 1);
        options.root = dir.path().join("other");
        std::fs::create_dir(&options.root).unwrap();
        assert!(run(&conn, &options).missing.is_empty());
        assert!(
            cleanup(
                &conn,
                dir.path(),
                &options,
                &report.missing,
                &AtomicBool::new(false)
            )
            .is_err()
        );
        assert!(different.exists());
    }

    #[test]
    fn cancelled_and_unavailable_scans_never_offer_cleanup() {
        let (dir, conn, options) = fixture();
        let path = write(&options, "missing.png", 3);
        run(&conn, &options);
        std::fs::remove_file(path).unwrap();
        let result = scan(&conn, dir.path(), &options, &AtomicBool::new(true), |_| {}).unwrap();
        assert!(result.cancelled && result.missing.is_empty());
        let report = run(&conn, &options);
        std::fs::remove_dir(&options.root).unwrap();
        assert!(
            cleanup(
                &conn,
                dir.path(),
                &options,
                &report.missing,
                &AtomicBool::new(false)
            )
            .is_err()
        );
        assert_eq!(count(&conn, "images"), 1);
    }
}
