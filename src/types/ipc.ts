/** IPC 类型，字段名与 Rust 侧逐字一致（`04-IPC契约.md`）。 */

export interface AppError {
  code: string;
  message: string;
}

export interface Page<T> {
  items: T[];
  total: number;
  page: number;
  page_size: number;
  total_pages: number;
}

export interface ArtworkCard {
  id: number;
  pixiv_id: number;
  title: string | null;
  author_id: number | null;
  author_name: string | null;
  page_count: number;
  create_date: string | null;
  width: number | null;
  height: number | null;
  pixiv_status: string;
  ai_type: number;
  /** 是否至少在一个收藏夹里 */
  is_favorited: boolean;
  cover_path: string | null;
  cover_image_id: number | null;
  /** 封面原始宽高，瀑布流据此预估卡片高度 */
  cover_width: number | null;
  cover_height: number | null;
  /** 封面原图的磁盘路径，用于「在文件夹中定位」 */
  source_path: string | null;
  is_r18: boolean;
  is_gif: boolean;
  is_webm: boolean;
  storage_mode?: string;
}

export interface ImageItem {
  id: number;
  page: number;
  path: string;
  width: number | null;
  height: number | null;
}

export interface Tag {
  id: number;
  name: string;
  translated_name: string | null;
}

export interface FavoriteRef {
  id: number;
  name: string;
}

export interface ArtworkDetail {
  id: number;
  pixiv_id: number;
  title: string | null;
  description: string | null;
  author_id: number | null;
  author_name: string | null;
  page_count: number;
  width: number | null;
  height: number | null;
  create_date: string | null;
  pixiv_status: string;
  first_seen: string | null;
  last_synced: string | null;
  sync_error: string | null;
  local_path: string | null;
  ai_type: number;
  tags: Tag[];
  images: ImageItem[];
  favorites: FavoriteRef[];
  is_r18: boolean;
  is_gif: boolean;
  is_webm: boolean;
  storage_mode?: string;
  cover_path?: string | null;
}

export interface DeletedResult {
  deleted: boolean;
  files_failed: string[];
}

export interface BatchResult {
  ok: number;
  failed: number;
  errors: string[];
}

export interface FavoriteRow {
  id: number;
  name: string;
  create_date: string;
  artwork_count: number;
}

export interface ArtworkCover {
  path: string;
  is_r18: boolean;
}

export interface AuthorRow {
  id: number;
  pixiv_user_id: number;
  name: string;
  artwork_count: number;
  avatar_path: string | null;
  /** 该作者最近几件作品的缩略图，用于列表卡片的封面条 */
  covers: ArtworkCover[];
}

export interface TagRow {
  id: number;
  name: string;
  translated_name: string | null;
  count: number;
  /** 该标签下随机一张作品的缩略图 */
  cover_path: string | null;
  cover_is_r18: boolean;
}

export interface BookmarkSub {
  pixiv_user_id: number;
  name: string | null;
  avatar_path: string | null;
  last_pid: number | null;
  auto_download: boolean;
  /** public = 对方的公开收藏；private = 本账号自己的收藏（私密 + 公开两份都翻） */
  restrict: string;
  last_checked: string | null;
  last_result: string | null;
  created_at: string;
}

export interface SubPreview {
  pixiv_user_id: number;
  name: string;
  total_bookmarks: number | null;
}

/** 「检查私密收藏」的诊断结果。 */
export interface SelfBookmarkCheck {
  user_id: number | null;
  name: string | null;
  /** 识别当前账号失败的原因 */
  error: string | null;
  private_count: number | null;
  private_error: string | null;
  public_count: number | null;
  public_error: string | null;
  /** 现有订阅，用来确认自己的那条 restrict 是不是 private */
  subs: BookmarkSub[];
  /** 换票响应的字段骨架：账号识别失败时看它缺了什么 */
  auth_shape: {
    has_response: boolean;
    response_keys: string[];
    has_user: boolean;
    user_keys: string[];
    user_id_kind: string;
  } | null;
}

export interface Stats {
  artworks: number;
  images: number;
  authors: number;
  tags: number;
  favorites: number;
  deleted: number;
  r18: number;
  ai: number;
  gif: number;
}

export const TRI = ["all", "hide", "only"] as const;
export type TriState = (typeof TRI)[number];
export type SortKey = "id" | "first_seen" | "create_date" | "title" | "pixiv_id" | "random";

