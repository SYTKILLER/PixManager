//! 历史文件名与归档包解析器。
//!
//! 覆盖真实存量目录（Pixeval、Main、Documented 等）的命名形态，
//! 并严格防止超长数字截断（如 Unix 毫秒时间戳）和短帧号误判。

use std::path::Path;

use serde::{Deserialize, Serialize};

/// 识别命中的规则来源，便于诊断与 Dry-Run 预演展示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParseRule {
    /// `标题_12345678_p1.jpg` / `12345678_p0.jpg`
    ExplicitUnderscorePage,
    /// `[作者] 139663697p0.png`
    ExplicitCompactPage,
    /// `[作者] 标题 125624194.png` / `标题_116454150.jpg`
    FilenameIdOnly,
    /// `[作者] 138838560\164.jpg`
    ParentFolderIdWithNumericFile,
    /// `Case01_子宮の宝石_113167069_1-21.zip`
    ArchiveWithRange,
    /// `[jagaimo] Illustration_2026.01.31 140610647.zip`
    ArchiveIdOnly,
}

/// 单个文件或归档包的解析结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedEntry {
    pub pixiv_id: i64,
    /// 原始解析出的页码（未做 0/1-based 偏移归一化）。
    pub page: i64,
    /// 文件名中是否显式包含页码标记（如 `_p0` / `p1` 或父目录 ID 下的纯数字帧号）。
    pub has_explicit_page: bool,
    /// 从文件名或父目录剥离 ID/页码/作者前缀后提取的标题候选。
    pub title_hint: Option<String>,
    /// 从 `[作者]` 前缀提取的作者候选（如有）。
    pub author_hint: Option<String>,
    /// 是否为 `.zip` 归档文件。
    pub is_archive: bool,
    /// 若归档文件名含 `_1-21` 这类区间后缀，记录起止范围。
    pub archive_range: Option<(i64, i64)>,
    pub source_rule: ParseRule,
}

/// 扫描一段文本中的全部连续 ASCII 数字段，返回 `(start_byte, end_byte, value)`，
/// 只保留长度在 `min_len..=max_len` 范围内的**完整**数字段（不会截取超长数字的子串）。
fn digit_runs(text: &str, min_len: usize, max_len: usize) -> Vec<(usize, usize, i64)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let len = i - start;
        if (min_len..=max_len).contains(&len) {
            if let Ok(val) = text[start..i].parse::<i64>() {
                if val > 0 {
                    out.push((start, i, val));
                }
            }
        }
    }
    out
}

/// 找出末尾符合长度 `min_len..=max_len` 的完整数字段。
fn find_last_id(text: &str, min_len: usize, max_len: usize) -> Option<(usize, usize, i64)> {
    digit_runs(text, min_len, max_len).into_iter().last()
}

/// 从 `[作者] ...` 前缀中拆分出 `(author, rest)`。
fn strip_leading_author(text: &str) -> (Option<String>, &str) {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some(close) = rest.find(']') {
            let author = rest[..close].trim();
            let remainder = rest[close + 1..].trim();
            if !author.is_empty() {
                return (Some(author.to_string()), remainder);
            }
        }
    }
    (None, trimmed)
}

