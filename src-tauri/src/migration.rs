use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use crate::db;
use crate::error::{AppError, AppResult};
use crate::platform::paths::DB_FILE_NAME;

#[derive(Debug, Clone, Serialize)]
pub struct ImportReport {
    pub artworks: i64,
    pub images: i64,
    pub thumbs_copied: usize,
    pub backed_up_to: Option<String>,
}

pub(crate) fn stamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        .to_string()
}

pub(crate) struct BundleStaging {
    pub(crate) path: PathBuf,
    keep: bool,
}

impl BundleStaging {
    pub(crate) fn create(parent: &Path) -> AppResult<Self> {
        let nonce = getrandom::u64()
            .map_err(|error| AppError::internal(format!("无法生成数据包临时目录名：{error}")))?;
        let path = parent.join(format!(".pixowo-bundle-{nonce:016x}"));
        std::fs::create_dir(&path)?;
        Ok(Self { path, keep: false })
    }
}

impl Drop for BundleStaging {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn copy_database(source: &Connection, destination: &mut Connection) -> AppResult<()> {
    let backup = Backup::new(source, destination)?;
    let mut blocked_since = None;
    loop {
        match backup.step(256)? {
            StepResult::Done => return Ok(()),
            StepResult::More => blocked_since = None,
            _ => {
                let since = blocked_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_secs(5) {
                    return Err(AppError::new("DB_BUSY", "数据库正在写入，请稍后重试"));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

pub(crate) fn snapshot_database(source: &Connection, snapshot: &Path) -> AppResult<()> {
    let read = source.unchecked_transaction()?;
    // 打开读快照，避免其它连接继续提交时使分步备份反复从头开始。
    read.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
    copy_database(&read, &mut Connection::open(snapshot)?)?;
    read.rollback()?;
    Ok(())
}

pub(crate) const METADATA_DIRS: [&str; 2] = ["metadata", "raw"];

pub(crate) fn validate_database(conn: &Connection) -> AppResult<(i64, i64)> {
    let integrity: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if integrity != "ok" {
        return Err(AppError::invalid(format!(
            "导入的资料库未通过完整性检查：{integrity}"
        )));
    }
    database_counts(conn)
}

fn database_counts(conn: &Connection) -> AppResult<(i64, i64)> {
    let artworks = conn.query_row("SELECT COUNT(*) FROM artworks", [], |row| row.get(0))?;
    let images = conn.query_row("SELECT COUNT(*) FROM images", [], |row| row.get(0))?;
    Ok((artworks, images))
}

/// 先合并可回滚的资源，最后通过 SQLite 备份事务提交数据库。
pub(crate) fn install_staged(
    data: &Path,
    staging: &mut BundleStaging,
) -> AppResult<(usize, Option<String>)> {
    let staged_db = staging.path.join(DB_FILE_NAME);
    let dst_db = data.join(DB_FILE_NAME);
    let library = db::ExclusiveLibrary::acquire(&dst_db)?;
    let has_db = regular_file_exists(&dst_db)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        if regular_file_exists(&sidecar(&dst_db, suffix))? && !has_db {
            return Err(AppError::invalid(
                "资料库主文件缺失，但仍有日志文件，请先检查数据目录",
            ));
        }
    }
    let mut current = if has_db { Some(library.open()?) } else { None };
    let backed_up_to = if let Some(conn) = &current {
        let snapshot = staging.path.join("previous.sqlite");
        snapshot_database(conn, &snapshot)?;
        let tag = staging
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let tag = tag.trim_start_matches(".pixowo-bundle-");
        let backup = data.join(format!("library.db.bak-{}-{tag}", stamp()));
        std::fs::rename(snapshot, &backup)?;
        Some(backup.to_string_lossy().into_owned())
    } else {
        None
    };

    let mut changes = Vec::new();
    let installation = (|| {
        let thumbs_restored = install_assets(&staging.path, data, "thumbnails", &mut changes)?;
        for dir in METADATA_DIRS {
            install_assets(&staging.path, data, dir, &mut changes)?;
        }
        if let Some(destination) = &mut current {
            let source = Connection::open_with_flags(&staged_db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            // 旧包可能使用不同的页大小，SQLite 不允许在 WAL 模式下替换页大小。
            let journal: String =
                destination.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
            if journal != "delete" {
                return Err(AppError::new(
                    "DB_BUSY",
                    "暂时无法独占资料库，请稍后重试导入",
                ));
            }
            copy_database(&source, destination)?;
        } else {
            std::fs::rename(&staged_db, &dst_db)?;
        }
        Ok(thumbs_restored)
    })();
    let thumbs_restored = match installation {
        Ok(restored) => restored,
        Err(error) => {
            if let Err(rollback) = rollback_assets(changes) {
                staging.keep = true;
                return Err(AppError::internal(format!(
                    "导入失败（{error}），部分资源无法回滚（{rollback}）。恢复文件保存在 {}",
                    staging.path.display(),
                )));
            }
            return Err(error);
        }
    };

    Ok((thumbs_restored, backed_up_to))
}

enum AssetChange {
    CreatedDir(PathBuf),
    Installed(PathBuf),
    Saved { target: PathBuf, backup: PathBuf },
}

fn install_assets(
    staging: &Path,
    data: &Path,
    dir: &str,
    changes: &mut Vec<AssetChange>,
) -> AppResult<usize> {
    let source = staging.join(dir);
    if !source.try_exists()? {
        return Ok(0);
    }
    let mut installed = 0;
    for entry in walkdir::WalkDir::new(&source).sort_by_file_name() {
        let entry =
            entry.map_err(|error| AppError::internal(format!("读取数据包资源失败：{error}")))?;
        let relative = entry
            .path()
            .strip_prefix(staging)
            .map_err(|error| AppError::internal(error.to_string()))?;
        let target = data.join(relative);
        // WalkDir 先访问父目录。逐层检查，防止沿已有的目录链接写到资料库外。
        let is_dir = entry.file_type().is_dir();
        if !is_dir && !entry.file_type().is_file() {
            continue;
        }
        match target.symlink_metadata() {
            Ok(meta) if is_dir && meta.is_dir() => continue,
            Ok(meta) if !is_dir && meta.is_file() => {
                let backup = staging.join("rollback").join(relative);
                if let Some(parent) = backup.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::rename(&target, &backup)?;
                changes.push(AssetChange::Saved {
                    target: target.clone(),
                    backup,
                });
            }
            Ok(_) => {
                return Err(AppError::invalid(format!(
                    "数据包资源与现有路径冲突：{}",
                    target.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if is_dir {
                    std::fs::create_dir(&target)?;
                    changes.push(AssetChange::CreatedDir(target));
                    continue;
                }
            }
            Err(error) => return Err(error.into()),
        }
        std::fs::rename(entry.path(), &target)?;
        changes.push(AssetChange::Installed(target));
        installed += 1;
    }
    Ok(installed)
}

fn rollback_assets(changes: Vec<AssetChange>) -> std::io::Result<()> {
    let mut first_error = None;
    for change in changes.into_iter().rev() {
        let result = match change {
            AssetChange::CreatedDir(path) => std::fs::remove_dir(path),
            AssetChange::Installed(path) => std::fs::remove_file(path),
            AssetChange::Saved { target, backup } => std::fs::rename(backup, target),
        };
        if let Err(error) = result {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

fn regular_file_exists(path: &Path) -> AppResult<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(AppError::invalid(format!(
            "资料库文件路径冲突：{}",
            path.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

// 不继承源文件的只读属性，副本需要可迁移、可删除。
fn stage_file(source: &Path, target: &Path) -> AppResult<()> {
    let mut input = std::fs::File::open(source)?;
    let mut output = std::fs::File::create_new(target)?;
    std::io::copy(&mut input, &mut output)?;
    Ok(())
}

fn stage_assets(src: &Path, dst: &Path) -> AppResult<()> {
    if !src.try_exists()? {
        return Ok(());
    }
    if !src.symlink_metadata()?.is_dir() {
        return Err(AppError::invalid(format!(
            "旧项目资源目录无效：{}",
            src.display()
        )));
    }
    std::fs::create_dir(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            stage_assets(&entry.path(), &to)?;
        } else if kind.is_file() {
            stage_file(&entry.path(), &to)?;
        }
    }
    Ok(())
}

fn source_state(path: &Path) -> AppResult<Option<(u64, SystemTime)>> {
    if !regular_file_exists(path)? {
        return Ok(None);
    }
    let meta = path.metadata()?;
    Ok(Some((meta.len(), meta.modified()?)))
}

/// 仅读取旧库及其资源，所有迁移和写入均在目标目录内完成。
pub fn import_legacy(
    legacy_dir: &Path,
    data_dir: &Path,
    include_thumbs: bool,
    include_metadata: bool,
) -> AppResult<ImportReport> {
    let src_db = legacy_dir.join("archive.db");
    if !src_db.is_file() {
        return Err(AppError::not_found(format!(
            "该目录下没有 archive.db，请选择旧项目的根目录：{}",
            src_db.display()
        )));
    }

    std::fs::create_dir_all(data_dir)?;
    let legacy = legacy_dir.canonicalize()?;
    let data = data_dir.canonicalize()?;
    // 便携版可以放在旧项目根目录，目标通常正是旧项目下的 data/。
    // 仅拒绝源资源树包含临时目录，或安装过程中可能覆盖源文件的布局。
    if legacy.starts_with(&data)
        || data.starts_with(legacy.join("thumbnails"))
        || data.starts_with(legacy.join("metadata"))
    {
        return Err(AppError::invalid("旧项目资源和目标资料库目录不能重叠"));
    }
    let mut staging = BundleStaging::create(data_dir)?;
    let staged_db = staging.path.join(DB_FILE_NAME);
    // 只在副本上打开 SQLite。复制已提交的 WAL，让 SQLite 在临时目录重建 SHM。
    let wal = sidecar(&src_db, "-wal");
    let journal = sidecar(&src_db, "-journal");
    let state = || -> AppResult<_> {
        Ok((
            source_state(&src_db)?,
            source_state(&wal)?,
            source_state(&journal)?,
        ))
    };
    let before = state()?;
    stage_file(&src_db, &staged_db)?;
    if before.1.is_some() {
        stage_file(&wal, &sidecar(&staged_db, "-wal"))?;
    }
    if before.2.is_some() {
        stage_file(&journal, &sidecar(&staged_db, "-journal"))?;
    }
    if before != state()? {
        return Err(AppError::invalid(
            "旧库在复制时发生变化，请关闭旧版应用后重试",
        ));
    }
    let (artworks, images) = {
        // init 会补建缺失表，必须先验证旧库，避免把空文件或无关数据库当作空资料库。
        let library = db::ExclusiveLibrary::acquire(&staged_db)?;
        validate_database(&library.open()?)?;
        let conn = library.init()?;
        let counts = database_counts(&conn)?;
        let journal: String = conn.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
        if journal != "delete" {
            return Err(AppError::internal("无法将旧库日志合并到临时资料库"));
        }
        counts
    };
    if include_thumbs {
        stage_assets(
            &legacy_dir.join("thumbnails"),
            &staging.path.join("thumbnails"),
        )?;
    }
    if include_metadata {
        stage_assets(&legacy_dir.join("metadata"), &staging.path.join("metadata"))?;
    }
    let (thumbs_copied, backed_up_to) = install_staged(data_dir, &mut staging)?;

    Ok(ImportReport {
        artworks,
        images,
        thumbs_copied,
        backed_up_to,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::SystemTime;

    fn temp_dir(tag: &str) -> PathBuf {
        let unique = format!(
            "{}-{}-{:?}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        // 用 target/ 而不是系统 TEMP：本机受控环境里 TEMP 不可写。
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(unique);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 目录快照：相对路径 → (字节数, 修改时间)。用于证明导入没有碰过旧目录。
    fn snapshot(root: &Path) -> BTreeMap<String, (u64, SystemTime)> {
        let mut out = BTreeMap::new();
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, (u64, SystemTime)>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else if path.is_file() {
                    let meta = std::fs::metadata(&path).unwrap();
                    let rel = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .to_string();
                    out.insert(rel, (meta.len(), meta.modified().unwrap()));
                }
            }
        }
        walk(root, root, &mut out);
        out
    }

    /// 造一个"旧项目"目录：真实 schema 的 archive.db + 若干缩略图与元数据。
    fn build_fake_legacy(root: &Path) -> (i64, i64) {
        std::fs::create_dir_all(root.join("thumbnails")).unwrap();
        std::fs::create_dir_all(root.join("metadata")).unwrap();

        let conn = db::init(&root.join("archive.db")).unwrap();
        conn.execute(
            "INSERT INTO authors (pixiv_user_id, name) VALUES (100, '作者甲')",
            [],
        )
        .unwrap();
        let author_id = conn.last_insert_rowid();
        for pid in [1001i64, 1002] {
            conn.execute(
                "INSERT INTO artworks (pixiv_id, title, author_id, author_name, page_count)
                 VALUES (?1, ?2, ?3, '作者甲', 1)",
                rusqlite::params![pid, format!("作品{pid}"), author_id],
            )
            .unwrap();
            let artwork_id = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO images (artwork_id, page, path, sha256) VALUES (?1, 0, ?2, ?3)",
                rusqlite::params![
                    artwork_id,
                    format!(r"D:\pics\{pid}_p0.jpg"),
                    format!("sha{pid}")
                ],
            )
            .unwrap();
        }
        // 关闭连接，让 WAL 落盘
        drop(conn);

        std::fs::write(root.join("thumbnails").join("1001.jpg"), b"thumb-a").unwrap();
        std::fs::write(root.join("thumbnails").join("1002.jpg"), b"thumb-b").unwrap();
        std::fs::write(root.join("metadata").join("1001.json"), b"{}").unwrap();

        (2, 2)
    }

    #[test]
    fn imports_legacy_db_with_matching_row_counts() {
        let legacy = temp_dir("legacy-src");
        let data = temp_dir("legacy-dst");
        let (expect_artworks, expect_images) = build_fake_legacy(&legacy);

        let report = import_legacy(&legacy, &data, true, true).unwrap();

        assert_eq!(report.artworks, expect_artworks);
        assert_eq!(report.images, expect_images);
        assert_eq!(report.thumbs_copied, 2);
        assert!(report.backed_up_to.is_none());

        // 新库真的能查出行
        let conn = db::init(&data.join(DB_FILE_NAME)).unwrap();
        let title: String = conn
            .query_row(
                "SELECT title FROM artworks WHERE pixiv_id = 1001",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(title, "作品1001");

        // 派生数据也复制过来了
        assert!(data.join("thumbnails").join("1001.jpg").is_file());
        assert!(data.join("metadata").join("1001.json").is_file());
    }

    #[test]
    fn supports_portable_data_beside_the_legacy_executable() {
        let legacy = tempfile::tempdir().unwrap();
        build_fake_legacy(legacy.path());
        let data = legacy.path().join("data");
        let report = import_legacy(legacy.path(), &data, true, true).unwrap();
        assert_eq!((report.artworks, report.images), (2, 2));
        assert!(data.join("thumbnails/1001.jpg").is_file());
        assert!(legacy.path().join("archive.db").is_file());
        let nested = legacy.path().join("thumbnails/data");
        assert!(import_legacy(legacy.path(), &nested, true, true).is_err());
    }

    #[test]
    fn leaves_legacy_directory_untouched() {
        let legacy = temp_dir("legacy-readonly");
        let data = temp_dir("legacy-readonly-dst");
        build_fake_legacy(&legacy);

        let before = snapshot(&legacy);
        import_legacy(&legacy, &data, true, true).unwrap();
        let after = snapshot(&legacy);

        assert_eq!(
            before, after,
            "导入过程修改了旧目录：文件数量、大小或修改时间发生变化"
        );
    }

    #[test]
    fn backs_up_existing_library_before_overwrite() {
        let legacy = temp_dir("legacy-overwrite");
        let data = temp_dir("legacy-overwrite-dst");
        build_fake_legacy(&legacy);

        // 先放一个"现有库"进去
        {
            let conn = db::init(&data.join(DB_FILE_NAME)).unwrap();
            conn.execute(
                "INSERT INTO artworks (pixiv_id, title) VALUES (9, '旧数据')",
                [],
            )
            .unwrap();
        }

        let report = import_legacy(&legacy, &data, false, false).unwrap();

        let backup = report.backed_up_to.expect("已有库时应返回备份路径");
        assert!(Path::new(&backup).is_file(), "备份文件不存在：{backup}");

        // 备份里保留的是被覆盖前的数据
        let old = db::open(Path::new(&backup)).unwrap();
        let old_count: i64 = old
            .query_row(
                "SELECT COUNT(*) FROM artworks WHERE pixiv_id = 9",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old_count, 1);

        // 导入后是新库内容
        assert_eq!(report.artworks, 2);
    }

    fn existing_library(data: &Path) -> db::LibraryConnection {
        let conn = db::init(&data.join(DB_FILE_NAME)).unwrap();
        conn.execute("INSERT INTO artworks (pixiv_id) VALUES (9)", [])
            .unwrap();
        conn
    }

    #[test]
    fn rejects_corrupt_empty_and_unrelated_databases_before_installing() {
        let legacy = temp_dir("legacy-invalid");
        let data = temp_dir("legacy-invalid-dst");
        drop(existing_library(&data));
        std::fs::create_dir(legacy.join("thumbnails")).unwrap();
        std::fs::write(legacy.join("thumbnails/new.jpg"), b"new").unwrap();
        let before = snapshot(&data);
        let entries = std::fs::read_dir(&data).unwrap().count();
        let source = legacy.join("archive.db");
        for contents in [Some(b"not sqlite".as_slice()), Some(b""), None] {
            std::fs::write(&source, contents.unwrap_or_default()).unwrap();
            if contents.is_none() {
                Connection::open(&source)
                    .unwrap()
                    .execute_batch("CREATE TABLE other(id);")
                    .unwrap();
            }
            assert!(import_legacy(&legacy, &data, true, true).is_err());
            assert_eq!(snapshot(&data), before);
            assert!(!data.join("thumbnails").exists());
            assert_eq!(std::fs::read_dir(&data).unwrap().count(), entries);
        }
    }

    #[test]
    fn rolls_back_overwritten_and_new_assets_on_late_conflict() {
        let legacy = temp_dir("legacy-conflict");
        let data = temp_dir("legacy-conflict-dst");
        build_fake_legacy(&legacy);
        drop(existing_library(&data));
        std::fs::create_dir_all(legacy.join("thumbnails/nested")).unwrap();
        std::fs::write(legacy.join("thumbnails/nested/new.jpg"), b"new").unwrap();
        std::fs::write(legacy.join("metadata/9999.json"), b"conflict").unwrap();
        std::fs::create_dir(data.join("thumbnails")).unwrap();
        std::fs::create_dir_all(data.join("metadata/9999.json")).unwrap();
        std::fs::write(data.join("thumbnails/1001.jpg"), b"old thumb").unwrap();
        std::fs::write(data.join("metadata/1001.json"), b"old metadata").unwrap();
        let before = snapshot(&legacy);
        assert!(import_legacy(&legacy, &data, true, true).is_err());
        assert_eq!(snapshot(&legacy), before);
        assert_eq!(
            std::fs::read(data.join("thumbnails/1001.jpg")).unwrap(),
            b"old thumb"
        );
        assert_eq!(
            std::fs::read(data.join("metadata/1001.json")).unwrap(),
            b"old metadata"
        );
        assert!(!data.join("thumbnails/1002.jpg").exists());
        assert!(!data.join("thumbnails/nested").exists());
        assert!(data.join("metadata/9999.json").is_dir());
        let conn = db::open(&data.join(DB_FILE_NAME)).unwrap();
        assert_eq!(database_counts(&conn).unwrap(), (1, 0));
        assert_eq!(
            conn.query_row("SELECT pixiv_id FROM artworks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            9
        );
    }

    #[test]
    fn restores_assets_when_database_installation_fails() {
        let data = temp_dir("legacy-db-failure");
        drop(existing_library(&data));
        std::fs::create_dir(data.join("metadata")).unwrap();
        std::fs::write(data.join("metadata/1001.json"), b"old").unwrap();
        let mut staging = BundleStaging::create(&data).unwrap();
        std::fs::create_dir(staging.path.join("metadata")).unwrap();
        std::fs::write(staging.path.join("metadata/1001.json"), b"new").unwrap();
        std::fs::write(staging.path.join("metadata/1002.json"), b"new").unwrap();
        // 模拟校验通过后、安装资源期间临时库丢失。
        assert!(install_staged(&data, &mut staging).is_err());
        assert_eq!(
            std::fs::read(data.join("metadata/1001.json")).unwrap(),
            b"old"
        );
        assert!(!data.join("metadata/1002.json").exists());
        let conn = db::open(&data.join(DB_FILE_NAME)).unwrap();
        assert_eq!(database_counts(&conn).unwrap(), (1, 0));
    }

    #[test]
    fn refuses_busy_destination_then_imports_committed_wal_without_touching_source() {
        let legacy = temp_dir("legacy-wal");
        let data = temp_dir("legacy-wal-dst");
        build_fake_legacy(&legacy);
        let writer = db::open(&legacy.join("archive.db")).unwrap();
        writer
            .execute_batch(
                "PRAGMA wal_autocheckpoint=0; INSERT INTO artworks (pixiv_id) VALUES (77);",
            )
            .unwrap();
        assert!(legacy.join("archive.db-wal").is_file());
        let before = snapshot(&legacy);
        let busy = existing_library(&data);
        let err = import_legacy(&legacy, &data, true, true).unwrap_err();
        assert_eq!(err.code, "DB_BUSY");
        assert_eq!(database_counts(&busy).unwrap(), (1, 0));
        assert!(!data.join("thumbnails").exists());
        drop(busy);
        let report = import_legacy(&legacy, &data, false, false).unwrap();
        assert_eq!(snapshot(&legacy), before);
        assert_eq!(report.artworks, 3);
        assert!(!data.join("thumbnails").exists());
        assert!(!data.join("metadata").exists());
        assert_eq!(
            database_counts(&db::open(&data.join(DB_FILE_NAME)).unwrap()).unwrap(),
            (3, 2)
        );
        assert_eq!(
            database_counts(&Connection::open(report.backed_up_to.unwrap()).unwrap()).unwrap(),
            (1, 0)
        );
    }

    #[test]
    fn reports_missing_legacy_db() {
        let legacy = temp_dir("legacy-missing");
        let data = temp_dir("legacy-missing-dst");
        let err = import_legacy(&legacy, &data, false, false).unwrap_err();
        assert_eq!(err.code, "NOT_FOUND");
    }
}