/** 当前数据目录各部分的字节数（设置 → 数据迁移）。 */
export interface DataSizes {
  db: number;
  thumbnails: number;
  metadata: number;
}

export interface RelinkReport {
  relinked: number;
  missing: number;
  ambiguous: number;
}

export interface BundleImportReport {
  artworks: number;
  images: number;
  thumbs_restored: number;
  backed_up_to: string | null;
  relinked: RelinkReport | null;
}

export interface LegacyImportReport {
  artworks: number;
  images: number;
  thumbs_copied: number;
  backed_up_to: string | null;
}

/** 批量检查汇总。cancelled 表示整批取消，interrupted 仅统计实际中断的订阅。 */
export interface SubBatch {
  results: SubResult[];
  cancelled: boolean;
  checked: number;
  interrupted: number;
  check_failed: number;
  unchecked_subscriptions: number;
}

/** 单个收藏订阅的检查结果。 */
export interface SubResult {
  pixiv_user_id: number;
  name: string;
  new_found: number;
  /** 库里已有、但缺页需要补的作品数 */
  repaired: number;
  downloaded: number;
  failed: number;
  pages_scanned: number;
  works_read: number;
  already_complete: number;
  scope: string[];
  stop_reasons: string[];
  caught_up: boolean;
  /** 用户点了取消，检查提前结束 */
  cancelled: boolean;
  error: string | null;
}

/** 图片校验（补缺页）的汇总。 */
export interface RepairReport {
  checked: number;
  repaired: number;
  failed: number;
}

/** 同步元数据的汇总。 */
export interface SyncReport {
  total: number;
  synced: number;
  deleted: number;
  failed: number;
  auth_error: string | null;
}

export interface OnlineContentFilters {
  r18: TriState;
  ai: TriState;
}

/** 设置面板读回的完整配置。 */
export interface SettingsView {
  has_token: boolean;
  active_account_id: string | null;
  online_content_filters: OnlineContentFilters;
  /** 是否保存了网页会话（PHPSESSID），R18 发现要用 */
  has_web_session: boolean;
  image_source_dir: string | null;
  mode: string;
  proxy: string | null;
  sync_delay_ms: number;
  image_concurrency: number;
  image_mirror: string | null;
  thumbnail_size: number;
  /** 在线浏览图片质量：medium（540px）/ large（1200px） */
  online_image_quality: string;
  /** 在线列表缩略图质量：medium / large / original */
  online_preview_quality: string;
  /** 在线查看器质量：large / original */
  online_detail_quality: string;
  /** 在线图片并发（1–8） */
  online_concurrency: number;
  /** 在线 API 请求间隔（毫秒） */
  online_api_delay_ms: number;
  online_cache_mb: number;
  safe_mode: boolean;
  theme: string;
  check_update_on_start: boolean;
  skipped_version: string | null;
  /** 在线模式收藏后自动下载到本地资料库 */
  online_auto_download_on_bookmark: boolean;
  ugoira_webm: boolean;
  ffmpeg_dir: string | null;
}

/** 设置页账号列表的一行，字段与 Rust `AccountView` 逐字一致。 */
export interface AccountView {
  id: string;
  name: string;
  pixiv_user_id: number | null;
  avatar_path: string | null;
  is_active: boolean;
  has_token: boolean;
  has_web_session: boolean;
}

/** 保存设置时只传改动的字段。 */
export interface SettingsInput {
  online_content_filters?: { account_id: string; filters: OnlineContentFilters };
  refresh_token?: string;
  web_session?: string;
  image_source_dir?: string;
  mode?: string;
  proxy?: string;
  sync_delay_ms?: number;
  image_concurrency?: number;
  image_mirror?: string;
  online_image_quality?: string;
  online_preview_quality?: string;
  online_detail_quality?: string;
  online_concurrency?: number;
  online_api_delay_ms?: number;
  online_cache_mb?: number;
  safe_mode?: boolean;
  theme?: string;
  check_update_on_start?: boolean;
  skipped_version?: string;
  online_auto_download_on_bookmark?: boolean;
  ugoira_webm?: boolean;
  ffmpeg_dir?: string;
}