fn clean_title(raw: &str) -> Option<String> {
    let (_, without_author) = strip_leading_author(raw);
    let trimmed = without_author
        .trim()
        .trim_end_matches(['_', '-', ' ', '.', '　'])
        .trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 剥离文件名末尾因重复下载/系统防重名附加的副本后缀（如 `_1`、`_2`、` (1)`），
/// 仅用于辅助识别 `标题_105063430_p2_1.png` 这类「显式页码后带副本编号」的文件名。
fn strip_trailing_copy_suffix(stem: &str) -> Option<&str> {
    if let Some(open) = stem.rfind(" (") {
        if stem.ends_with(')') {
            let num = &stem[open + 2..stem.len() - 1];
            if !num.is_empty() && num.len() <= 3 && num.bytes().all(|b| b.is_ascii_digit()) {
                return Some(&stem[..open]);
            }
        }
    }
    if let Some(pos) = stem.rfind('_') {
        let tail = &stem[pos + 1..];
        if !tail.is_empty() && tail.len() <= 2 && tail.bytes().all(|b| b.is_ascii_digit()) {
            return Some(&stem[..pos]);
        }
    }
    None
}

/// 解析类似 `12345678_p0` / `12345678p12` / `12345678_p2_1` 的显式页码后缀。
///
/// 允许带 `_p` / `p` 时识别 6..=10 位 ID（兼容早期 6 位 Pixiv 作品）；
/// 页码部分必须为纯数字且前面紧密贴合 ID（避免把 `2026_part2` 之类误判为 ID）。
fn parse_explicit_page_stem(stem: &str) -> Option<(usize, i64, i64, ParseRule)> {
    if let Some(res) = parse_explicit_page_stem_exact(stem) {
        return Some(res);
    }
    // 兼容 `Neuro Juice_105063430_p2_1.png` / `Endfield_147311830_p14_1.jpg` 等带尾部副本序号的真实文件
    if let Some(base) = strip_trailing_copy_suffix(stem) {
        return parse_explicit_page_stem_exact(base);
    }
    None
}

fn parse_explicit_page_stem_exact(stem: &str) -> Option<(usize, i64, i64, ParseRule)> {
    let bytes = stem.as_bytes();
    // 从右向左找最后一个纯数字后缀
    let mut end = bytes.len();
    if end == 0 || !bytes[end - 1].is_ascii_digit() {
        return None;
    }
    while end > 0 && bytes[end - 1].is_ascii_digit() {
        end -= 1;
    }
    let page_part = &stem[end..];
    if page_part.is_empty() || page_part.len() > 4 {
        return None;
    }
    let page = page_part.parse::<i64>().ok()?;
    let before_page = &stem[..end];

    let (id_part, rule) = if let Some(stripped) = before_page
        .strip_suffix("_p")
        .or_else(|| before_page.strip_suffix("_P"))
    {
        (stripped, ParseRule::ExplicitUnderscorePage)
    } else if let Some(stripped) = before_page
        .strip_suffix('p')
        .or_else(|| before_page.strip_suffix('P'))
    {
        // `p` 无下划线时要求前面紧跟数字（如 `139663697p0`），防止标题末尾单词误触。
        if !stripped.as_bytes().last().is_some_and(u8::is_ascii_digit) {
            return None;
        }
        (stripped, ParseRule::ExplicitCompactPage)
    } else {
        return None;
    };

    // ID 必须位于 `id_part` 的最末尾（紧接在 `_p`/`p` 之前），且完整数字长度为 6..=10
    let (id_start, id_end, id) = find_last_id(id_part, 6, 10)?;
    if id_end != id_part.len() {
        return None;
    }
    Some((id_start, id, page, rule))
}

/// 解析归档文件名末尾的页码范围后缀，例如 `Case01_子宮の宝石_113167069_1-21`。
fn parse_archive_range_suffix(stem: &str) -> Option<(&str, (i64, i64))> {
    let pos = stem.rfind(['_', ' '])?;
    let suffix = &stem[pos + 1..];
    let (a, b) = suffix.split_once('-')?;
    if a.is_empty() || b.is_empty() || a.len() > 4 || b.len() > 4 {
        return None;
    }
    if !a.bytes().all(|c| c.is_ascii_digit()) || !b.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let start = a.parse::<i64>().ok()?;
    let end = b.parse::<i64>().ok()?;
    if end < start {
        return None;
    }
    Some((&stem[..pos], (start, end)))
}

/// 解析单个本地路径（图片或 `.zip` 归档）。
pub fn parse_path(path: &Path) -> Option<ParsedEntry> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let is_archive = ext == "zip";
    let stem = path.file_stem()?.to_str()?;
    let (author_hint, _) = strip_leading_author(stem);

    // 1. 归档包（.zip）
    if is_archive {
        if let Some((before_range, range)) = parse_archive_range_suffix(stem) {
            if let Some((id_start, _, id)) = find_last_id(before_range, 7, 10) {
                return Some(ParsedEntry {
                    pixiv_id: id,
                    page: 0,
                    has_explicit_page: false,
                    title_hint: clean_title(&before_range[..id_start]),
                    author_hint,
                    is_archive: true,
                    archive_range: Some(range),
                    source_rule: ParseRule::ArchiveWithRange,
                });
            }
        }
        if let Some((id_start, _, id)) = find_last_id(stem, 7, 10) {
            return Some(ParsedEntry {
                pixiv_id: id,
                page: 0,
                has_explicit_page: false,
                title_hint: clean_title(&stem[..id_start]),
                author_hint,
                is_archive: true,
                archive_range: None,
                source_rule: ParseRule::ArchiveIdOnly,
            });
        }
        return None;
    }

    // 2. 文件名带显式 `_pN` 或 `pN` 页码
    if let Some((id_start, id, page, rule)) = parse_explicit_page_stem(stem) {
        return Some(ParsedEntry {
            pixiv_id: id,
            page,
            has_explicit_page: true,
            title_hint: clean_title(&stem[..id_start]),
            author_hint,
            is_archive: false,
            archive_range: None,
            source_rule: rule,
        });
    }

    // 3. 文件名只有 ID（单图，如 `[作者] 标题 125624194.png` / `标题_116454150.jpg`）
    if let Some((id_start, _, id)) = find_last_id(stem, 7, 10) {
        return Some(ParsedEntry {
            pixiv_id: id,
            page: 0,
            has_explicit_page: false,
            title_hint: clean_title(&stem[..id_start]),
            author_hint,
            is_archive: false,
            archive_range: None,
            source_rule: ParseRule::FilenameIdOnly,
        });
    }

    // 4. 父文件夹带 ID，文件名为纯数字页码（如 `[作者] 138838560\0.jpg`）
    if !stem.is_empty() && stem.len() <= 4 && stem.bytes().all(|c| c.is_ascii_digit()) {
        if let (Some(parent_name), Ok(page)) = (
            path.parent()
                .and_then(|d| d.file_name())
                .map(|n| n.to_string_lossy().into_owned()),
            stem.parse::<i64>(),
        ) {
            if let Some((id_start, _, id)) = find_last_id(&parent_name, 7, 10) {
                let (parent_author, _) = strip_leading_author(&parent_name);
                return Some(ParsedEntry {
                    pixiv_id: id,
                    page,
                    has_explicit_page: true,
                    title_hint: clean_title(&parent_name[..id_start]),
                    author_hint: parent_author,
                    is_archive: false,
                    archive_range: None,
                    source_rule: ParseRule::ParentFolderIdWithNumericFile,
                });
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_pixeval_main_documented_samples() {
        // Pixeval 多图目录（目录无 ID，文件名紧凑 pN）
        let p = Path::new(r"E:\Pictures\Pixeval\Pictures\[-12G] 宗主（P12）\[-12G] 139624520p14.png");
        let e = parse_path(p).unwrap();
        assert_eq!(e.pixiv_id, 139624520);
        assert_eq!(e.page, 14);
        assert!(e.has_explicit_page);
        assert_eq!(e.author_hint.as_deref(), Some("-12G"));
        assert_eq!(e.source_rule, ParseRule::ExplicitCompactPage);

        // Main 多图（_p1 起始，标题含特殊符号）
        let p = Path::new(r"E:\Pictures\Pixiv\Main\(18+）ラビットホール_116314383_p2.jpg");
        let e = parse_path(p).unwrap();
        assert_eq!(e.pixiv_id, 116314383);
        assert_eq!(e.page, 2);
        assert!(e.has_explicit_page);
        assert_eq!(e.title_hint.as_deref(), Some("(18+）ラビットホール"));
        assert_eq!(e.source_rule, ParseRule::ExplicitUnderscorePage);

        // Documented 无 ID 目录下的纯 ID_pN
        let p = Path::new(r"E:\Pictures\Pixiv\Documented\#龙梅梅 OC9 展示原件 - 伊猫[死了活]的插画 - pixiv\101433564_p0.jpg");
        let e = parse_path(p).unwrap();
        assert_eq!(e.pixiv_id, 101433564);
        assert_eq!(e.page, 0);
        assert!(e.has_explicit_page);
        assert_eq!(e.title_hint, None);

        // Pixeval 顶层单图
        let p = Path::new(r"E:\Pictures\Pixeval\Pictures\[CAISENA] 忆往昔 125624194.png");
        let e = parse_path(p).unwrap();
        assert_eq!(e.pixiv_id, 125624194);
        assert_eq!(e.page, 0);
        assert!(!e.has_explicit_page);
        assert_eq!(e.author_hint.as_deref(), Some("CAISENA"));
        assert_eq!(e.title_hint.as_deref(), Some("忆往昔"));
        assert_eq!(e.source_rule, ParseRule::FilenameIdOnly);

        // Main 特殊标题单图
        let p = Path::new(r"E:\Pictures\Pixiv\Main\%%%_116454150.jpg");
        let e = parse_path(p).unwrap();
        assert_eq!(e.pixiv_id, 116454150);
        assert_eq!(e.page, 0);
        assert!(!e.has_explicit_page);
        assert_eq!(e.title_hint.as_deref(), Some("%%%"));
    }

    #[test]
    fn parses_zip_archives_with_dates_and_ranges() {
        let p = Path::new(r"E:\Pictures\Pixiv\Documented\Case01_子宮の宝石_113167069_1-21.zip");
        let e = parse_path(p).unwrap();
        assert_eq!(e.pixiv_id, 113167069);
        assert!(e.is_archive);
        assert_eq!(e.archive_range, Some((1, 21)));
        assert_eq!(e.title_hint.as_deref(), Some("Case01_子宮の宝石"));
        assert_eq!(e.source_rule, ParseRule::ArchiveWithRange);

        let p = Path::new(r"E:\Pictures\Pixeval\Pictures\[jagaimo] Illustration_2026.01.31 140610647.zip");
        let e = parse_path(p).unwrap();
        assert_eq!(e.pixiv_id, 140610647);
        assert!(e.is_archive);
        assert_eq!(e.archive_range, None);
        assert_eq!(e.author_hint.as_deref(), Some("jagaimo"));
        assert_eq!(e.title_hint.as_deref(), Some("Illustration_2026.01.31"));
        assert_eq!(e.source_rule, ParseRule::ArchiveIdOnly);
    }

    #[test]
    fn parses_parent_folder_id_and_legacy_six_digit_with_explicit_marker() {
        let p = Path::new(r"E:\Library\[Author] 138838560\012.jpg");
        let e = parse_path(p).unwrap();
        assert_eq!(e.pixiv_id, 138838560);
        assert_eq!(e.page, 12);
        assert!(e.has_explicit_page);
        assert_eq!(e.source_rule, ParseRule::ParentFolderIdWithNumericFile);

        let legacy = Path::new(r"E:\Library\old_123456_p0.jpg");
        let e = parse_path(legacy).unwrap();
        assert_eq!(e.pixiv_id, 123456);
        assert_eq!(e.page, 0);
        assert!(e.has_explicit_page);
    }

    #[test]
    fn rejects_short_frame_numbers_and_overlong_timestamps() {
        assert!(parse_path(Path::new(r"E:\Library\random\164.jpg")).is_none());
        assert!(parse_path(Path::new(r"E:\Library\1700000000000.jpg")).is_none());
        assert!(parse_path(Path::new(r"E:\Library\1700000000000_p0.jpg")).is_none());
        assert!(parse_path(Path::new(r"E:\Library\wallpaper_final.png")).is_none());
        assert!(parse_path(Path::new(r"E:\Library\2025_08_09.png")).is_none());
    }

    #[test]
    fn picks_last_valid_id_when_title_contains_multiple_numbers() {
        let p = Path::new(r"E:\Library\2025_8_9_133657280_p1.png");
        let e = parse_path(p).unwrap();
        assert_eq!(e.pixiv_id, 133657280);
        assert_eq!(e.page, 1);

        let p2 = Path::new(r"E:\Library\reprint_12345678_remake_98765432_p3.png");
        let e2 = parse_path(p2).unwrap();
        assert_eq!(e2.pixiv_id, 98765432);
        assert_eq!(e2.page, 3);

        // 带尾部副本编号的显式页码（如 `_p14_1` / `_p2_1`）必须识别真实页码，不能塌陷到 p0
        let p3 = Path::new(r"E:\Pictures\Pixiv\Documented\Endfield Rossi Cute!!!!!!!!!!_147311830_p14_1.jpg");
        let e3 = parse_path(p3).unwrap();
        assert_eq!(e3.pixiv_id, 147311830);
        assert_eq!(e3.page, 14);
        assert!(e3.has_explicit_page);

        let p4 = Path::new(r"E:\Pictures\Pixiv\Documented\Neuro Juice_105063430_p2_1.png");
        let e4 = parse_path(p4).unwrap();
        assert_eq!(e4.pixiv_id, 105063430);
        assert_eq!(e4.page, 2);
        assert!(e4.has_explicit_page);
    }
}
