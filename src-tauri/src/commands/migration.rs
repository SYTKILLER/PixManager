use rusqlite::Connection;
use serde::Serialize;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::db;
use crate::error::{AppError, AppResult};
use crate::migration::{
    BundleStaging, ImportReport, METADATA_DIRS, import_legacy as run_import, install_staged,
    snapshot_database, stamp, validate_database,
};
use crate::platform::paths;

// save_raw_metadata 只写 raw/<pixiv_id>.json，忽略写入中的 .json.tmp 和无关文件。
fn is_raw_detail(relative: &Path) -> bool {
    relative
        .to_str()
        .and_then(|name| name.strip_suffix(".json"))
        .is_some_and(|id| {
            id.bytes().all(|byte| byte.is_ascii_digit()) && id.parse::<i64>().is_ok_and(|n| n > 0)
        })
}

fn asset_entries(
    root: &Path,
    dir: &str,
) -> impl Iterator<Item = Result<walkdir::DirEntry, walkdir::Error>> {
    walkdir::WalkDir::new(root)
        .follow_root_links(false)
        .min_depth(1)
        .into_iter()
        .filter_entry(move |entry| {
            dir != "raw"
                || (entry.file_type().is_file() && is_raw_detail(Path::new(entry.file_name())))
        })
}

fn dir_size(data: &Path, dir: &str) -> u64 {
    asset_entries(&data.join(dir), dir)
        .flatten()
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| entry.metadata().ok())
        .map(|meta| meta.len())
        .sum()
}

#[derive(Debug, Clone, Serialize)]
pub struct DataSizes {
    pub db: u64,
    pub thumbnails: u64,
    pub metadata: u64,
}

/// 设置页「数据迁移」顶部显示的当前数据大小。
#[tauri::command]
pub fn data_sizes() -> AppResult<DataSizes> {
    Ok(data_sizes_at(&paths::data_dir()?))
}

fn data_sizes_at(data: &Path) -> DataSizes {
    let db = std::fs::metadata(data.join(paths::DB_FILE_NAME))
        .map(|meta| meta.len())
        .unwrap_or(0);
    DataSizes {
        db,
        thumbnails: dir_size(data, "thumbnails"),
        metadata: METADATA_DIRS.iter().map(|dir| dir_size(data, dir)).sum(),
    }
}

/// 把库 + 缩略图 + 元数据打包成 zip（旧项目「导出数据包」）。
#[tauri::command]
pub async fn export_data_bundle(dest_dir: String) -> AppResult<String> {
    let data = paths::data_dir()?;
    let dest = PathBuf::from(dest_dir.trim());
    if !dest.is_dir() {
        return Err(AppError::invalid("导出目录不存在"));
    }
    tauri::async_runtime::spawn_blocking(move || -> AppResult<String> {
        let staging = BundleStaging::create(&dest)?;
        let archive = staging.path.join("bundle.zip");
        let nonce = getrandom::u64()
            .map_err(|error| AppError::internal(format!("无法生成数据包文件名：{error}")))?;
        let zip_path = dest.join(format!("pixowo-{}-{nonce:016x}.zip", stamp()));
        write_bundle(&data, &archive)?;
        std::fs::rename(archive, &zip_path)?;
        Ok(zip_path.to_string_lossy().to_string())
    })
    .await
    .map_err(|error| AppError::internal(format!("导出任务异常退出：{error}")))?
}

fn write_bundle(data: &Path, zip_path: &Path) -> AppResult<()> {
    let db_path = data.join(paths::DB_FILE_NAME);
    if !db_path.is_file() {
        return Err(AppError::not_found(
            "还没有数据库，先导入旧数据或扫描一次图片目录",
        ));
    }

    // 在线备份读取 SQLite 的一致视图，包含已经提交但仍在 WAL 的写入。
    let source = db::open(&db_path)?;
    let snapshot = zip_path.with_extension("sqlite");
    snapshot_database(&source, &snapshot)?;

    let file = std::fs::File::create(zip_path)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    add_file(&mut zip, options, &snapshot, "library.db")?;
    for dir in std::iter::once("thumbnails").chain(METADATA_DIRS) {
        add_dir(&mut zip, options, &data.join(dir), dir)?;
    }

    let manifest = serde_json::json!({
        "version": 1,
        "created_at": stamp(),
        "app": "pixmanager-desktop",
    });
    zip.start_file("manifest.json", options)?;
    zip.write_all(manifest.to_string().as_bytes())?;
    zip.finish()?;
    Ok(())
}

