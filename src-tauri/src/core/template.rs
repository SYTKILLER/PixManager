//! 可配置存储规则与 Windows 安全命名模板引擎。
//!
//! 解决审查报告 P1-09，并遵守用户偏好（默认不按作者分目录）：
//! - 单图：`{title}_{id}.{ext}`
//! - 多图文件夹：`{title}_{id}\{id}_p{page}.{ext}`
//! - 自动打包阈值统一为 `page_count >= N`（默认 `N = 6`）
//! - 严格清洗 Windows 非法字符、保留设备名（CON/AUX/NUL/PRN/COM1..9/LPT1..9）、
//!   尾部空格与句点、超长路径及路径穿越。

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

/// 单段目录/文件名的最大字符数，确保深层路径在 Windows 下不易超限。
const MAX_SEGMENT_CHARS: usize = 120;
/// 绝对路径长度软上限（给 Windows `MAX_PATH = 260` 留出 `.part` / 临时后缀余量）。
const MAX_FULL_PATH_CHARS: usize = 235;

/// 存储与命名规则配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageRuleConfig {
    /// 是否按作者建立一级子目录（默认 `false`：暂不按作者分目录）。
    pub use_author_dir: bool,
    /// 作者子目录模板（仅在 `use_author_dir = true` 时生效）。
    pub author_dir_template: String,
    /// 单图作品文件名模板（不含扩展名）。
    pub single_template: String,
    /// 多图作品子文件夹名模板。
    pub multi_folder_template: String,
    /// 多图作品内单页文件名模板（不含扩展名）。
    pub multi_page_template: String,
    /// 超过阈值打包为 ZIP 时的文件名模板（不含 `.zip`）。
    pub archive_template: String,
    /// 是否启用「多图作品页数 >= 阈值时自动打包为 ZIP」。
    pub auto_zip_enabled: bool,
    /// 自动打包阈值：统一口径为 `page_count >= auto_zip_threshold`（默认 `6`）。
    pub auto_zip_threshold: usize,
    /// 恢复区子目录名（原文件先移入此处，严禁静默硬删除）。
    pub recovery_dir_name: String,
    /// 重复副本隔离区子目录名。
    pub duplicates_dir_name: String,
}

impl Default for StorageRuleConfig {
    fn default() -> Self {
        Self {
            use_author_dir: false,
            author_dir_template: "{author}".to_string(),
            single_template: "{title}_{id}".to_string(),
            multi_folder_template: "{title}_{id}".to_string(),
            multi_page_template: "{id}_p{page}".to_string(),
            archive_template: "{title}_{id}".to_string(),
            auto_zip_enabled: true,
            auto_zip_threshold: 6,
            recovery_dir_name: ".pixmanager_recovery".to_string(),
            duplicates_dir_name: "_Duplicates_Trash".to_string(),
        }
    }
}

/// 模板渲染上下文。
#[derive(Debug, Clone)]
pub struct NamingContext<'a> {
    pub pixiv_id: i64,
    pub title: &'a str,
    pub author: &'a str,
    pub author_id: Option<i64>,
    pub page: Option<i64>,
    pub ext: &'a str,
}

impl StorageRuleConfig {
    /// 统一阈值口径：仅当开启自动打包且 `page_count >= auto_zip_threshold` 时返回 `true`。
    pub fn should_auto_zip(&self, page_count: usize) -> bool {
        self.auto_zip_enabled && page_count >= self.auto_zip_threshold
    }

