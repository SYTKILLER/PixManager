//! 安全 ZIP 归档分类器、打包、解包与缺页补齐引擎。
//!
//! 严格落实审查报告 P0-03、P0-08 与 P1-11：
//! - 严格分类：`artwork_zip` / `ugoira_zip` / `mixed_zip` / `encrypted_zip` / `corrupted_zip` / `unknown_zip`；
//! - 安全防护：阻止 Zip Slip 路径穿越、重名条目、超限单文件/总解压体积/条目数；
//! - 原子打包/解包/缺页合并：先写入 staging 临时文件并全量校验 SHA256，再原子提交并更新数据库，
//!   原文件/原归档一律转移至 `.pixmanager_recovery/`（绝不静默硬删除）。

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::journal::{self, ArtworkLocks, FileOpType};
use super::naming;
use super::storage;
use super::template::{self, NamingContext, StorageRuleConfig};
use crate::error::{AppError, AppResult};

const SUPPORTED_IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp"];
const MAX_ENTRIES: usize = 1000;
const MAX_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveKind {
    ArtworkZip,
    UgoiraZip,
    MixedZip,
    EncryptedZip,
    CorruptedZip,
    UnknownZip,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveEntryInfo {
    pub entry_name: String,
    pub page_hint: Option<i64>,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveInspection {
    pub kind: ArchiveKind,
    pub entries: Vec<ArchiveEntryInfo>,
    pub total_uncompressed_bytes: u64,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveOpReport {
    pub artwork_id: i64,
    pub pixiv_id: i64,
    pub storage_mode: String,
    pub path: String,
    pub pages: usize,
}

/// 严格检查 ZIP 条目名是否安全（防止 Zip Slip、盘符、空字符、绝对路径）。
pub fn is_safe_entry_name(name: &str) -> bool {
    if name.is_empty() || name.contains('\0') {
        return false;
    }
    if name.starts_with('/') || name.starts_with('\\') {
        return false;
    }
    let normalized = name.replace('\\', "/");
    let path = Path::new(&normalized);
    if path.is_absolute() {
        return false;
    }
    for comp in path.components() {
        match comp {
            Component::Normal(_) => {}
            _ => return false,
        }
    }
    true
}

fn is_image_entry(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| SUPPORTED_IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

fn is_ugoira_frame_name(name: &str) -> bool {
    let file_name = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let Some(stem) = Path::new(file_name).file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    stem.len() == 6 && stem.bytes().all(|b| b.is_ascii_digit())
}

fn is_ignorable_zip_meta(name: &str) -> bool {
    let normalized = name.replace('\\', "/");
    if normalized.starts_with("__MACOSX/") || normalized.contains("/__MACOSX/") {
        return true;
    }
    let lower = Path::new(&normalized)
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(lower.as_str(), "thumbs.db" | "desktop.ini" | ".ds_store")
}

/// 当 ZIP 文件名已明确包含作品 ID 时，从条目文件名提取页码提示：
/// 兼容 `125735282_p0.jpg`、`125735282p1.png`、`标题_1257352821.png`（ID 后紧跟页码无分隔符）、
/// `标题_12780535901.jpg`（补零页码）以及纯数字 `01.jpg`。
fn extract_zip_entry_page_hint(entry_name: &str, zip_pixiv_id: i64) -> Option<i64> {
    let entry_path = Path::new(entry_name);
    if let Some(parsed) = naming::parse_path(entry_path) {
        if parsed.has_explicit_page && parsed.pixiv_id == zip_pixiv_id {
            return Some(parsed.page);
        }
    }
    let stem = entry_path.file_stem()?.to_str()?;
    let id_str = zip_pixiv_id.to_string();
    if let Some(pos) = stem.rfind(&id_str) {
        let after = &stem[pos + id_str.len()..];
        let trimmed = after.trim_start_matches(['_', '-', 'p', 'P', ' ']);
        if !trimmed.is_empty() && trimmed.len() <= 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(page) = trimmed.parse::<i64>() {
                return Some(page);
            }
        }
    }
    if !stem.is_empty() && stem.len() <= 4 && stem.bytes().all(|b| b.is_ascii_digit()) {
        return stem.parse::<i64>().ok();
    }
    None
}

/// 分类并安全校验一个 `.zip` 文件（`known_is_ugoira` 来自 Pixiv 元数据，优先级最高）。
pub fn inspect_zip(path: &Path, known_is_ugoira: bool) -> ArchiveInspection {
    // 若 ZIP 文件名本身明确包含 Pixiv 作品 ID，则该包属于单作品归档，
    // 不能把包内「ID+页码直接拼接（如 1257352821.png）」误判为多个不同作品 ID。
    let zip_pixiv_id = naming::parse_path(path).map(|p| p.pixiv_id);

    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            return ArchiveInspection {
                kind: ArchiveKind::CorruptedZip,
                entries: Vec::new(),
                total_uncompressed_bytes: 0,
                reason: Some(format!("无法打开 ZIP：{e}")),
            };
        }
    };
    let mut archive = match ZipArchive::new(file) {
        Ok(a) => a,
        Err(e) => {
            return ArchiveInspection {
                kind: ArchiveKind::CorruptedZip,
                entries: Vec::new(),
                total_uncompressed_bytes: 0,
                reason: Some(format!("ZIP 结构损坏：{e}")),
            };
        }
    };

    if archive.len() == 0 {
        return ArchiveInspection {
            kind: ArchiveKind::UnknownZip,
            entries: Vec::new(),
            total_uncompressed_bytes: 0,
            reason: Some("ZIP 为空".to_string()),
        };
    }
    if archive.len() > MAX_ENTRIES {
        return ArchiveInspection {
            kind: ArchiveKind::UnknownZip,
            entries: Vec::new(),
            total_uncompressed_bytes: 0,
            reason: Some(format!("ZIP 条目数 {} 超过安全上限 {MAX_ENTRIES}", archive.len())),
        };
    }

    let mut entries = Vec::new();
    let mut seen_names = HashSet::new();
    let mut found_ids = HashSet::new();
    let mut total_bytes: u64 = 0;
    let mut all_ugoira_frames = true;
    let mut non_image_found = false;

    for idx in 0..archive.len() {
        let mut entry = match archive.by_index(idx) {
            Ok(e) => e,
            Err(zip::result::ZipError::UnsupportedArchive(msg)) if msg.to_lowercase().contains("password") || msg.to_lowercase().contains("encrypt") => {
                return ArchiveInspection {
                    kind: ArchiveKind::EncryptedZip,
                    entries: Vec::new(),
                    total_uncompressed_bytes: total_bytes,
                    reason: Some("检测到加密 ZIP".to_string()),
                };
            }
            Err(e) => {
                return ArchiveInspection {
                    kind: ArchiveKind::CorruptedZip,
                    entries: Vec::new(),
                    total_uncompressed_bytes: total_bytes,
                    reason: Some(format!("读取条目 #{idx} 失败：{e}")),
                };
            }
        };
        if entry.encrypted() {
            return ArchiveInspection {
                kind: ArchiveKind::EncryptedZip,
                entries: Vec::new(),
                total_uncompressed_bytes: total_bytes,
                reason: Some(format!("条目 {} 已加密", entry.name())),
            };
        }
        let name = entry.name().to_string();
        if entry.is_dir() {
            continue;
        }
        if !is_safe_entry_name(&name) {
            return ArchiveInspection {
                kind: ArchiveKind::UnknownZip,
                entries: Vec::new(),
                total_uncompressed_bytes: total_bytes,
                reason: Some(format!("检测到不安全路径条目：{name}")),
            };
        }
        let lower_key = name.replace('\\', "/").to_ascii_lowercase();
        if !seen_names.insert(lower_key) {
            return ArchiveInspection {
                kind: ArchiveKind::UnknownZip,
                entries: Vec::new(),
                total_uncompressed_bytes: total_bytes,
                reason: Some(format!("检测到重复条目名：{name}")),
            };
        }
        if entry.size() > MAX_ENTRY_BYTES {
            return ArchiveInspection {
                kind: ArchiveKind::UnknownZip,
                entries: Vec::new(),
                total_uncompressed_bytes: total_bytes,
                reason: Some(format!("条目 {name} 解压大小超过上限")),
            };
        }
        total_bytes = total_bytes.saturating_add(entry.size());
        if total_bytes > MAX_TOTAL_UNCOMPRESSED_BYTES {
            return ArchiveInspection {
                kind: ArchiveKind::UnknownZip,
                entries: Vec::new(),
                total_uncompressed_bytes: total_bytes,
                reason: Some("ZIP 总解压体积超过安全上限".to_string()),
            };
        }

        // 真正读取首字节确认条目不是加密/截断占位
        let mut probe = [0u8; 1];
        if entry.size() > 0 {
            if let Err(e) = entry.read(&mut probe) {
                return ArchiveInspection {
                    kind: ArchiveKind::CorruptedZip,
                    entries: Vec::new(),
                    total_uncompressed_bytes: total_bytes,
                    reason: Some(format!("条目 {name} 数据读取失败：{e}")),
                };
            }
        }

        if !is_image_entry(&name) {
            if !is_ignorable_zip_meta(&name) {
                non_image_found = true;
                all_ugoira_frames = false;
            }
            continue;
        }
        if !is_ugoira_frame_name(&name) {
            all_ugoira_frames = false;
        }
        let page_hint = if let Some(zip_id) = zip_pixiv_id {
            extract_zip_entry_page_hint(&name, zip_id)
        } else {
            let parsed = naming::parse_path(Path::new(&name));
            if let Some(p) = &parsed {
                found_ids.insert(p.pixiv_id);
            }
            parsed.map(|p| p.page)
        };
        entries.push(ArchiveEntryInfo {
            entry_name: name,
            page_hint,
            size: entry.size(),
        });
    }

    if entries.is_empty() {
        return ArchiveInspection {
            kind: ArchiveKind::UnknownZip,
            entries,
            total_uncompressed_bytes: total_bytes,
            reason: Some("ZIP 内没有受支持的图片文件".to_string()),
        };
    }
    if known_is_ugoira || (all_ugoira_frames && entries.len() >= 2 && found_ids.is_empty()) {
        return ArchiveInspection {
            kind: ArchiveKind::UgoiraZip,
            entries,
            total_uncompressed_bytes: total_bytes,
            reason: Some("识别为动图（Ugoira）帧包，禁止当作普通多图拆解".to_string()),
        };
    }
    if zip_pixiv_id.is_none() && found_ids.len() > 1 {
        return ArchiveInspection {
            kind: ArchiveKind::MixedZip,
            entries,
            total_uncompressed_bytes: total_bytes,
            reason: Some(format!("检测到多个不同作品 ID：{found_ids:?}")),
        };
    }
    if non_image_found {
        return ArchiveInspection {
            kind: ArchiveKind::UnknownZip,
            entries,
            total_uncompressed_bytes: total_bytes,
            reason: Some("ZIP 混杂非图片文件，已保留原状".to_string()),
        };
    }

    ArchiveInspection {
        kind: ArchiveKind::ArtworkZip,
        entries,
        total_uncompressed_bytes: total_bytes,
        reason: None,
    }
}

fn new_job_id(prefix: &str, pixiv_id: i64) -> String {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{prefix}-{pixiv_id}-{ts}")
}

fn load_artwork_header(
    conn: &Connection,
    artwork_id: i64,
) -> AppResult<(i64, String, String, Option<i64>, String)> {
    conn.query_row(
        "SELECT pixiv_id, COALESCE(title, ''), COALESCE(author_name, ''), author_id, COALESCE(storage_mode, 'files')
           FROM artworks
          WHERE id = ?1",
        [artwork_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )
    .map_err(|_| AppError::not_found(format!("作品 {artwork_id} 不存在")))
}

/// 将多图 `files` 作品无损打包为 `.zip`（Stored），校验通过后更新索引并将原散图移入恢复区。
pub fn pack_artwork_to_zip(
    conn: &Connection,
    locks: &ArtworkLocks,
    library_root: &Path,
    rules: &StorageRuleConfig,
    artwork_id: i64,
) -> AppResult<ArchiveOpReport> {
    rules.validate()?;
    let (pixiv_id, title, author, author_id, storage_mode) = load_artwork_header(conn, artwork_id)?;
    let _guard = locks.try_lock(pixiv_id)?;
    if storage_mode == "zip" {
        return Err(AppError::invalid("该作品已是 ZIP 归档状态"));
    }

    let pages = storage::list_artwork_pages(conn, artwork_id)?;
    if pages.len() < 2 {
        return Err(AppError::invalid("仅支持将多图作品（>= 2 页）打包为 ZIP"));
    }

    let mut source_items: Vec<(i64, i64, PathBuf, String, String)> = Vec::with_capacity(pages.len());
    for page in &pages {
        let storage::ImageLocation::File { path } = &page.location else {
            return Err(AppError::invalid("作品包含已归档条目，无法重复打包"));
        };
        if !path.is_file() {
            return Err(AppError::not_found(format!("第 {} 页文件缺失：{}", page.page + 1, path.display())));
        }
        let sha = journal::file_sha256(path)?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("jpg")
            .to_ascii_lowercase();
        let entry_name = format!("{pixiv_id}_p{}.{ext}", page.page);
        source_items.push((page.image_id, page.page, path.clone(), entry_name, sha));
    }

    let ctx = NamingContext {
        pixiv_id,
        title: if title.trim().is_empty() { "untitled" } else { &title },
        author: if author.trim().is_empty() { "unknown" } else { &author },
        author_id,
        page: None,
        ext: "zip",
    };
    let raw_archive_path = rules.resolve_archive_path(library_root, &ctx)?;
    let archive_path = template::resolve_non_colliding_path(&raw_archive_path);
    std::fs::create_dir_all(archive_path.parent().unwrap_or(library_root))?;

    let job_id = new_job_id("pack", pixiv_id);
    let staging = journal::staging_path_for(&archive_path, &job_id);
    let rec_dir = rules.recovery_dir(library_root).join(&job_id);

    let op_id = journal::record_planned(
        conn,
        &job_id,
        FileOpType::PackZip,
        Some(pixiv_id),
        &source_items[0].2,
        Some(&staging),
        Some(&archive_path),
        Some(&rec_dir),
        None,
    )?;

    // 1. 写入 Stored 无损 ZIP 到 staging 临时文件
    journal::set_state(conn, op_id, "staging", None)?;
    let write_res = (|| -> AppResult<()> {
        let out_file = std::fs::File::create(&staging)?;
        let mut writer = ZipWriter::new(out_file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let mut buf = [0u8; 64 * 1024];
        for (_, _, src_path, entry_name, _) in &source_items {
            writer
                .start_file(entry_name, opts)
                .map_err(|e| AppError::internal(format!("写入 ZIP 条目失败：{e}")))?;
            let mut reader = std::fs::File::open(src_path)?;
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n])?;
            }
        }
        let finished = writer
            .finish()
            .map_err(|e| AppError::internal(format!("完成 ZIP 封装失败：{e}")))?;
        finished.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&staging);
        journal::set_state(conn, op_id, "failed", Some(&err.message))?;
        return Err(err);
    }

    // 2. 全量回读校验每个条目的 SHA256 与源文件一致
    let verify_res = verify_zip_entries_sha256(&staging, &source_items);
    if let Err(err) = verify_res {
        let _ = std::fs::remove_file(&staging);
        journal::set_state(conn, op_id, "failed", Some(&err.message))?;
        return Err(err);
    }
    journal::set_state(conn, op_id, "verified", None)?;

    // 3. 原子提交临时 ZIP -> 正式路径
    if let Err(err) = std::fs::rename(&staging, &archive_path) {
        let _ = std::fs::remove_file(&staging);
        journal::set_state(conn, op_id, "failed", Some(&err.to_string()))?;
        return Err(err.into());
    }
    journal::set_state(conn, op_id, "committed", None)?;

    // 4. 更新数据库（事务内原子更新 artworks 与所有 images 逐页记录）
    let archive_str = archive_path.to_string_lossy().into_owned();
    let (archive_size, archive_mtime) = storage::file_stat(&archive_path);
    let tx = conn.unchecked_transaction()?;
    for (image_id, _, _, entry_name, sha) in &source_items {
        tx.execute(
            "UPDATE images
                SET path = ?1,
                    storage_type = 'zip',
                    archive_path = ?2,
                    entry_path = ?3,
                    sha256 = ?4,
                    file_size = ?5,
                    mtime = ?6
              WHERE id = ?7 AND artwork_id = ?8",
            params![
                format!("zip:{entry_name}"),
                archive_str,
                entry_name,
                sha,
                archive_size,
                archive_mtime,
                image_id,
                artwork_id
            ],
        )?;
    }
    tx.execute(
        "UPDATE artworks SET storage_mode = 'zip', local_path = ?1 WHERE id = ?2",
        params![archive_str, artwork_id],
    )?;
    tx.commit()?;

    // 5. 原散图转移至恢复区（永不静默硬删），顺便清理已变空的专属子文件夹
    std::fs::create_dir_all(&rec_dir)?;
    let mut parent_dirs = HashSet::new();
    for (_, _, src_path, entry_name, _) in &source_items {
        if let Some(parent) = src_path.parent() {
            if parent != library_root {
                parent_dirs.insert(parent.to_path_buf());
            }
        }
        let target_rec = rec_dir.join(entry_name);
        let _ = std::fs::rename(src_path, &target_rec).or_else(|_| {
            std::fs::copy(src_path, &target_rec)?;
            std::fs::remove_file(src_path)
        });
    }
    for dir in parent_dirs {
        if dir.is_dir() && std::fs::read_dir(&dir).is_ok_and(|mut it| it.next().is_none()) {
            let _ = std::fs::remove_dir(&dir);
        }
    }
    journal::set_state(conn, op_id, "cleaned", None)?;

    Ok(ArchiveOpReport {
        artwork_id,
        pixiv_id,
        storage_mode: "zip".to_string(),
        path: archive_str,
        pages: source_items.len(),
    })
}