/** 「关于」页展示的应用信息。 */
export interface AppInfo {
  version: string;
  data_dir: string;
  legacy_dir: string | null;
  log_path: string;
  repo_url: string;
}

/** 检查更新的结果。 */
export interface UpdateInfo {
  current: string;
  latest: string;
  has_update: boolean;
  /** GitHub Release 页面地址 */
  url: string;
  /** Release 正文，可能为空 */
  notes: string;
}

/** 所有列表接口共用的查询参数（`04-IPC契约.md` §三）。 */
export interface ListQuery {
  page?: number;
  page_size?: number;
  q?: string;
  sort?: SortKey;
  order?: "asc" | "desc";
  r18?: TriState;
  ai?: TriState;
  gif?: TriState;
  deleted_only?: boolean;
  seed?: number;
  author_id?: number;
  tag?: string;
  favorite_id?: number;
  /** `local` = 只看本地文件（pixiv_id < 0）；缺省 = 只看 Pixiv 作品 */
  scope?: "local" | "pixiv";
}

// ── 在线模式（Pixiv App API 的精简结构）───────────────────────

export type ArtworkType = "illust" | "manga" | "ugoira" | "unknown";

/** 在线作品卡片 */
export interface OnlineIllust {
  artwork_type?: ArtworkType; // 旧浏览历史没有类型
  history_page?: number;
  viewed_at?: number;
  illust_id: number;
  title: string;
  url_square: string;
  url_medium: string;
  url_large: string;
  /** 原图，只有列表画质选 original 时才用 */
  url_original: string;
  width: number;
  height: number;
  page_count: number;
  user_id: number;
  user_name: string;
  user_avatar: string | null;
  create_date: string | null;
  ai_type: number;
  is_ugoira: boolean;
  is_r18: boolean;
  tags: string[];
  total_view: number;
  total_bookmarks: number;
  is_bookmarked: boolean;
}

/** 一页在线结果；`next` 为空表示已经到底 */
export interface OnlinePage {
  items: OnlineIllust[];
  next: string | null;
}

/** 在线作者 */
export interface OnlineUser {
  user_id: number;
  name: string;
  avatar: string | null;
  comment: string | null;
  total_illusts: number;
  total_manga: number | null;
  total_follows: number;
  is_followed: boolean;
}

/** 在线作品详情：多页作品的每页 1200px 大图靠它拿 */
export interface OnlineDetail {
  artwork_type: ArtworkType;
  illust_id: number;
  title: string;
  description: string;
  author_id: number;
  author_name: string;
  author_avatar: string | null;
  create_date: string | null;
  page_count: number;
  width: number | null;
  height: number | null;
  ai_type: number;
  is_ugoira: boolean;
  is_r18: boolean;
  tags: { name: string; translated_name: string | null }[];
  /** 地址按页码索引，缺失的地址保留空字符串。 */
  thumbnail_urls: string[];
  image_urls: string[];
  /** 每页原图，详情画质选 original 时才用 */
  original_urls: string[];
  total_view: number;
  total_bookmarks: number;
}

/** 一条作品评论 */
export interface OnlineComment {
  id: number;
  user_id: number;
  user_name: string;
  user_avatar: string | null;
  comment: string;
  date: string | null;
  is_liked: boolean;
  like_count: number | null;
  /** 表情/贴图地址；纯文字评论为 null */
  stamp_url: string | null;
  /** 是否还有回复 */
  has_replies: boolean;
}

export interface OnlineCommentPage {
  items: OnlineComment[];
  next: string | null;
}

/** 当前登录的 Pixiv 账号 */
export interface OnlineSelf {
  user_id: number;
  name: string | null;
}

export interface OnlineUserCover {
  url: string;
  is_r18: boolean;
  ai_type: number;
}

/** 关注列表里的一位作者 */
export interface OnlineUserBrief {
  user_id: number;
  name: string;
  avatar: string | null;
  comment: string | null;
  is_followed: boolean;
  covers?: OnlineUserCover[];
}

export interface OnlineUserPage {
  items: OnlineUserBrief[];
  next: string | null;
}

/** 在线作品下载进本地库的结果 */
export interface OnlineDownloadReport {
  pixiv_id: number;
  pages: number;
  directory: string;
}

export interface DownloadSnapshot {
  completed: number;
  pages: number;
  percent: number | null;
}

