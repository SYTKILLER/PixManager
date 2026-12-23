//! 崩溃可恢复的文件操作引擎（FileOpJournal）与作品级互斥锁。
//!
//! 严格落实审查报告 P0-03 与数据安全原则：
//! - 所有移动/重命名/复制/打包/解包/淘汰均先记录 SQLite 持久化操作日志；
//! - 分阶段推进：`planned -> staging -> verified -> committed -> cleaned`（或 `rolled_back`）；
//! - 原文件绝不静默硬删除，而是先转移至恢复区（复制模式下源目录零修改）；
//! - 支持程序异常退出后的自动检测与幂等恢复，以及按 `job_id` 撤销操作。

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{AppError, AppResult};

/// 作品级互斥锁集合：确保下载、扫描、整理、打包、解包不会同时修改同一作品。
#[derive(Default, Clone)]
pub struct ArtworkLocks(Arc<Mutex<HashSet<i64>>>);

pub struct ArtworkLockGuard {
    locks: ArtworkLocks,
    pixiv_id: i64,
}

impl Drop for ArtworkLockGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.locks.0.lock() {
            set.remove(&self.pixiv_id);
        }
    }
}

impl ArtworkLocks {
    /// 尝试获取某个作品的独占操作锁；若该作品正在被其他任务修改则返回错误。
    pub fn try_lock(&self, pixiv_id: i64) -> AppResult<ArtworkLockGuard> {
        let mut set = self
            .0
            .lock()
            .map_err(|_| AppError::internal("作品锁状态异常"))?;
        if !set.insert(pixiv_id) {
            return Err(AppError::invalid(format!(
                "作品 {pixiv_id} 正在被其他任务处理，请稍后再试"
            )));
        }
        Ok(ArtworkLockGuard {
            locks: self.clone(),
            pixiv_id,
        })
    }
}

/// 流式计算文件 SHA256（64KB 缓冲，避免大文件峰值内存飙升）。
pub fn file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileOpType {
    Move,
    Copy,
    Rename,
    PackZip,
    UnpackZip,
    RepairZip,
    TrashDup,
}

