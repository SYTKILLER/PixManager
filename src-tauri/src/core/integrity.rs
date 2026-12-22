//! 精细作品完整性检查服务（IntegrityService）。
//!
//! 解决审查报告 P1-01 / P1-02：
//! - 彻底分离 `remote_page_count`（远端权威总页数）与本地文件数量，不把旧库默认 `page_count=1` 当真相；
//! - 兼容普通文件（`storage_type='file'`）与 ZIP 归档（`storage_type='zip'`）；
//! - 遇到存储目录离线、页码歧义、作品已删等状态时绝不误判为“未下载”或诱导覆盖/重下。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::page_index::{ObservedPage, PageBaseDecision, PageBasePreference, classify_pages};
use crate::error::AppResult;

/// 细粒度作品完整性状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArtworkIntegrityStatus {
    /// 本地无记录且无有效存档 → 默认勾选下载。
    NotDownloaded,
    /// 本地经远端页数核验完整齐全 → 默认跳过。
    AlreadyComplete,
    /// 确认缺页（已知远端总页数且页码无歧义）→ 默认勾选补齐。
    ConfirmedMissingPages {
        local_pages: usize,
        remote_total: i64,
        missing_pages: Vec<i64>,
    },
    /// 本地有文件，但缺少远端权威总页数 → 提示待在线核验。
    RemoteCountUnknown { local_pages: usize },
    /// 本地存在显式页码且无法区分 0-based 缺 p0 与 1-based → 暂停自动补齐，待确认。
    PageAmbiguous {
        local_pages: usize,
        reason: String,
    },
    /// 本地文件缺失、空文件或归档损坏 → 提示修复。
    FileCorrupted { detail: String },
    /// 存储目录离线 / 不可读取 → 暂停判断，严禁触发批量重下。
    StorageOffline { root: String },
    /// 在线已删除或不可访问，本地存档保留。
    WorkUnavailable { has_local_files: bool },
    /// 正在下载中。
    Running,
    /// 已在持久化队列等待中。
    InQueue,
}

impl ArtworkIntegrityStatus {
    /// 是否适合在批量确认弹窗中默认勾选。
    pub fn default_selected(&self) -> bool {
        matches!(
            self,
            ArtworkIntegrityStatus::NotDownloaded
                | ArtworkIntegrityStatus::ConfirmedMissingPages { .. }
        )
    }
}

/// 单个作品的完整性检查报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtworkIntegrityReport {
    pub pixiv_id: i64,
    pub status: ArtworkIntegrityStatus,
    pub storage_mode: Option<String>,
    pub remote_page_count: Option<i64>,
    pub local_valid_pages: usize,
    pub page_decision: Option<PageBaseDecision>,
}

#[derive(Debug, Clone)]
struct ArtworkRow {
    id: i64,
    pixiv_id: i64,
    pixiv_status: String,
    remote_page_count: Option<i64>,
    storage_mode: String,
}

#[derive(Debug, Clone)]
struct ImageRow {
    page: i64,
    path: String,
    storage_type: String,
    archive_path: Option<String>,
    entry_path: Option<String>,
    sha256: Option<String>,
}

/// 判断存储根目录是否可用（离线/未挂载磁盘/权限不可读时返回 `false`）。
pub fn is_storage_root_accessible(root: Option<&Path>) -> bool {
    match root {
        None => true,
        Some(path) => path.is_dir() && std::fs::read_dir(path).is_ok(),
    }
}

fn verify_image_present(row: &ImageRow) -> Result<(), String> {
    if row.storage_type == "zip" {
        let Some(archive) = row.archive_path.as_deref().filter(|s| !s.is_empty()) else {
            return Err(format!("第 {} 页缺少 ZIP 归档路径记录", row.page));
        };
        let path = Path::new(archive);
        let meta = std::fs::metadata(path)
            .map_err(|_| format!("ZIP 归档不存在或无法访问：{archive}"))?;
        if meta.len() == 0 {
            return Err(format!("ZIP 归档为空文件：{archive}"));
        }
        if row.entry_path.as_deref().is_none_or(str::is_empty) {
            return Err(format!("第 {} 页缺少 ZIP 条目路径记录", row.page));
        }
        Ok(())
    } else {
        let path = Path::new(&row.path);
        let meta = std::fs::metadata(path)
            .map_err(|_| format!("图片文件不存在或无法访问：{}", row.path))?;
        if meta.len() == 0 {
            return Err(format!("图片文件为空：{}", row.path));
        }
        Ok(())
    }
}