export type OnlineDownloadProgress =
  | (DownloadSnapshot & { phase: "transfer"; bytes_per_second: number })
  | { phase: "running" | "encoding" | "importing" };

/** 被屏蔽的 Pixiv 用户 */
export interface MutedUser {
  user_id: number;
  name: string | null;
}

/**
 * 屏蔽规则。标签按原名/译名匹配，用户按 Pixiv 用户 ID。
 * 后端用它过滤本地库查询，前端用它过滤在线列表。
 */
export interface MuteRules {
  tags: string[];
  users: MutedUser[];
}

/** 在线图片缓存占用 */
export type CacheKind = "avatar" | "thumbnail" | "preview" | "original" | "animation" | "legacy";
export interface OnlineCacheStats {
  bytes: number;
  files: number;
  categories: Partial<Record<CacheKind, { bytes: number; files: number }>>;
}

/** 网页登录窗口关闭后回传的结果 */
export interface WebLoginResult {
  ok: boolean;
  message: string;
  has_web_session: boolean;
}

/** `scan_directory` 的返回：一次扫描的汇总（字段与 Rust `ScanReport` 逐字一致）。 */
export interface ScanResult {
  missing: { id: number; artwork_id: number; page: number; path: string; total: number }[];
  unverified: number;
  relinked: number;
  scanned: number;
  imported: number;
  duplicates: number;
  unsupported: number;
  thumbnails: number;
  errors: number;
  cancelled: boolean;
}

/** 后台任务类型：决定互斥槽位与进度浮窗标题 */
export type TaskKind = "scan" | "sync" | "subs" | "repair" | "avatar";

/**
 * 任务状态机：running → cancelling → 终态。
 * succeeded / failed / cancelled 一旦写入就不再变化，迟到进度不能覆盖。
 */
export type TaskState = "running" | "cancelling" | "succeeded" | "failed" | "cancelled";

/**
 * 一次任务执行的完整快照：`task-progress` 事件与 `task_snapshot` 返回同一结构。
 *
 * `id` 每次执行唯一，前端据此让同步与订阅这类可并行的任务各显示各的进度；
 * 取消也按 id 只作用于那一件。
 */
export interface TaskProgress {
  id: number;
  /**
   * 同一 id 的更新版本号：每次实际进度/状态变化由后端在状态锁内 +1。
   * 事件在锁外发送，可能乱序；前端只接受 revision 更大的更新。
   */
  revision: number;
  kind: TaskKind;
  state: TaskState;
  current: number;
  total: number;
  /** 已入库 / 已下载 / 已更新数量，具体含义看任务类型 */
  imported: number;
  backlog: number;
  message: string;
  error: string | null;
  started_at: number;
  finished_at: number | null;
}

// ── 类型化 IPC：任务 / 账号 / 备份链路的参数与返回 ─────────────────
//
// 命令名仍以 `lib/ipc.ts` 的 CMD 为真源；这里只描述「参数」与「返回」。
// 参数字段名必须与 Rust 命令形参的 camelCase 形式一致（Tauri 自动转换），
// 由 `lib/ipcTyped.ts` 的 CommandContract 把命令、参数、返回绑在一起。
// 返回类型名与 Rust 结构体同名（ScanResult ↔ ScanReport 是唯一改名，见
// `src-tauri/src/ipc_contract.rs` 的夹具映射），字段键集由 scripts/check-ipc.mjs
// 与 src/types/ipc.fixtures.json 做跨语言校验。

/** `cancel_task` 参数：只取消这一次执行（按任务 id，不是按类型）。 */
export interface CancelTaskArgs {
  taskId: number;
}

/** `scan_directory` 参数。 */
export interface ScanDirectoryArgs {
  path: string;
  recursive: boolean;
  generateThumbnails: boolean;
}

/** `sync_metadata` 参数；full 为 true 时忽略 last_synced 全量重拉。 */
export interface SyncMetadataArgs {
  full?: boolean;
}

/** `sync_artworks` 参数：强制重拉这些作品的元数据。 */
export interface SyncArtworksArgs {
  artworkIds: number[];
}

/** `check_bookmark_sub` 参数。 */
export interface CheckBookmarkSubArgs {
  pixivUserId: number;
  full?: boolean;
}

/** `check_all_bookmark_subs` 参数。 */
export interface CheckAllBookmarkSubsArgs {
  full?: boolean;
}