fn add_file(
    zip: &mut zip::ZipWriter<std::fs::File>,
    options: zip::write::SimpleFileOptions,
    path: &Path,
    name: &str,
) -> AppResult<()> {
    zip.start_file(name, options)?;
    let mut file = std::fs::File::open(path)?;
    std::io::copy(&mut file, zip)?;
    Ok(())
}

fn add_dir(
    zip: &mut zip::ZipWriter<std::fs::File>,
    options: zip::write::SimpleFileOptions,
    root: &Path,
    prefix: &str,
) -> AppResult<usize> {
    if !root.is_dir() {
        return Ok(0);
    }
    let mut count = 0;
    for entry in asset_entries(root, prefix) {
        let entry =
            entry.map_err(|error| AppError::internal(format!("读取备份资源失败：{error}")))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(root)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        zip.start_file(format!("{prefix}/{rel}"), options)?;
        let mut file = std::fs::File::open(entry.path())?;
        std::io::copy(&mut file, zip)?;
        count += 1;
    }
    Ok(count)
}

#[derive(Debug, Clone, Serialize)]
pub struct RelinkReport {
    pub relinked: usize,
    pub missing: usize,
    pub ambiguous: usize,
}

/// 把库里失效的图片绝对路径按文件名重新关联到当前图片目录。
///
/// 同名多份时不动（宁可留缺失，也不猜错）。
#[tauri::command]
pub fn relink_images() -> AppResult<RelinkReport> {
    let source = relink_source()?;
    let mut conn = db::open(&paths::db_path()?)?;
    relink_with(&mut conn, &source)
}

fn relink_source() -> AppResult<PathBuf> {
    let source = crate::commands::settings::image_source_dir()?
        .map(PathBuf::from)
        .ok_or_else(|| AppError::invalid("还没有设置图片目录（设置 → 基础）"))?;
    if !source.is_dir() {
        return Err(AppError::invalid(format!(
            "图片目录不存在：{}",
            source.display()
        )));
    }
    Ok(source)
}

