//! 列表查询的 SQL 构建器。
//!
//! R18 / AI / GIF 三态筛选必须在 SQL 里做，因为它们要参与分页计数
//! （`03-数据模型与旧库兼容.md` §五）。

use rusqlite::types::Value;

use crate::models::ListQuery;

pub const DEFAULT_PAGE_SIZE: u32 = 60;
pub const MAX_PAGE_SIZE: u32 = 200;

/// R18 判定：**相关** EXISTS，供分页查询用。
///
/// 分页查询带 `ORDER BY ... LIMIT`，SQLite 走 `idx_artworks_first_seen` 顺序扫描，
/// 命中 60 行就停；这种形态下相关 EXISTS 每行只做一次索引定位，摊得非常薄。
/// 换成 `a.id IN (子查询)` 会让计划改成「按 id 逐行回表 + 临时 B 树排序」，
/// 实测 0.3ms → 25.8ms（见 `db::bench::bench_variants`），所以分页侧必须保留 EXISTS。
pub const R18_EXISTS: &str = "EXISTS (SELECT 1 FROM artwork_tags at JOIN tags t ON t.id = at.tag_id \
     WHERE at.artwork_id = a.id AND t.name IN ('R-18','R-18G'))";

/// R18 判定的**集合形式**，供 `COUNT(*)` 用。
///
/// 计数没有 ORDER BY、必须扫完全部候选行，这时非相关子查询只算一次、
/// 之后每行一次散列命中，比逐行回表快 3.9 倍（107ms → 28ms）。
// 丢弃旧库可能留下的空关联，保持 NOT IN 与 NOT EXISTS 的语义一致。
pub const R18_IDS: &str = "a.id IN (SELECT at.artwork_id FROM artwork_tags at \
     JOIN tags t ON t.id = at.tag_id WHERE t.name IN ('R-18','R-18G') AND at.artwork_id IS NOT NULL)";

/// GIF 判定（分页侧，相关 EXISTS）。
///
/// `path LIKE '%.gif'` 与旧写法 `lower(path) LIKE '%.gif'` **完全等价**：SQLite 内建的
/// `lower()` 只折叠 ASCII，而 `LIKE` 默认也只按 ASCII 折叠大小写，两层折叠是同一结果，
/// 少一次函数调用（每张图都会走到这里，实测卡片列 99µs → 76µs）。
pub const GIF_EXISTS: &str = "EXISTS (SELECT 1 FROM images i \
     WHERE i.artwork_id = a.id AND (i.path LIKE '%.gif' OR i.path LIKE '%.webm'))";

/// GIF 判定（计数侧，集合形式）：174ms → 60ms。
pub const GIF_IDS: &str = "a.id IN (SELECT i.artwork_id FROM images i \
     WHERE (i.path LIKE '%.gif' OR i.path LIKE '%.webm') AND i.artwork_id IS NOT NULL)";

/// 标签精确筛选（分页侧）。
pub const TAG_EXISTS: &str = "EXISTS (SELECT 1 FROM artwork_tags at JOIN tags t ON t.id = at.tag_id \
     WHERE at.artwork_id = a.id AND t.name = ?)";

/// 标签精确筛选（计数侧）：30.4ms → 19.4ms。
pub const TAG_IDS: &str = "a.id IN (SELECT at.artwork_id FROM artwork_tags at \
     JOIN tags t ON t.id = at.tag_id WHERE t.name = ?)";

/// 把 LIKE 通配符转义掉，否则用户输入的 `%` 会退化成全表匹配。
pub fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub struct Filter {
    /// 分页查询用（带 `ORDER BY ... LIMIT`）。
    pub where_sql: String,
    /// 计数查询用（`COUNT(*)`，没有排序，必须扫完候选行）。
    pub count_where_sql: String,
    /// 两种写法共用同一份绑定参数。
    pub params: Vec<Value>,
}

