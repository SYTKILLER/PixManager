//! 聊天记录 / 文本文档 Pixiv 作品链接批量提取器。
//!
//! 特点：
//! - 零外部正则依赖，基于 ASCII 子串扫描，大文本流式按行处理不卡内存；
//! - 支持标准 `artworks/{id}`（含多语言路径）、旧版 `member_illust.php?...illust_id={id}`、
//!   `i.pximg.net/.../{id}_pN` 直链，以及可选的独立行 7–10 位纯数字 ID；
//! - 严格防截断：超过 10 位的连续数字绝不取前半段作为假 ID；
//! - 自动按首次出现顺序去重并统计重复数。

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkExtractResult {
    pub raw_matches: usize,
    pub duplicates_removed: usize,
    pub ids: Vec<i64>,
}

/// 从给定下标开始读取一段纯数字，若长度为 `min_len..=max_len` 且紧随其后不是数字则返回 `(id, end)`。
fn read_bounded_id(bytes: &[u8], start: usize, min_len: usize, max_len: usize) -> Option<(i64, usize)> {
    let mut end = start;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    let len = end - start;
    if !(min_len..=max_len).contains(&len) {
        return None;
    }
    let s = std::str::from_utf8(&bytes[start..end]).ok()?;
    let val = s.parse::<i64>().ok()?;
    if val <= 0 {
        return None;
    }
    Some((val, end))
}

fn push_id(
    id: i64,
    raw_matches: &mut usize,
    duplicates_removed: &mut usize,
    seen: &mut HashSet<i64>,
    ids: &mut Vec<i64>,
) {
    *raw_matches += 1;
    if seen.insert(id) {
        ids.push(id);
    } else {
        *duplicates_removed += 1;
    }
}

/// 从单行文本提取全部 Pixiv 作品 ID。
pub fn extract_line(
    line: &str,
    include_bare_ids: bool,
    raw_matches: &mut usize,
    duplicates_removed: &mut usize,
    seen: &mut HashSet<i64>,
    ids: &mut Vec<i64>,
) {
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut matched_on_line = false;

    // 1. `artworks/<id>`（兼容 pixiv.net/artworks/、pixiv.net/en/artworks/、ja/、zh/ 等）
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("artworks/") {
        let abs = pos + rel;
        let num_start = abs + "artworks/".len();
        // 简单确认前面确实属于 pixiv 链接上下文，防止任意路径误匹配
        let prefix = &lower[..abs];
        let is_pixiv = prefix.contains("pixiv.net/");
        if is_pixiv {
            if let Some((id, end)) = read_bounded_id(bytes, num_start, 1, 10) {
                push_id(id, raw_matches, duplicates_removed, seen, ids);
                matched_on_line = true;
                pos = end;
                continue;
            }
        }
        pos = num_start;
    }

    // 2. `member_illust.php?...illust_id=<id>`
    pos = 0;
    while let Some(rel) = lower[pos..].find("illust_id=") {
        let abs = pos + rel;
        let num_start = abs + "illust_id=".len();
        let before = &lower[..abs];
        if before.contains("pixiv.net/") || before.contains("member_illust.php") {
            if let Some((id, end)) = read_bounded_id(bytes, num_start, 1, 10) {
                push_id(id, raw_matches, duplicates_removed, seen, ids);
                matched_on_line = true;
                pos = end;
                continue;
            }
        }
        pos = num_start;
    }

    // 3. `i.pximg.net/.../<id>_p<page>`
    pos = 0;
    while let Some(rel) = lower[pos..].find("i.pximg.net/") {
        let abs = pos + rel;
        let scan_start = abs + "i.pximg.net/".len();
        // 限制到当前 URL 结束（空白或引号/尖括号）
        let url_end = lower[scan_start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']'))
            .map(|off| scan_start + off)
            .unwrap_or(lower.len());
        let url_slice = &lower[scan_start..url_end];
        if let Some(file_part_pos) = url_slice.rfind('/') {
            let fname = &url_slice[file_part_pos + 1..];
            if let Some(p_idx) = fname.find("_p") {
                let id_str = &fname[..p_idx];
                let after_p = &fname[p_idx + 2..];
                let page_digits = after_p.bytes().take_while(u8::is_ascii_digit).count();
                if (1..=10).contains(&id_str.len())
                    && id_str.bytes().all(|b| b.is_ascii_digit())
                    && page_digits > 0
                {
                    if let Ok(id) = id_str.parse::<i64>() {
                        if id > 0 {
                            push_id(id, raw_matches, duplicates_removed, seen, ids);
                            matched_on_line = true;
                        }
                    }
                }
            }
        }
        pos = url_end.max(scan_start + 1);
    }

    // 4. 可选：独立行的 7–10 位纯数字 ID（默认关闭，防聊天记录中 QQ 号/时间戳误判）
    if include_bare_ids && !matched_on_line {
        let trimmed = line.trim();
        if (7..=10).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(id) = trimmed.parse::<i64>() {
                if id > 0 {
                    push_id(id, raw_matches, duplicates_removed, seen, ids);
                }
            }
        }
    }
}

/// 从内存文本批量提取。
pub fn extract_from_text(text: &str, include_bare_ids: bool) -> LinkExtractResult {
    let mut raw_matches = 0;
    let mut duplicates_removed = 0;
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for line in text.lines() {
        extract_line(
            line,
            include_bare_ids,
            &mut raw_matches,
            &mut duplicates_removed,
            &mut seen,
            &mut ids,
        );
    }
    LinkExtractResult {
        raw_matches,
        duplicates_removed,
        ids,
    }
}

/// 流式从磁盘文件按行批量提取（支持超大聊天记录导出文件）。
pub fn extract_from_file(path: &Path, include_bare_ids: bool) -> std::io::Result<LinkExtractResult> {
    let file = std::fs::File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut raw_matches = 0;
    let mut duplicates_removed = 0;
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&buf);
        extract_line(
            &line,
            include_bare_ids,
            &mut raw_matches,
            &mut duplicates_removed,
            &mut seen,
            &mut ids,
        );
    }
    Ok(LinkExtractResult {
        raw_matches,
        duplicates_removed,
        ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_urls_from_mixed_chat_log_and_deduplicates() {
        let log = "\
\u{feff}张三 2026-12-01 21:00:12
看这张神图 https://www.pixiv.net/artworks/12345678 真的好看！
英文链接：https://www.pixiv.net/en/artworks/87654321#1
重复发送一次 https://www.pixiv.net/artworks/12345678
旧版移动链接 https://touch.pixiv.net/member_illust.php?mode=medium&illust_id=55667788
图片直链 https://i.pximg.net/img-original/img/2026/01/01/00/00/00/99887766_p0.jpg
超长数字防截断 https://www.pixiv.net/artworks/12345678901234
QQ号不能误识别 123456789
";
        let res = extract_from_text(log, false);
        assert_eq!(res.ids, vec![12345678, 87654321, 55667788, 99887766]);
        assert_eq!(res.raw_matches, 5);
        assert_eq!(res.duplicates_removed, 1);
    }

    #[test]
    fn optional_bare_ids_only_match_standalone_lines() {
        let text = "12345678\nQQ 123456789\n98765432\n1700000000000\n";
        assert!(extract_from_text(text, false).ids.is_empty());
        assert_eq!(extract_from_text(text, true).ids, vec![12345678, 98765432]);
    }
}