    /// 校验模板合法性与唯一性约束。
    pub fn validate(&self) -> AppResult<()> {
        if self.auto_zip_threshold < 2 {
            return Err(AppError::invalid("自动打包阈值至少为 2 张"));
        }
        for (label, tpl) in [
            ("单图命名模板", self.single_template.as_str()),
            ("多图文件夹模板", self.multi_folder_template.as_str()),
            ("ZIP 归档命名模板", self.archive_template.as_str()),
        ] {
            check_template_safety(label, tpl)?;
            if !tpl.contains("{id}") {
                return Err(AppError::invalid(format!(
                    "{label}必须包含 {{id}}，以避免不同作品重名覆盖"
                )));
            }
        }
        check_template_safety("多图单页模板", &self.multi_page_template)?;
        if !self.multi_page_template.contains("{page}") {
            return Err(AppError::invalid(
                "多图单页模板必须包含 {page}，以避免同作品不同页重名覆盖",
            ));
        }
        if self.use_author_dir {
            check_template_safety("作者目录模板", &self.author_dir_template)?;
        }
        for (label, name) in [
            ("恢复区目录名", self.recovery_dir_name.as_str()),
            ("重复隔离区目录名", self.duplicates_dir_name.as_str()),
        ] {
            if name.trim().is_empty() || name.contains(['\\', '/']) || name.contains("..") {
                return Err(AppError::invalid(format!("{label}必须是安全的单级目录名")));
            }
        }
        Ok(())
    }

    /// 解析单图作品的正式目标路径（不触碰磁盘）。
    pub fn resolve_single_path(&self, root: &Path, ctx: &NamingContext<'_>) -> AppResult<PathBuf> {
        self.validate()?;
        let base_dir = self.base_dir_for(root, ctx)?;
        let ext = normalize_ext(ctx.ext);
        let stem = render_segment(&self.single_template, ctx, &base_dir, ext.len())?;
        let candidate = base_dir.join(format!("{stem}{ext}"));
        ensure_within_root(root, &candidate)?;
        Ok(candidate)
    }

    /// 解析多图作品的子文件夹路径（不触碰磁盘）。
    pub fn resolve_multi_dir(&self, root: &Path, ctx: &NamingContext<'_>) -> AppResult<PathBuf> {
        self.validate()?;
        let base_dir = self.base_dir_for(root, ctx)?;
        let folder = render_segment(&self.multi_folder_template, ctx, &base_dir, 24)?;
        let candidate = base_dir.join(folder);
        ensure_within_root(root, &candidate)?;
        Ok(candidate)
    }

    /// 解析多图作品内单页文件的正式目标路径（不触碰磁盘）。
    pub fn resolve_multi_page_path(
        &self,
        root: &Path,
        work_dir: &Path,
        ctx: &NamingContext<'_>,
    ) -> AppResult<PathBuf> {
        self.validate()?;
        ensure_within_root(root, work_dir)?;
        let ext = normalize_ext(ctx.ext);
        let stem = render_segment(&self.multi_page_template, ctx, work_dir, ext.len())?;
        let candidate = work_dir.join(format!("{stem}{ext}"));
        ensure_within_root(root, &candidate)?;
        Ok(candidate)
    }

    /// 解析 ZIP 归档的正式目标路径（不触碰磁盘）。
    pub fn resolve_archive_path(&self, root: &Path, ctx: &NamingContext<'_>) -> AppResult<PathBuf> {
        self.validate()?;
        let base_dir = self.base_dir_for(root, ctx)?;
        let ext = ".zip";
        let stem = render_segment(&self.archive_template, ctx, &base_dir, ext.len())?;
        let candidate = base_dir.join(format!("{stem}{ext}"));
        ensure_within_root(root, &candidate)?;
        Ok(candidate)
    }

    pub fn recovery_dir(&self, root: &Path) -> PathBuf {
        root.join(sanitize_segment(&self.recovery_dir_name, 64))
    }

    pub fn duplicates_dir(&self, root: &Path) -> PathBuf {
        root.join(sanitize_segment(&self.duplicates_dir_name, 64))
    }

    fn base_dir_for(&self, root: &Path, ctx: &NamingContext<'_>) -> AppResult<PathBuf> {
        if self.use_author_dir {
            let author_dir = render_segment(&self.author_dir_template, ctx, root, 48)?;
            let dir = root.join(author_dir);
            ensure_within_root(root, &dir)?;
            Ok(dir)
        } else {
            Ok(root.to_path_buf())
        }
    }
}