/** `regenerate_thumbnails` 参数。 */
export interface RegenerateThumbnailsArgs {
  artworkIds: number[];
}

/** `switch_account` / `remove_account` 参数。 */
export interface AccountIdArgs {
  id: string;
}

/** `rename_account` 参数。 */
export interface RenameAccountArgs {
  id: string;
  name: string;
}

/** `export_data_bundle` 参数：导出目标目录。 */
export interface ExportDataBundleArgs {
  destDir: string;
}

/** `import_data_bundle` 参数：zip 路径与导入后是否按文件名重关联图片。 */
export interface ImportDataBundleArgs {
  zipPath: string;
  relink: boolean;
}

/** `import_legacy` 参数：旧项目目录与要搬运的内容。 */
export interface ImportLegacyArgs {
  legacyDir?: string | null;
  includeThumbs: boolean;
  includeMetadata: boolean;
}

export type QueueSource =
  | "manual"
  | "text_import"
  | "bookmark_batch"
  | "auto_sync"
  | "subscription"
  | "repair";

export interface QueueRow {
  id: number;
  pixiv_id: number;
  batch_id: number | null;
  source: string;
  account_id: string | null;
  library_root_snapshot: string | null;
  state: string;
  attempts: number;
  next_retry_at: string | null;
  last_error: string | null;
  title: string | null;
  thumb_url: string | null;
  is_r18: boolean;
  remote_page_count: number | null;
  missing_pages: number[] | null;
  created_at: string;
  updated_at: string;
}

export interface QueueSummary {
  total: number;
  pending: number;
  running: number;
  paused: number;
  retry_wait: number;
  failed: number;
  completed: number;
  cancelled: number;
}

export interface QueueListResponse {
  items: QueueRow[];
  summary: QueueSummary;
}

export interface BatchItemInput {
  pixiv_id: number;
  title: string | null;
  thumb_url: string | null;
  is_r18: boolean;
  remote_page_count: number | null;
  missing_pages: number[] | null;
}

export interface ConfirmBatchReport {
  batch_id: number;
  enqueued: number;
  skipped_existing: number;
}

export type ArtworkIntegrityStatus =
  | { kind: "not_downloaded" }
  | { kind: "already_complete" }
  | { kind: "confirmed_missing_pages"; local_pages: number; remote_total: number; missing_pages: number[] }
  | { kind: "remote_count_unknown"; local_pages: number }
  | { kind: "page_ambiguous"; local_pages: number; reason: string }
  | { kind: "file_corrupted"; detail: string }
  | { kind: "storage_offline"; root: string }
  | { kind: "work_unavailable"; has_local_files: boolean }
  | { kind: "running" }
  | { kind: "in_queue" };

export interface ArtworkIntegrityReport {
  pixiv_id: number;
  status: ArtworkIntegrityStatus;
  storage_mode: string | null;
  remote_page_count: number | null;
  local_valid_pages: number;
}

export interface StorageRuleConfig {
  use_author_dir: boolean;
  author_dir_template: string;
  single_template: string;
  multi_folder_template: string;
  multi_page_template: string;
  archive_template: string;
  auto_zip_enabled: boolean;
  auto_zip_threshold: number;
  recovery_dir_name: string;
  duplicates_dir_name: string;
}

export interface ReorgImpactPreview {
  eligible_to_pack: number;
  eligible_to_unpack: number;
  total_zip_artworks: number;
  total_multi_file_artworks: number;
}

export interface ArchiveOpReport {
  artwork_id: number;
  pixiv_id: number;
  storage_mode: string;
  path: string;
  pages: number;
}

export interface ImportLinksPreview {
  raw_matches: number;
  duplicates_removed: number;
  unique_count: number;
  items: ArtworkIntegrityReport[];
  library_root_missing: boolean;
}

export interface SyncStateView {
  account_id: string;
  restrict: string;
  anchor_window: number[];
  last_synced_at: string | null;
  last_scan_status: string | null;
  resume_cursor: string | null;
}

export interface SyncItemView {
  pixiv_id: number;
  restrict: string;
  title: string | null;
  author_name: string | null;
  thumb_url: string | null;
  page_count: number | null;
  is_r18: boolean;
  status: string;
  first_seen_at: string | null;
}