fn relink_with(conn: &mut Connection, source: &Path) -> AppResult<RelinkReport> {
    let mut index: std::collections::HashMap<String, Vec<PathBuf>> =
        std::collections::HashMap::new();
    for entry in walkdir::WalkDir::new(source)
        .into_iter()
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        index.entry(name).or_default().push(entry.into_path());
    }

    let tx = conn.transaction()?;
    let rows: Vec<(i64, String)> = {
        let mut stmt = tx.prepare("SELECT id, path FROM images")?;
        let mapped = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        mapped.collect::<Result<_, _>>()?
    };

    let mut relinked = 0usize;
    let mut missing = 0usize;
    let mut ambiguous = 0usize;

    for (id, path) in rows {
        if Path::new(&path).exists() {
            continue;
        }
        let name = Path::new(&path)
            .file_name()
            .map(|value| value.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match index.get(&name) {
            None => missing += 1,
            Some(matches) if matches.len() > 1 => ambiguous += 1,
            Some(matches) => {
                tx.execute(
                    "UPDATE images SET path = ?1 WHERE id = ?2",
                    rusqlite::params![matches[0].to_string_lossy().to_string(), id],
                )?;
                relinked += 1;
            }
        }
    }

    if relinked > 0 {
        tx.execute(
            "UPDATE artworks SET local_path = (
                 SELECT i.path FROM images i WHERE i.artwork_id = artworks.id
                 ORDER BY i.page LIMIT 1
             ) WHERE id IN (SELECT artwork_id FROM images)",
            [],
        )?;
    }
    tx.commit()?;

    Ok(RelinkReport {
        relinked,
        missing,
        ambiguous,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct BundleImportReport {
    pub artworks: i64,
    pub images: i64,
    pub thumbs_restored: usize,
    pub backed_up_to: Option<String>,
    pub relinked: Option<RelinkReport>,
}

/// 导入数据包：先解压到临时目录校验，再备份现有库、替换、合并缩略图/元数据。
#[tauri::command]
pub async fn import_data_bundle(zip_path: String, relink: bool) -> AppResult<BundleImportReport> {
    let data = paths::data_dir()?;
    let source = PathBuf::from(zip_path.trim());
    if !source.is_file() {
        return Err(AppError::not_found(format!(
            "数据包不存在：{}",
            source.display()
        )));
    }

    tauri::async_runtime::spawn_blocking(move || read_bundle(&data, &source, relink))
        .await
        .map_err(|error| AppError::internal(format!("导入任务异常退出：{error}")))?
}

fn unpack_bundle(zip_path: &Path, staging: &Path) -> AppResult<()> {
    let file = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| AppError::invalid(format!("不是有效的数据包：{error}")))?;

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if !entry.is_file() {
            continue;
        }
        let Some(relative) = entry.enclosed_name() else {
            continue;
        };
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            continue;
        }
        let is_asset = std::iter::once("thumbnails")
            .chain(METADATA_DIRS)
            .any(|dir| {
                relative.strip_prefix(dir).is_ok_and(|rest| {
                    !rest.as_os_str().is_empty() && (dir != "raw" || is_raw_detail(rest))
                })
            });
        if relative != Path::new(paths::DB_FILE_NAME) && !is_asset {
            continue;
        }
        let target = staging.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(target)?;
        std::io::copy(&mut entry, &mut out)?;
    }
    Ok(())
}

