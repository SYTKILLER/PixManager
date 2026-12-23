//! 统一存储访问层（StorageService）。
//!
//! 解决审查报告 P0-04：画廊、缺失文件检测、扫描重连、去重与补页全部通过本模块
//! 定位每一页图片的真实物理位置（普通磁盘文件或 `.zip` 归档包条目）。

use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::error::AppResult;

/// 单页图片的物理存储位置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageLocation {
    File {
        path: PathBuf,
    },
    ZipEntry {
        archive_path: PathBuf,
        entry_path: String,
    },
}

impl ImageLocation {
    /// 用于范围判定（`in_scope`）与磁盘存在性检查的真实文件系统路径。
    pub fn physical_path(&self) -> &Path {
        match self {
            ImageLocation::File { path } => path.as_path(),
            ImageLocation::ZipEntry { archive_path, .. } => archive_path.as_path(),
        }
    }

    /// 从 `images` 表的 `(path, storage_type, archive_path, entry_path)` 构造位置。
    pub fn from_row(
        path: &str,
        storage_type: Option<&str>,
        archive_path: Option<&str>,
        entry_path: Option<&str>,
    ) -> Self {
        if storage_type == Some("zip") {
            if let (Some(archive), Some(entry)) = (
                archive_path.filter(|s| !s.is_empty()),
                entry_path.filter(|s| !s.is_empty()),
            ) {
                return ImageLocation::ZipEntry {
                    archive_path: PathBuf::from(archive),
                    entry_path: entry.to_string(),
                };
            }
        }
        ImageLocation::File {
            path: PathBuf::from(path),
        }
    }
}

/// 读取文件元数据 `(file_size, mtime_unix_secs)`，用于大规模增量扫描预过滤（P2-03）。
pub fn file_stat(path: &Path) -> (Option<i64>, Option<i64>) {
    let Ok(meta) = std::fs::metadata(path) else {
        return (None, None);
    };
    let size = i64::try_from(meta.len()).ok();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok());
    (size, mtime)
}

/// 判断真实物理路径是否在扫描根目录范围内（排除临时工作目录、恢复区）。
pub fn is_physical_path_in_scope(path: &Path, root: &Path, recursive: bool) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    root.is_absolute()
        && path.file_name().is_some()
        && (recursive || path.parent() == Some(root))
        && relative.components().all(|part| {
            matches!(part, Component::Normal(name)
                if !is_internal_dir_name(&name.to_string_lossy()))
        })
}

/// 内部临时/恢复目录判定（扫描器与缺失检查一律跳过）。
pub fn is_internal_dir_name(name: &str) -> bool {
    name.starts_with(".pixowo-ugoira-")
        || name.starts_with(".pixmanager_recovery")
        || name == "_Duplicates_Trash"
}

/// 检查某物理路径是否明确不存在；父目录不可读（离线磁盘/权限错误）时返回 `Err`，
/// 绝不把整批记录误判为丢失。
pub fn is_physical_absent(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                std::fs::read_dir(parent)?;
            }
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

/// 一页已入库记录的完整存储视图。
#[derive(Debug, Clone)]
pub struct StoredPage {
    pub image_id: i64,
    pub artwork_id: i64,
    pub page: i64,
    pub location: ImageLocation,
    pub sha256: Option<String>,
    pub file_size: Option<i64>,
}

/// 读取指定作品的全部页存储定位（按 page 升序）。
pub fn list_artwork_pages(conn: &Connection, artwork_id: i64) -> AppResult<Vec<StoredPage>> {
    let mut stmt = conn.prepare(
        "SELECT id, artwork_id, page, path, storage_type, archive_path, entry_path, sha256, file_size
           FROM images
          WHERE artwork_id = ?1
          ORDER BY page ASC",
    )?;
    let rows = stmt
        .query_map([artwork_id], |r| {
            let path: String = r.get(3)?;
            let storage_type: Option<String> = r.get(4)?;
            let archive_path: Option<String> = r.get(5)?;
            let entry_path: Option<String> = r.get(6)?;
            Ok(StoredPage {
                image_id: r.get(0)?,
                artwork_id: r.get(1)?,
                page: r.get(2)?,
                location: ImageLocation::from_row(
                    &path,
                    storage_type.as_deref(),
                    archive_path.as_deref(),
                    entry_path.as_deref(),
                ),
                sha256: r.get(7)?,
                file_size: r.get(8)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 作品完成文件移动/重命名/打包/解包后，在事务内原子更新索引，完整保留收藏/标签/元数据。
pub fn update_page_file_location(
    conn: &Connection,
    image_id: i64,
    artwork_id: i64,
    new_path: &Path,
    update_artwork_local_path: bool,
) -> AppResult<()> {
    let path_str = new_path.to_string_lossy().into_owned();
    let (file_size, mtime) = file_stat(new_path);
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE images
            SET path = ?1,
                storage_type = 'file',
                archive_path = NULL,
                entry_path = NULL,
                file_size = ?2,
                mtime = ?3
          WHERE id = ?4 AND artwork_id = ?5",
        params![path_str, file_size, mtime, image_id, artwork_id],
    )?;
    if update_artwork_local_path {
        tx.execute(
            "UPDATE artworks SET local_path = ?1, storage_mode = 'files' WHERE id = ?2",
            params![path_str, artwork_id],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_file_and_zip_locations_and_scope() {
        let f = ImageLocation::from_row(r"E:\Lib\123_p0.jpg", Some("file"), None, None);
        assert_eq!(f.physical_path(), Path::new(r"E:\Lib\123_p0.jpg"));

        let z = ImageLocation::from_row(
            "zip:123_p0.jpg",
            Some("zip"),
            Some(r"E:\Lib\work_123.zip"),
            Some("123_p0.jpg"),
        );
        assert_eq!(z.physical_path(), Path::new(r"E:\Lib\work_123.zip"));

        assert!(is_physical_path_in_scope(
            Path::new(r"E:\Lib\work_123.zip"),
            Path::new(r"E:\Lib"),
            true
        ));
        assert!(!is_physical_path_in_scope(
            Path::new(r"E:\Lib\.pixmanager_recovery\job1\old.jpg"),
            Path::new(r"E:\Lib"),
            true
        ));
        assert!(!is_physical_path_in_scope(
            Path::new(r"E:\Lib\_Duplicates_Trash\dup.jpg"),
            Path::new(r"E:\Lib"),
            true
        ));
    }
}
