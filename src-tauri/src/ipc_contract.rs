//! 跨语言 IPC 载荷夹具。
//!
//! Rust 结构体是线上真源：本模块把任务 / 账号 / 备份链路的返回与事件载荷
//! 序列化成 JSON，与 `src/types/ipc.fixtures.json` 逐值比较；
//! `scripts/check-ipc.mjs` 再用 TypeScript 编译器读取 `src/types/ipc.ts` 的接口，
//! 校验两侧字段键集完全一致。
//!
//! 新增字段的固定位置（例如给 `TaskProgress` 加 `revision: u64`）：
//! 1. 改 Rust 结构体（本文件 import 的 `commands/*.rs`）；
//! 2. 在 `src/types/ipc.ts` 对应接口加同名字段（`revision: number`）；
//! 3. `pnpm ipc:fixtures` 重新生成 `src/types/ipc.fixtures.json`；
//! 4. `pnpm check:ipc` 与 `pnpm test:rust` 全绿即完成。
//!
//! 夹具的键必须是 TS 接口名。Rust 类型名不同时在本文件显式映射，
//! 目前只有 `ScanResult` ↔ `ScanReport` 一处。

use serde_json::{json, Value};

use crate::commands::migration::{BundleImportReport, DataSizes, RelinkReport};
use crate::commands::online::OnlineDownloadReport;
use crate::commands::scanner::ScanReport;
use crate::commands::subs::{RepairReport, SubBatch, SubResult};
use crate::commands::sync::SyncReport;
use crate::commands::task::{TaskKind, TaskProgress, TaskState};
use crate::commands::web_login::WebLoginResult;
use crate::migration::ImportReport;
use crate::models::AccountView;
use crate::net::pixiv::{parse_following_user, OnlineUserPage};

/// 每个载荷一份代表性实例：可选字段一个取有值、一个取 `null`，
/// 让 TS 侧既能校验键集，也能看到可空字段确实以 `null` 出现。
fn payloads() -> Value {
    let progress = TaskProgress {
        id: 7,
        revision: 5,
        kind: TaskKind::Subs,
        state: TaskState::Cancelling,
        current: 123,
        total: 456,
        imported: 12,
        backlog: 3,
        message: "checking bookmarks".to_string(),
        error: None,
        started_at: 1_700_000_000_000,
        finished_at: None,
    };

    let login = WebLoginResult {
        ok: true,
        message: "web session saved".to_string(),
        has_web_session: true,
    };

    let account = AccountView {
        id: "account-1".to_string(),
        name: "main".to_string(),
        pixiv_user_id: Some(42),
        avatar_path: None,
        is_active: true,
        has_token: true,
        has_web_session: false,
    };

    let sizes = DataSizes {
        db: 1024,
        thumbnails: 2048,
        metadata: 512,
    };

    let relink = RelinkReport {
        relinked: 10,
        missing: 2,
        ambiguous: 1,
    };

    let bundle = BundleImportReport {
        artworks: 100,
        images: 200,
        thumbs_restored: 50,
        backed_up_to: Some("pixowo-backup.db".to_string()),
        relinked: Some(RelinkReport {
            relinked: 4,
            missing: 0,
            ambiguous: 0,
        }),
    };

    let scan = ScanReport {
        scanned: 10,
        imported: 8,
        duplicates: 1,
        unsupported: 1,
        thumbnails: 8,
        missing: vec![],
        unverified: 0,
        relinked: 0,
        errors: 0,
        cancelled: false,
    };

    let sync = SyncReport {
        total: 10,
        synced: 9,
        deleted: 1,
        failed: 0,
        auth_error: None,
    };

    let sub = SubResult {
        pixiv_user_id: 42,
        name: "artist".to_string(),
        new_found: 2,
        repaired: 1,
        downloaded: 2,
        failed: 0,
        pages_scanned: 3,
        works_read: 16,
        already_complete: 12,
        scope: vec!["公开".into()],
        stop_reasons: vec!["公开收藏已到最后一页".into()],
        caught_up: true,
        cancelled: false,
        error: None,
    };

    let repair = RepairReport {
        checked: 10,
        repaired: 3,
        failed: 1,
    };

    let legacy = ImportReport {
        artworks: 5,
        images: 10,
        thumbs_copied: 5,
        backed_up_to: None,
    };

    let following = parse_following_user(&json!({
        "user": { "id": 42, "name": "artist" },
        "illusts": [{ "image_urls": { "square_medium": "https://example.test/cover.jpg" }, "x_restrict": 1, "illust_ai_type": 2 }]
    }))
    .expect("关注预览应包含作者");
    let cover = &following.covers[0];
    let follow_page = OnlineUserPage {
        items: vec![following.clone()],
        next: None,
    };

    json!({
        "TaskProgress": progress,
        "WebLoginResult": login,
        "AccountView": account,
        "DataSizes": sizes,
        "RelinkReport": relink,
        "BundleImportReport": bundle,
        "ScanResult": scan,
        "SyncReport": sync,
        "SubBatch": SubBatch::new(vec![sub.clone()], 3, true),
        "SubResult": sub,
        "RepairReport": repair,
        "LegacyImportReport": legacy,
        "OnlineUserBrief": following,
        "OnlineUserCover": cover,
        "OnlineUserPage": follow_page,
        "OnlineDownloadReport": OnlineDownloadReport {
            pixiv_id: 12345678,
            pages: 3,
            directory: "Pictures".to_string(),
        },
    })
}

const FIXTURE: &str = include_str!("../../src/types/ipc.fixtures.json");

#[test]
fn serialized_payloads_match_typescript_fixture() {
    let expected = payloads();
    let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../src/types/ipc.fixtures.json");

    if std::env::var_os("PIXOWO_UPDATE_IPC_FIXTURE").is_some() {
        let text = serde_json::to_string_pretty(&expected).expect("序列化夹具失败") + "\n";
        std::fs::write(&fixture_path, text).expect("写入夹具失败");
        eprintln!("已更新 {}", fixture_path.display());
        return;
    }

    let actual: Value =
        serde_json::from_str(FIXTURE).expect("src/types/ipc.fixtures.json 不是合法 JSON");
    assert_eq!(
        actual, expected,
        "IPC 载荷夹具与 Rust 序列化结果不一致：运行 pnpm ipc:fixtures 重新生成"
    );
}

#[test]
fn following_covers_are_limited_and_flat_users_are_supported() {
    let preview = parse_following_user(&json!({
        "user": { "id": 42, "name": "artist" },
        "illusts": [
            { "image_urls": {} },
            { "image_urls": { "square_medium": "", "medium": "medium" }, "x_restrict": 2 },
            { "image_urls": { "square_medium": "square", "medium": "fallback" } },
            { "image_urls": { "large": "large" }, "x_restrict": 1 },
            { "image_urls": { "square_medium": "extra" } }
        ]
    }))
    .unwrap();
    let covers: Vec<_> = preview
        .covers
        .iter()
        .map(|cover| (cover.url.as_str(), cover.is_r18))
        .collect();
    assert_eq!(covers, [("medium", true), ("square", false), ("large", true)]);
    let flat = parse_following_user(&json!({ "id": 7, "name": "legacy", "is_followed": false }))
        .unwrap();
    assert_eq!(flat.user_id, 7);
    assert!(!flat.is_followed);
    assert!(flat.covers.is_empty());
}
