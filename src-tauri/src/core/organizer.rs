//! 非结构化本地图库整理工作台核心引擎（Stage 7）。
//!
//! 严格落实 GPT 审查报告的全部数据安全原则与用户需求：
//! - **P0-01**：基于 `page_index::classify_pages` 的页码基数可信度判定，存在歧义禁止自动重编号；
//! - **P0-02**：三层去重——仅精确 `SHA256` 一致允许自动合并；同页不同内容保留全部并写入冲突表；
//!   同作品不同页内容相同（如漫画重复帧）合法保留；分辨率/格式/体积仅作人工参考；
//! - **P0-03**：全流程经 `journal`（`file_ops_journal`）分阶段落盘、校验并移入恢复区，支持崩溃恢复与一键撤销；
//! - **P0-07**：前置路径规范化与重叠检测（不跟随符号链接/目录联接、拒绝源与输出目录重叠、跳过内部目录）；
//! - **P0-08**：`.zip` 先经 `archive::inspect_zip` 分类校验，非 `artwork_zip`（动图/损坏/加密/混合）原样保留；
//! - **复制模式零侵入**：`copy_only = true` 绝不修改源目录内任何文件（包括重复项、未识别项和空目录）；
//! - **冻结清单执行**：先 `build_plan`（Dry-Run）冻结全部操作与 `(size, mtime)` 快照，执行前再次核对防漂移。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::archive::{self, ArchiveKind};
use super::journal::{self, ArtworkLocks, FileOpType};
use super::naming;
use super::page_index::{self, ObservedPage, PageBaseDecision, PageBasePreference};
use super::storage;
use super::template::{NamingContext, StorageRuleConfig};
use crate::error::{AppError, AppResult};

const SUPPORTED_IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp"];
const MAX_SAMPLE_ITEMS: usize = 200;

/// 单个待整理的源目录配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceDirConfig {
    pub path: String,
    #[serde(default)]
    pub page_base: PageBasePreference,
}

/// 同作品同页内容不同时的冲突处理策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SamePageConflictPolicy {
    /// 默认保留像素尺寸（宽×高）更大的版本（同像素时保留体积更大者）；次优版本移动模式下进隔离区、复制模式下跳过。
    #[default]
    KeepLarger,
    /// 全部保留并记录冲突，跳过该作品待人工处理。
    KeepBoth,
}

/// 整理任务请求参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrganizeRequest {
    /// 源目录列表（至少一个）。
    pub sources: Vec<SourceDirConfig>,
    /// 目标整合输出目录（必须与所有源目录互不重叠）。
    pub output_dir: String,
    /// 未识别作品（无 Pixiv ID）的归集目标目录（如 `E:\Pictures\Pixiv\UnSorted`）。
    pub unrecognized_dir: Option<String>,
    /// `true` = 复制整合（源目录绝对零修改）；`false` = 移动整合（原文件进入恢复区）。
    #[serde(default = "default_true")]
    pub copy_only: bool,
    /// 是否将未识别文件迁往 `unrecognized_dir`（默认 `false`：保留原位，经确认后再开启）。
    #[serde(default)]
    pub move_unrecognized: bool,
    /// 是否对满足 `>= N` 阈值的新整合多图作品执行自动 ZIP 打包（默认沿用 `StorageRuleConfig`）。
    #[serde(default = "default_true")]
    pub apply_auto_zip: bool,
    /// 是否跳过已存在的目标冲突（绝不覆盖）。
    #[serde(default = "default_true")]
    pub update_index: bool,
    /// 同页不同内容冲突的处理策略（默认保留像素尺寸更大者）。
    #[serde(default)]
    pub same_page_policy: SamePageConflictPolicy,
}

fn default_true() -> bool {
    true
}

/// 预演摘要统计。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OrganizeSummary {
    pub total_files_scanned: usize,
    pub total_works: usize,
    pub single_works: usize,
    pub multi_folder_works: usize,
    pub multi_zip_works: usize,
    pub standalone_zip_works: usize,
    pub planned_transfers: usize,
    pub exact_duplicates: usize,
    pub same_page_conflicts: usize,
    pub ambiguous_works: usize,
    pub mixed_archive_conflicts: usize,
    pub anomaly_zips: usize,
    pub unrecognized_files: usize,
    pub skipped_internal_dirs: usize,
    pub estimated_output_bytes: u64,
    pub copy_only: bool,
    pub move_unrecognized: bool,
}

/// 单个待迁移/复制的文件项。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedFile {
    pub src: String,
    pub dst: String,
    pub pixiv_id: i64,
    pub page: i64,
    pub raw_page: i64,
    pub size: u64,
    pub mtime: Option<i64>,
    pub sha256: Option<String>,
}

/// 单个作品的整理计划。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedWork {
    pub pixiv_id: i64,
    pub title: String,
    pub author: String,
    /// `"single"` | `"multi_folder"` | `"multi_zip"` | `"standalone_zip"`
    pub mode: String,
    pub page_count: usize,
    pub target_path: String,
    pub pages: Vec<PlannedFile>,
    pub page_base_note: String,
}

/// 精确 SHA256 重复项。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedDuplicate {
    pub pixiv_id: i64,
    pub page: i64,
    pub sha256: String,
    pub kept_path: String,
    pub duplicate_path: String,
    pub size: u64,
    pub mtime: Option<i64>,
    /// `"trash"`（移动模式隔离到 `_Duplicates_Trash`）| `"skip"`（复制模式不动源文件）
    pub action: String,
}

/// 冲突/歧义/异常条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanConflict {
    /// `"page_ambiguity"` | `"same_page_diff_content"` | `"archive_anomaly"` | `"mixed_loose_and_zip"`
    pub conflict_type: String,
    pub pixiv_id: Option<i64>,
    pub page: Option<i64>,
    pub paths: Vec<String>,
    pub detail: String,
}

/// 未识别文件条目（保留来源目录名与相对路径上下文，避免 P2-06 扁平撞名）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedUnrecognized {
    pub source_name: String,
    pub relative_path: String,
    pub src: String,
    pub dst: Option<String>,
    pub size: u64,
    pub mtime: Option<i64>,
}

/// 冻结的完整整理计划（Dry-Run 输出，直接作为执行输入）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrganizePlan {
    pub plan_id: String,
    pub request: OrganizeRequest,
    pub rules: StorageRuleConfig,
    pub summary: OrganizeSummary,
    pub warnings: Vec<String>,
    pub works: Vec<PlannedWork>,
    pub duplicates: Vec<PlannedDuplicate>,
    pub conflicts: Vec<PlanConflict>,
    pub unrecognized: Vec<PlannedUnrecognized>,
}

/// 供前端轻量化展示的 Dry-Run 摘要视图（避免上万条记录一次性序列化卡死界面）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrganizePlanPreview {
    pub plan_id: String,
    pub summary: OrganizeSummary,
    pub warnings: Vec<String>,
    pub sample_works: Vec<PlannedWork>,
    pub sample_duplicates: Vec<PlannedDuplicate>,
    pub sample_conflicts: Vec<PlanConflict>,
    pub sample_unrecognized: Vec<PlannedUnrecognized>,
    pub works_truncated: bool,
    pub conflicts_truncated: bool,
    pub duplicates_truncated: bool,
    pub unrecognized_truncated: bool,
}

impl OrganizePlan {
    pub fn to_preview(&self) -> OrganizePlanPreview {
        OrganizePlanPreview {
            plan_id: self.plan_id.clone(),
            summary: self.summary.clone(),
            warnings: self.warnings.clone(),
            sample_works: self.works.iter().take(MAX_SAMPLE_ITEMS).cloned().collect(),
            sample_duplicates: self.duplicates.iter().take(MAX_SAMPLE_ITEMS).cloned().collect(),
            sample_conflicts: self.conflicts.iter().take(MAX_SAMPLE_ITEMS).cloned().collect(),
            sample_unrecognized: self.unrecognized.iter().take(MAX_SAMPLE_ITEMS).cloned().collect(),
            works_truncated: self.works.len() > MAX_SAMPLE_ITEMS,
            conflicts_truncated: self.conflicts.len() > MAX_SAMPLE_ITEMS,
            duplicates_truncated: self.duplicates.len() > MAX_SAMPLE_ITEMS,
            unrecognized_truncated: self.unrecognized.len() > MAX_SAMPLE_ITEMS,
        }
    }

    /// 导出完整 CSV 预演报告（含 BOM 便于 Excel 正确识别中文）。
    pub fn to_csv(&self) -> String {
        let mut out = String::from("\u{feff}category,pixiv_id,page,action,src,dst,size,detail\n");
        let esc = |s: &str| {
            if s.contains([',', '"', '\n', '\r']) {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.to_string()
            }
        };
        for work in &self.works {
            for p in &work.pages {
                out.push_str(&format!(
                    "work_page,{},{},{},{},{},{},{}\n",
                    work.pixiv_id,
                    p.page,
                    if self.request.copy_only { "copy" } else { "move" },
                    esc(&p.src),
                    esc(&p.dst),
                    p.size,
                    esc(&format!("{} ({})", work.mode, work.page_base_note)),
                ));
            }
        }
        for d in &self.duplicates {
            out.push_str(&format!(
                "duplicate,{},{},{},{},{},{},{}\n",
                d.pixiv_id,
                d.page,
                d.action,
                esc(&d.duplicate_path),
                esc(&d.kept_path),
                d.size,
                esc(&format!("sha256={}", d.sha256)),
            ));
        }
        for c in &self.conflicts {
            out.push_str(&format!(
                "conflict,{},{},keep_both,{},,,{}\n",
                c.pixiv_id.map(|v| v.to_string()).unwrap_or_default(),
                c.page.map(|v| v.to_string()).unwrap_or_default(),
                esc(&c.paths.join(" | ")),
                esc(&format!("{}: {}", c.conflict_type, c.detail)),
            ));
        }
        for u in &self.unrecognized {
            out.push_str(&format!(
                "unrecognized,,,{},{},{},{},{}\n",
                if self.request.move_unrecognized && !self.request.copy_only {
                    "move"
                } else {
                    "keep"
                },
                esc(&u.src),
                esc(u.dst.as_deref().unwrap_or("")),
                u.size,
                esc(&u.source_name),
            ));
        }
        out
    }
}