/// 一次构建两套筛选子句。
///
/// 分页与计数在部分条件上采用不同的查询形态。构建时为两条语句同时添加条件，
/// 并维护一份共享的绑定参数。
pub fn build_filter(query: &ListQuery) -> Filter {
    let mut page: Vec<String> = Vec::new();
    let mut count: Vec<String> = Vec::new();
    let mut params: Vec<Value> = Vec::new();

    /// 两种写法相同的子句
    macro_rules! both {
        ($sql:expr) => {{
            page.push($sql.to_string());
            count.push($sql.to_string());
        }};
    }
    /// 分页 / 计数写法不同的子句（只换形态，不换语义）
    macro_rules! split {
        ($page_sql:expr, $count_sql:expr) => {{
            page.push($page_sql.to_string());
            count.push($count_sql.to_string());
        }};
    }

    // 本地图片（文件名里没有 Pixiv ID，入库时派生了负数 ID）默认不进画廊，
    // 也不进作者/标签/收藏夹视图；只有「本地作品」页显式传 scope=local
    match query.scope.as_deref() {
        Some("local") => both!("a.pixiv_id < 0"),
        _ => both!("a.pixiv_id > 0"),
    }

    if let Some(keyword) = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", escape_like(keyword));
        // 关键词命中：标题 / 描述 / 作者名 / Pixiv ID / 标签原名 / 标签译名。
        // 标签那一段按用途分流：计数侧一次性物化命中集合，分页侧保持相关 EXISTS
        // 以便顺着排序列扫描、够 60 行就停。
        split!(
            format!(
                "(a.title LIKE ? ESCAPE '\\' \
                 OR a.description LIKE ? ESCAPE '\\' \
                 OR a.author_name LIKE ? ESCAPE '\\' \
                 OR CAST(a.pixiv_id AS TEXT) LIKE ? ESCAPE '\\' \
                 OR EXISTS (SELECT 1 FROM artwork_tags at JOIN tags t ON t.id = at.tag_id \
                            WHERE at.artwork_id = a.id \
                              AND (t.name LIKE ? ESCAPE '\\' OR t.translated_name LIKE ? ESCAPE '\\')))"
            ),
            format!(
                "(a.title LIKE ? ESCAPE '\\' \
                 OR a.description LIKE ? ESCAPE '\\' \
                 OR a.author_name LIKE ? ESCAPE '\\' \
                 OR CAST(a.pixiv_id AS TEXT) LIKE ? ESCAPE '\\' \
                 OR a.id IN (SELECT at.artwork_id FROM artwork_tags at JOIN tags t ON t.id = at.tag_id \
                             WHERE t.name LIKE ? ESCAPE '\\' OR t.translated_name LIKE ? ESCAPE '\\'))"
            )
        );
        for _ in 0..6 {
            params.push(Value::Text(pattern.clone()));
        }
    }

    // 三态：all 不过滤 / hide 反向 / only 正向
    match query.r18.as_deref().unwrap_or("all") {
        "hide" => split!(format!("NOT {R18_EXISTS}"), format!("NOT {R18_IDS}")),
        "only" => split!(R18_EXISTS, R18_IDS),
        _ => {}
    }
    match query.ai.as_deref().unwrap_or("all") {
        "hide" => both!("a.ai_type <> 2"),
        "only" => both!("a.ai_type = 2"),
        _ => {}
    }
    match query.gif.as_deref().unwrap_or("all") {
        "hide" => split!(format!("NOT {GIF_EXISTS}"), format!("NOT {GIF_IDS}")),
        "only" => split!(GIF_EXISTS, GIF_IDS),
        _ => {}
    }

    if query.deleted_only.unwrap_or(false) {
        both!("a.pixiv_status = 'deleted'");
    }
    // 屏蔽规则只作用于在线列表（前端过滤），本地画廊照常显示全部藏品。
    // 本地是「自己的硬盘」，按规则隐藏只会让人以为文件丢了。
    if let Some(author_id) = query.author_id {
        both!("a.author_id = ?");
        params.push(Value::Integer(author_id));
    }
    if let Some(tag) = query.tag.as_deref().filter(|t| !t.is_empty()) {
        // 两种模式都只绑一个标签名参数，写法不同。
        split!(TAG_EXISTS, TAG_IDS);
        params.push(Value::Text(tag.to_string()));
    }
    if let Some(favorite_id) = query.favorite_id {
        both!("EXISTS (SELECT 1 FROM favorite_artworks fa \
               WHERE fa.artwork_id = a.id AND fa.favorite_id = ?)");
        params.push(Value::Integer(favorite_id));
    }

    let join = |clauses: Vec<String>| {
        if clauses.is_empty() {
            "1 = 1".to_string()
        } else {
            clauses.join(" AND ")
        }
    };

    Filter {
        where_sql: join(page),
        count_where_sql: join(count),
        params,
    }
}