fn evaluate_single(
    pixiv_id: i64,
    artwork: Option<&ArtworkRow>,
    images: &[ImageRow],
    queue_state: Option<&str>,
    known_remote_page_count: Option<i64>,
    storage_root: Option<&Path>,
    storage_accessible: bool,
    source_pref: PageBasePreference,
) -> ArtworkIntegrityReport {
    if !storage_accessible {
        return ArtworkIntegrityReport {
            pixiv_id,
            status: ArtworkIntegrityStatus::StorageOffline {
                root: storage_root
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            },
            storage_mode: artwork.map(|a| a.storage_mode.clone()),
            remote_page_count: known_remote_page_count.or(artwork.and_then(|a| a.remote_page_count)),
            local_valid_pages: 0,
            page_decision: None,
        };
    }

    if let Some(q) = queue_state {
        let status = match q {
            "running" | "verifying" | "packing" => ArtworkIntegrityStatus::Running,
            _ => ArtworkIntegrityStatus::InQueue,
        };
        return ArtworkIntegrityReport {
            pixiv_id,
            status,
            storage_mode: artwork.map(|a| a.storage_mode.clone()),
            remote_page_count: known_remote_page_count.or(artwork.and_then(|a| a.remote_page_count)),
            local_valid_pages: images.len(),
            page_decision: None,
        };
    }

    let Some(art) = artwork else {
        return ArtworkIntegrityReport {
            pixiv_id,
            status: ArtworkIntegrityStatus::NotDownloaded,
            storage_mode: None,
            remote_page_count: known_remote_page_count,
            local_valid_pages: 0,
            page_decision: None,
        };
    };

    let remote_total = known_remote_page_count.or(art.remote_page_count);
    let is_deleted = art.pixiv_status.eq_ignore_ascii_case("deleted");

    if images.is_empty() {
        return ArtworkIntegrityReport {
            pixiv_id,
            status: if is_deleted {
                ArtworkIntegrityStatus::WorkUnavailable {
                    has_local_files: false,
                }
            } else {
                ArtworkIntegrityStatus::NotDownloaded
            },
            storage_mode: Some(art.storage_mode.clone()),
            remote_page_count: remote_total,
            local_valid_pages: 0,
            page_decision: None,
        };
    }

    // 校验每一页物理文件是否真实存在且非空
    let mut corrupted: Option<String> = None;
    for img in images {
        if let Err(err) = verify_image_present(img) {
            corrupted = Some(err);
            break;
        }
    }
    if let Some(detail) = corrupted {
        return ArtworkIntegrityReport {
            pixiv_id,
            status: ArtworkIntegrityStatus::FileCorrupted { detail },
            storage_mode: Some(art.storage_mode.clone()),
            remote_page_count: remote_total,
            local_valid_pages: images.len(),
            page_decision: None,
        };
    }

    // 已删除作品但本地文件完整有效 → 保护本地存档
    if is_deleted {
        return ArtworkIntegrityReport {
            pixiv_id,
            status: ArtworkIntegrityStatus::WorkUnavailable {
                has_local_files: true,
            },
            storage_mode: Some(art.storage_mode.clone()),
            remote_page_count: remote_total,
            local_valid_pages: images.len(),
            page_decision: None,
        };
    }

    // 页码基数可信度判断：单行 page==0 且没有显式页码后缀视为非歧义单图；
    // 多页若不含 0，则通过 classify_pages 判断是否确认 1-based 或存在歧义。
    let has_zero = images.iter().any(|i| i.page == 0);
    let has_explicit = images.len() > 1 || !has_zero;
    let observed: Vec<ObservedPage> = images
        .iter()
        .map(|i| ObservedPage {
            page: i.page,
            has_explicit_page: has_explicit,
            sha256: i.sha256.clone(),
        })
        .collect();
    let decision = classify_pages(&observed, remote_total, source_pref, None);

    let Some(total) = remote_total else {
        return ArtworkIntegrityReport {
            pixiv_id,
            status: match &decision {
                PageBaseDecision::Ambiguous { reason } => ArtworkIntegrityStatus::PageAmbiguous {
                    local_pages: images.len(),
                    reason: reason.clone(),
                },
                _ => ArtworkIntegrityStatus::RemoteCountUnknown {
                    local_pages: images.len(),
                },
            },
            storage_mode: Some(art.storage_mode.clone()),
            remote_page_count: None,
            local_valid_pages: images.len(),
            page_decision: Some(decision),
        };
    };

    let Some(shift) = decision.safe_shift() else {
        let reason = match &decision {
            PageBaseDecision::Ambiguous { reason } => reason.clone(),
            _ => "页码存在歧义".to_string(),
        };
        return ArtworkIntegrityReport {
            pixiv_id,
            status: ArtworkIntegrityStatus::PageAmbiguous {
                local_pages: images.len(),
                reason,
            },
            storage_mode: Some(art.storage_mode.clone()),
            remote_page_count: Some(total),
            local_valid_pages: images.len(),
            page_decision: Some(decision),
        };
    };

    let normalized_pages: BTreeSet<i64> = images.iter().map(|i| i.page + shift).collect();
    let missing_pages: Vec<i64> = (0..total)
        .filter(|p| !normalized_pages.contains(p))
        .collect();

    let status = if missing_pages.is_empty() {
        ArtworkIntegrityStatus::AlreadyComplete
    } else {
        ArtworkIntegrityStatus::ConfirmedMissingPages {
            local_pages: normalized_pages.len(),
            remote_total: total,
            missing_pages,
        }
    };

    ArtworkIntegrityReport {
        pixiv_id,
        status,
        storage_mode: Some(art.storage_mode.clone()),
        remote_page_count: Some(total),
        local_valid_pages: normalized_pages.len(),
        page_decision: Some(decision),
    }
}