/// 执行进度快照。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrganizeProgress {
    pub job_id: String,
    /// `"works"` | `"duplicates"` | `"unrecognized"` | `"done"`
    pub phase: String,
    pub done_works: usize,
    pub total_works: usize,
    pub files_transferred: usize,
    pub total_files: usize,
    pub current_pixiv_id: Option<i64>,
}

/// 整理执行结果报告。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OrganizeExecutionReport {
    pub job_id: String,
    pub cancelled: bool,
    pub copy_only: bool,
    pub works_succeeded: usize,
    pub works_failed: usize,
    pub files_transferred: usize,
    pub zips_packed: usize,
    pub duplicates_trashed: usize,
    pub duplicates_skipped: usize,
    pub unrecognized_moved: usize,
    pub conflicts_recorded: usize,
    pub source_changed_skipped: usize,
    pub errors: Vec<String>,
}

/// 冲突表记录视图。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileConflictRecord {
    pub id: i64,
    pub job_id: Option<String>,
    pub pixiv_id: Option<i64>,
    pub conflict_type: String,
    pub page: Option<i64>,
    pub paths: Vec<String>,
    pub detail: Option<String>,
    pub resolution: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

// ---------------------------------------------------------------------------
// 路径规范化与重叠安全检查（P0-07）
// ---------------------------------------------------------------------------

fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// 纯词法路径规范化（零磁盘系统调用，供 WalkDir 遍历与目标路径去重高频使用）。
fn lexical_norm_key(path: &Path) -> String {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    let cleaned = strip_windows_verbatim(&out);
    let mut s = cleaned.to_string_lossy().replace('/', "\\");
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    #[cfg(windows)]
    {
        s = s.to_ascii_lowercase();
    }
    s
}

/// 规范化顶层目录路径（解析符号链接/盘符真实路径，仅在预检阶段调用一次）。
fn normalize_for_compare(path: &Path) -> String {
    match std::fs::canonicalize(path) {
        Ok(p) => lexical_norm_key(&strip_windows_verbatim(&p)),
        Err(_) => lexical_norm_key(path),
    }
}

/// 判断 `child` 是否等于 `parent` 或位于 `parent` 之下。
fn is_same_or_inside(child: &str, parent: &str) -> bool {
    if child == parent {
        return true;
    }
    let prefix = if parent.ends_with('\\') {
        parent.to_string()
    } else {
        format!("{parent}\\")
    };
    child.starts_with(&prefix)
}

#[derive(Debug, Clone)]
struct NormalizedSource {
    raw_path: PathBuf,
    norm_key: String,
    label: String,
    page_base: PageBasePreference,
}

/// 验证源目录、输出目录与未识别目录之间的安全边界，并去重嵌套源目录。
fn validate_and_prepare_dirs(
    req: &OrganizeRequest,
    app_data_dir: Option<&Path>,
) -> AppResult<(Vec<NormalizedSource>, Vec<NormalizedSource>, PathBuf, Option<PathBuf>, Vec<String>)> {
    if req.sources.is_empty() {
        return Err(AppError::invalid("请至少选择一个源目录"));
    }
    let output_raw = PathBuf::from(req.output_dir.trim());
    if req.output_dir.trim().is_empty() || !output_raw.is_absolute() {
        return Err(AppError::invalid("输出目录必须是有效的绝对路径"));
    }
    let output_norm = normalize_for_compare(&output_raw);

    let unrec_raw = req
        .unrecognized_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    if let Some(ref u) = unrec_raw {
        if !u.is_absolute() {
            return Err(AppError::invalid("未识别作品目录必须是有效的绝对路径"));
        }
        let u_norm = normalize_for_compare(u);
        if is_same_or_inside(&u_norm, &output_norm) || is_same_or_inside(&output_norm, &u_norm) {
            return Err(AppError::invalid(
                "未识别作品目录不能与输出目录相同或互为父子目录",
            ));
        }
    }

    let mut all_sources = Vec::new();
    let mut seen_keys = HashSet::new();
    let mut warnings = Vec::new();

    for src in &req.sources {
        let p = PathBuf::from(src.path.trim());
        if src.path.trim().is_empty() || !p.is_absolute() {
            return Err(AppError::invalid(format!("源目录必须是有效的绝对路径：{}", src.path)));
        }
        if !p.is_dir() {
            return Err(AppError::not_found(format!("源目录不存在或不可访问：{}", p.display())));
        }
        let norm = normalize_for_compare(&p);
        if is_same_or_inside(&output_norm, &norm) || is_same_or_inside(&norm, &output_norm) {
            return Err(AppError::invalid(format!(
                "安全拦截：输出目录（{}）与源目录（{}）存在重叠，请先选择独立目录",
                output_raw.display(),
                p.display()
            )));
        }
        if let Some(ref data_dir) = app_data_dir {
            let data_norm = normalize_for_compare(data_dir);
            if is_same_or_inside(&output_norm, &data_norm) || is_same_or_inside(&data_norm, &output_norm) {
                return Err(AppError::invalid(
                    "安全拦截：输出目录不能与应用数据目录（数据库/缓存）重叠",
                ));
            }
        }
        if !seen_keys.insert(norm.clone()) {
            warnings.push(format!("已自动去重重复源目录：{}", p.display()));
            continue;
        }
        let label = p
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("source")
            .to_string();
        all_sources.push(NormalizedSource {
            raw_path: p,
            norm_key: norm,
            label,
            page_base: src.page_base,
        });
    }

    // 遍历去重：若源 A 包含源 B，只遍历 A，避免同一批文件被扫描两次。
    // 同时保留完整 `all_sources` 列表，以便按「最长匹配前缀」准确套用子目录的页码偏好。
    let mut walk_sources = all_sources.clone();
    walk_sources.sort_by_key(|s| s.norm_key.len());
    let mut dedup_walk: Vec<NormalizedSource> = Vec::new();
    for src in walk_sources {
        if let Some(parent) = dedup_walk
            .iter()
            .find(|p| is_same_or_inside(&src.norm_key, &p.norm_key))
        {
            warnings.push(format!(
                "源目录「{}」已包含在「{}」内，扫描时自动去重但保留其页码偏好",
                src.raw_path.display(),
                parent.raw_path.display()
            ));
            continue;
        }
        dedup_walk.push(src);
    }

    Ok((dedup_walk, all_sources, output_raw, unrec_raw, warnings))
}

fn best_source_for_path<'a>(
    norm_file: &str,
    all_sources: &'a [NormalizedSource],
) -> Option<&'a NormalizedSource> {
    all_sources
        .iter()
        .filter(|s| is_same_or_inside(norm_file, &s.norm_key))
        .max_by_key(|s| s.norm_key.len())
}

fn is_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| SUPPORTED_IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

fn is_zip_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

// ---------------------------------------------------------------------------
// 内部扫描数据结构
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ScannedFile {
    path: PathBuf,
    size: u64,
    mtime: Option<i64>,
    source_label: String,
    source_pref: PageBasePreference,
    relative_path: String,
    parsed: naming::ParsedEntry,
    sha256: Option<String>,
    zip_page_count: Option<usize>,
}

#[derive(Debug, Default)]
struct ArtworkGroup {
    loose_files: Vec<ScannedFile>,
    valid_zips: Vec<ScannedFile>,
}

#[derive(Debug, Default)]
struct DbArtworkHint {
    remote_page_count: Option<i64>,
    title: Option<String>,
    author: Option<String>,
    zero_based_hashes: HashMap<String, i64>,
}

struct DbHints {
    artworks: HashMap<i64, DbArtworkHint>,
    /// `(lexical_norm_path, file_size, mtime) -> sha256` 缓存，避免对已扫描文件重复读盘算哈希。
    path_sha_cache: HashMap<String, (Option<i64>, Option<i64>, String)>,
}

fn load_db_hints(conn: &Connection, pixiv_ids: &BTreeSet<i64>) -> DbHints {
    let mut artworks = HashMap::new();
    let mut path_sha_cache = HashMap::new();
    for chunk in pixiv_ids.iter().copied().collect::<Vec<_>>().chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT id, pixiv_id, title, author_name, remote_page_count
               FROM artworks
              WHERE pixiv_id IN ({placeholders})"
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            continue;
        };
        let params_iter = rusqlite::params_from_iter(chunk.iter());
        let Ok(rows) = stmt.query_map(params_iter, |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        }) else {
            continue;
        };
        let mut art_id_to_pid: HashMap<i64, i64> = HashMap::new();
        for row in rows.flatten() {
            let (art_id, pid, title, author, remote_n) = row;
            art_id_to_pid.insert(art_id, pid);
            artworks.insert(
                pid,
                DbArtworkHint {
                    remote_page_count: remote_n,
                    title: title.filter(|s| !s.trim().is_empty()),
                    author: author.filter(|s| !s.trim().is_empty()),
                    zero_based_hashes: HashMap::new(),
                },
            );
        }
        if art_id_to_pid.is_empty() {
            continue;
        }
        // 批量一次查询本批全部作品的 images 记录，彻底消除 N+1 查询
        let art_ids: Vec<i64> = art_id_to_pid.keys().copied().collect();
        let img_ph = vec!["?"; art_ids.len()].join(",");
        let img_sql = format!(
            "SELECT artwork_id, page, sha256, path, file_size, mtime
               FROM images
              WHERE artwork_id IN ({img_ph}) AND sha256 IS NOT NULL"
        );
        if let Ok(mut img_stmt) = conn.prepare(&img_sql) {
            if let Ok(img_rows) = img_stmt.query_map(rusqlite::params_from_iter(art_ids.iter()), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                ))
            }) {
                for (art_id, page, sha, path, fsize, mtime) in img_rows.flatten() {
                    if let Some(&pid) = art_id_to_pid.get(&art_id) {
                        if let Some(hint) = artworks.get_mut(&pid) {
                            hint.zero_based_hashes.entry(sha.clone()).or_insert(page);
                        }
                    }
                    path_sha_cache.insert(lexical_norm_key(Path::new(&path)), (fsize, mtime, sha));
                }
            }
        }
    }
    DbHints {
        artworks,
        path_sha_cache,
    }
}