fn read_bundle(data: &Path, zip_path: &Path, relink: bool) -> AppResult<BundleImportReport> {
    std::fs::create_dir_all(data)?;
    let mut staging = BundleStaging::create(data)?;
    unpack_bundle(zip_path, &staging.path)?;

    let staged_db = staging.path.join(paths::DB_FILE_NAME);
    if !staged_db.is_file() {
        return Err(AppError::invalid("数据包里没有 library.db"));
    }
    let (artworks, images, relinked) = {
        let mut conn = Connection::open(&staged_db)?;
        let (artworks, images) = validate_database(&conn)?;
        let relinked = if relink {
            Some(relink_with(&mut conn, &relink_source()?)?)
        } else {
            None
        };
        (artworks, images, relinked)
    };

    let (thumbs_restored, backed_up_to) = install_staged(data, &mut staging)?;

    Ok(BundleImportReport {
        artworks,
        images,
        thumbs_restored,
        backed_up_to,
        relinked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> BundleStaging {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-tmp");
        std::fs::create_dir_all(&parent).unwrap();
        BundleStaging::create(&parent).unwrap()
    }

    fn library(path: &Path, pixiv_id: i64) -> db::LibraryConnection {
        let conn = db::init(&path.join(paths::DB_FILE_NAME)).unwrap();
        conn.execute("INSERT INTO artworks (pixiv_id) VALUES (?1)", [pixiv_id])
            .unwrap();
        conn
    }

    fn ids(conn: &Connection) -> Vec<i64> {
        conn.prepare("SELECT pixiv_id FROM artworks ORDER BY pixiv_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn export_includes_commits_still_in_wal() {
        let fixture = fixtures();
        let data = fixture.path.join("source");
        let writer = library(&data, 100);
        let reader = db::open(&data.join(paths::DB_FILE_NAME)).unwrap();
        let read = reader.unchecked_transaction().unwrap();
        assert_eq!(ids(&read), [100]);
        writer
            .execute("INSERT INTO artworks(pixiv_id) VALUES (200)", [])
            .unwrap();
        assert_eq!(ids(&read), [100]);

        let zip = fixture.path.join("export.zip");
        write_bundle(&data, &zip).unwrap();
        let unpacked = fixture.path.join("unpacked");
        unpack_bundle(&zip, &unpacked).unwrap();
        let restored = Connection::open(unpacked.join(paths::DB_FILE_NAME)).unwrap();
        assert_eq!(ids(&restored), [100, 200]);
        assert_eq!(
            restored
                .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
    }

    #[test]
    fn bundle_round_trips_raw_and_legacy_metadata_without_settings_or_partial_files() {
        let fixture = fixtures();
        let src = fixture.path.join("source");
        let dest = fixture.path.join("dest");
        drop(library(&src, 100));
        std::fs::create_dir_all(src.join("raw/nested")).unwrap();
        std::fs::create_dir(src.join("metadata")).unwrap();
        std::fs::create_dir(src.join("thumbnails")).unwrap();
        let raw = br#"{"pixiv_id":100}"#;
        let legacy = br#"{"legacy":true}"#;
        std::fs::write(src.join("raw/100.json"), raw).unwrap();
        std::fs::write(src.join("metadata/100.json"), legacy).unwrap();
        std::fs::write(src.join("thumbnails/100.jpg"), b"img").unwrap();
        for name in [
            "settings.json",
            "raw/settings.json",
            "raw/101.json.tmp",
            "raw/nested/102.json",
        ] {
            std::fs::write(src.join(name), b"unrelated").unwrap();
        }
        let sizes = data_sizes_at(&src);
        assert_eq!(sizes.metadata, (raw.len() + legacy.len()) as u64);
        assert_eq!(sizes.thumbnails, 3);

        let zip = fixture.path.join("export.zip");
        write_bundle(&src, &zip).unwrap();
        let archive = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
        let mut names: Vec<_> = archive.file_names().collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "library.db",
                "manifest.json",
                "metadata/100.json",
                "raw/100.json",
                "thumbnails/100.jpg",
            ]
        );
        std::fs::create_dir_all(dest.join("raw")).unwrap();
        std::fs::write(dest.join("raw/100.json"), b"old").unwrap();
        std::fs::write(dest.join("raw/200.json"), b"keep").unwrap();
        let report = read_bundle(&dest, &zip, false).unwrap();
        assert_eq!(report.thumbs_restored, 1);
        assert_eq!(std::fs::read(dest.join("raw/100.json")).unwrap(), raw);
        assert_eq!(std::fs::read(dest.join("raw/200.json")).unwrap(), b"keep");
        assert_eq!(
            std::fs::read(dest.join("metadata/100.json")).unwrap(),
            legacy
        );
    }

    #[test]
    fn legacy_bundle_without_raw_keeps_existing_details() {
        let fixture = fixtures();
        let src = fixture.path.join("source");
        let dest = fixture.path.join("dest");
        drop(library(&src, 100));
        std::fs::create_dir(src.join("metadata")).unwrap();
        std::fs::write(src.join("metadata/100.json"), b"{}").unwrap();
        let zip = fixture.path.join("legacy.zip");
        write_bundle(&src, &zip).unwrap();
        std::fs::create_dir_all(dest.join("raw")).unwrap();
        std::fs::write(dest.join("raw/100.json"), b"keep").unwrap();
        read_bundle(&dest, &zip, false).unwrap();
        assert_eq!(
            std::fs::read(dest.join("metadata/100.json")).unwrap(),
            b"{}"
        );
        assert_eq!(std::fs::read(dest.join("raw/100.json")).unwrap(), b"keep");
    }

    #[test]
    fn unpack_only_accepts_regular_raw_detail_paths() {
        let fixture = fixtures();
        let path = fixture.path.join("untrusted.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for name in [
            "raw/100.json",
            "raw/101.json.tmp",
            "raw/settings.json",
            "raw/nested/102.json",
            "raw/../settings.json",
            "raw/../../escaped.json",
            "settings.json",
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(b"{}").unwrap();
        }
        zip.add_symlink("raw/103.json", "../settings.json", options)
            .unwrap();
        zip.finish().unwrap();
        let staging = fixture.path.join("unpacked");
        unpack_bundle(&path, &staging).unwrap();
        assert_eq!(std::fs::read(staging.join("raw/100.json")).unwrap(), b"{}");
        assert_eq!(std::fs::read_dir(staging.join("raw")).unwrap().count(), 1);
        assert!(!staging.join("settings.json").exists());
        assert!(!fixture.path.join("escaped.json").exists());
    }

    #[test]
    fn import_preserves_database_and_assets_when_installation_fails() {
        let fixture = fixtures();
        let src = fixture.path.join("source");
        let dest = fixture.path.join("dest");
        drop(library(&src, 100));
        drop(library(&dest, 200));
        for dir in [&src, &dest] {
            std::fs::create_dir(dir.join("thumbnails")).unwrap();
            std::fs::create_dir(dir.join("metadata")).unwrap();
            std::fs::create_dir(dir.join("raw")).unwrap();
        }
        std::fs::write(src.join("thumbnails/cover.jpg"), b"new").unwrap();
        std::fs::write(src.join("thumbnails/new.jpg"), b"new file").unwrap();
        std::fs::write(dest.join("thumbnails/cover.jpg"), b"old").unwrap();
        std::fs::write(src.join("metadata/100.json"), b"new").unwrap();
        std::fs::write(dest.join("metadata/100.json"), b"old").unwrap();
        std::fs::write(src.join("raw/100.json"), b"new").unwrap();
        std::fs::write(dest.join("raw/100.json"), b"old").unwrap();
        std::fs::write(src.join("raw/101.json"), b"new file").unwrap();
        std::fs::write(src.join("raw/102.json"), b"conflict").unwrap();
        std::fs::create_dir(dest.join("raw/102.json")).unwrap();
        let zip = fixture.path.join("export.zip");
        write_bundle(&src, &zip).unwrap();

        assert!(read_bundle(&dest, &zip, false).is_err());
        assert_eq!(
            ids(&db::open(&dest.join(paths::DB_FILE_NAME)).unwrap()),
            [200]
        );
        assert_eq!(
            std::fs::read(dest.join("thumbnails/cover.jpg")).unwrap(),
            b"old"
        );
        assert!(!dest.join("thumbnails/new.jpg").exists());
        assert_eq!(
            std::fs::read(dest.join("metadata/100.json")).unwrap(),
            b"old"
        );
        assert_eq!(std::fs::read(dest.join("raw/100.json")).unwrap(), b"old");
        assert!(!dest.join("raw/101.json").exists());
        assert!(dest.join("raw/102.json").is_dir());
    }

    #[test]
    fn import_rejects_open_library_then_restores_and_backs_up() {
        let fixture = fixtures();
        let src = fixture.path.join("source");
        let dest = fixture.path.join("dest");
        drop(library(&src, 100));
        let running = library(&dest, 200);
        let zip = fixture.path.join("export.zip");
        write_bundle(&src, &zip).unwrap();
        let error = read_bundle(&dest, &zip, false).unwrap_err();
        assert_eq!(error.code, "DB_BUSY");
        assert_eq!(ids(&running), [200]);
        drop(running);

        let result = read_bundle(&dest, &zip, false).unwrap();
        assert_eq!(result.artworks, 1);
        assert_eq!(
            ids(&db::open(&dest.join(paths::DB_FILE_NAME)).unwrap()),
            [100]
        );
        assert_eq!(
            ids(&Connection::open(result.backed_up_to.unwrap()).unwrap()),
            [200]
        );
    }
}

#[tauri::command]
pub async fn import_legacy(
    legacy_dir: Option<String>,
    include_thumbs: bool,
    include_metadata: bool,
) -> AppResult<ImportReport> {
    let source = legacy_dir
        .map(PathBuf::from)
        .unwrap_or_else(paths::legacy_dir);
    let data = paths::data_dir()?;
    tauri::async_runtime::spawn_blocking(move || {
        run_import(&source, &data, include_thumbs, include_metadata)
    })
    .await
    .map_err(|error| AppError::internal(format!("旧项目导入任务异常退出：{error}")))?
}