/// 排序白名单：字段名映射写死，绝不把前端传的字符串直接拼进 SQL。
/// 随机排序用同一个 seed 保证翻页顺序稳定。
pub fn order_by(query: &ListQuery) -> String {
    let direction = if query.order.as_deref() == Some("asc") {
        "ASC"
    } else {
        "DESC"
    };

    match query.sort.as_deref() {
        Some("id") => format!("ORDER BY a.id {direction}"),
        Some("first_seen") => format!("ORDER BY a.first_seen {direction}, a.id {direction}"),
        Some("create_date") => format!("ORDER BY a.create_date {direction}, a.id {direction}"),
        Some("title") => format!("ORDER BY a.title {direction}, a.id {direction}"),
        Some("pixiv_id") => format!("ORDER BY a.pixiv_id {direction}, a.id {direction}"),
        Some("random") => {
            // 随机没有升降序：换种子就是重抽一轮，方向不参与
            // seed 取模，避免 a.id * seed * 1103515245 在 SQLite 里溢出成浮点后排序不稳定
            let seed = query.seed.unwrap_or(1).rem_euclid(1_000_000) + 1;
            format!("ORDER BY (a.id * {seed} * 1103515245 + 12345) % 2147483647, a.id")
        }
        _ => format!("ORDER BY a.first_seen {direction}, a.id {direction}"),
    }
}