fn pick_best_hint(files: &[ScannedFile], fallback: &str) -> String {
    files
        .iter()
        .filter_map(|f| f.parsed.title_hint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .max_by_key(|s| s.chars().count())
        .unwrap_or(fallback)
        .to_string()
}

fn pick_best_author(files: &[ScannedFile]) -> String {
    files
        .iter()
        .filter_map(|f| f.parsed.author_hint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .max_by_key(|s| s.chars().count())
        .unwrap_or("unknown")
        .to_string()
}

fn file_pixel_area(path: &Path) -> u64 {
    image::image_dimensions(path)
        .map(|(w, h)| u64::from(w) * u64::from(h))
        .unwrap_or(0)
}

fn file_image_meta_hint(path: &Path) -> String {
    let dim = image::image_dimensions(path)
        .map(|(w, h)| format!("{w}x{h}"))
        .unwrap_or_else(|_| "未知尺寸".to_string());
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_uppercase())
        .unwrap_or_else(|| "?".to_string());
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    format!("{ext} · {dim} · {bytes} B")
}

fn page_base_note(decision: &PageBaseDecision) -> String {
    match decision {
        PageBaseDecision::ZeroBased { confidence } => format!("0-based ({confidence:?})"),
        PageBaseDecision::OneBased { confidence, .. } => format!("1-based→0-based ({confidence:?})"),
        PageBaseDecision::Ambiguous { reason } => format!("歧义：{reason}"),
    }
}

/// 为避免两个不同作品因模板渲染后意外同名覆盖，在 plan 内登记已占用目标路径。
fn reserve_unique_target(candidate: PathBuf, reserved: &mut HashSet<String>) -> PathBuf {
    let key = lexical_norm_key(&candidate);
    if reserved.insert(key) {
        return candidate;
    }
    let parent = candidate.parent().unwrap_or_else(|| Path::new(""));
    let stem = candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("work");
    let ext = candidate
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    for idx in 2..1000 {
        let next = parent.join(format!("{stem} ({idx}){ext}"));
        if reserved.insert(lexical_norm_key(&next)) {
            return next;
        }
    }
    candidate
}

/// 阶段 1：扫描并生成冻结的整理预演计划（绝对不修改任何文件！）。
pub fn build_plan(
    req: &OrganizeRequest,
    rules: &StorageRuleConfig,
    conn: Option<&Connection>,
    app_data_dir: Option<&Path>,
) -> AppResult<OrganizePlan> {
    rules.validate()?;
    let (walk_sources, all_sources, output_dir, unrec_dir, mut warnings) =
        validate_and_prepare_dirs(req, app_data_dir)?;

    let output_norm = normalize_for_compare(&output_dir);
    let unrec_norm = unrec_dir.as_deref().map(normalize_for_compare);
    let data_norm = app_data_dir.map(normalize_for_compare);

    let mut summary = OrganizeSummary {
        copy_only: req.copy_only,
        move_unrecognized: req.move_unrecognized && !req.copy_only,
        ..Default::default()
    };

    if req.copy_only && req.move_unrecognized {
        warnings.push("复制模式下源目录必须零修改，已自动忽略「移动未识别文件」选项。".to_string());
    }

    let mut groups: BTreeMap<i64, ArtworkGroup> = BTreeMap::new();
    let mut conflicts: Vec<PlanConflict> = Vec::new();
    let mut unrecognized: Vec<PlannedUnrecognized> = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();

    for src in &walk_sources {
        let walker = WalkDir::new(&src.raw_path).follow_links(false).into_iter();
        for entry_res in walker.filter_entry(|e| {
            if e.depth() > 0 && e.file_type().is_dir() {
                let name = e.file_name().to_string_lossy();
                if storage::is_internal_dir_name(&name) {
                    return false;
                }
                let norm = lexical_norm_key(e.path());
                if let Some(ref un) = unrec_norm {
                    if is_same_or_inside(&norm, un) {
                        return false;
                    }
                }
                if let Some(ref dn) = data_norm {
                    if is_same_or_inside(&norm, dn) {
                        return false;
                    }
                }
                if is_same_or_inside(&norm, &output_norm) {
                    return false;
                }
            }
            true
        }) {
            let entry = match entry_res {
                Ok(e) => e,
                Err(err) => {
                    warnings.push(format!("跳过不可读项：{err}"));
                    continue;
                }
            };
            if !entry.file_type().is_file() {
                if entry.file_type().is_dir()
                    && entry.depth() > 0
                    && storage::is_internal_dir_name(&entry.file_name().to_string_lossy())
                {
                    summary.skipped_internal_dirs += 1;
                }
                continue;
            }
            let path = entry.path();
            let norm_file = lexical_norm_key(path);
            if !seen_files.insert(norm_file.clone()) {
                continue;
            }

            let is_img = is_supported_image(path);
            let is_zip = is_zip_file(path);
            if !is_img && !is_zip {
                continue;
            }

            summary.total_files_scanned += 1;
            let (size_opt, mtime) = storage::file_stat(path);
            let size = size_opt.unwrap_or(0).max(0) as u64;
            let matched_src = best_source_for_path(&norm_file, &all_sources).unwrap_or(src);
            let rel_path = path
                .strip_prefix(&matched_src.raw_path)
                .unwrap_or(path)
                .to_string_lossy()
                .into_owned();

            // ZIP 先分类校验（P0-08）
            if is_zip {
                let inspection = archive::inspect_zip(path, false);
                if inspection.kind != ArchiveKind::ArtworkZip {
                    summary.anomaly_zips += 1;
                    conflicts.push(PlanConflict {
                        conflict_type: "archive_anomaly".to_string(),
                        pixiv_id: naming::parse_path(path).map(|p| p.pixiv_id),
                        page: None,
                        paths: vec![path.to_string_lossy().into_owned()],
                        detail: format!(
                            "ZIP 分类为 {:?}（{}），已安全保留原位且不会自动解包/移动",
                            inspection.kind,
                            inspection.reason.unwrap_or_default()
                        ),
                    });
                    continue;
                }
                if let Some(parsed) = naming::parse_path(path) {
                    groups
                        .entry(parsed.pixiv_id)
                        .or_default()
                        .valid_zips
                        .push(ScannedFile {
                            path: path.to_path_buf(),
                            size,
                            mtime,
                            source_label: matched_src.label.clone(),
                            source_pref: matched_src.page_base,
                            relative_path: rel_path,
                            parsed,
                            sha256: None,
                            zip_page_count: Some(inspection.entries.len()),
                        });
                    continue;
                }
                // 合法图片 ZIP 但无 Pixiv ID → 未识别
                let dst = if req.move_unrecognized && !req.copy_only {
                    unrec_dir
                        .as_ref()
                        .map(|u| u.join(&matched_src.label).join(&rel_path).to_string_lossy().into_owned())
                } else {
                    None
                };
                unrecognized.push(PlannedUnrecognized {
                    source_name: matched_src.label.clone(),
                    relative_path: rel_path,
                    src: path.to_string_lossy().into_owned(),
                    dst,
                    size,
                    mtime,
                });
                continue;
            }

            // 普通图片文件解析
            if let Some(parsed) = naming::parse_path(path) {
                groups
                    .entry(parsed.pixiv_id)
                    .or_default()
                    .loose_files
                    .push(ScannedFile {
                        path: path.to_path_buf(),
                        size,
                        mtime,
                        source_label: matched_src.label.clone(),
                        source_pref: matched_src.page_base,
                        relative_path: rel_path,
                        parsed,
                        sha256: None,
                        zip_page_count: None,
                    });
            } else {
                let dst = if req.move_unrecognized && !req.copy_only {
                    unrec_dir
                        .as_ref()
                        .map(|u| u.join(&matched_src.label).join(&rel_path).to_string_lossy().into_owned())
                } else {
                    None
                };
                unrecognized.push(PlannedUnrecognized {
                    source_name: matched_src.label.clone(),
                    relative_path: rel_path,
                    src: path.to_string_lossy().into_owned(),
                    dst,
                    size,
                    mtime,
                });
            }
        }
    }

    summary.unrecognized_files = unrecognized.len();

    let all_ids: BTreeSet<i64> = groups.keys().copied().collect();
    let db_hints = conn
        .map(|c| load_db_hints(c, &all_ids))
        .unwrap_or_else(|| DbHints {
            artworks: HashMap::new(),
            path_sha_cache: HashMap::new(),
        });

    let cached_sha = |f: &ScannedFile| -> Option<String> {
        let key = lexical_norm_key(&f.path);
        let (sz, mt, sha) = db_hints.path_sha_cache.get(&key)?;
        if *sz == Some(f.size as i64) && (*mt == f.mtime || mt.is_none()) {
            Some(sha.clone())
        } else {
            None
        }
    };

    let mut works: Vec<PlannedWork> = Vec::new();
    let mut duplicates: Vec<PlannedDuplicate> = Vec::new();
    let mut reserved_targets: HashSet<String> = HashSet::new();

    for (pixiv_id, mut group) in groups {
        let hint = db_hints.artworks.get(&pixiv_id);

        // 情况 A：既有散图又有合法作品 ZIP → 标记冲突，保留现场交由人工决定，绝不盲目覆盖。
        if !group.loose_files.is_empty() && !group.valid_zips.is_empty() {
            summary.mixed_archive_conflicts += 1;
            let mut paths: Vec<String> = group
                .valid_zips
                .iter()
                .map(|z| z.path.to_string_lossy().into_owned())
                .collect();
            paths.extend(
                group
                    .loose_files
                    .iter()
                    .map(|f| f.path.to_string_lossy().into_owned()),
            );
            conflicts.push(PlanConflict {
                conflict_type: "mixed_loose_and_zip".to_string(),
                pixiv_id: Some(pixiv_id),
                page: None,
                paths,
                detail: "同一作品同时存在散图与 ZIP 归档包，已阻止自动合并以保护原文件".to_string(),
            });
            continue;
        }

        // 情况 B：仅存在合法作品 ZIP
        if group.loose_files.is_empty() && !group.valid_zips.is_empty() {
            group.valid_zips.sort_by(|a, b| a.path.cmp(&b.path));
            let mut kept_zip = None;
            if group.valid_zips.len() == 1 {
                kept_zip = group.valid_zips.pop();
            } else {
                // 多个 ZIP 先计算 SHA256 去重；内容不同则报告冲突
                let mut by_sha: BTreeMap<String, Vec<ScannedFile>> = BTreeMap::new();
                let mut unreadable = false;
                for z in &mut group.valid_zips {
                    match journal::file_sha256(&z.path) {
                        Ok(h) => {
                            z.sha256 = Some(h.clone());
                            by_sha.entry(h).or_default().push(z.clone());
                        }
                        Err(err) => {
                            unreadable = true;
                            warnings.push(format!("读取 ZIP 失败 {}：{err}", z.path.display()));
                        }
                    }
                }
                if unreadable {
                    continue;
                }
                if by_sha.len() > 1 {
                    if req.same_page_policy == SamePageConflictPolicy::KeepLarger {
                        // 按包内页数优先、其次文件字节大小择优保留更大 ZIP，其余按重复项隔离/跳过
                        let mut reps: Vec<ScannedFile> = by_sha.into_values().flatten().collect();
                        reps.sort_by(|a, b| {
                            b.zip_page_count
                                .unwrap_or(0)
                                .cmp(&a.zip_page_count.unwrap_or(0))
                                .then_with(|| b.size.cmp(&a.size))
                                .then_with(|| a.path.cmp(&b.path))
                        });
                        let keep = reps.remove(0);
                        for loser in reps {
                            duplicates.push(PlannedDuplicate {
                                pixiv_id,
                                page: 0,
                                sha256: loser.sha256.clone().unwrap_or_default(),
                                kept_path: keep.path.to_string_lossy().into_owned(),
                                duplicate_path: loser.path.to_string_lossy().into_owned(),
                                size: loser.size,
                                mtime: loser.mtime,
                                action: if req.copy_only {
                                    "skip".to_string()
                                } else {
                                    "trash".to_string()
                                },
                            });
                        }
                        kept_zip = Some(keep);
                    } else {
                        summary.same_page_conflicts += 1;
                        conflicts.push(PlanConflict {
                            conflict_type: "same_page_diff_content".to_string(),
                            pixiv_id: Some(pixiv_id),
                            page: None,
                            paths: group
                                .valid_zips
                                .iter()
                                .map(|z| z.path.to_string_lossy().into_owned())
                                .collect(),
                            detail: "同一作品存在多个内容不同的 ZIP 归档包，已全部保留待人工确认".to_string(),
                        });
                        continue;
                    }
                } else if let Some((sha, mut list)) = by_sha.into_iter().next() {
                    let keep = list.remove(0);
                    for dup in list {
                        duplicates.push(PlannedDuplicate {
                            pixiv_id,
                            page: 0,
                            sha256: sha.clone(),
                            kept_path: keep.path.to_string_lossy().into_owned(),
                            duplicate_path: dup.path.to_string_lossy().into_owned(),
                            size: dup.size,
                            mtime: dup.mtime,
                            action: if req.copy_only {
                                "skip".to_string()
                            } else {
                                "trash".to_string()
                            },
                        });
                    }
                    kept_zip = Some(keep);
                }
            }

            if let Some(zip_file) = kept_zip {
                let title = hint
                    .and_then(|h| h.title.clone())
                    .unwrap_or_else(|| pick_best_hint(&[zip_file.clone()], &format!("work_{pixiv_id}")));
                let author = hint
                    .and_then(|h| h.author.clone())
                    .unwrap_or_else(|| pick_best_author(&[zip_file.clone()]));
                let ctx = NamingContext {
                    pixiv_id,
                    title: &title,
                    author: &author,
                    author_id: None,
                    page: None,
                    ext: "zip",
                };
                let dst = reserve_unique_target(
                    rules.resolve_archive_path(&output_dir, &ctx)?,
                    &mut reserved_targets,
                );
                let dst_str = dst.to_string_lossy().into_owned();
                summary.standalone_zip_works += 1;
                summary.planned_transfers += 1;
                summary.estimated_output_bytes = summary.estimated_output_bytes.saturating_add(zip_file.size);
                works.push(PlannedWork {
                    pixiv_id,
                    title,
                    author,
                    mode: "standalone_zip".to_string(),
                    page_count: zip_file.zip_page_count.unwrap_or(1).max(1),
                    target_path: dst_str.clone(),
                    pages: vec![PlannedFile {
                        src: zip_file.path.to_string_lossy().into_owned(),
                        dst: dst_str,
                        pixiv_id,
                        page: 0,
                        raw_page: 0,
                        size: zip_file.size,
                        mtime: zip_file.mtime,
                        sha256: zip_file.sha256,
                    }],
                    page_base_note: "artwork_zip".to_string(),
                });
            }
            continue;
        }

        // 情况 C：散图作品 → 先做页码基数可信度分级（P0-01）
        let distinct_prefs: HashSet<String> = group
            .loose_files
            .iter()
            .map(|f| format!("{:?}", f.source_pref))
            .collect();
        let source_pref = if distinct_prefs.len() == 1 {
            group.loose_files[0].source_pref
        } else {
            PageBasePreference::Unknown
        };

        // 只有无 p0、未设置来源预设且数据库存在锚点时，才优先复用缓存哈希（仅缓存未命中时才读盘）
        let has_p0 = group.loose_files.iter().any(|f| f.parsed.page == 0);
        let db_anchors = hint
            .map(|h| &h.zero_based_hashes)
            .filter(|m| !m.is_empty());
        if !has_p0 && source_pref == PageBasePreference::Unknown && db_anchors.is_some() {
            for f in &mut group.loose_files {
                if f.sha256.is_none() {
                    f.sha256 = cached_sha(f).or_else(|| journal::file_sha256(&f.path).ok());
                }
            }
        }

        let observed: Vec<ObservedPage> = group
            .loose_files
            .iter()
            .map(|f| ObservedPage {
                page: f.parsed.page,
                has_explicit_page: f.parsed.has_explicit_page,
                sha256: f.sha256.clone(),
            })
            .collect();

        let decision = page_index::classify_pages(
            &observed,
            hint.and_then(|h| h.remote_page_count),
            source_pref,
            db_anchors,
        );

        let Some(shift) = decision.safe_shift() else {
            summary.ambiguous_works += 1;
            let reason = match decision {
                PageBaseDecision::Ambiguous { reason } => reason,
                _ => "页码存在歧义".to_string(),
            };
            conflicts.push(PlanConflict {
                conflict_type: "page_ambiguity".to_string(),
                pixiv_id: Some(pixiv_id),
                page: None,
                paths: group
                    .loose_files
                    .iter()
                    .map(|f| f.path.to_string_lossy().into_owned())
                    .collect(),
                detail: reason,
            });
            continue;
        };

        // 按归一化页码分桶，执行严格三层去重（P0-02）
        let mut by_page: BTreeMap<i64, Vec<ScannedFile>> = BTreeMap::new();
        for f in group.loose_files {
            let norm_page = f.parsed.page + shift;
            by_page.entry(norm_page).or_default().push(f);
        }

        let mut canonical_pages: Vec<(i64, ScannedFile)> = Vec::new();
        let mut page_conflicts: Vec<PlanConflict> = Vec::new();
        let mut pending_dups: Vec<PlannedDuplicate> = Vec::new();
        let mut hash_error = false;

        for (norm_page, mut bucket) in by_page {
            bucket.sort_by(|a, b| a.path.cmp(&b.path));
            if bucket.len() == 1 {
                canonical_pages.push((norm_page, bucket.remove(0)));
                continue;
            }
            // 严格 SHA256 复核（P2-03 优化：先按文件大小预分桶，字节数不同必然 SHA256 不同；
            // 仅对字节数相同的候选计算/查缓存 SHA256，只有 SHA256 完全一致才认定为「精确重复」！）
            let mut size_counts: HashMap<u64, usize> = HashMap::new();
            for item in &bucket {
                *size_counts.entry(item.size).or_insert(0) += 1;
            }

            let mut by_content: BTreeMap<String, Vec<ScannedFile>> = BTreeMap::new();
            for (idx, mut item) in bucket.into_iter().enumerate() {
                let key = if size_counts.get(&item.size).copied().unwrap_or(0) > 1 {
                    if item.sha256.is_none() {
                        if let Some(hit) = cached_sha(&item) {
                            item.sha256 = Some(hit);
                        } else {
                            match journal::file_sha256(&item.path) {
                                Ok(h) => item.sha256 = Some(h),
                                Err(err) => {
                                    hash_error = true;
                                    warnings.push(format!("计算哈希失败 {}：{err}", item.path.display()));
                                    break;
                                }
                            }
                        }
                    }
                    format!("sha:{}", item.sha256.as_deref().unwrap_or_default())
                } else {
                    // 字节数唯一：无需读全文件即可 100% 确定与其他文件 SHA256 不同
                    format!("uniq:{}:{}", item.size, idx)
                };
                by_content.entry(key).or_default().push(item);
            }
            if hash_error {
                break;
            }

            // 第 1 步：先把真正 SHA256 完全一致的副本合并为「精确重复」
            let mut distinct_versions: Vec<ScannedFile> = Vec::with_capacity(by_content.len());
            for (key, mut list) in by_content {
                let keep = list.remove(0);
                if key.starts_with("sha:") {
                    let sha = keep.sha256.clone().unwrap_or_default();
                    for dup in list {
                        pending_dups.push(PlannedDuplicate {
                            pixiv_id,
                            page: norm_page,
                            sha256: sha.clone(),
                            kept_path: keep.path.to_string_lossy().into_owned(),
                            duplicate_path: dup.path.to_string_lossy().into_owned(),
                            size: dup.size,
                            mtime: dup.mtime,
                            action: if req.copy_only {
                                "skip".to_string()
                            } else {
                                "trash".to_string()
                            },
                        });
                    }
                }
                distinct_versions.push(keep);
            }

            if distinct_versions.len() == 1 {
                canonical_pages.push((norm_page, distinct_versions.remove(0)));
                continue;
            }

            // 第 2 步：仍剩余多个 SHA256 不同的版本（内容确实不同！）
            if req.same_page_policy == SamePageConflictPolicy::KeepLarger {
                let mut with_area: Vec<(u64, ScannedFile)> = distinct_versions
                    .into_iter()
                    .map(|f| (file_pixel_area(&f.path), f))
                    .collect();
                with_area.sort_by(|(area_a, a), (area_b, b)| {
                    area_b
                        .cmp(area_a)
                        .then_with(|| b.size.cmp(&a.size))
                        .then_with(|| a.path.cmp(&b.path))
                });
                let max_area = with_area[0].0;
                let same_max_count = with_area.iter().filter(|(a, _)| *a == max_area).count();
                // 仅当像素尺寸明确分出大小（唯一最大分辨率，如原图 vs 低清缩略图）时才自动择优；
                // 若最大分辨率并列（例如同尺寸不同表情/差分图）且 SHA256 不同，绝不误当作重复丢弃，保留冲突待人工确认！
                if max_area > 0 && same_max_count == 1 {
                    let (_, keep) = with_area.remove(0);
                    for (_, loser) in with_area {
                        let sha = loser
                            .sha256
                            .clone()
                            .or_else(|| cached_sha(&loser))
                            .unwrap_or_default();
                        pending_dups.push(PlannedDuplicate {
                            pixiv_id,
                            page: norm_page,
                            sha256: sha,
                            kept_path: keep.path.to_string_lossy().into_owned(),
                            duplicate_path: loser.path.to_string_lossy().into_owned(),
                            size: loser.size,
                            mtime: loser.mtime,
                            action: if req.copy_only {
                                "skip".to_string()
                            } else {
                                "trash".to_string()
                            },
                        });
                    }
                    canonical_pages.push((norm_page, keep));
                    continue;
                }
                distinct_versions = with_area.into_iter().map(|(_, f)| f).collect();
            }

            let mut detail_parts = Vec::new();
            let mut paths = Vec::new();
            for rep in &distinct_versions {
                paths.push(rep.path.to_string_lossy().into_owned());
                detail_parts.push(format!(
                    "{}（{}）",
                    rep.path.file_name().unwrap_or_default().to_string_lossy(),
                    file_image_meta_hint(&rep.path)
                ));
            }
            page_conflicts.push(PlanConflict {
                conflict_type: "same_page_diff_content".to_string(),
                pixiv_id: Some(pixiv_id),
                page: Some(norm_page),
                paths,
                detail: format!(
                    "同页存在 {} 个 SHA256 不同的版本（疑似表情差分或不同版本），已全部保留：{}",
                    distinct_versions.len(),
                    detail_parts.join(" vs ")
                ),
            });
            continue;
        }

        if hash_error {
            continue;
        }
        if !page_conflicts.is_empty() {
            // 若作品存在任何同页内容冲突，整件作品暂不自动迁移/打包，保留全部现场供人工处理！
            summary.same_page_conflicts += page_conflicts.len();
            conflicts.extend(page_conflicts);
            continue;
        }

        duplicates.extend(pending_dups);

        let all_kept: Vec<ScannedFile> = canonical_pages.iter().map(|(_, f)| f.clone()).collect();
        let title = hint
            .and_then(|h| h.title.clone())
            .unwrap_or_else(|| pick_best_hint(&all_kept, &format!("work_{pixiv_id}")));
        let author = hint
            .and_then(|h| h.author.clone())
            .unwrap_or_else(|| pick_best_author(&all_kept));
        let note = page_base_note(&decision);

        if canonical_pages.len() == 1 {
            let (norm_page, f) = canonical_pages.remove(0);
            let ext = f
                .path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("jpg");
            let ctx = NamingContext {
                pixiv_id,
                title: &title,
                author: &author,
                author_id: None,
                page: Some(norm_page),
                ext,
            };
            let dst = reserve_unique_target(
                rules.resolve_single_path(&output_dir, &ctx)?,
                &mut reserved_targets,
            );
            let dst_str = dst.to_string_lossy().into_owned();
            summary.single_works += 1;
            summary.planned_transfers += 1;
            summary.estimated_output_bytes = summary.estimated_output_bytes.saturating_add(f.size);
            works.push(PlannedWork {
                pixiv_id,
                title,
                author,
                mode: "single".to_string(),
                page_count: 1,
                target_path: dst_str.clone(),
                pages: vec![PlannedFile {
                    src: f.path.to_string_lossy().into_owned(),
                    dst: dst_str,
                    pixiv_id,
                    page: norm_page,
                    raw_page: f.parsed.page,
                    size: f.size,
                    mtime: f.mtime,
                    sha256: f.sha256,
                }],
                page_base_note: note,
            });
        } else {
            let page_count = canonical_pages.len();
            let will_zip = req.apply_auto_zip && rules.should_auto_zip(page_count);
            let ctx = NamingContext {
                pixiv_id,
                title: &title,
                author: &author,
                author_id: None,
                page: None,
                ext: "zip",
            };
            let mut planned_files = Vec::with_capacity(page_count);
            let mut bytes_sum: u64 = 0;

            if will_zip {
                let zip_dst = reserve_unique_target(
                    rules.resolve_archive_path(&output_dir, &ctx)?,
                    &mut reserved_targets,
                );
                let zip_dst_str = zip_dst.to_string_lossy().into_owned();
                for (norm_page, f) in canonical_pages {
                    let ext = f
                        .path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("jpg");
                    let page_ctx = NamingContext {
                        pixiv_id,
                        title: &title,
                        author: &author,
                        author_id: None,
                        page: Some(norm_page),
                        ext,
                    };
                    let entry_name = rules
                        .resolve_multi_page_path(&output_dir, &output_dir, &page_ctx)?
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    bytes_sum = bytes_sum.saturating_add(f.size);
                    planned_files.push(PlannedFile {
                        src: f.path.to_string_lossy().into_owned(),
                        dst: entry_name,
                        pixiv_id,
                        page: norm_page,
                        raw_page: f.parsed.page,
                        size: f.size,
                        mtime: f.mtime,
                        sha256: f.sha256,
                    });
                }
                summary.multi_zip_works += 1;
                summary.planned_transfers += page_count;
                summary.estimated_output_bytes = summary.estimated_output_bytes.saturating_add(bytes_sum);
                works.push(PlannedWork {
                    pixiv_id,
                    title,
                    author,
                    mode: "multi_zip".to_string(),
                    page_count,
                    target_path: zip_dst_str,
                    pages: planned_files,
                    page_base_note: note,
                });
            } else {
                let work_dir = reserve_unique_target(
                    rules.resolve_multi_dir(&output_dir, &ctx)?,
                    &mut reserved_targets,
                );
                for (norm_page, f) in canonical_pages {
                    let ext = f
                        .path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("jpg");
                    let page_ctx = NamingContext {
                        pixiv_id,
                        title: &title,
                        author: &author,
                        author_id: None,
                        page: Some(norm_page),
                        ext,
                    };
                    let dst = rules.resolve_multi_page_path(&output_dir, &work_dir, &page_ctx)?;
                    bytes_sum = bytes_sum.saturating_add(f.size);
                    planned_files.push(PlannedFile {
                        src: f.path.to_string_lossy().into_owned(),
                        dst: dst.to_string_lossy().into_owned(),
                        pixiv_id,
                        page: norm_page,
                        raw_page: f.parsed.page,
                        size: f.size,
                        mtime: f.mtime,
                        sha256: f.sha256,
                    });
                }
                summary.multi_folder_works += 1;
                summary.planned_transfers += page_count;
                summary.estimated_output_bytes = summary.estimated_output_bytes.saturating_add(bytes_sum);
                works.push(PlannedWork {
                    pixiv_id,
                    title,
                    author,
                    mode: "multi_folder".to_string(),
                    page_count,
                    target_path: work_dir.to_string_lossy().into_owned(),
                    pages: planned_files,
                    page_base_note: note,
                });
            }
        }
    }

    summary.total_works = works.len();
    summary.exact_duplicates = duplicates.len();

    let plan_id = format!(
        "org_{}",
        chrono::Utc::now().format("%Y%m%d_%H%M%S_%3f")
    );

    Ok(OrganizePlan {
        plan_id,
        request: req.clone(),
        rules: rules.clone(),
        summary,
        warnings,
        works,
        duplicates,
        conflicts,
        unrecognized,
    })
}

// ---------------------------------------------------------------------------
// 冻结计划执行引擎
// ---------------------------------------------------------------------------

fn verify_source_unchanged(path: &Path, expected_size: u64, expected_mtime: Option<i64>) -> bool {
    let (size_opt, mtime_opt) = storage::file_stat(path);
    let actual_size = size_opt.unwrap_or(-1);
    if actual_size < 0 || actual_size as u64 != expected_size {
        return false;
    }
    if let (Some(exp_m), Some(act_m)) = (expected_mtime, mtime_opt) {
        if exp_m != act_m {
            return false;
        }
    }
    true
}

fn sha256_of_reader(mut reader: impl Read) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn pack_sources_to_zip_verified(
    work: &PlannedWork,
    zip_dst: &Path,
    job_id: &str,
) -> AppResult<Vec<(String, String)>> {
    if let Some(parent) = zip_dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let staging = journal::staging_path_for(zip_dst, job_id);
    let mut expected_entries: Vec<(String, String)> = Vec::with_capacity(work.pages.len());

    // 1. 写入临时 ZIP（Stored 零损不重压，速度最快）
    {
        let out_file = std::fs::File::create(&staging)?;
        let mut writer = ZipWriter::new(out_file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

        for p in &work.pages {
            let src = Path::new(&p.src);
            if !verify_source_unchanged(src, p.size, p.mtime) {
                let _ = std::fs::remove_file(&staging);
                return Err(AppError::invalid(format!(
                    "源文件在预演后发生变化：{}",
                    src.display()
                )));
            }
            let entry_name = &p.dst;
            writer
                .start_file(entry_name, opts)
                .map_err(|e| AppError::internal(format!("创建 ZIP 条目失败：{e}")))?;
            let mut reader = std::fs::File::open(src)?;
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
            expected_entries.push((entry_name.clone(), format!("{:x}", hasher.finalize())));
        }
        let mut inner = writer
            .finish()
            .map_err(|e| AppError::internal(format!("完成 ZIP 写入失败：{e}")))?;
        inner.sync_all()?;
    }

    // 2. 全量回读校验 ZIP 内每个条目的 SHA256
    {
        let verify_file = std::fs::File::open(&staging)?;
        let mut archive = ZipArchive::new(verify_file)
            .map_err(|e| AppError::internal(format!("ZIP 回读校验失败：{e}")))?;
        if archive.len() != expected_entries.len() {
            let _ = std::fs::remove_file(&staging);
            return Err(AppError::internal("ZIP 条目数量与源页面不一致"));
        }
        for (entry_name, expected_sha) in &expected_entries {
            let entry = archive
                .by_name(entry_name)
                .map_err(|e| AppError::internal(format!("缺少 ZIP 条目 {entry_name}：{e}")))?;
            let actual = sha256_of_reader(entry)?;
            if &actual != expected_sha {
                let _ = std::fs::remove_file(&staging);
                return Err(AppError::internal(format!("ZIP 条目 {entry_name} 哈希校验不匹配")));
            }
        }
    }

    // 3. 原子提交（目标已存在则禁止覆盖）
    if zip_dst.exists() {
        let _ = std::fs::remove_file(&staging);
        return Err(AppError::invalid(format!(
            "目标 ZIP 已存在，已阻止覆盖：{}",
            zip_dst.display()
        )));
    }
    std::fs::rename(&staging, zip_dst).map_err(|e| {
        let _ = std::fs::remove_file(&staging);
        AppError::from(e)
    })?;

    Ok(expected_entries)
}

fn upsert_artwork_index(
    conn: &Connection,
    work: &PlannedWork,
    page_shas: &[(i64, String, String, Option<String>, Option<String>)],
) -> AppResult<()> {
    let storage_mode = if work.mode == "multi_zip" || work.mode == "standalone_zip" {
        "zip"
    } else {
        "files"
    };
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO artworks (pixiv_id, title, author_name, page_count, local_path, storage_mode)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(pixiv_id) DO UPDATE SET
            title = CASE WHEN COALESCE(artworks.title, '') = '' THEN excluded.title ELSE artworks.title END,
            author_name = CASE WHEN COALESCE(artworks.author_name, '') = '' THEN excluded.author_name ELSE artworks.author_name END,
            local_path = excluded.local_path,
            storage_mode = excluded.storage_mode",
        params![
            work.pixiv_id,
            work.title,
            work.author,
            work.page_count as i64,
            work.target_path,
            storage_mode,
        ],
    )?;
    let artwork_id: i64 = tx.query_row(
        "SELECT id FROM artworks WHERE pixiv_id = ?1",
        [work.pixiv_id],
        |r| r.get(0),
    )?;
    tx.execute("DELETE FROM images WHERE artwork_id = ?1", [artwork_id])?;
    for (page, path_str, sha, archive_path, entry_path) in page_shas {
        let storage_type = if archive_path.is_some() { "zip" } else { "file" };
        let phys = archive_path.as_deref().unwrap_or(path_str.as_str());
        let (file_size, mtime) = storage::file_stat(Path::new(phys));
        let (w, h) = if storage_type == "file" {
            image::image_dimensions(Path::new(path_str))
                .map(|(w, h)| (Some(w as i64), Some(h as i64)))
                .unwrap_or((None, None))
        } else {
            (None, None)
        };
        tx.execute(
            "INSERT INTO images
                (artwork_id, page, path, width, height, sha256, storage_type, archive_path, entry_path, file_size, mtime)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                artwork_id,
                page,
                path_str,
                w,
                h,
                sha,
                storage_type,
                archive_path,
                entry_path,
                file_size,
                mtime,
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// 阶段 2：按冻结计划安全执行整理（全经 `file_ops_journal`，支持取消与崩溃恢复）。
pub fn execute_plan(
    conn: &Connection,
    locks: &ArtworkLocks,
    plan: &OrganizePlan,
    cancel: Option<&AtomicBool>,
    on_progress: impl Fn(OrganizeProgress),
) -> AppResult<OrganizeExecutionReport> {
    let output_dir = PathBuf::from(&plan.request.output_dir);
    std::fs::create_dir_all(&output_dir)?;

    let copy_only = plan.request.copy_only;
    let recovery_root = if copy_only {
        None
    } else {
        Some(plan.rules.recovery_dir(&output_dir))
    };
    let duplicates_root = plan.rules.duplicates_dir(&output_dir);
    let job_id = plan.plan_id.clone();

    let mut report = OrganizeExecutionReport {
        job_id: job_id.clone(),
        copy_only,
        ..Default::default()
    };

    // 先将预演中发现的冲突/歧义/异常持久化进 file_conflicts（绝不静默丢弃）
    for c in &plan.conflicts {
        let paths: Vec<PathBuf> = c.paths.iter().map(PathBuf::from).collect();
        if journal::record_conflict(
            conn,
            Some(&job_id),
            c.pixiv_id,
            &c.conflict_type,
            c.page,
            &paths,
            &c.detail,
        )
        .is_ok()
        {
            report.conflicts_recorded += 1;
        }
    }

    let total_works = plan.works.len();
    let total_files = plan.summary.planned_transfers
        + if copy_only { 0 } else { plan.duplicates.len() }
        + if !copy_only && plan.request.move_unrecognized {
            plan.unrecognized.len()
        } else {
            0
        };
    for (idx, work) in plan.works.iter().enumerate() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            report.cancelled = true;
            break;
        }
        on_progress(OrganizeProgress {
            job_id: job_id.clone(),
            phase: "works".to_string(),
            done_works: idx,
            total_works,
            files_transferred: report.files_transferred,
            total_files,
            current_pixiv_id: Some(work.pixiv_id),
        });

        let _guard = match locks.try_lock(work.pixiv_id) {
            Ok(g) => g,
            Err(err) => {
                report.works_failed += 1;
                report.errors.push(err.message);
                continue;
            }
        };

        // 核对全部源文件自 Dry-Run 以来未发生变化
        let mut changed = false;
        for p in &work.pages {
            if !verify_source_unchanged(Path::new(&p.src), p.size, p.mtime) {
                changed = true;
                report.source_changed_skipped += 1;
                let _ = journal::record_conflict(
                    conn,
                    Some(&job_id),
                    Some(work.pixiv_id),
                    "source_changed",
                    Some(p.page),
                    &[PathBuf::from(&p.src)],
                    "源文件在 Dry-Run 预演后被修改或删除，已跳过该作品",
                );
                report.conflicts_recorded += 1;
                break;
            }
        }
        if changed {
            continue;
        }

        if work.mode == "multi_zip" {
            let zip_dst = PathBuf::from(&work.target_path);
            match pack_sources_to_zip_verified(work, &zip_dst, &job_id) {
                Ok(entries) => {
                    let mut idx_rows = Vec::with_capacity(entries.len());
                    let zip_str = zip_dst.to_string_lossy().into_owned();
                    for (p, (entry_name, sha)) in work.pages.iter().zip(entries.iter()) {
                        idx_rows.push((
                            p.page,
                            format!("zip:{entry_name}"),
                            sha.clone(),
                            Some(zip_str.clone()),
                            Some(entry_name.clone()),
                        ));
                        // 仅在移动模式下把源散图移入恢复区，并写入 file_ops_journal；复制模式零修改！
                        if !copy_only {
                            let src_path = PathBuf::from(&p.src);
                            let rec_path = recovery_root.as_deref().map(|r| {
                                let name = src_path.file_name().unwrap_or_default();
                                r.join(&job_id).join(format!(
                                    "{}_{}",
                                    sha.get(..8).unwrap_or("orig"),
                                    name.to_string_lossy()
                                ))
                            });
                            if let Ok(op_id) = journal::record_planned(
                                conn,
                                &job_id,
                                FileOpType::PackZip,
                                Some(work.pixiv_id),
                                &src_path,
                                None,
                                Some(&zip_dst),
                                rec_path.as_deref(),
                                Some(sha),
                            ) {
                                let _ = journal::set_state(conn, op_id, "committed", None);
                                if let Some(rec) = rec_path.as_deref() {
                                    if let Some(parent) = rec.parent() {
                                        let _ = std::fs::create_dir_all(parent);
                                    }
                                    if std::fs::rename(&src_path, rec).is_err() {
                                        if std::fs::copy(&src_path, rec).is_ok()
                                            && journal::file_sha256(rec).is_ok_and(|h| h == *sha)
                                        {
                                            let _ = std::fs::remove_file(&src_path);
                                        }
                                    }
                                }
                                let _ = journal::set_state(conn, op_id, "cleaned", None);
                            }
                        }
                        report.files_transferred += 1;
                    }
                    report.zips_packed += 1;
                    if plan.request.update_index {
                        let _ = upsert_artwork_index(conn, work, &idx_rows);
                        if let Ok(thumbs_dir) = crate::platform::paths::thumbnails_dir() {
                            let target = thumbs_dir.join(format!("{}.jpg", work.pixiv_id));
                            let first_entry = idx_rows.first().and_then(|r| r.4.as_deref());
                            let _ = crate::commands::thumbnails::ensure_thumbnail_from_zip(
                                &zip_dst,
                                first_entry,
                                &target,
                            );
                        }
                    }
                    report.works_succeeded += 1;
                }
                Err(err) => {
                    report.works_failed += 1;
                    report
                        .errors
                        .push(format!("作品 {} 打包失败：{}", work.pixiv_id, err.message));
                }
            }
            continue;
        }

        // single / multi_folder / standalone_zip
        let op_type = if copy_only {
            FileOpType::Copy
        } else {
            FileOpType::Move
        };
        let mut idx_rows = Vec::new();
        let mut work_ok = true;
        for p in &work.pages {
            let src = Path::new(&p.src);
            let dst = Path::new(&p.dst);
            match journal::execute_file_transfer(
                conn,
                &job_id,
                op_type,
                Some(work.pixiv_id),
                src,
                dst,
                recovery_root.as_deref(),
                copy_only,
            ) {
                Ok(_) => {
                    report.files_transferred += 1;
                    let sha = p
                        .sha256
                        .clone()
                        .or_else(|| journal::file_sha256(dst).ok())
                        .unwrap_or_default();
                    if work.mode == "standalone_zip" {
                        let zip_str = dst.to_string_lossy().into_owned();
                        idx_rows.push((
                            0,
                            zip_str.clone(),
                            sha,
                            Some(zip_str),
                            None,
                        ));
                    } else {
                        idx_rows.push((p.page, dst.to_string_lossy().into_owned(), sha, None, None));
                    }
                }
                Err(err) => {
                    work_ok = false;
                    report.errors.push(format!(
                        "作品 {} 文件传输失败（{}）：{}",
                        work.pixiv_id,
                        src.display(),
                        err.message
                    ));
                    break;
                }
            }
        }
        if work_ok {
            if plan.request.update_index {
                let _ = upsert_artwork_index(conn, work, &idx_rows);
                if let Ok(thumbs_dir) = crate::platform::paths::thumbnails_dir() {
                    let target = thumbs_dir.join(format!("{}.jpg", work.pixiv_id));
                    if work.mode == "standalone_zip" {
                        let _ = crate::commands::thumbnails::ensure_thumbnail_from_zip(
                            Path::new(&work.target_path),
                            None,
                            &target,
                        );
                    } else if let Some(first) = idx_rows.first() {
                        let _ = crate::commands::thumbnails::ensure_thumbnail(
                            Path::new(&first.1),
                            &target,
                        );
                    }
                }
            }
            report.works_succeeded += 1;
        } else {
            report.works_failed += 1;
        }
    }

    // 处理精确 SHA256 重复项：复制模式绝不触碰源目录！
    for dup in &plan.duplicates {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            report.cancelled = true;
            break;
        }
        if copy_only {
            report.duplicates_skipped += 1;
            continue;
        }
        let src = Path::new(&dup.duplicate_path);
        if !verify_source_unchanged(src, dup.size, dup.mtime) {
            report.source_changed_skipped += 1;
            continue;
        }
        let name = src.file_name().unwrap_or_default();
        let trash_dst = duplicates_root
            .join(&job_id)
            .join(format!("{}_{}", dup.sha256.get(..8).unwrap_or("dup"), name.to_string_lossy()));
        match journal::execute_file_transfer(
            conn,
            &job_id,
            FileOpType::TrashDup,
            Some(dup.pixiv_id),
            src,
            &trash_dst,
            recovery_root.as_deref(),
            false,
        ) {
            Ok(_) => {
                report.duplicates_trashed += 1;
                on_progress(OrganizeProgress {
                    job_id: job_id.clone(),
                    phase: "duplicates".to_string(),
                    done_works: report.works_succeeded + report.works_failed,
                    total_works,
                    files_transferred: report.files_transferred + report.duplicates_trashed,
                    total_files,
                    current_pixiv_id: Some(dup.pixiv_id),
                });
            }
            Err(err) => report
                .errors
                .push(format!("隔离重复文件失败（{}）：{}", src.display(), err.message)),
        }
    }

    // 处理未识别文件：仅在移动模式且用户明确开启时才移动，并保留「来源目录名/相对路径」
    if !copy_only && plan.request.move_unrecognized {
        for u in &plan.unrecognized {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                report.cancelled = true;
                break;
            }
            let Some(ref dst_s) = u.dst else { continue };
            let src = Path::new(&u.src);
            if !verify_source_unchanged(src, u.size, u.mtime) {
                report.source_changed_skipped += 1;
                continue;
            }
            let dst = Path::new(dst_s);
            match journal::execute_file_transfer(
                conn,
                &job_id,
                FileOpType::Move,
                None,
                src,
                dst,
                recovery_root.as_deref(),
                false,
            ) {
                Ok(_) => {
                    report.unrecognized_moved += 1;
                    on_progress(OrganizeProgress {
                        job_id: job_id.clone(),
                        phase: "unrecognized".to_string(),
                        done_works: report.works_succeeded + report.works_failed,
                        total_works,
                        files_transferred: report.files_transferred
                            + report.duplicates_trashed
                            + report.unrecognized_moved,
                        total_files,
                        current_pixiv_id: None,
                    });
                }
                Err(err) => report
                    .errors
                    .push(format!("移动未识别文件失败（{}）：{}", src.display(), err.message)),
            }
        }
    }

    on_progress(OrganizeProgress {
        job_id,
        phase: "done".to_string(),
        done_works: report.works_succeeded + report.works_failed,
        total_works,
        files_transferred: report.files_transferred
            + report.duplicates_trashed
            + report.unrecognized_moved,
        total_files,
        current_pixiv_id: None,
    });

    Ok(report)
}