fn check_template_safety(label: &str, tpl: &str) -> AppResult<()> {
    let trimmed = tpl.trim();
    if trimmed.is_empty() {
        return Err(AppError::invalid(format!("{label}不能为空")));
    }
    if trimmed.contains(['\\', '/']) {
        return Err(AppError::invalid(format!(
            "{label}不允许直接包含路径分隔符"
        )));
    }
    if trimmed.contains("..") {
        return Err(AppError::invalid(format!("{label}不允许包含 ..")));
    }
    Ok(())
}

fn normalize_ext(ext: &str) -> String {
    let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let safe: String = clean
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(10)
        .collect();
    if safe.is_empty() {
        ".jpg".to_string()
    } else if safe == "jpeg" {
        ".jpg".to_string()
    } else {
        format!(".{safe}")
    }
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.trim().to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// 清洗单个目录名或文件名（不含扩展名）。
pub fn sanitize_segment(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| match ch {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            '\u{0}'..='\u{1f}' => '_',
            other => other,
        })
        .collect();

    let mut trimmed = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        trimmed = "untitled".to_string();
    }
    if max_chars > 0 && trimmed.chars().count() > max_chars {
        trimmed = trimmed
            .chars()
            .take(max_chars)
            .collect::<String>()
            .trim_end_matches(['.', ' '])
            .to_string();
        if trimmed.is_empty() {
            trimmed = "untitled".to_string();
        }
    }
    if is_windows_reserved_name(&trimmed) {
        trimmed = format!("_{trimmed}");
    }
    trimmed
}

fn render_segment(
    template: &str,
    ctx: &NamingContext<'_>,
    parent_dir: &Path,
    reserve_tail_chars: usize,
) -> AppResult<String> {
    let id_str = ctx.pixiv_id.to_string();
    let page_str = ctx.page.unwrap_or(0).to_string();
    let author_id_str = ctx.author_id.map(|v| v.to_string()).unwrap_or_default();

    let parent_len = parent_dir.to_string_lossy().chars().count() + 1;
    let max_total = MAX_FULL_PATH_CHARS
        .saturating_sub(parent_len + reserve_tail_chars)
        .clamp(16, MAX_SEGMENT_CHARS);

    let safe_author = sanitize_segment(ctx.author, 48);
    let safe_title_raw = sanitize_segment(ctx.title, 80);

    let mut rendered = apply_placeholders(template, &id_str, &safe_title_raw, &safe_author, &author_id_str, &page_str);
    rendered = sanitize_segment(&rendered, MAX_SEGMENT_CHARS);

    // 若渲染结果过长，优先缩短标题，确保 `{id}` 与 `{page}` 不被截断！
    if rendered.chars().count() > max_total {
        let overhead = rendered.chars().count().saturating_sub(safe_title_raw.chars().count());
        let title_budget = max_total.saturating_sub(overhead).max(4);
        let short_title = sanitize_segment(ctx.title, title_budget);
        rendered = apply_placeholders(template, &id_str, &short_title, &safe_author, &author_id_str, &page_str);
        rendered = sanitize_segment(&rendered, max_total.max(id_str.len() + 8));
        if !rendered.contains(&id_str) && template.contains("{id}") {
            rendered = format!("work_{id_str}");
        }
    }

    Ok(rendered)
}

fn apply_placeholders(
    template: &str,
    id: &str,
    title: &str,
    author: &str,
    author_id: &str,
    page: &str,
) -> String {
    template
        .replace("{id}", id)
        .replace("{title}", title)
        .replace("{author}", author)
        .replace("{author_id}", author_id)
        .replace("{page}", page)
}

/// 严格检查 `candidate` 位于 `root` 之下且不含 `..` 跳转。
pub fn ensure_within_root(root: &Path, candidate: &Path) -> AppResult<()> {
    let rel = candidate
        .strip_prefix(root)
        .map_err(|_| AppError::invalid("目标路径超出图库根目录范围，已阻止写入"))?;
    if rel
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return Err(AppError::invalid("目标路径包含非法上级跳转，已阻止写入"));
    }
    Ok(())
}