/// 批量检查一批作品的完整性（一次性查询 DB，避免 N+1 性能退化）。
pub fn check_batch_integrity(
    conn: &Connection,
    pixiv_ids: &[i64],
    known_remote_counts: &HashMap<i64, i64>,
    storage_root: Option<&Path>,
    source_pref: PageBasePreference,
) -> AppResult<Vec<ArtworkIntegrityReport>> {
    if pixiv_ids.is_empty() {
        return Ok(Vec::new());
    }

    let storage_accessible = is_storage_root_accessible(storage_root);
    let unique_ids: Vec<i64> = {
        let mut seen = HashSet::new();
        pixiv_ids.iter().copied().filter(|id| seen.insert(*id)).collect()
    };

    let mut artworks_by_pid: HashMap<i64, ArtworkRow> = HashMap::new();
    let mut images_by_aid: HashMap<i64, Vec<ImageRow>> = HashMap::new();
    let mut queue_by_pid: HashMap<i64, String> = HashMap::new();

    if storage_accessible {
        // 分块查询，防止超过 SQLite 绑定参数上限（默认 999/32766）
        for chunk in unique_ids.chunks(500) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let params_iter = rusqlite::params_from_iter(chunk.iter());

            let art_sql = format!(
                "SELECT id, pixiv_id, COALESCE(pixiv_status, 'active'), remote_page_count,
                        COALESCE(storage_mode, 'files')
                   FROM artworks
                  WHERE pixiv_id IN ({placeholders})"
            );
            let mut stmt = conn.prepare(&art_sql)?;
            let rows = stmt.query_map(params_iter, |r| {
                Ok(ArtworkRow {
                    id: r.get(0)?,
                    pixiv_id: r.get(1)?,
                    pixiv_status: r.get(2)?,
                    remote_page_count: r.get(3)?,
                    storage_mode: r.get(4)?,
                })
            })?;
            let mut chunk_aids = Vec::new();
            for row in rows {
                let art = row?;
                chunk_aids.push(art.id);
                artworks_by_pid.insert(art.pixiv_id, art);
            }

            if !chunk_aids.is_empty() {
                let aid_ph = std::iter::repeat_n("?", chunk_aids.len())
                    .collect::<Vec<_>>()
                    .join(",");
                let img_sql = format!(
                    "SELECT artwork_id, page, path, COALESCE(storage_type, 'file'),
                            archive_path, entry_path, sha256
                       FROM images
                      WHERE artwork_id IN ({aid_ph})
                      ORDER BY artwork_id, page"
                );
                let mut img_stmt = conn.prepare(&img_sql)?;
                let img_rows = img_stmt.query_map(rusqlite::params_from_iter(chunk_aids.iter()), |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        ImageRow {
                            page: r.get(1)?,
                            path: r.get(2)?,
                            storage_type: r.get(3)?,
                            archive_path: r.get(4)?,
                            entry_path: r.get(5)?,
                            sha256: r.get(6)?,
                        },
                    ))
                })?;
                for row in img_rows {
                    let (aid, img) = row?;
                    images_by_aid.entry(aid).or_default().push(img);
                }
            }

            let q_sql = format!(
                "SELECT pixiv_id, COALESCE(NULLIF(state, ''), status)
                   FROM download_queue
                  WHERE pixiv_id IN ({placeholders})
                    AND COALESCE(NULLIF(state, ''), status) NOT IN ('completed', 'cancelled', 'failed')"
            );
            let mut q_stmt = conn.prepare(&q_sql)?;
            let q_rows = q_stmt.query_map(rusqlite::params_from_iter(chunk.iter()), |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in q_rows {
                let (pid, state) = row?;
                queue_by_pid.insert(pid, state);
            }
        }
    }

    let reports = unique_ids
        .into_iter()
        .map(|pid| {
            let art = artworks_by_pid.get(&pid);
            let imgs = art
                .and_then(|a| images_by_aid.get(&a.id))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            evaluate_single(
                pid,
                art,
                imgs,
                queue_by_pid.get(&pid).map(String::as_str),
                known_remote_counts.get(&pid).copied(),
                storage_root,
                storage_accessible,
                source_pref,
            )
        })
        .collect();
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn write_bytes(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn setup_db() -> (std::path::PathBuf, db::LibraryConnection) {
        let dir = crate::db::tests::temp_dir("integrity");
        let conn = db::init(&dir.join("library.db")).unwrap();
        (dir, conn)
    }

    #[test]
    fn distinguishes_offline_storage_and_missing_and_queue_states() {
        let (dir, conn) = setup_db();
        let offline_root = dir.join("unmounted-drive");
        let reports = check_batch_integrity(&conn, &[100], &HashMap::new(), Some(&offline_root), PageBasePreference::Unknown).unwrap();
        assert!(matches!(reports[0].status, ArtworkIntegrityStatus::StorageOffline { .. }));
        assert!(!reports[0].status.default_selected());

        let online_root = dir.join("lib");
        std::fs::create_dir_all(&online_root).unwrap();
        conn.execute(
            "INSERT INTO download_queue (pixiv_id, status, state) VALUES (200, 'pending', 'running')",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO download_queue (pixiv_id, status, state) VALUES (201, 'pending', 'pending')",
            [],
        ).unwrap();

        let reports = check_batch_integrity(&conn, &[100, 200, 201], &HashMap::new(), Some(&online_root), PageBasePreference::Unknown).unwrap();
        assert_eq!(reports[0].status, ArtworkIntegrityStatus::NotDownloaded);
        assert!(reports[0].status.default_selected());
        assert_eq!(reports[1].status, ArtworkIntegrityStatus::Running);
        assert_eq!(reports[2].status, ArtworkIntegrityStatus::InQueue);
        assert!(!reports[2].status.default_selected());
    }

    #[test]
    fn separates_remote_page_count_from_legacy_local_page_count() {
        let (dir, conn) = setup_db();
        let lib = dir.join("lib");
        let p0 = lib.join("work_300.jpg");
        write_bytes(&p0, b"imgdata");

        // 模拟老库记录：page_count 默认 1，但 remote_page_count 为 NULL
        conn.execute(
            "INSERT INTO artworks (pixiv_id, title, page_count, remote_page_count) VALUES (300, 't', 1, NULL)",
            [],
        ).unwrap();
        let aid: i64 = conn.query_row("SELECT id FROM artworks WHERE pixiv_id = 300", [], |r| r.get(0)).unwrap();
        conn.execute(
            "INSERT INTO images (artwork_id, page, path) VALUES (?1, 0, ?2)",
            rusqlite::params![aid, p0.to_string_lossy().to_string()],
        ).unwrap();

        let r = check_batch_integrity(&conn, &[300], &HashMap::new(), Some(&lib), PageBasePreference::Unknown).unwrap();
        assert_eq!(r[0].status, ArtworkIntegrityStatus::RemoteCountUnknown { local_pages: 1 });
        assert!(!r[0].status.default_selected());
    }

    #[test]
    fn detects_missing_pages_complete_zip_and_ambiguous_1_based() {
        let (dir, conn) = setup_db();
        let lib = dir.join("lib");

        // 1) 确认缺页：远端 4 页，本地 0、2
        let f0 = lib.join("400_p0.jpg");
        let f2 = lib.join("400_p2.jpg");
        write_bytes(&f0, b"0");
        write_bytes(&f2, b"2");
        conn.execute(
            "INSERT INTO artworks (pixiv_id, title, remote_page_count) VALUES (400, 'miss', 4)",
            [],
        ).unwrap();
        let aid400: i64 = conn.query_row("SELECT id FROM artworks WHERE pixiv_id = 400", [], |r| r.get(0)).unwrap();
        conn.execute("INSERT INTO images (artwork_id, page, path) VALUES (?1, 0, ?2)", rusqlite::params![aid400, f0.to_string_lossy().to_string()]).unwrap();
        conn.execute("INSERT INTO images (artwork_id, page, path) VALUES (?1, 2, ?2)", rusqlite::params![aid400, f2.to_string_lossy().to_string()]).unwrap();

        // 2) ZIP 归档完整 3 页（storage_type='zip'）
        let zip_file = lib.join("500.zip");
        write_bytes(&zip_file, b"fakezipcontent");
        conn.execute(
            "INSERT INTO artworks (pixiv_id, title, remote_page_count, storage_mode) VALUES (500, 'zip', 3, 'zip')",
            [],
        ).unwrap();
        let aid500: i64 = conn.query_row("SELECT id FROM artworks WHERE pixiv_id = 500", [], |r| r.get(0)).unwrap();
        for p in 0..3 {
            conn.execute(
                "INSERT INTO images (artwork_id, page, path, storage_type, archive_path, entry_path)
                 VALUES (?1, ?2, ?3, 'zip', ?4, ?5)",
                rusqlite::params![aid500, p, format!("zip:500_p{p}.jpg"), zip_file.to_string_lossy().to_string(), format!("500_p{p}.jpg")],
            ).unwrap();
        }

        // 3) 歧义：远端 4 页，本地 1,2,3（无 p0）→ 必须标 PageAmbiguous，不得误报缺 p0！
        conn.execute(
            "INSERT INTO artworks (pixiv_id, title, remote_page_count) VALUES (600, 'amb', 4)",
            [],
        ).unwrap();
        let aid600: i64 = conn.query_row("SELECT id FROM artworks WHERE pixiv_id = 600", [], |r| r.get(0)).unwrap();
        for p in 1..=3 {
            let f = lib.join(format!("600_p{p}.jpg"));
            write_bytes(&f, b"x");
            conn.execute(
                "INSERT INTO images (artwork_id, page, path) VALUES (?1, ?2, ?3)",
                rusqlite::params![aid600, p, f.to_string_lossy().to_string()],
            ).unwrap();
        }

        let reports = check_batch_integrity(&conn, &[400, 500, 600], &HashMap::new(), Some(&lib), PageBasePreference::Unknown).unwrap();
        assert_eq!(
            reports[0].status,
            ArtworkIntegrityStatus::ConfirmedMissingPages {
                local_pages: 2,
                remote_total: 4,
                missing_pages: vec![1, 3],
            }
        );
        assert!(reports[0].status.default_selected());
        assert_eq!(reports[1].status, ArtworkIntegrityStatus::AlreadyComplete);
        assert!(!reports[1].status.default_selected());
        assert!(matches!(reports[2].status, ArtworkIntegrityStatus::PageAmbiguous { .. }));
        assert!(!reports[2].status.default_selected());
    }

    #[test]
    fn preserves_deleted_artwork_with_local_files_and_detects_corruption() {
        let (dir, conn) = setup_db();
        let lib = dir.join("lib");
        let f = lib.join("700.jpg");
        write_bytes(&f, b"alive");

        conn.execute(
            "INSERT INTO artworks (pixiv_id, title, pixiv_status, remote_page_count) VALUES (700, 'del', 'deleted', 1)",
            [],
        ).unwrap();
        let aid700: i64 = conn.query_row("SELECT id FROM artworks WHERE pixiv_id = 700", [], |r| r.get(0)).unwrap();
        conn.execute("INSERT INTO images (artwork_id, page, path) VALUES (?1, 0, ?2)", rusqlite::params![aid700, f.to_string_lossy().to_string()]).unwrap();

        conn.execute(
            "INSERT INTO artworks (pixiv_id, title, remote_page_count) VALUES (800, 'gone', 1)",
            [],
        ).unwrap();
        let aid800: i64 = conn.query_row("SELECT id FROM artworks WHERE pixiv_id = 800", [], |r| r.get(0)).unwrap();
        conn.execute("INSERT INTO images (artwork_id, page, path) VALUES (?1, 0, ?2)", rusqlite::params![aid800, lib.join("missing.jpg").to_string_lossy().to_string()]).unwrap();

        let reports = check_batch_integrity(&conn, &[700, 800], &HashMap::new(), Some(&lib), PageBasePreference::Unknown).unwrap();
        assert_eq!(
            reports[0].status,
            ArtworkIntegrityStatus::WorkUnavailable {
                has_local_files: true
            }
        );
        assert!(matches!(reports[1].status, ArtworkIntegrityStatus::FileCorrupted { .. }));
    }
}
