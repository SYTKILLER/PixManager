import { invoke } from "@tauri-apps/api/core";

import type { AppError } from "../types/ipc";

/** command 名唯一真源。T08 用 scripts/check-ipc.mjs 与 Rust 侧求差。 */
export const CMD = {
  listArtworks: "list_artworks",
  refreshArtworks: "refresh_artworks",
  searchArtworks: "search_artworks",
  getArtwork: "get_artwork",
  getStats: "get_stats",
  deleteArtwork: "delete_artwork",
  batchDeleteArtworks: "batch_delete_artworks",
  listFavorites: "list_favorites",
  createFavorite: "create_favorite",
  deleteFavorite: "delete_favorite",
  addToFavorite: "add_to_favorite",
  removeFromFavorite: "remove_from_favorite",
  batchRemoveFromFavorite: "batch_remove_from_favorite",
  listAuthors: "list_authors",
  listTags: "list_tags",
  getAuthorAvatar: "get_author_avatar",
  refreshAuthorAvatars: "refresh_author_avatars",
  listBookmarkSubs: "list_bookmark_subs",
  addBookmarkSub: "add_bookmark_sub",
  removeBookmarkSub: "remove_bookmark_sub",
  toggleBookmarkSubAuto: "toggle_bookmark_sub_auto",
  previewBookmarkSub: "preview_bookmark_sub",
  diagnoseBookmarks: "diagnose_bookmarks",
  scanDirectory: "scan_directory",
  cleanMissingImages: "clean_missing_images",
  cancelTask: "cancel_task",
  taskSnapshot: "task_snapshot",
  openInFolder: "open_in_folder",
  pickDirectory: "pick_directory",
  defaultScanRoot: "default_scan_root",
  pickFile: "pick_file",
  dataSizes: "data_sizes",
  exportDataBundle: "export_data_bundle",
  importDataBundle: "import_data_bundle",
  relinkImages: "relink_images",
  subscriptionDownloads: "subscription_downloads",
  retrySubscriptionDownload: "retry_subscription_download",
  onlineHistory: "online_history",
  changeOnlineHistory: "change_online_history",
  checkFfmpeg: "check_ffmpeg",
  getSettings: "get_settings",
  saveSettings: "save_settings",
  // 多账号
  listAccounts: "list_accounts",
  switchAccount: "switch_account",
  removeAccount: "remove_account",
  renameAccount: "rename_account",
  webLoginStart: "web_login_start",
  refreshWebSession: "refresh_web_session",
  syncMetadata: "sync_metadata",
  checkBookmarkSub: "check_bookmark_sub",
  checkAllBookmarkSubs: "check_all_bookmark_subs",
  syncArtworks: "sync_artworks",
  regenerateThumbnails: "regenerate_thumbnails",
  backfillMissingThumbnails: "backfill_missing_thumbnails",
  repairIncompleteImages: "repair_incomplete_images",
  takeStartupNotice: "take_startup_notice",
  importLegacy: "import_legacy",
  appInfo: "app_info",
  checkUpdate: "check_update",
  // 运行日志
  logFrontend: "log_frontend",
  logDirectory: "log_directory",
  // 在线模式
  onlineRecommended: "online_recommended",
  onlineDiscovery: "online_discovery",
  onlineRanking: "online_ranking",
  onlineSearch: "online_search",
  onlineSearchUsers: "online_search_users",
  onlineTagSuggestions: "online_tag_suggestions",
  onlineFollowing: "online_following",
  onlineBookmarks: "online_bookmarks",
  onlineDownload: "online_download",
  onlineControlDownload: "online_control_download",
  onlineIsDownloaded: "online_is_downloaded",
  onlineSelf: "online_self",
  onlineIllustDetail: "online_illust_detail",
  onlineUserIllusts: "online_user_illusts",
  onlineUserAvatar: "online_user_avatar",
  onlineUserDetail: "online_user_detail",
  onlineFollowUser: "online_follow_user",
  onlineFollowingUsers: "online_following_users",
  onlineSetBookmark: "online_set_bookmark",
  onlineResetClient: "online_reset_client",
  // 手动刷新列表前清掉后端短期 API 缓存（TTL 2–5 分钟），确保真的重取
  onlineApiCacheClear: "online_api_cache_clear",
  onlineImage: "online_image",
  onlineSaveImage: "online_save_image",
  onlineUgoiraPreview: "online_ugoira_preview",
  onlineCacheMaintain: "online_cache_maintain",
  onlineCacheStats: "online_cache_stats",
  onlineCacheClear: "online_cache_clear",
  onlineIllustComments: "online_illust_comments",
  onlineIllustCommentReplies: "online_illust_comment_replies",
  onlineAddComment: "online_add_comment",
  onlineDeleteComment: "online_delete_comment",
  onlineIllustRelated: "online_illust_related",
  // 屏蔽规则
  muteList: "mute_list",
  muteAddTag: "mute_add_tag",
  muteRemoveTag: "mute_remove_tag",
  muteAddUser: "mute_add_user",
  muteRemoveUser: "mute_remove_user",
  // 统一持久化下载队列
  queueList: "queue_list",
  queueConfirmBatch: "queue_confirm_batch",
  queueAction: "queue_action",
  queueCheckIntegrity: "queue_check_integrity",
  // ZIP 归档与存储命名规则
  archiveGetRules: "archive_get_rules",
  archiveSaveRules: "archive_save_rules",
  archivePreviewReorg: "archive_preview_reorg",
  archivePackArtwork: "archive_pack_artwork",
  archiveUnpackArtwork: "archive_unpack_artwork",
  // 聊天记录 / 文本批量链接导入
  importParseLinks: "import_parse_links",
  // 双锚点收藏自动增量同步
  bookmarkSyncStatus: "bookmark_sync_status",
  bookmarkSyncInitTop: "bookmark_sync_init_top",
  bookmarkSyncSetAnchor: "bookmark_sync_set_anchor",
  bookmarkSyncCheck: "bookmark_sync_check",
  bookmarkSyncPending: "bookmark_sync_pending",
  bookmarkSyncResolve: "bookmark_sync_resolve",
  // 本地非结构化图库整理工作台
  organizerDryRun: "organizer_dry_run",
  organizerExportPlan: "organizer_export_plan",
  organizerExecute: "organizer_execute",
  organizerCancel: "organizer_cancel",
  organizerUndoJob: "organizer_undo_job",
  organizerListConflicts: "organizer_list_conflicts",
  organizerResolveConflict: "organizer_resolve_conflict",
} as const;

/** 事件名唯一真源；Rust 侧常量见 commands 模块的 `*_EVENT`。 */
export const EVENT = {
  taskProgress: "task-progress",
  webLoginResult: "web-login-result",
  organizerProgress: "organizer-progress",
} as const;

/**
 * `invoke` 抛出来的不是 `Error` 实例而是 `{ code, message }` 对象，
 * 这里统一归一，调用方只需要 catch `AppError`。
 */
export async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (error) {
    if (error && typeof error === "object" && "code" in error) {
      throw error as AppError;
    }
    throw { code: "INTERNAL", message: String(error) } satisfies AppError;
  }
}

export function isAppError(value: unknown): value is AppError {
  return !!value && typeof value === "object" && "code" in value && "message" in value;
}