/// 若目标路径已存在（且需要避免覆盖冲突），生成带 ` (2)` / ` (3)` 后缀的唯一路径。
pub fn resolve_non_colliding_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();

    for idx in 2..=9999 {
        let candidate = parent.join(format!("{stem} ({idx}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    parent.join(format!("{stem}_{stamp}{ext}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_omits_author_dir_and_uses_gte_threshold() {
        let cfg = StorageRuleConfig::default();
        assert!(!cfg.use_author_dir);
        assert!(cfg.validate().is_ok());
        assert!(!cfg.should_auto_zip(5));
        assert!(cfg.should_auto_zip(6));
        assert!(cfg.should_auto_zip(20));

        let root = Path::new(r"E:\Library");
        let ctx = NamingContext {
            pixiv_id: 12345678,
            title: "Hello/World:*?",
            author: "Tester",
            author_id: Some(99),
            page: Some(2),
            ext: "png",
        };
        assert_eq!(
            cfg.resolve_single_path(root, &ctx).unwrap(),
            root.join("Hello_World____12345678.png")
        );
        let dir = cfg.resolve_multi_dir(root, &ctx).unwrap();
        assert_eq!(dir, root.join("Hello_World____12345678"));
        assert_eq!(
            cfg.resolve_multi_page_path(root, &dir, &ctx).unwrap(),
            dir.join("12345678_p2.png")
        );
        assert_eq!(
            cfg.resolve_archive_path(root, &ctx).unwrap(),
            root.join("Hello_World____12345678.zip")
        );
    }

    #[test]
    fn author_dir_mode_and_windows_reserved_names_are_safe() {
        let mut cfg = StorageRuleConfig::default();
        cfg.use_author_dir = true;
        let root = Path::new(r"E:\Library");
        let ctx = NamingContext {
            pixiv_id: 42424242,
            title: "CON",
            author: "NUL. ",
            author_id: None,
            page: Some(0),
            ext: ".JPEG",
        };
        let p = cfg.resolve_single_path(root, &ctx).unwrap();
        assert_eq!(p, root.join("_NUL").join("_CON_42424242.jpg"));

        assert_eq!(sanitize_segment("AUX.txt", 50), "_AUX.txt");
        assert_eq!(sanitize_segment("com1", 50), "_com1");
        assert_eq!(sanitize_segment("...", 50), "untitled");
    }

    #[test]
    fn rejects_invalid_templates_and_keeps_id_on_long_titles() {
        let mut bad = StorageRuleConfig::default();
        bad.single_template = "{title}".into();
        assert!(bad.validate().is_err());

        let mut bad2 = StorageRuleConfig::default();
        bad2.multi_page_template = "{id}".into();
        assert!(bad2.validate().is_err());

        let mut bad3 = StorageRuleConfig::default();
        bad3.single_template = "../{id}".into();
        assert!(bad3.validate().is_err());

        let cfg = StorageRuleConfig::default();
        let long_title = "あ".repeat(300);
        let root = Path::new(r"E:\VeryLongRoot\SubFolder\PixManagerLibrary");
        let ctx = NamingContext {
            pixiv_id: 98765432,
            title: &long_title,
            author: "A",
            author_id: None,
            page: None,
            ext: "png",
        };
        let path = cfg.resolve_single_path(root, &ctx).unwrap();
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(name.contains("98765432"), "超长标题截断后必须保留 ID：{name}");
        assert!(path.to_string_lossy().chars().count() <= MAX_FULL_PATH_CHARS + 5);
    }

    #[test]
    fn resolves_collisions_without_overwriting() {
        let dir = crate::db::tests::temp_dir("tpl-collision");
        let f = dir.join("work_12345678.jpg");
        std::fs::write(&f, b"a").unwrap();
        let next = resolve_non_colliding_path(&f);
        assert_eq!(next, dir.join("work_12345678 (2).jpg"));
    }
}
