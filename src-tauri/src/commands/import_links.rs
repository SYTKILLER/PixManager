//! 聊天记录 / 文本文档批量链接解析与完整性查重 IPC 命令。

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::commands::{settings, subs};
use crate::core::integrity::{self, ArtworkIntegrityReport};
use crate::core::link_import;
use crate::core::page_index::PageBasePreference;
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Deserialize)]
pub struct ImportParseLinksRequest {
    pub text: Option<String>,
    pub file_path: Option<String>,
    #[serde(default)]
    pub include_bare_ids: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportLinksPreview {
    pub raw_matches: usize,
    pub duplicates_removed: usize,
    pub unique_count: usize,
    pub items: Vec<ArtworkIntegrityReport>,
    pub library_root_missing: bool,
}

#[tauri::command]
pub async fn import_parse_links(request: ImportParseLinksRequest) -> AppResult<ImportLinksPreview> {
    tauri::async_runtime::spawn_blocking(move || {
        let extracted = if let Some(fp) = request.file_path.as_deref().filter(|s| !s.trim().is_empty()) {
            link_import::extract_from_file(Path::new(fp), request.include_bare_ids)
                .map_err(|e| AppError::internal(format!("读取导入文件失败：{e}")))?
        } else if let Some(txt) = request.text.as_deref() {
            link_import::extract_from_text(txt, request.include_bare_ids)
        } else {
            return Err(AppError::invalid("请粘贴文本或选择要导入的文件"));
        };

        let conn = subs::open_library()?;
        let library_root = settings::image_source_dir().ok().flatten();
        let library_root_missing = library_root.is_none();
        let items = integrity::check_batch_integrity(
            &conn,
            &extracted.ids,
            &HashMap::new(),
            library_root.as_deref().map(Path::new),
            PageBasePreference::Unknown,
        )?;

        Ok(ImportLinksPreview {
            raw_matches: extracted.raw_matches,
            duplicates_removed: extracted.duplicates_removed,
            unique_count: extracted.ids.len(),
            items,
            library_root_missing,
        })
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
}
