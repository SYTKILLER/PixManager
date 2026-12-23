//! PixManager 核心领域服务层（不依赖 Tauri UI，便于纯单元测试与多入口复用）。

pub mod archive;
pub mod bookmark_sync;
pub mod integrity;
pub mod journal;
pub mod link_import;
pub mod naming;
pub mod organizer;
pub mod page_index;
pub mod scheduler;
pub mod storage;
pub mod template;