impl FileOpType {
    pub fn as_str(self) -> &'static str {
        match self {
            FileOpType::Move => "move",
            FileOpType::Copy => "copy",
            FileOpType::Rename => "rename",
            FileOpType::PackZip => "pack_zip",
            FileOpType::UnpackZip => "unpack_zip",
            FileOpType::RepairZip => "repair_zip",
            FileOpType::TrashDup => "trash_dup",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecoveryReport {
    pub scanned: usize,
    pub completed: usize,
    pub rolled_back: usize,
    pub needs_attention: usize,
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UndoReport {
    pub restored: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

/// 记录一条 `planned` 操作，返回日志行 ID。
#[allow(clippy::too_many_arguments)]
pub fn record_planned(
    conn: &Connection,
    job_id: &str,
    op_type: FileOpType,
    pixiv_id: Option<i64>,
    src_path: &Path,
    staging_path: Option<&Path>,
    dst_path: Option<&Path>,
    recovery_path: Option<&Path>,
    expected_sha256: Option<&str>,
) -> AppResult<i64> {
    conn.execute(
        "INSERT INTO file_ops_journal
            (job_id, op_type, pixiv_id, src_path, staging_path, dst_path, recovery_path, expected_sha256, state)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'planned')",
        params![
            job_id,
            op_type.as_str(),
            pixiv_id,
            src_path.to_string_lossy().as_ref(),
            staging_path.map(|p| p.to_string_lossy().into_owned()),
            dst_path.map(|p| p.to_string_lossy().into_owned()),
            recovery_path.map(|p| p.to_string_lossy().into_owned()),
            expected_sha256,
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn set_state(
    conn: &Connection,
    op_id: i64,
    state: &str,
    error_message: Option<&str>,
) -> AppResult<()> {
    conn.execute(
        "UPDATE file_ops_journal
            SET state = ?2,
                error_message = ?3,
                updated_at = datetime('now')
          WHERE id = ?1",
        params![op_id, state, error_message],
    )?;
    Ok(())
}

/// 记录一条需要人工审核的冲突（绝不静默丢弃或覆盖）。
pub fn record_conflict(
    conn: &Connection,
    job_id: Option<&str>,
    pixiv_id: Option<i64>,
    conflict_type: &str,
    page: Option<i64>,
    paths: &[PathBuf],
    detail: &str,
) -> AppResult<i64> {
    let paths_json = serde_json::to_string(
        &paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".to_string());
    conn.execute(
        "INSERT INTO file_conflicts (job_id, pixiv_id, conflict_type, page, paths_json, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![job_id, pixiv_id, conflict_type, page, paths_json, detail],
    )?;
    Ok(conn.last_insert_rowid())
}

/// 复制文件到目标路径并刷新落盘（fsync），随后核对字节数与 SHA256。
fn copy_and_verify(src: &Path, staging: &Path, expected_sha256: &str) -> AppResult<()> {
    if let Some(parent) = staging.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut reader = std::fs::File::open(src)?;
    let mut writer = std::fs::File::create(staging)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
    }
    writer.sync_all()?;
    drop(writer);
    let actual = format!("{:x}", hasher.finalize());
    if actual != expected_sha256 {
        let _ = std::fs::remove_file(staging);
        return Err(AppError::internal(format!(
            "文件校验失败：期望 {expected_sha256}，实际 {actual}"
        )));
    }
    Ok(())
}

/// 将文件移至目标路径（同盘优先原子 `rename`，跨盘自动回退 copy+verify+remove_src）。
fn move_file_verified(src: &Path, dst: &Path, expected_sha256: &str) -> AppResult<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let tmp = dst.with_extension(format!(
        "{}.pixmgr-tmp",
        dst.extension()
            .and_then(|e| e.to_str())
            .unwrap_or("bin")
    ));
    copy_and_verify(src, &tmp, expected_sha256)?;
    std::fs::rename(&tmp, dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        AppError::from(e)
    })?;
    std::fs::remove_file(src)?;
    Ok(())
}

/// 计算不冲突的临时 staging 文件路径（位于目标同目录，确保提交阶段原子 rename）。
pub fn staging_path_for(dst: &Path, op_tag: &str) -> PathBuf {
    let parent = dst.parent().unwrap_or_else(|| Path::new(""));
    let name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("payload");
    parent.join(format!(".{name}.{op_tag}.pixmgr-staging"))
}

/// 原子化执行单个文件的「复制」或「移动/重命名」（带完整的日志、校验与恢复区）。
///
/// - **copy_only = true**：绝不修改 `src`（满足复制模式零侵入原则）。
/// - **copy_only = false**：校验 `dst` 落盘成功后，将 `src` 转移至 `recovery_path`（非直接硬删）。
#[allow(clippy::too_many_arguments)]
pub fn execute_file_transfer(
    conn: &Connection,
    job_id: &str,
    op_type: FileOpType,
    pixiv_id: Option<i64>,
    src: &Path,
    dst: &Path,
    recovery_root: Option<&Path>,
    copy_only: bool,
) -> AppResult<i64> {
    if !src.is_file() {
        return Err(AppError::not_found(format!("源文件不存在：{}", src.display())));
    }
    if src == dst {
        // 幂等：原地无须移动
        return Ok(0);
    }
    let sha = file_sha256(src)?;

    // 若目标已存在：内容完全一致则视作幂等完成；不同则严禁覆盖，写入冲突表！
    if dst.exists() {
        let dst_sha = file_sha256(dst)?;
        if dst_sha == sha {
            if !copy_only {
                let rec = recovery_root.map(|r| {
                    let name = src.file_name().unwrap_or_default();
                    r.join(job_id).join(format!("{}_{}", sha.get(..8).unwrap_or("dup"), name.to_string_lossy()))
                });
                let op_id = record_planned(conn, job_id, op_type, pixiv_id, src, None, Some(dst), rec.as_deref(), Some(&sha))?;
                set_state(conn, op_id, "committed", None)?;
                if let Some(rec_path) = rec.as_deref() {
                    move_file_verified(src, rec_path, &sha)?;
                }
                set_state(conn, op_id, "cleaned", None)?;
                return Ok(op_id);
            }
            return Ok(0);
        }
        record_conflict(
            conn,
            Some(job_id),
            pixiv_id,
            "naming_collision",
            None,
            &[src.to_path_buf(), dst.to_path_buf()],
            "目标位置已存在内容不同的同名文件，已阻止覆盖",
        )?;
        return Err(AppError::invalid(format!(
            "目标文件已存在且内容不同，已阻止覆盖：{}",
            dst.display()
        )));
    }

    let staging = staging_path_for(dst, job_id);
    let recovery = if copy_only {
        None
    } else {
        recovery_root.map(|r| {
            let name = src.file_name().unwrap_or_default();
            r.join(job_id)
                .join(format!("{}_{}", sha.get(..8).unwrap_or("orig"), name.to_string_lossy()))
        })
    };

    let op_id = record_planned(
        conn,
        job_id,
        op_type,
        pixiv_id,
        src,
        Some(&staging),
        Some(dst),
        recovery.as_deref(),
        Some(&sha),
    )?;

    // 阶段 1 & 2：写入 staging 临时文件并校验 SHA256
    set_state(conn, op_id, "staging", None)?;
    if let Err(err) = copy_and_verify(src, &staging, &sha) {
        let _ = std::fs::remove_file(&staging);
        set_state(conn, op_id, "failed", Some(&err.message))?;
        return Err(err);
    }
    set_state(conn, op_id, "verified", None)?;

    // 阶段 3：原子提交 staging -> dst
    if let Err(err) = std::fs::rename(&staging, dst) {
        let _ = std::fs::remove_file(&staging);
        set_state(conn, op_id, "failed", Some(&err.to_string()))?;
        return Err(err.into());
    }
    set_state(conn, op_id, "committed", None)?;

    // 阶段 4：非复制模式下，将源文件转移至恢复区（永不静默硬删）
    if !copy_only {
        if let Some(rec_path) = recovery.as_deref() {
            move_file_verified(src, rec_path, &sha)?;
        }
    }
    set_state(conn, op_id, "cleaned", None)?;
    Ok(op_id)
}

/// 启动时或新任务前检测并幂等恢复未完成的文件操作（崩溃/断电恢复）。
pub fn recover_incomplete_ops(conn: &Connection) -> AppResult<RecoveryReport> {
    let mut stmt = conn.prepare(
        "SELECT id, job_id, op_type, src_path, staging_path, dst_path, recovery_path, expected_sha256, state
           FROM file_ops_journal
          WHERE state IN ('planned', 'staging', 'verified', 'committed')
          ORDER BY id ASC",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut report = RecoveryReport {
        scanned: rows.len(),
        ..Default::default()
    };

    for (id, _job_id, op_type, src_s, staging_s, dst_s, rec_s, sha_s, state) in rows {
        let src = PathBuf::from(&src_s);
        let staging = staging_s.map(PathBuf::from);
        let dst = dst_s.map(PathBuf::from);
        let rec = rec_s.map(PathBuf::from);

        match state.as_str() {
            "planned" | "staging" | "verified" => {
                // 未正式提交到 dst：安全清理 staging 临时文件，保留原文件
                if let Some(st) = staging.as_deref() {
                    if st.is_file() {
                        let _ = std::fs::remove_file(st);
                    }
                }
                set_state(conn, id, "rolled_back", Some("启动恢复：未提交操作已回滚，原文件保留"))?;
                report.rolled_back += 1;
            }
            "committed" => {
                let dst_ok = match (dst.as_deref(), sha_s.as_deref()) {
                    (Some(d), Some(expected)) if d.is_file() => {
                        file_sha256(d).is_ok_and(|actual| actual == expected)
                    }
                    (Some(d), None) => d.is_file(),
                    _ => false,
                };
                if dst_ok {
                    if op_type != "copy" && src.is_file() {
                        if let (Some(rec_path), Some(expected)) = (rec.as_deref(), sha_s.as_deref()) {
                            if let Err(err) = move_file_verified(&src, rec_path, expected) {
                                report.needs_attention += 1;
                                report.messages.push(format!("操作 #{id} 移入恢复区失败：{}", err.message));
                                continue;
                            }
                        }
                    }
                    set_state(conn, id, "cleaned", Some("启动恢复：目标已校验完整并收尾"))?;
                    report.completed += 1;
                } else if src.exists() {
                    // 目标缺失或校验失败，但源文件仍在：安全回滚
                    if let Some(d) = dst.as_deref() {
                        if d.is_file() {
                            let _ = std::fs::remove_file(d);
                        }
                    }
                    set_state(conn, id, "rolled_back", Some("启动恢复：目标校验未通过，原文件完整保留"))?;
                    report.rolled_back += 1;
                } else {
                    report.needs_attention += 1;
                    report.messages.push(format!(
                        "操作 #{id} 需要人工检查：目标未通过校验且源路径不存在（{}）",
                        src.display()
                    ));
                }
            }
            _ => {}
        }
    }

    Ok(report)
}

/// 撤销某个批次（按 ID 逆序把已完成的移动/重命名/隔离从恢复区还原，绝不覆盖冲突文件）。
pub fn undo_job(conn: &Connection, job_id: &str) -> AppResult<UndoReport> {
    let mut stmt = conn.prepare(
        "SELECT id, op_type, src_path, dst_path, recovery_path, expected_sha256
           FROM file_ops_journal
          WHERE job_id = ?1 AND state = 'cleaned'
          ORDER BY id DESC",
    )?;
    let rows = stmt
        .query_map([job_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut report = UndoReport::default();
    for (id, op_type, src_s, dst_s, rec_s, sha_s) in rows {
        let src = PathBuf::from(&src_s);
        let dst = dst_s.map(PathBuf::from);
        let rec = rec_s.map(PathBuf::from);

        if op_type == "copy" {
            // 复制操作从未改动源文件，撤销时不删除用户目标副本（避免误伤）
            report.skipped += 1;
            continue;
        }
        if src.exists() {
            report.skipped += 1;
            report.errors.push(format!("操作 #{id} 跳过撤销：原路径已存在文件 {}", src.display()));
            continue;
        }
        let restore_from = rec
            .as_deref()
            .filter(|p| p.is_file())
            .or_else(|| dst.as_deref().filter(|p| p.is_file()));
        let Some(from) = restore_from else {
            report.skipped += 1;
            report.errors.push(format!("操作 #{id} 无法撤销：恢复区与目标均找不到文件"));
            continue;
        };
        let expected = match sha_s {
            Some(s) => s,
            None => match file_sha256(from) {
                Ok(s) => s,
                Err(e) => {
                    report.errors.push(format!("操作 #{id} 校验失败：{e}"));
                    continue;
                }
            },
        };
        match move_file_verified(from, &src, &expected) {
            Ok(()) => {
                // 如果从恢复区还原，且 dst 仍是本操作生成的副本，则清理副本至恢复区保留目录或移除临时产物
                if let (Some(r), Some(d)) = (rec.as_deref(), dst.as_deref()) {
                    if from == r && d.is_file() && file_sha256(d).is_ok_and(|h| h == expected) {
                        let _ = std::fs::remove_file(d);
                    }
                }
                set_state(conn, id, "rolled_back", Some("已由用户撤销"))?;
                report.restored += 1;
            }
            Err(err) => {
                report.errors.push(format!("操作 #{id} 撤销失败：{}", err.message));
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn setup() -> (PathBuf, db::LibraryConnection) {
        let dir = crate::db::tests::temp_dir("journal");
        let conn = db::init(&dir.join("library.db")).unwrap();
        (dir, conn)
    }

    #[test]
    fn move_uses_recovery_and_supports_undo() {
        let (dir, conn) = setup();
        let src = dir.join("src/a.jpg");
        let dst = dir.join("dst/b.jpg");
        let rec_root = dir.join("dst/.pixmanager_recovery");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, b"original-bytes").unwrap();

        let op_id = execute_file_transfer(
            &conn,
            "job-1",
            FileOpType::Move,
            Some(12345678),
            &src,
            &dst,
            Some(&rec_root),
            false,
        )
        .unwrap();
        assert!(op_id > 0);
        assert!(!src.exists(), "移动后原路径应已迁出");
        assert_eq!(std::fs::read(&dst).unwrap(), b"original-bytes");

        // 恢复区保留了一份原文件，并未硬删除
        let rec_path: String = conn
            .query_row("SELECT recovery_path FROM file_ops_journal WHERE id = ?1", [op_id], |r| r.get(0))
            .unwrap();
        assert!(Path::new(&rec_path).is_file(), "原文件必须保留在恢复区");

        // 撤销操作：还原到原路径
        let undo = undo_job(&conn, "job-1").unwrap();
        assert_eq!(undo.restored, 1);
        assert_eq!(std::fs::read(&src).unwrap(), b"original-bytes");
    }

    #[test]
    fn copy_mode_never_touches_source() {
        let (dir, conn) = setup();
        let src = dir.join("src/keep.jpg");
        let dst = dir.join("dst/keep.jpg");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, b"untouched").unwrap();

        execute_file_transfer(
            &conn,
            "job-copy",
            FileOpType::Copy,
            Some(87654321),
            &src,
            &dst,
            None,
            true,
        )
        .unwrap();
        assert_eq!(std::fs::read(&src).unwrap(), b"untouched");
        assert_eq!(std::fs::read(&dst).unwrap(), b"untouched");
    }

    #[test]
    fn refuses_overwrite_on_conflicting_destination_and_records_conflict() {
        let (dir, conn) = setup();
        let src = dir.join("src.jpg");
        let dst = dir.join("dst.jpg");
        std::fs::write(&src, b"version-1").unwrap();
        std::fs::write(&dst, b"version-2").unwrap();

        let err = execute_file_transfer(
            &conn,
            "job-col",
            FileOpType::Move,
            Some(11111111),
            &src,
            &dst,
            Some(&dir.join("rec")),
            false,
        )
        .unwrap_err();
        assert!(err.message.contains("内容不同"));
        assert_eq!(std::fs::read(&src).unwrap(), b"version-1");
        assert_eq!(std::fs::read(&dst).unwrap(), b"version-2");

        let conflicts: i64 = conn
            .query_row("SELECT COUNT(*) FROM file_conflicts WHERE conflict_type = 'naming_collision'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(conflicts, 1);
    }

    #[test]
    fn recovers_staging_and_committed_crashes_idempotently() {
        let (dir, conn) = setup();
        let src1 = dir.join("src1.jpg");
        let dst1 = dir.join("dst1.jpg");
        let staging1 = staging_path_for(&dst1, "crash");
        std::fs::write(&src1, b"s1").unwrap();
        std::fs::write(&staging1, b"partial").unwrap();
        let op1 = record_planned(&conn, "crash", FileOpType::Move, Some(1), &src1, Some(&staging1), Some(&dst1), None, None).unwrap();
        set_state(&conn, op1, "staging", None).unwrap();

        let src2 = dir.join("src2.jpg");
        let dst2 = dir.join("dst2.jpg");
        let rec2 = dir.join("rec/src2.jpg");
        std::fs::write(&src2, b"s2").unwrap();
        std::fs::write(&dst2, b"s2").unwrap();
        let sha2 = file_sha256(&src2).unwrap();
        let op2 = record_planned(&conn, "crash", FileOpType::Move, Some(2), &src2, None, Some(&dst2), Some(&rec2), Some(&sha2)).unwrap();
        set_state(&conn, op2, "committed", None).unwrap();

        let report = recover_incomplete_ops(&conn).unwrap();
        assert_eq!(report.scanned, 2);
        assert_eq!(report.rolled_back, 1);
        assert_eq!(report.completed, 1);
        assert!(!staging1.exists(), "孤立临时文件应被清理");
        assert!(src1.is_file(), "未提交操作的源文件必须保留");
        assert!(!src2.exists(), "已提交且校验通过的源文件应已转入恢复区");
        assert!(rec2.is_file());
        assert_eq!(std::fs::read(&dst2).unwrap(), b"s2");

        // 幂等再跑一次
        let again = recover_incomplete_ops(&conn).unwrap();
        assert_eq!(again.scanned, 0);
    }

    #[test]
    fn artwork_lock_prevents_concurrent_mutation() {
        let locks = ArtworkLocks::default();
        let _g1 = locks.try_lock(42).unwrap();
        assert!(locks.try_lock(42).is_err());
        assert!(locks.try_lock(43).is_ok());
        drop(_g1);
        assert!(locks.try_lock(42).is_ok());
    }
}
