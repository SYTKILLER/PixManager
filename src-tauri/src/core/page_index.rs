//! 页码起始基数（0-based vs 1-based）可信度分级器。
//!
//! 严格解决审查报告 P0-01：绝不能仅仅因为“最小页码为 1 且无 0”就自动前移重编号，
//! 否则会把「0-based 但缺了 p0」误判为完整 1-based，导致补页错位并永久丢失第 0 页。

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

/// 源目录或用户预设的页码基数偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageBasePreference {
    #[default]
    Unknown,
    ZeroBased,
    OneBased,
}

/// 页码判定的可信度来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageBaseConfidence {
    /// 磁盘上明确存在显式 `p0`，或无页码标记的单图。
    ConfirmedZeroBased,
    /// 已知远端总页数 `N`，且显式页码恰好完整覆盖 `1..=N`。
    ConfirmedOneBasedByRemote,
    /// 源目录已明确配置命名规则，且实际页码与之不矛盾。
    ConfirmedBySource,
    /// 跨来源 SHA256 内容哈希一致，唯一锚定了偏移量（如 1 -> 0）。
    ConfirmedByHash,
}

/// 页码基数判定结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PageBaseDecision {
    /// 确认是 0-based（偏移量为 0，可安全按原页码处理）。
    ZeroBased { confidence: PageBaseConfidence },
    /// 确认是 1-based（可安全加上 `shift_by = -1` 归一化为 0-based）。
    OneBased {
        confidence: PageBaseConfidence,
        shift_by: i64,
    },
    /// 存在歧义：禁止自动重编号、覆盖或按“缺 p0”盲目淘汰文件，须交由用户确认。
    Ambiguous { reason: String },
}

impl PageBaseDecision {
    /// 若判定结果已确认且唯一，返回归一化到 0-based 的偏移量（`0` 或 `-1`）。
    pub fn safe_shift(&self) -> Option<i64> {
        match self {
            PageBaseDecision::ZeroBased { .. } => Some(0),
            PageBaseDecision::OneBased { shift_by, .. } => Some(*shift_by),
            PageBaseDecision::Ambiguous { .. } => None,
        }
    }
}

/// 供分级器使用的单页观测记录。
#[derive(Debug, Clone)]
pub struct ObservedPage {
    pub page: i64,
    pub has_explicit_page: bool,
    pub sha256: Option<String>,
}