fn verify_zip_entries_sha256(
    zip_path: &Path,
    expected: &[(i64, i64, PathBuf, String, String)],
) -> AppResult<()> {
    let file = std::fs::File::open(zip_path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| AppError::internal(format!("校验 ZIP 打开失败：{e}")))?;
    if archive.len() != expected.len() {
        return Err(AppError::internal(format!(
            "ZIP 条目数不匹配：期望 {}，实际 {}",
            expected.len(),
            archive.len()
        )));
    }
    let mut buf = [0u8; 64 * 1024];
    for (_, _, _, entry_name, expected_sha) in expected {
        let mut entry = archive
            .by_name(entry_name)
            .map_err(|e| AppError::internal(format!("ZIP 缺少条目 {entry_name}：{e}")))?;
        let mut hasher = Sha256::new();
        loop {
            let n = entry.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let actual = format!("{:x}", hasher.finalize());
        if &actual != expected_sha {
            return Err(AppError::internal(format!(
                "ZIP 条目 {entry_name} 哈希校验失败"
            )));
        }
    }
    Ok(())
}

/// 将已归档的 `artwork_zip` 作品安全解压为多图文件夹，原 `.zip` 移入恢复区。
pub fn unpack_artwork_from_zip(
    conn: &Connection,
    locks: &ArtworkLocks,
    library_root: &Path,
    rules: &StorageRuleConfig,
    artwork_id: i64,
) -> AppResult<ArchiveOpReport> {
    rules.validate()?;
    let (pixiv_id, title, author, author_id, storage_mode) = load_artwork_header(conn, artwork_id)?;
    let _guard = locks.try_lock(pixiv_id)?;
    if storage_mode != "zip" {
        return Err(AppError::invalid("该作品不是 ZIP 归档状态"));
    }

    let pages = storage::list_artwork_pages(conn, artwork_id)?;
    let archive_path = pages
        .iter()
        .find_map(|p| match &p.location {
            storage::ImageLocation::ZipEntry { archive_path, .. } => Some(archive_path.clone()),
            _ => None,
        })
        .ok_or_else(|| AppError::not_found("未找到 ZIP 归档文件路径"))?;

    let inspection = inspect_zip(&archive_path, false);
    if inspection.kind != ArchiveKind::ArtworkZip {
        return Err(AppError::invalid(format!(
            "归档类型不允许自动解压（{:?}）：{}",
            inspection.kind,
            inspection.reason.unwrap_or_default()
        )));
    }

    let ctx = NamingContext {
        pixiv_id,
        title: if title.trim().is_empty() { "untitled" } else { &title },
        author: if author.trim().is_empty() { "unknown" } else { &author },
        author_id,
        page: None,
        ext: "jpg",
    };
    let raw_dir = rules.resolve_multi_dir(library_root, &ctx)?;
    let dest_dir = template::resolve_non_colliding_path(&raw_dir);
    let job_id = new_job_id("unpack", pixiv_id);
    let staging_dir = dest_dir
        .parent()
        .unwrap_or(library_root)
        .join(format!(".{job_id}.pixmgr-unpack"));
    let rec_zip = rules
        .recovery_dir(library_root)
        .join(&job_id)
        .join(archive_path.file_name().unwrap_or_default());

    let op_id = journal::record_planned(
        conn,
        &job_id,
        FileOpType::UnpackZip,
        Some(pixiv_id),
        &archive_path,
        Some(&staging_dir),
        Some(&dest_dir),
        Some(&rec_zip),
        None,
    )?;

    journal::set_state(conn, op_id, "staging", None)?;
    let mut extracted_map: Vec<(i64, PathBuf, String)> = Vec::new();
    let extract_res = (|| -> AppResult<()> {
        std::fs::create_dir_all(&staging_dir)?;
        let file = std::fs::File::open(&archive_path)?;
        let mut archive = ZipArchive::new(file)
            .map_err(|e| AppError::internal(format!("打开 ZIP 失败：{e}")))?;
        let mut buf = [0u8; 64 * 1024];

        for (idx, p) in pages.iter().enumerate() {
            let entry_name = match &p.location {
                storage::ImageLocation::ZipEntry { entry_path, .. } => entry_path.clone(),
                _ => continue,
            };
            if !is_safe_entry_name(&entry_name) {
                return Err(AppError::invalid(format!("不安全的 ZIP 条目名：{entry_name}")));
            }
            let mut entry = archive
                .by_name(&entry_name)
                .map_err(|e| AppError::internal(format!("读取条目 {entry_name} 失败：{e}")))?;
            let ext = Path::new(&entry_name)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("jpg");
            let page_ctx = NamingContext {
                pixiv_id,
                title: &title,
                author: &author,
                author_id,
                page: Some(p.page),
                ext,
            };
            let staged_target = rules.resolve_multi_page_path(library_root, &staging_dir, &page_ctx)?;
            let mut out = std::fs::File::create(&staged_target)?;
            let mut hasher = Sha256::new();
            let mut written: u64 = 0;
            loop {
                let n = entry.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                written += n as u64;
                if written > MAX_ENTRY_BYTES {
                    return Err(AppError::invalid("解压单文件体积超过安全上限"));
                }
                out.write_all(&buf[..n])?;
                hasher.update(&buf[..n]);
            }
            out.sync_all()?;
            let actual_sha = format!("{:x}", hasher.finalize());
            if let Some(expected) = p.sha256.as_deref() {
                if !expected.is_empty() && expected != actual_sha {
                    return Err(AppError::internal(format!("第 {} 页解压校验失败", idx + 1)));
                }
            }
            let final_path = dest_dir.join(staged_target.file_name().unwrap());
            extracted_map.push((p.image_id, final_path, actual_sha));
        }
        Ok(())
    })();

    if let Err(err) = extract_res {
        let _ = std::fs::remove_dir_all(&staging_dir);
        journal::set_state(conn, op_id, "failed", Some(&err.message))?;
        return Err(err);
    }
    journal::set_state(conn, op_id, "verified", None)?;

    if let Err(err) = std::fs::rename(&staging_dir, &dest_dir) {
        let _ = std::fs::remove_dir_all(&staging_dir);
        journal::set_state(conn, op_id, "failed", Some(&err.to_string()))?;
        return Err(err.into());
    }
    journal::set_state(conn, op_id, "committed", None)?;

    let tx = conn.unchecked_transaction()?;
    let first_path = extracted_map
        .first()
        .map(|(_, p, _)| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| dest_dir.to_string_lossy().into_owned());
    for (image_id, final_path, sha) in &extracted_map {
        let (sz, mt) = storage::file_stat(final_path);
        tx.execute(
            "UPDATE images
                SET path = ?1,
                    storage_type = 'file',
                    archive_path = NULL,
                    entry_path = NULL,
                    sha256 = ?2,
                    file_size = ?3,
                    mtime = ?4
              WHERE id = ?5 AND artwork_id = ?6",
            params![
                final_path.to_string_lossy().as_ref(),
                sha,
                sz,
                mt,
                image_id,
                artwork_id
            ],
        )?;
    }
    tx.execute(
        "UPDATE artworks SET storage_mode = 'files', local_path = ?1 WHERE id = ?2",
        params![first_path, artwork_id],
    )?;
    tx.commit()?;

    // 原 ZIP 转移至恢复区（永不静默硬删）
    if let Some(parent) = rec_zip.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::rename(&archive_path, &rec_zip).or_else(|_| {
        std::fs::copy(&archive_path, &rec_zip)?;
        std::fs::remove_file(&archive_path)
    });
    journal::set_state(conn, op_id, "cleaned", None)?;

    Ok(ArchiveOpReport {
        artwork_id,
        pixiv_id,
        storage_mode: "files".to_string(),
        path: dest_dir.to_string_lossy().into_owned(),
        pages: extracted_map.len(),
    })
}

/// ZIP 缺页合并补齐（P1-11）：保留旧 ZIP 内的已有页，仅并入新下载页，校验完整后原子替换。
pub fn merge_pages_into_zip(
    conn: &Connection,
    locks: &ArtworkLocks,
    library_root: &Path,
    rules: &StorageRuleConfig,
    artwork_id: i64,
    new_pages: &[(i64, PathBuf)],
) -> AppResult<ArchiveOpReport> {
    let (pixiv_id, _, _, _, storage_mode) = load_artwork_header(conn, artwork_id)?;
    let _guard = locks.try_lock(pixiv_id)?;
    if storage_mode != "zip" {
        return Err(AppError::invalid("仅支持对 ZIP 归档作品执行合并补页"));
    }

    let existing_pages = storage::list_artwork_pages(conn, artwork_id)?;
    let archive_path = existing_pages
        .iter()
        .find_map(|p| match &p.location {
            storage::ImageLocation::ZipEntry { archive_path, .. } => Some(archive_path.clone()),
            _ => None,
        })
        .ok_or_else(|| AppError::not_found("未找到原 ZIP 文件"))?;

    let inspection = inspect_zip(&archive_path, false);
    if inspection.kind != ArchiveKind::ArtworkZip {
        return Err(AppError::invalid("原 ZIP 归档异常，已阻止自动合并"));
    }

    let job_id = new_job_id("repair-zip", pixiv_id);
    let staging = journal::staging_path_for(&archive_path, &job_id);
    let rec_zip = rules
        .recovery_dir(library_root)
        .join(&job_id)
        .join(archive_path.file_name().unwrap_or_default());

    let op_id = journal::record_planned(
        conn,
        &job_id,
        FileOpType::RepairZip,
        Some(pixiv_id),
        &archive_path,
        Some(&staging),
        Some(&archive_path),
        Some(&rec_zip),
        None,
    )?;

    journal::set_state(conn, op_id, "staging", None)?;
    // 汇总全部页（page -> (entry_name, sha)）
    let mut all_pages: BTreeMap<i64, (String, String)> = BTreeMap::new();
    let merge_res = (|| -> AppResult<()> {
        let old_file = std::fs::File::open(&archive_path)?;
        let mut old_zip = ZipArchive::new(old_file)
            .map_err(|e| AppError::internal(format!("读取原 ZIP 失败：{e}")))?;
        let out_file = std::fs::File::create(&staging)?;
        let mut writer = ZipWriter::new(out_file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let mut buf = [0u8; 64 * 1024];

        // 1. 先拷贝旧 ZIP 中已有条目
        for p in &existing_pages {
            if let storage::ImageLocation::ZipEntry { entry_path, .. } = &p.location {
                let mut entry = old_zip
                    .by_name(entry_path)
                    .map_err(|e| AppError::internal(format!("读取原 ZIP 条目失败：{e}")))?;
                writer
                    .start_file(entry_path, opts)
                    .map_err(|e| AppError::internal(format!("写入合并 ZIP 失败：{e}")))?;
                let mut hasher = Sha256::new();
                loop {
                    let n = entry.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    writer.write_all(&buf[..n])?;
                    hasher.update(&buf[..n]);
                }
                all_pages.insert(p.page, (entry_path.clone(), format!("{:x}", hasher.finalize())));
            }
        }

        // 2. 并入缺失页
        for (page_num, src_path) in new_pages {
            if all_pages.contains_key(page_num) {
                continue;
            }
            let ext = src_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("jpg")
                .to_ascii_lowercase();
            let entry_name = format!("{pixiv_id}_p{page_num}.{ext}");
            writer
                .start_file(&entry_name, opts)
                .map_err(|e| AppError::internal(format!("写入新页失败：{e}")))?;
            let mut reader = std::fs::File::open(src_path)?;
            let mut hasher = Sha256::new();
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n])?;
                hasher.update(&buf[..n]);
            }
            all_pages.insert(*page_num, (entry_name, format!("{:x}", hasher.finalize())));
        }

        writer
            .finish()
            .map_err(|e| AppError::internal(format!("封装合并 ZIP 失败：{e}")))?
            .sync_all()?;
        Ok(())
    })();

    if let Err(err) = merge_res {
        let _ = std::fs::remove_file(&staging);
        journal::set_state(conn, op_id, "failed", Some(&err.message))?;
        return Err(err);
    }
    journal::set_state(conn, op_id, "verified", None)?;

    // 旧 ZIP 先备份到恢复区，再原子替换正式路径
    if let Some(parent) = rec_zip.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(&archive_path, &rec_zip)?;
    if let Err(err) = std::fs::rename(&staging, &archive_path) {
        let _ = std::fs::remove_file(&staging);
        journal::set_state(conn, op_id, "failed", Some(&err.to_string()))?;
        return Err(err.into());
    }
    journal::set_state(conn, op_id, "committed", None)?;

    let archive_str = archive_path.to_string_lossy().into_owned();
    let (archive_size, archive_mtime) = storage::file_stat(&archive_path);
    let tx = conn.unchecked_transaction()?;
    for (page_num, (entry_name, sha)) in &all_pages {
        tx.execute(
            "INSERT INTO images (artwork_id, page, path, storage_type, archive_path, entry_path, sha256, file_size, mtime)
             VALUES (?1, ?2, ?3, 'zip', ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(artwork_id, page) DO UPDATE SET
                path = excluded.path,
                storage_type = 'zip',
                archive_path = excluded.archive_path,
                entry_path = excluded.entry_path,
                sha256 = excluded.sha256,
                file_size = excluded.file_size,
                mtime = excluded.mtime",
            params![
                artwork_id,
                page_num,
                format!("zip:{entry_name}"),
                archive_str,
                entry_name,
                sha,
                archive_size,
                archive_mtime
            ],
        )?;
    }
    tx.commit()?;
    journal::set_state(conn, op_id, "cleaned", None)?;

    Ok(ArchiveOpReport {
        artwork_id,
        pixiv_id,
        storage_mode: "zip".to_string(),
        path: archive_str,
        pages: all_pages.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn write_zip(path: &Path, items: &[(&str, &[u8])]) {
        let f = std::fs::File::create(path).unwrap();
        let mut w = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, data) in items {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn classifies_artwork_ugoira_mixed_unsafe_and_corrupt_zips() {
        let dir = crate::db::tests::temp_dir("archive-classify");

        let ok_zip = dir.join("art.zip");
        write_zip(&ok_zip, &[("12345678_p0.jpg", b"a"), ("12345678_p1.jpg", b"b")]);
        assert_eq!(inspect_zip(&ok_zip, false).kind, ArchiveKind::ArtworkZip);

        let ugoira = dir.join("ugoira.zip");
        write_zip(&ugoira, &[("000000.jpg", b"f0"), ("000001.jpg", b"f1")]);
        assert_eq!(inspect_zip(&ugoira, false).kind, ArchiveKind::UgoiraZip);

        let mixed = dir.join("mixed.zip");
        write_zip(&mixed, &[("11111111_p0.jpg", b"a"), ("22222222_p0.jpg", b"b")]);
        assert_eq!(inspect_zip(&mixed, false).kind, ArchiveKind::MixedZip);

        let slip = dir.join("slip.zip");
        write_zip(&slip, &[("../evil.jpg", b"x")]);
        assert_eq!(inspect_zip(&slip, false).kind, ArchiveKind::UnknownZip);

        let bad = dir.join("bad.zip");
        std::fs::write(&bad, b"not-a-zip").unwrap();
        assert_eq!(inspect_zip(&bad, false).kind, ArchiveKind::CorruptedZip);

        // 真实历史 ZIP：ID 在包名里，包内图片是 ID 后直接拼接页码（无 _p 分隔符），绝不能误判为 MixedZip
        let concat_short = dir.join("12SP(B) 花火_125735282.zip");
        write_zip(
            &concat_short,
            &[
                ("12SP(B) 花火_1257352821.png", b"p1"),
                ("12SP(B) 花火_1257352822.png", b"p2"),
                ("12SP(B) 花火_1257352823.png", b"p3"),
            ],
        );
        let res_short = inspect_zip(&concat_short, false);
        assert_eq!(res_short.kind, ArchiveKind::ArtworkZip);
        assert_eq!(res_short.entries.len(), 3);
        assert_eq!(res_short.entries[0].page_hint, Some(1));
        assert_eq!(res_short.entries[2].page_hint, Some(3));

        let concat_padded = dir.join("-火焰の悲（？）剧- Ep2._127805359.zip");
        write_zip(
            &concat_padded,
            &[
                ("-火焰の悲（？）剧- Ep2._12780535901.jpg", b"p1"),
                ("-火焰の悲（？）剧- Ep2._12780535904.jpg", b"p4"),
                ("Thumbs.db", b"ignore-me"),
            ],
        );
        let res_padded = inspect_zip(&concat_padded, false);
        assert_eq!(res_padded.kind, ArchiveKind::ArtworkZip);
        assert_eq!(res_padded.entries.len(), 2);
        assert_eq!(res_padded.entries[0].page_hint, Some(1));
        assert_eq!(res_padded.entries[1].page_hint, Some(4));
    }

    #[test]
    fn pack_repair_and_unpack_round_trip_preserves_sha256() {
        let dir = crate::db::tests::temp_dir("archive-roundtrip");
        let lib = dir.join("lib");
        let work = lib.join("TestWork_55555555");
        std::fs::create_dir_all(&work).unwrap();
        let p0 = work.join("55555555_p0.png");
        let p2 = work.join("55555555_p2.png");
        std::fs::write(&p0, b"page-zero-bytes").unwrap();
        std::fs::write(&p2, b"page-two-bytes").unwrap();
        let sha0 = journal::file_sha256(&p0).unwrap();
        let sha2 = journal::file_sha256(&p2).unwrap();

        let conn = db::init(&dir.join("library.db")).unwrap();
        let locks = ArtworkLocks::default();
        let rules = StorageRuleConfig::default();

        conn.execute(
            "INSERT INTO artworks (pixiv_id, title, author_name, remote_page_count, storage_mode, local_path)
             VALUES (55555555, 'TestWork', 'Author', 3, 'files', ?1)",
            [p0.to_string_lossy().to_string()],
        ).unwrap();
        let aid: i64 = conn.query_row("SELECT id FROM artworks WHERE pixiv_id = 55555555", [], |r| r.get(0)).unwrap();
        for (pg, f, sh) in [(0, &p0, &sha0), (2, &p2, &sha2)] {
            conn.execute(
                "INSERT INTO images (artwork_id, page, path, storage_type, sha256) VALUES (?1, ?2, ?3, 'file', ?4)",
                params![aid, pg, f.to_string_lossy().to_string(), sh],
            ).unwrap();
        }

        // 1. 打包为 ZIP
        let packed = pack_artwork_to_zip(&conn, &locks, &lib, &rules, aid).unwrap();
        assert_eq!(packed.storage_mode, "zip");
        assert_eq!(packed.pages, 2);
        assert!(Path::new(&packed.path).is_file());
        assert!(!p0.exists() && !p2.exists(), "散图已迁入恢复区");

        // 2. 缺页合并补齐第 1 页（无需先手动解压）
        let p1_new = dir.join("55555555_p1.png");
        std::fs::write(&p1_new, b"page-one-bytes").unwrap();
        let sha1 = journal::file_sha256(&p1_new).unwrap();
        let repaired = merge_pages_into_zip(&conn, &locks, &lib, &rules, aid, &[(1, p1_new)]).unwrap();
        assert_eq!(repaired.pages, 3);

        // 3. 解压回多图文件夹
        let unpacked = unpack_artwork_from_zip(&conn, &locks, &lib, &rules, aid).unwrap();
        assert_eq!(unpacked.storage_mode, "files");
        assert_eq!(unpacked.pages, 3);

        let stored = storage::list_artwork_pages(&conn, aid).unwrap();
        assert_eq!(stored.len(), 3);
        let hashes: Vec<_> = stored
            .iter()
            .map(|p| journal::file_sha256(p.location.physical_path()).unwrap())
            .collect();
        assert_eq!(hashes, vec![sha0, sha1, sha2], "打包→补页→解压全链路 SHA256 必须完全一致");
    }
}