/// 查询冲突列表（支持按未解决筛选）。
pub fn list_conflicts(
    conn: &Connection,
    unresolved_only: bool,
    limit: usize,
) -> AppResult<Vec<FileConflictRecord>> {
    let sql = if unresolved_only {
        "SELECT id, job_id, pixiv_id, conflict_type, page, paths_json, detail, resolution, created_at, resolved_at
           FROM file_conflicts
          WHERE resolved_at IS NULL
          ORDER BY id DESC
          LIMIT ?1"
    } else {
        "SELECT id, job_id, pixiv_id, conflict_type, page, paths_json, detail, resolution, created_at, resolved_at
           FROM file_conflicts
          ORDER BY id DESC
          LIMIT ?1"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map([limit as i64], |r| {
            let paths_json: String = r.get(5)?;
            let paths: Vec<String> = serde_json::from_str(&paths_json).unwrap_or_default();
            Ok(FileConflictRecord {
                id: r.get(0)?,
                job_id: r.get(1)?,
                pixiv_id: r.get(2)?,
                conflict_type: r.get(3)?,
                page: r.get(4)?,
                paths,
                detail: r.get(6)?,
                resolution: r.get(7)?,
                created_at: r.get(8)?,
                resolved_at: r.get(9)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn resolve_conflict(conn: &Connection, conflict_id: i64, resolution: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE file_conflicts
            SET resolution = ?2,
                resolved_at = datetime('now')
          WHERE id = ?1",
        params![conflict_id, resolution],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 单元测试与独立沙盒端到端回归
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn write_bytes(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let f = std::fs::File::create(path).unwrap();
        let mut w = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, data) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn rejects_overlapping_source_and_output_dirs() {
        let dir = crate::db::tests::temp_dir("org_overlap");
        let src = dir.join("pixiv");
        let out = src.join("library");
        std::fs::create_dir_all(&src).unwrap();

        let req = OrganizeRequest {
            sources: vec![SourceDirConfig {
                path: src.to_string_lossy().into_owned(),
                page_base: PageBasePreference::Unknown,
            }],
            output_dir: out.to_string_lossy().into_owned(),
            unrecognized_dir: None,
            copy_only: true,
            move_unrecognized: false,
            apply_auto_zip: true,
            update_index: false,
            same_page_policy: SamePageConflictPolicy::KeepBoth,
        };
        let err = build_plan(&req, &StorageRuleConfig::default(), None, None).unwrap_err();
        assert!(err.message.contains("重叠"));
    }

    #[test]
    fn enforces_page_ambiguity_dedup_rules_zip_classification_and_repeated_manga_page() {
        let dir = crate::db::tests::temp_dir("org_safety");
        let s_pixeval = dir.join("Pixeval");
        let s_main = dir.join("Main");
        let s_doc = dir.join("Documented");
        let out = dir.join("Output");
        let unrec = dir.join("UnSorted");
        std::fs::create_dir_all(&s_pixeval).unwrap();
        std::fs::create_dir_all(&s_main).unwrap();
        std::fs::create_dir_all(&s_doc).unwrap();

        // 1. 单图作品（无页码）
        write_bytes(&s_main.join("Hello_116454150.jpg"), b"single-116454150");

        // 2. 确认 0-based 多图（跨目录，且 p1 与 p2 内容恰好相同 — 合法漫画重复页必须保留！）
        write_bytes(&s_pixeval.join("[Alice] 139663697p0.png"), b"p0-bytes");
        write_bytes(&s_pixeval.join("[Alice] 139663697p1.png"), b"repeated-panel");
        write_bytes(&s_pixeval.join("[Alice] 139663697p2.png"), b"repeated-panel");
        // 同页精确 SHA256 重复（应去重）
        write_bytes(&s_doc.join("Dup_139663697_p0.png"), b"p0-bytes");

        // 3. 歧义作品：只有 p1、p2 且无来源预设与远端页数（绝不能自动前移！）
        write_bytes(&s_main.join("Amb_122222222_p1.jpg"), b"amb-1");
        write_bytes(&s_main.join("Amb_122222222_p2.jpg"), b"amb-2");

        // 4. 同页不同内容冲突（必须保留全部，写入冲突表！）
        write_bytes(&s_pixeval.join("Conf_133333333_p0.jpg"), b"version-a");
        write_bytes(&s_main.join("Conf_133333333_p0.jpg"), b"version-b");

        // 5. 合法作品 ZIP 与 Ugoira ZIP 与损坏 ZIP
        make_zip(
            &s_doc.join("GoodZip_144444444.zip"),
            &[("144444444_p0.jpg", b"z0"), ("144444444_p1.jpg", b"z1")],
        );
        make_zip(
            &s_doc.join("Ugoira_155555555.zip"),
            &[("000000.jpg", b"f0"), ("000001.jpg", b"f1")],
        );
        write_bytes(&s_doc.join("Bad_166666666.zip"), b"not-a-valid-zip");

        // 6. 未识别文件
        write_bytes(&s_main.join("random_photo.jpg"), b"no-id");

        let req = OrganizeRequest {
            sources: vec![
                SourceDirConfig {
                    path: s_pixeval.to_string_lossy().into_owned(),
                    page_base: PageBasePreference::Unknown,
                },
                SourceDirConfig {
                    path: s_main.to_string_lossy().into_owned(),
                    page_base: PageBasePreference::Unknown,
                },
                SourceDirConfig {
                    path: s_doc.to_string_lossy().into_owned(),
                    page_base: PageBasePreference::Unknown,
                },
            ],
            output_dir: out.to_string_lossy().into_owned(),
            unrecognized_dir: Some(unrec.to_string_lossy().into_owned()),
            copy_only: true,
            move_unrecognized: true, // 复制模式下必须被安全忽略
            apply_auto_zip: true,
            update_index: false,
            same_page_policy: SamePageConflictPolicy::KeepBoth,
        };
        let rules = StorageRuleConfig::default();
        let plan = build_plan(&req, &rules, None, None).unwrap();

        assert_eq!(plan.summary.single_works, 1);
        assert_eq!(plan.summary.multi_folder_works, 1);
        assert_eq!(plan.summary.standalone_zip_works, 1);
        assert_eq!(plan.summary.exact_duplicates, 1);
        assert_eq!(plan.summary.ambiguous_works, 1);
        assert_eq!(plan.summary.same_page_conflicts, 1);
        assert_eq!(plan.summary.anomaly_zips, 2);
        assert_eq!(plan.summary.unrecognized_files, 1);
        assert!(!plan.summary.move_unrecognized);

        // 确认 139663697 的 3 页（含两页相同内容）均被保留
        let w139 = plan.works.iter().find(|w| w.pixiv_id == 139663697).unwrap();
        assert_eq!(w139.pages.len(), 3);
        assert!(w139.target_path.contains("139663697"));
        // 默认不按作者分目录
        assert!(!w139.target_path.contains("[Alice]"));

        // 执行复制模式：源目录必须零修改！
        let conn = db::init(&dir.join("lib.db")).unwrap();
        let locks = ArtworkLocks::default();
        let rep = execute_plan(&conn, &locks, &plan, None, |_| {}).unwrap();
        assert_eq!(rep.works_succeeded, 3);
        assert_eq!(rep.duplicates_skipped, 1);
        assert_eq!(rep.unrecognized_moved, 0);
        assert!(s_doc.join("Dup_139663697_p0.png").is_file());
        assert!(s_main.join("random_photo.jpg").is_file());
        assert!(s_doc.join("Ugoira_155555555.zip").is_file());
        assert!(s_doc.join("Bad_166666666.zip").is_file());
    }

    #[test]
    fn move_mode_auto_zips_at_threshold_and_supports_undo() {
        let dir = crate::db::tests::temp_dir("org_move_undo");
        let src = dir.join("Src");
        let out = dir.join("Out");
        let unrec = dir.join("UnSorted");
        std::fs::create_dir_all(&src).unwrap();

        // 1. 恰好 6 页的作品（>= 6 自动打包为 ZIP）
        for p in 0..6 {
            write_bytes(
                &src.join(format!("Comic_177777777_p{p}.jpg")),
                format!("page-{p}").as_bytes(),
            );
        }
        // 2. 单图（测试移动与一键撤销）
        let single_src = src.join("Solo_188888888.jpg");
        write_bytes(&single_src, b"solo-bytes");
        // 3. 未识别文件（移动模式下保留来源目录相对路径）
        let unrec_src = src.join("nested/misc.png");
        write_bytes(&unrec_src, b"misc-bytes");

        let req = OrganizeRequest {
            sources: vec![SourceDirConfig {
                path: src.to_string_lossy().into_owned(),
                page_base: PageBasePreference::Unknown,
            }],
            output_dir: out.to_string_lossy().into_owned(),
            unrecognized_dir: Some(unrec.to_string_lossy().into_owned()),
            copy_only: false,
            move_unrecognized: true,
            apply_auto_zip: true,
            update_index: true,
            same_page_policy: SamePageConflictPolicy::KeepLarger,
        };
        let rules = StorageRuleConfig {
            auto_zip_enabled: true,
            auto_zip_threshold: 6,
            ..Default::default()
        };
        let conn = db::init(&dir.join("lib.db")).unwrap();
        let locks = ArtworkLocks::default();
        let plan = build_plan(&req, &rules, Some(&conn), None).unwrap();
        assert_eq!(plan.summary.multi_zip_works, 1);
        assert_eq!(plan.summary.single_works, 1);

        let rep = execute_plan(&conn, &locks, &plan, None, |_| {}).unwrap();
        assert_eq!(rep.works_succeeded, 2);
        assert_eq!(rep.zips_packed, 1);
        assert_eq!(rep.unrecognized_moved, 1);
        assert!(!single_src.exists());
        assert!(unrec.join("Src/nested/misc.png").is_file());

        // DB 索引已写入且包含 zip 模式作品
        let zip_mode: String = conn
            .query_row(
                "SELECT storage_mode FROM artworks WHERE pixiv_id = 177777777",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(zip_mode, "zip");

        // 一键撤销：所有原始文件完整回到原路径！
        let undo = journal::undo_job(&conn, &rep.job_id).unwrap();
        assert_eq!(undo.restored, 8);
        assert!(single_src.is_file());
        assert!(unrec_src.is_file());
        for p in 0..6 {
            assert!(src.join(format!("Comic_177777777_p{p}.jpg")).is_file());
        }
    }

    #[test]
    fn keep_larger_policy_picks_higher_resolution_and_isolates_smaller() {
        let dir = crate::db::tests::temp_dir("org_keep_larger");
        let s1 = dir.join("S1");
        let s2 = dir.join("S2");
        let out = dir.join("Out");
        std::fs::create_dir_all(&s1).unwrap();
        std::fs::create_dir_all(&s2).unwrap();

        // 生成两张真实 PNG：小图 10x10 vs 大图 40x30（同作品同页不同内容）
        let small_path = s1.join("Art_199999999_p0.png");
        let large_path = s2.join("Art_199999999_p0.png");
        image::RgbImage::from_fn(10, 10, |x, y| image::Rgb([x as u8, y as u8, 1]))
            .save(&small_path)
            .unwrap();
        image::RgbImage::from_fn(40, 30, |x, y| image::Rgb([x as u8, y as u8, 2]))
            .save(&large_path)
            .unwrap();

        let req = OrganizeRequest {
            sources: vec![
                SourceDirConfig {
                    path: s1.to_string_lossy().into_owned(),
                    page_base: PageBasePreference::Unknown,
                },
                SourceDirConfig {
                    path: s2.to_string_lossy().into_owned(),
                    page_base: PageBasePreference::Unknown,
                },
            ],
            output_dir: out.to_string_lossy().into_owned(),
            unrecognized_dir: None,
            copy_only: false,
            move_unrecognized: false,
            apply_auto_zip: true,
            update_index: false,
            same_page_policy: SamePageConflictPolicy::KeepLarger,
        };
        let rules = StorageRuleConfig::default();
        let plan = build_plan(&req, &rules, None, None).unwrap();
        assert_eq!(plan.summary.same_page_conflicts, 0);
        assert_eq!(plan.summary.single_works, 1);
        assert_eq!(plan.summary.exact_duplicates, 1);
        assert_eq!(plan.works[0].pages[0].src, large_path.to_string_lossy());
        assert_eq!(plan.duplicates[0].duplicate_path, small_path.to_string_lossy());

        let conn = db::init(&dir.join("lib.db")).unwrap();
        let locks = ArtworkLocks::default();
        let rep = execute_plan(&conn, &locks, &plan, None, |_| {}).unwrap();
        assert_eq!(rep.works_succeeded, 1);
        assert_eq!(rep.duplicates_trashed, 1);
        assert_eq!(
            image::image_dimensions(Path::new(&plan.works[0].target_path)).unwrap(),
            (40, 30)
        );

        // 同尺寸但 SHA256 不同（例如表情差分）绝不能当作精确重复丢弃，必须保留冲突
        let v1 = s1.join("Expr_199999998_p0.png");
        let v2 = s2.join("Expr_199999998_p0.png");
        image::RgbImage::from_fn(20, 20, |x, y| image::Rgb([x as u8, y as u8, 10]))
            .save(&v1)
            .unwrap();
        image::RgbImage::from_fn(20, 20, |x, y| image::Rgb([x as u8, y as u8, 200]))
            .save(&v2)
            .unwrap();
        let plan2 = build_plan(&req, &rules, None, None).unwrap();
        assert_eq!(plan2.summary.same_page_conflicts, 1);
    }
}