export interface StreamSyncOutcome {
  restrict: string;
  pages_scanned: number;
  new_discovered: number;
  hit_anchor: boolean;
  circuit_breaker_hit: boolean;
  anchor_advanced: boolean;
  error: string | null;
}

export interface BookmarkSyncStatusResponse {
  initialized: boolean;
  account_id: string | null;
  states: SyncStateView[];
  pending_count: number;
  has_circuit_breaker: boolean;
}

export interface BookmarkSyncCheckResponse {
  states: SyncStateView[];
  outcomes: StreamSyncOutcome[];
  pending_items: SyncItemView[];
  integrity_reports: ArtworkIntegrityReport[];
  has_circuit_breaker: boolean;
}

export type PageBasePreference = "unknown" | "zero_based" | "one_based";

export type SamePageConflictPolicy = "keep_larger" | "keep_both";

export interface SourceDirConfig {
  path: string;
  page_base: PageBasePreference;
}

export interface OrganizeRequest {
  sources: SourceDirConfig[];
  output_dir: string;
  unrecognized_dir: string | null;
  copy_only: boolean;
  move_unrecognized: boolean;
  apply_auto_zip: boolean;
  update_index: boolean;
  same_page_policy?: SamePageConflictPolicy;
}

export interface OrganizeSummary {
  total_files_scanned: number;
  total_works: number;
  single_works: number;
  multi_folder_works: number;
  multi_zip_works: number;
  standalone_zip_works: number;
  planned_transfers: number;
  exact_duplicates: number;
  same_page_conflicts: number;
  ambiguous_works: number;
  mixed_archive_conflicts: number;
  anomaly_zips: number;
  unrecognized_files: number;
  skipped_internal_dirs: number;
  estimated_output_bytes: number;
  copy_only: boolean;
  move_unrecognized: boolean;
}

export interface PlannedFile {
  src: string;
  dst: string;
  pixiv_id: number;
  page: number;
  raw_page: number;
  size: number;
  mtime: number | null;
  sha256: string | null;
}

export interface PlannedWork {
  pixiv_id: number;
  title: string;
  author: string;
  mode: string;
  page_count: number;
  target_path: string;
  pages: PlannedFile[];
  page_base_note: string;
}

export interface PlannedDuplicate {
  pixiv_id: number;
  page: number;
  sha256: string;
  kept_path: string;
  duplicate_path: string;
  size: number;
  mtime: number | null;
  action: string;
}

export interface PlanConflict {
  conflict_type: string;
  pixiv_id: number | null;
  page: number | null;
  paths: string[];
  detail: string;
}

export interface PlannedUnrecognized {
  source_name: string;
  relative_path: string;
  src: string;
  dst: string | null;
  size: number;
  mtime: number | null;
}

export interface OrganizePlanPreview {
  plan_id: string;
  summary: OrganizeSummary;
  warnings: string[];
  sample_works: PlannedWork[];
  sample_duplicates: PlannedDuplicate[];
  sample_conflicts: PlanConflict[];
  sample_unrecognized: PlannedUnrecognized[];
  works_truncated: boolean;
  conflicts_truncated: boolean;
  duplicates_truncated: boolean;
  unrecognized_truncated: boolean;
}

export interface BackfillThumbnailsReport {
  total_missing: number;
  generated: number;
  failed: number;
  cancelled: boolean;
}

export interface OrganizeProgress {
  job_id: string;
  phase: string;
  done_works: number;
  total_works: number;
  files_transferred: number;
  total_files: number;
  current_pixiv_id: number | null;
}

export interface OrganizeExecutionReport {
  job_id: string;
  cancelled: boolean;
  copy_only: boolean;
  works_succeeded: number;
  works_failed: number;
  files_transferred: number;
  zips_packed: number;
  duplicates_trashed: number;
  duplicates_skipped: number;
  unrecognized_moved: number;
  conflicts_recorded: number;
  source_changed_skipped: number;
  errors: string[];
}

export interface UndoReport {
  restored: number;
  skipped: number;
  errors: string[];
}

export interface FileConflictRecord {
  id: number;
  job_id: string | null;
  pixiv_id: number | null;
  conflict_type: string;
  page: number | null;
  paths: string[];
  detail: string | null;
  resolution: string | null;
  created_at: string;
  resolved_at: string | null;
}