/// page 从 1 开始；page_size 默认 60、上限 200。
pub fn page_of(query: &ListQuery) -> (u32, u32) {
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query
        .page_size
        .unwrap_or(DEFAULT_PAGE_SIZE)
        .clamp(1, MAX_PAGE_SIZE);
    (page, page_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tri(r18: &str, ai: &str, gif: &str) -> ListQuery {
        ListQuery {
            r18: Some(r18.to_string()),
            ai: Some(ai.to_string()),
            gif: Some(gif.to_string()),
            ..Default::default()
        }
    }

    /// 三态的 27 种穷举组合 × 两套子句（分页 / 计数），每种断言 R18 / AI / GIF 子句的形态。
    #[test]
    fn tri_state_combinations_are_exhaustive() {
        let states = ["all", "hide", "only"];
        let mut checked = 0;

        for r18 in states {
            for ai in states {
                for gif in states {
                    let filter = build_filter(&tri(r18, ai, gif));

                    for (label, where_sql, r18_clause, gif_clause) in [
                        ("page", &filter.where_sql, R18_EXISTS, GIF_EXISTS),
                        ("count", &filter.count_where_sql, R18_IDS, GIF_IDS),
                    ] {
                        match r18 {
                            "hide" => assert!(
                                where_sql.contains(&format!("NOT {r18_clause}")),
                                "R18=hide 缺少反向子句（{label}）"
                            ),
                            "only" => assert!(
                                where_sql.contains(r18_clause),
                                "R18=only 缺少正向子句（{label}）"
                            ),
                            _ => assert!(
                                !where_sql.contains(r18_clause),
                                "R18=all 不该出现子句（{label}）"
                            ),
                        }

                        match ai {
                            "hide" => assert!(where_sql.contains("a.ai_type <> 2")),
                            "only" => assert!(where_sql.contains("a.ai_type = 2")),
                            _ => assert!(!where_sql.contains("a.ai_type")),
                        }

                        match gif {
                            "hide" => assert!(
                                where_sql.contains(&format!("NOT {gif_clause}")),
                                "GIF=hide 缺少反向子句（{label}）"
                            ),
                            "only" => assert!(
                                where_sql.contains(gif_clause),
                                "GIF=only 缺少正向子句（{label}）"
                            ),
                            _ => assert!(
                                !where_sql.contains(gif_clause),
                                "GIF=all 不该出现子句（{label}）"
                            ),
                        }
                    }

                    checked += 1;
                }
            }
        }

        assert_eq!(checked, 27);
    }

    /// 两套子句只换子查询形态，绑定参数必须一模一样，否则计数会拿错参数。
    #[test]
    fn page_and_count_filters_bind_identical_params() {
        let query = ListQuery {
            q: Some("猫".into()),
            r18: Some("hide".into()),
            gif: Some("only".into()),
            tag: Some("风景".into()),
            author_id: Some(7),
            favorite_id: Some(3),
            ..Default::default()
        };
        let filter = build_filter(&query);

        assert!(filter.where_sql.contains(R18_EXISTS));
        assert!(filter.count_where_sql.contains(R18_IDS));
        assert!(filter.where_sql.contains(GIF_EXISTS));
        assert!(filter.count_where_sql.contains(GIF_IDS));
        assert!(filter.where_sql.contains(TAG_EXISTS));
        assert!(filter.count_where_sql.contains(TAG_IDS));
        // 两套子句的 ? 个数必须一致：数一下占位符
        assert_eq!(
            filter.where_sql.matches('?').count(),
            filter.count_where_sql.matches('?').count(),
            "分页与计数子句的占位符数量必须相同"
        );
        assert_eq!(
            filter.where_sql.matches('?').count(),
            filter.params.len(),
            "占位符数量必须等于绑定参数个数"
        );
    }

    #[test]
    fn hide_filters_ignore_null_references_in_legacy_tables() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE artworks (id INTEGER PRIMARY KEY, pixiv_id INTEGER);
             CREATE TABLE images (artwork_id INTEGER, path TEXT);
             CREATE TABLE tags (id INTEGER PRIMARY KEY, name TEXT);
             CREATE TABLE artwork_tags (artwork_id INTEGER, tag_id INTEGER);
             INSERT INTO artworks VALUES (1, 101), (2, 102), (3, 103);
             INSERT INTO images VALUES (2, 'cover.GIF'), (NULL, 'orphan.gif');
             INSERT INTO tags VALUES (1, 'R-18');
             INSERT INTO artwork_tags VALUES (3, 1), (NULL, 1);",
        )
        .unwrap();
        let filter = build_filter(&tri("hide", "all", "hide"));
        for clause in [&filter.where_sql, &filter.count_where_sql] {
            let count: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM artworks a WHERE {clause}"),
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1);
        }
    }

    #[test]
    fn all_filters_off_still_excludes_local_files() {
        let filter = build_filter(&ListQuery::default());
        assert_eq!(filter.where_sql, "a.pixiv_id > 0");
        assert_eq!(filter.count_where_sql, "a.pixiv_id > 0");
        assert!(filter.params.is_empty());
    }

    #[test]
    fn local_scope_only_returns_negative_ids() {
        let filter = build_filter(&ListQuery {
            scope: Some("local".to_string()),
            ..Default::default()
        });
        assert_eq!(filter.where_sql, "a.pixiv_id < 0");
        assert_eq!(filter.count_where_sql, "a.pixiv_id < 0");
    }

    #[test]
    fn like_wildcards_are_escaped() {
        let filter = build_filter(&ListQuery {
            q: Some("100%_a\\b".to_string()),
            ..Default::default()
        });
        let pattern = format!("%{}%", escape_like("100%_a\\b"));
        assert!(pattern.contains("100\\%\\_a\\\\b"));
        let bound = filter
            .params
            .iter()
            .filter_map(|v| match v {
                Value::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(bound.len(), 6, "六个 LIKE 参数都要绑定");
        assert!(bound.iter().all(|t| *t == pattern.as_str()));
        // 两套子句都取同一个转义后的模式
        assert_eq!(filter.where_sql.matches('?').count(), 6);
        assert_eq!(filter.count_where_sql.matches('?').count(), 6);
    }

    #[test]
    fn sort_whitelist_rejects_unknown_fields() {
        let order = order_by(&ListQuery {
            sort: Some("title; DROP TABLE artworks".to_string()),
            order: Some("asc".to_string()),
            ..Default::default()
        });
        assert_eq!(order, "ORDER BY a.first_seen ASC, a.id ASC");
    }

    #[test]
    fn random_order_is_stable_for_same_seed() {
        let query = ListQuery {
            sort: Some("random".to_string()),
            seed: Some(42),
            ..Default::default()
        };
        let first = order_by(&query);
        assert_eq!(
            first,
            order_by(&query.clone()),
            "同一 seed 必须生成同一 ORDER BY"
        );

        let other = order_by(&ListQuery {
            sort: Some("random".to_string()),
            seed: Some(43),
            ..Default::default()
        });
        assert_ne!(first, other, "不同 seed 应生成不同排序");
    }

    #[test]
    fn page_size_is_clamped() {
        assert_eq!(page_of(&ListQuery::default()), (1, 60));
        assert_eq!(
            page_of(&ListQuery {
                page: Some(0),
                page_size: Some(9999),
                ..Default::default()
            }),
            (1, 200)
        );
    }
}