/// 根据观测页码、远端已知总页数、来源偏好与已知 0-based 哈希锚点判定页码基数。
///
/// `known_zero_based_hashes`: 已知权威 0-based 页面 `sha256 -> zero_based_page`。
pub fn classify_pages(
    pages: &[ObservedPage],
    remote_page_count: Option<i64>,
    source_pref: PageBasePreference,
    known_zero_based_hashes: Option<&HashMap<String, i64>>,
) -> PageBaseDecision {
    if pages.is_empty() {
        return PageBaseDecision::ZeroBased {
            confidence: PageBaseConfidence::ConfirmedZeroBased,
        };
    }

    // 没有任何显式页码标记且只有页 0（单图）→ 明确为 0-based，无歧义。
    let any_explicit = pages.iter().any(|p| p.has_explicit_page);
    let distinct: BTreeSet<i64> = pages.iter().map(|p| p.page).collect();
    if !any_explicit && distinct.len() == 1 && distinct.contains(&0) {
        return PageBaseDecision::ZeroBased {
            confidence: PageBaseConfidence::ConfirmedZeroBased,
        };
    }

    // 负数页码异常 → 歧义
    if let Some(&min_page) = distinct.iter().next() {
        if min_page < 0 {
            return PageBaseDecision::Ambiguous {
                reason: format!("检测到异常负数页码：{min_page}"),
            };
        }
    }

    // 规则 1：磁盘明确存在 p0 → 磁盘事实优先，确认 0-based。
    if distinct.contains(&0) {
        return PageBaseDecision::ZeroBased {
            confidence: PageBaseConfidence::ConfirmedZeroBased,
        };
    }

    // 到这里：所有观测页码均 >= 1，无 p0。
    let min_page = *distinct.iter().next().unwrap();
    let max_page = *distinct.iter().next_back().unwrap();

    // 规则 2：已知远端总页数 N，且观测集合恰好完整覆盖 1..=N（无缺页、无越界）→ 确认 1-based。
    if let Some(remote_n) = remote_page_count {
        if remote_n >= 1
            && min_page == 1
            && max_page == remote_n
            && distinct.len() as i64 == remote_n
        {
            return PageBaseDecision::OneBased {
                confidence: PageBaseConfidence::ConfirmedOneBasedByRemote,
                shift_by: -1,
            };
        }
    }

    // 规则 3：跨来源 SHA256 内容锚定（所有命中的页面必须指向同一个偏移量，否则判定歧义）。
    if let Some(anchors) = known_zero_based_hashes {
        let mut inferred_shifts: BTreeSet<i64> = BTreeSet::new();
        for p in pages {
            if let Some(hash) = p.sha256.as_deref() {
                if let Some(&known_zero_page) = anchors.get(hash) {
                    inferred_shifts.insert(known_zero_page - p.page);
                }
            }
        }
        if inferred_shifts.len() > 1 {
            return PageBaseDecision::Ambiguous {
                reason: format!("跨来源相同内容对应的页码偏移冲突：{inferred_shifts:?}"),
            };
        }
        if let Some(&shift) = inferred_shifts.iter().next() {
            return match shift {
                0 => PageBaseDecision::ZeroBased {
                    confidence: PageBaseConfidence::ConfirmedByHash,
                },
                -1 => PageBaseDecision::OneBased {
                    confidence: PageBaseConfidence::ConfirmedByHash,
                    shift_by: -1,
                },
                other => PageBaseDecision::Ambiguous {
                    reason: format!("跨来源内容偏移异常（{other}），需要人工确认"),
                },
            };
        }
    }

    // 规则 4：来源目录已明确指定页码基数预设。
    match source_pref {
        PageBasePreference::ZeroBased => {
            return PageBaseDecision::ZeroBased {
                confidence: PageBaseConfidence::ConfirmedBySource,
            };
        }
        PageBasePreference::OneBased => {
            // 若已知远端总页数且 max_page > remote_n，则与预设矛盾，不能强行套用。
            if remote_page_count.is_some_and(|n| max_page > n) {
                return PageBaseDecision::Ambiguous {
                    reason: format!(
                        "来源预设为 1-based，但最大页码 {max_page} 超过远端总页数 {:?}",
                        remote_page_count
                    ),
                };
            }
            return PageBaseDecision::OneBased {
                confidence: PageBaseConfidence::ConfirmedBySource,
                shift_by: -1,
            };
        }
        PageBasePreference::Unknown => {}
    }

    // 规则 5：无任何可靠证据能区分「完整/缺尾的 1-based」与「缺 p0 的 0-based」→ 严格标记待确认！
    PageBaseDecision::Ambiguous {
        reason: match remote_page_count {
            Some(n) => format!(
                "仅发现页码 {min_page}..={max_page}（无 p0，共 {} 页），无法区分「0-based 缺少 p0」与「1-based 缺少末尾页」（远端共 {n} 页）",
                distinct.len()
            ),
            None => format!(
                "仅发现页码 {min_page}..={max_page}（无 p0，共 {} 页），且缺少远端总页数与来源规则",
                distinct.len()
            ),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(pages: &[i64], explicit: bool) -> Vec<ObservedPage> {
        pages
            .iter()
            .map(|&p| ObservedPage {
                page: p,
                has_explicit_page: explicit,
                sha256: None,
            })
            .collect()
    }

    #[test]
    fn confirms_zero_based_when_p0_present_or_unnumbered_single() {
        let d = classify_pages(&obs(&[0, 1, 2, 3, 4], true), Some(5), PageBasePreference::Unknown, None);
        assert_eq!(
            d,
            PageBaseDecision::ZeroBased {
                confidence: PageBaseConfidence::ConfirmedZeroBased
            }
        );
        assert_eq!(d.safe_shift(), Some(0));

        let single = classify_pages(&obs(&[0], false), None, PageBasePreference::Unknown, None);
        assert_eq!(single.safe_shift(), Some(0));
    }

    #[test]
    fn confirms_one_based_only_when_remote_count_matches_exact_1_to_n() {
        let d = classify_pages(&obs(&[1, 2, 3, 4, 5], true), Some(5), PageBasePreference::Unknown, None);
        assert_eq!(
            d,
            PageBaseDecision::OneBased {
                confidence: PageBaseConfidence::ConfirmedOneBasedByRemote,
                shift_by: -1
            }
        );
        assert_eq!(d.safe_shift(), Some(-1));
    }

    #[test]
    fn never_auto_shifts_zero_based_missing_p0_or_unknown_1_to_k() {
        // P0-01 核心反例：远端 5 页，本地只有 p1..=p4（可能是 0-based 缺 p0，也可能是 1-based 缺 p5）
        let d = classify_pages(&obs(&[1, 2, 3, 4], true), Some(5), PageBasePreference::Unknown, None);
        assert!(matches!(d, PageBaseDecision::Ambiguous { .. }));
        assert_eq!(d.safe_shift(), None);

        // 未知总页数且无来源预设
        let d2 = classify_pages(&obs(&[1, 2, 3], true), None, PageBasePreference::Unknown, None);
        assert!(matches!(d2, PageBaseDecision::Ambiguous { .. }));
        assert_eq!(d2.safe_shift(), None);

        // 只有带显式 _p1 的单张文件，也不能猜
        let d3 = classify_pages(&obs(&[1], true), None, PageBasePreference::Unknown, None);
        assert!(matches!(d3, PageBaseDecision::Ambiguous { .. }));
    }

    #[test]
    fn respects_source_preference_unless_contradicted_by_disk_p0() {
        let d = classify_pages(&obs(&[1, 2, 3], true), Some(5), PageBasePreference::OneBased, None);
        assert_eq!(
            d,
            PageBaseDecision::OneBased {
                confidence: PageBaseConfidence::ConfirmedBySource,
                shift_by: -1
            }
        );

        let z = classify_pages(&obs(&[1, 2, 3], true), Some(5), PageBasePreference::ZeroBased, None);
        assert_eq!(
            z,
            PageBaseDecision::ZeroBased {
                confidence: PageBaseConfidence::ConfirmedBySource
            }
        );

        // 磁盘明确存在 p0 时，事实覆盖来源预设
        let overridden = classify_pages(&obs(&[0, 1, 2], true), Some(3), PageBasePreference::OneBased, None);
        assert_eq!(
            overridden,
            PageBaseDecision::ZeroBased {
                confidence: PageBaseConfidence::ConfirmedZeroBased
            }
        );
    }

    #[test]
    fn resolves_by_consistent_hash_anchor_and_flags_conflicting_anchors() {
        let pages = vec![
            ObservedPage {
                page: 1,
                has_explicit_page: true,
                sha256: Some("aaa".into()),
            },
            ObservedPage {
                page: 2,
                has_explicit_page: true,
                sha256: Some("bbb".into()),
            },
        ];
        let mut anchors = HashMap::new();
        anchors.insert("aaa".into(), 0);
        anchors.insert("bbb".into(), 1);
        let d = classify_pages(&pages, Some(5), PageBasePreference::Unknown, Some(&anchors));
        assert_eq!(
            d,
            PageBaseDecision::OneBased {
                confidence: PageBaseConfidence::ConfirmedByHash,
                shift_by: -1
            }
        );

        // 冲突锚点 → 禁止自动偏移
        anchors.insert("bbb".into(), 4);
        let conflict = classify_pages(&pages, Some(5), PageBasePreference::Unknown, Some(&anchors));
        assert!(matches!(conflict, PageBaseDecision::Ambiguous { .. }));
    }
}
