//! ZIP 归档打包/解包与存储命名规则 IPC 命令。

use std::path::PathBuf;

use serde::Serialize;
use tauri::State;

use crate::commands::{settings, subs};
use crate::core::archive::{self, ArchiveOpReport};
use crate::core::journal::ArtworkLocks;
use crate::core::template::StorageRuleConfig;
use crate::error::{AppError, AppResult};
use crate::platform::paths;

const RULES_FILE_NAME: &str = "storage_rules.json";

fn rules_path() -> AppResult<PathBuf> {
    Ok(paths::data_dir()?.join(RULES_FILE_NAME))
}

pub fn load_rules() -> AppResult<StorageRuleConfig> {
    let path = rules_path()?;
    if !path.is_file() {
        return Ok(StorageRuleConfig::default());
    }
    let raw = std::fs::read_to_string(&path)?;
    let cfg: StorageRuleConfig = serde_json::from_str(&raw)
        .map_err(|e| AppError::internal(format!("存储规则文件解析失败：{e}")))?;
    Ok(cfg)
}

#[derive(Debug, Clone, Serialize)]
pub struct ReorgImpactPreview {
    pub eligible_to_pack: usize,
    pub eligible_to_unpack: usize,
    pub total_zip_artworks: usize,
    pub total_multi_file_artworks: usize,
}

#[tauri::command]
pub async fn archive_get_rules() -> AppResult<StorageRuleConfig> {
    load_rules()
}

#[tauri::command]
pub async fn archive_save_rules(config: StorageRuleConfig) -> AppResult<StorageRuleConfig> {
    config.validate()?;
    let path = rules_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let raw = serde_json::to_string_pretty(&config)
        .map_err(|e| AppError::internal(format!("序列化存储规则失败：{e}")))?;
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    use std::io::Write;
    tmp.write_all(raw.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| e.error)?;
    Ok(config)
}

#[tauri::command]
pub async fn archive_preview_reorg() -> AppResult<ReorgImpactPreview> {
    tauri::async_runtime::spawn_blocking(|| {
        let rules = load_rules()?;
        let conn = subs::open_library()?;
        let mut stmt = conn.prepare(
            "SELECT COALESCE(a.storage_mode, 'files'), COUNT(i.id)
               FROM artworks a
               LEFT JOIN images i ON i.artwork_id = a.id
              WHERE a.pixiv_id > 0
              GROUP BY a.id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, usize>(1)?)))?;
        let mut preview = ReorgImpactPreview {
            eligible_to_pack: 0,
            eligible_to_unpack: 0,
            total_zip_artworks: 0,
            total_multi_file_artworks: 0,
        };
        for row in rows {
            let (mode, cnt) = row?;
            if mode == "zip" {
                preview.total_zip_artworks += 1;
                if !rules.should_auto_zip(cnt) {
                    preview.eligible_to_unpack += 1;
                }
            } else if cnt >= 2 {
                preview.total_multi_file_artworks += 1;
                if rules.should_auto_zip(cnt) {
                    preview.eligible_to_pack += 1;
                }
            }
        }
        Ok(preview)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn archive_pack_artwork(
    locks: State<'_, ArtworkLocks>,
    artwork_id: i64,
) -> AppResult<ArchiveOpReport> {
    let locks = locks.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let rules = load_rules()?;
        let root = settings::image_source_dir()?
            .ok_or_else(|| AppError::invalid("尚未配置本地图片目录"))?;
        let conn = subs::open_library()?;
        archive::pack_artwork_to_zip(&conn, &locks, std::path::Path::new(&root), &rules, artwork_id)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}

#[tauri::command]
pub async fn archive_unpack_artwork(
    locks: State<'_, ArtworkLocks>,
    artwork_id: i64,
) -> AppResult<ArchiveOpReport> {
    let locks = locks.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let rules = load_rules()?;
        let root = settings::image_source_dir()?
            .ok_or_else(|| AppError::invalid("尚未配置本地图片目录"))?;
        let conn = subs::open_library()?;
        archive::unpack_artwork_from_zip(
            &conn,
            &locks,
            std::path::Path::new(&root),
            &rules,
            artwork_id,
        )
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}
