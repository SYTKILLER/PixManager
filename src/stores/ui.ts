import { emptySearch, type AuthorMatch, type SearchQuery } from "../lib/onlineSearch";
import { create } from "zustand";
import { persist } from "zustand/middleware";

import { applyTaskUpdate, isTaskActive } from "../lib/taskTimeline";
import type {
  MuteRules,
  MutedUser,
  OnlineIllust,
  ScanResult,
  TaskKind,
  TaskProgress,
} from "../types/ipc";

// 任务时间线的判定与合并规则在 lib/taskTimeline.ts（纯函数，便于竞态回归测试）。
export { isTaskActive, isTaskTerminal } from "../lib/taskTimeline";

// 扫描结果是任务链路的 IPC 返回类型，统一放在 types/ipc.ts；这里保留旧导出路径。
export type { ScanResult };

export type ViewKey = "gallery" | "authors" | "tags" | "favorites" | "bookmarkSubs" | "local" | "organizer";
/** 顶栏被页面自己的搜索框接管的视图 */
export type PageSearchKey = "authors" | "tags" | "favorites" | "bookmarkSubs";
export type Theme = "light" | "dark" | "system";
export type TriState = "all" | "hide" | "only";
export type SettingsSection = "general" | "network" | "browse" | "storage" | "about";

export interface ArtworkFilters {
  r18: TriState;
  ai: TriState;
  gif: TriState;
  deletedOnly: boolean;
}

export const ARTWORK_FILTER_DEFAULTS: ArtworkFilters = {
  r18: "all", ai: "all", gif: "all", deletedOnly: false,
};
export type SortKey = "first_seen" | "create_date" | "title" | "pixiv_id" | "random";
/** 画廊布局：固定网格（1:1 裁切 + 图下信息）/ 瀑布流（原比例 + 悬停浮出标题） */
export type Layout = "grid" | "masonry";
export type SafeModePolicy = "all" | "r18";

/** 查看器使用来源列表的分页与重试入口。 */
export interface ListPagination {
  loading: boolean;
  error?: string;
  manual?: boolean;
  loadMore: () => void;
  retry: () => void;
}

/** 在线下载记录，重启后未完成的任务显示为已中断。 */
export interface OnlineDownloadTask {
  illust_id: number;
  title: string;
  url_square: string;
  is_r18: boolean;
  status: "paused" | "waiting" | "running" | "encoding" | "importing" | "done" | "failed" | "interrupted" | "cancelled";
  control?: "pause" | "cancel";
  snapshot?: import("../types/ipc").DownloadSnapshot;
  message?: string;
  directory?: string;
}

export function isOnlineDownloadActive(status: OnlineDownloadTask["status"] | undefined) {
  return status === "waiting" || status === "running" || status === "encoding" || status === "importing";
}

/** 本地 / 在线双模式。两面的状态刻意分开，翻转回来后不串。 */
export type AppMode = "local" | "online";

/** 在线模式的侧栏入口 */
export type OnlineViewKey =
  | "recommended"
  | "ranking"
  | "following"
  | "followingUsers"
  | "search"
  | "bookmarks"
  | "mine"
  | "history"
  | "downloads";

export const SORT_LABELS: Record<SortKey, string> = {
  first_seen: "添加时间",
  create_date: "发布时间",
  title: "标题",
  pixiv_id: "Pixiv ID",
  random: "随机",
};

/** 随机排序的种子：翻页期间保持不变，换种子就是重抽一轮。 */
function nextRandomSeed() {
  return Math.floor(Math.random() * 999_999) + 1;
}

export const TRI_LABELS: Record<TriState, string> = {
  all: "全部",
  hide: "排除",
  only: "仅显示",
};

/**
 * 找出同类的在跑任务，用于按钮的前置检查（后端仍会再判一次）。
 * 订阅检查与补缺页共用下载槽，所以传两个 kind 一起判。
 */
export function activeTaskOf(
  tasks: Record<number, TaskProgress>,
  kinds: TaskKind | TaskKind[],
): TaskProgress | undefined {
  const wanted = Array.isArray(kinds) ? kinds : [kinds];
  return Object.values(tasks).find(
    (task) => isTaskActive(task) && wanted.includes(task.kind),
  );
}

/** 右下角一次性通知 */
export interface ToastItem {
  id: number;
  title: string;
  detail?: string;
  tone: "info" | "error";
}

/** 通知自动消失时间 */
const TOAST_AUTO_DISMISS_MS = 8000;
let nextToastId = 1;

interface UiState {
  view: ViewKey;
  layout: Layout;
  onlineLayout: Layout | null;
  sidebarCollapsed: boolean;
  theme: Theme;

  /** 本地 / 在线双模式；在线面的一切状态与本地视图互不干扰 */
  mode: AppMode;
  onlineView: OnlineViewKey;
  /** 在线搜索词：回车提交后才写进来 */
  onlineQuery: SearchQuery;
  onlineAuthorMatch: AuthorMatch;
  /** 在线查看器当前打开的作品；null = 关闭 */
  onlineViewer: OnlineIllust | null;
  /**
   * 各在线分区当前已加载的列表（按 feedKey 分）。
   * 查看器靠它做「上一个 / 下一个作品」，不额外请求接口。
   */
  onlineLists: Record<string, OnlineIllust[]>;
  onlineFeedPagination: { key: string; pagination: ListPagination } | null;
  registerOnlineFeedPagination: (key: string, pagination: ListPagination) => () => void;
  /** 在线收藏状态覆盖：列表与查看器共用，避免收藏后重开显示旧状态 */
  onlineBookmarks: Record<number, boolean>;
  /** 打开查看器时来自哪个分区，决定用哪份列表切作品 */
  onlineSourceKey: string | null;
  setOnlineList: (key: string, items: OnlineIllust[]) => void;
  setOnlineBookmark: (illustId: number, bookmarked: boolean) => void;
  setOnlineSourceKey: (key: string) => void;

  /** 推荐来源包括插画推荐和网页 R18 发现 */
  onlineRecommendedMode: "home" | "r18";
  setOnlineRecommendedMode: (mode: "home" | "r18") => void;

  /** 动态 / 关注列表共用的公开-私密切换 */
  onlineFollowRestrict: "public" | "private";
  setOnlineFollowRestrict: (restrict: "public" | "private") => void;

  /** 排行榜当前模式（day / week / month / day_male …） */
  onlineRankMode: string;
  /** 用户勾选要显示的榜单（自定义榜单，持久化） */
  onlineRankModes: string[];
  setOnlineRankMode: (mode: string) => void;
  setOnlineRankModes: (modes: string[]) => void;

  /** 搜索筛选项：控件在顶栏，结果页只负责显示 */
  onlineSearchTarget: "all" | "partial" | "exact" | "title";
  onlineSearchSort: "date_desc" | "popular_desc" | "date_asc";
  onlineSearchBookmarkMin: string;
  onlineSearchStart: string;
  onlineSearchEnd: string;
  patchOnlineSearch: (
    patch: Partial<{
      authorMatch: AuthorMatch;
      target: "all" | "partial" | "exact" | "title";
      sort: "date_desc" | "popular_desc" | "date_asc";
      bookmarkMin: string;
      start: string;
      end: string;
    }>,
  ) => void;

  /** 屏蔽规则：后端持久化，这里只缓存一份给在线列表做前端过滤 */
  muteTags: string[];
  muteUsers: MutedUser[];
  setMuteRules: (rules: MuteRules) => void;
  /** 在线模式正在浏览的作者；null = 还没进作者页 */
  onlineAuthor: { id: number; name: string; source: OnlineViewKey } | null;
  /** 本次运行内的在线下载进度 */
  onlineDownloads: OnlineDownloadTask[];
  setMode: (mode: AppMode) => void;
  setOnlineView: (view: OnlineViewKey) => void;
  submitOnlineQuery: (query: SearchQuery) => void;
  openOnlineViewer: (item: OnlineIllust) => void;
  closeOnlineViewer: () => void;
  openOnlineAuthor: (id: number, name: string) => void;
  clearOnlineAuthor: () => void;
  returnFromOnlineAuthor: () => void;
  /** 切换账号后清空在线列表与查看器：上一账号的数据不能留在界面上 */
  webSessionBusy: boolean;
  discoveryRevision: number;
  onlineSession: number;
  onlineSessionChanging: boolean;
  resetOnlineSession: () => void;
  setOnlineSessionChanging: (changing: boolean) => void;
  addOnlineDownload: (task: OnlineDownloadTask) => void;
  clearOnlineDownloadHistory: () => void;
  patchOnlineDownload: (
    illustId: number,
    patch: Partial<Omit<OnlineDownloadTask, "illust_id">>,
  ) => void;

  pauseHistory: boolean;
  setPauseHistory: (value: boolean) => void;
  wheelPages: boolean;
  setWheelPages: (enabled: boolean) => void;
  safeMode: boolean;
  safeModePolicy: SafeModePolicy;
  setSafeModePolicy: (policy: SafeModePolicy) => void;
  showSpacePreviewHint: boolean;
  setShowSpacePreviewHint: (visible: boolean) => void;
  /** 在线模式收藏后自动下载到本地库：设置页保存时写入，收藏时读取 */
  autoDownloadOnBookmark: boolean;
  setAutoDownloadOnBookmark: (value: boolean) => void;
  settingsOpen: boolean;
  settingsSection: SettingsSection | null;

  /** 右下角通知堆叠：同步/订阅/校验完成等一次性反馈 */
  toasts: ToastItem[];
  pushToast: (toast: Omit<ToastItem, "id">) => void;
  dismissToast: (id: number) => void;

  /** 从查看器跳转时携带的目标，由 Tags / Favorites / Authors 组件消费一次后清空 */
  pendingTag: string | null;
  pendingFavorite: { id: number; name: string } | null;
  pendingAuthor: { id: number; name: string } | null;
  openTag: (name: string) => void;
  openFavorite: (id: number, name: string) => void;
  openAuthor: (id: number, name: string) => void;
  consumePending: () => void;

  /** 扫描对话框与进行中的任务 */
  scanOpen: boolean;
  /** 正在跑 / 刚结束的任务快照，按 id 索引；同步与订阅可以并存 */
  tasks: Record<number, TaskProgress>;
  /**
   * 每个任务 id 收到过的最大 revision。任务卡片收起后仍保留，
   * 用来拒绝同一 id 的迟到事件，避免已结束的任务被旧事件复活。
   */
  taskRevisions: Record<number, number>;
  /** 上一次扫描的汇总，非空时弹出结果面板 */
  scanResult: ScanResult | null;
  /**
   * 整库被整体替换（导入备份、导入旧库、重关联图片）时递增。
   * 已访问列表据此在下次进入时重取；扫描 / 同步 / 删除 / 下载等普通写操作
   * 不递增，避免隐藏页面被后台写入带着重拉、丢滚动。
   */
  libraryEpoch: number;
  artworkImportEpoch: number;
  markArtworkImported: () => void;
  /** 作者头像批量更新后递增：只让作者列表重取，不扩散到其它已访问页面 */
  authorsEpoch: number;
  /** 只刷新侧栏统计（删除后作品数变化） */
  statsEpoch: number;
  setScanOpen: (open: boolean) => void;
  upsertTask: (task: TaskProgress) => void;
  removeTask: (id: number) => void;
  setScanResult: (result: ScanResult | null) => void;
  bumpStats: () => void;
  /** 写操作完成：刷新侧栏统计；列表不再跟随后台写入自动重拉 */
  bumpData: () => void;
  /** 整库替换（恢复备份等）：让已访问列表整体失效 */
  bumpLibrary: () => void;
  /** 作者头像更新：只让作者列表局部重取 */
  bumpAuthors: () => void;

  q: string;
  sort: SortKey;
  order: "asc" | "desc";
  /** 随机排序的种子：只用来让翻页顺序稳定，换排序或重抽时更新 */
  randomSeed: number;
  r18: TriState;
  ai: TriState;
  gif: TriState;
  deletedOnly: boolean;

  /** 各列表页自己的搜索词：作者 / 标签 / 本地收藏 / 订阅 */
  pageSearch: Record<PageSearchKey, string>;
  setPageSearch: (key: PageSearchKey, value: string) => void;

  /**
   * 根侧栏项被重复点击的次数。
   * 只有侧栏点当前项才会递增：视图据此刷新首屏或从子列表回父页；
   * 程序化导航（查看器跳标签/作者/收藏夹）走 `setView`，不会触发刷新。
   */
  viewActivate: Record<ViewKey, number>;
  onlineViewActivate: Record<OnlineViewKey, number>;
  activateView: (view: ViewKey) => void;
  activateOnlineView: (view: OnlineViewKey) => void;

  setView: (view: ViewKey) => void;
  toggleLayout: () => void;
  toggleOnlineLayout: () => void;
  toggleSidebar: () => void;
  setTheme: (theme: Theme) => void;
  cycleTheme: () => void;
  toggleSafeMode: () => void;
  setSettingsOpen: (open: boolean, section?: SettingsSection) => void;

  setQ: (q: string) => void;
  setSort: (sort: SortKey) => void;
  toggleOrder: () => void;
  setArtworkFilters: (filters: ArtworkFilters) => void;
}

export const useUi = create<UiState>()(
  persist(
    (set) => ({
      view: "gallery",
      layout: "grid",
      onlineLayout: null,
      sidebarCollapsed: false,
      theme: "system",
      mode: "local",
      onlineView: "recommended",
      onlineQuery: emptySearch,
      onlineAuthorMatch: "smart",
      onlineViewer: null,
      onlineLists: {},
      onlineFeedPagination: null,
      onlineBookmarks: {},
      onlineSourceKey: null,
      webSessionBusy: false,
  discoveryRevision: 0,
  onlineSession: 0,
      onlineSessionChanging: false,
      muteTags: [],
      muteUsers: [],
      onlineRecommendedMode: "home",
      onlineFollowRestrict: "public",
      onlineRankMode: "day",
      onlineRankModes: ["day", "week", "month"],
      onlineSearchTarget: "all",
      onlineSearchSort: "date_desc",
      onlineSearchBookmarkMin: "",
      onlineSearchStart: "",
      onlineSearchEnd: "",
      onlineAuthor: null,
      onlineDownloads: [],
      pauseHistory: false,
      setPauseHistory: (pauseHistory) => set({ pauseHistory }),
      wheelPages: false,
      setWheelPages: (wheelPages) => set({ wheelPages }),
      safeMode: false,
      safeModePolicy: "all",
      showSpacePreviewHint: true,
      autoDownloadOnBookmark: false,
      settingsOpen: false,
      settingsSection: null,
      toasts: [],
      pendingTag: null,
      pendingFavorite: null,
      pendingAuthor: null,
      scanOpen: false,
      tasks: {},
      taskRevisions: {},
      scanResult: null,
      libraryEpoch: 0,
      artworkImportEpoch: 0,
      authorsEpoch: 0,
      statsEpoch: 0,

      q: "",
      sort: "first_seen",
      order: "desc",
      randomSeed: nextRandomSeed(),
      ...ARTWORK_FILTER_DEFAULTS,
      pageSearch: { authors: "", tags: "", favorites: "", bookmarkSubs: "" },
      viewActivate: {
        gallery: 0,
        authors: 0,
        tags: 0,
        favorites: 0,
        bookmarkSubs: 0,
        local: 0,
        organizer: 0,
      },
      onlineViewActivate: {
        recommended: 0,
        ranking: 0,
        following: 0,
        followingUsers: 0,
        search: 0,
        bookmarks: 0,
        mine: 0,
        history: 0,
        downloads: 0,
      },

      // 子列表状态由各页自己保存。
      setView: (view) => set((state) => (state.view === view ? state : { view })),
      // 侧栏重复点击当前项：递增计数交给该页决定刷新还是回父页
      activateView: (view) =>
        set((state) =>
          state.view === view
            ? { viewActivate: { ...state.viewActivate, [view]: state.viewActivate[view] + 1 } }
            : { view },
        ),
      activateOnlineView: (onlineView) =>
        set((state) =>
          state.onlineView === onlineView
            ? {
                onlineViewActivate: {
                  ...state.onlineViewActivate,
                  [onlineView]: state.onlineViewActivate[onlineView] + 1,
                },
              }
            : { onlineView },
        ),
      setMode: (mode) => set({ mode }),
      setOnlineView: (onlineView) => set({ onlineView }),
      // 在线搜索：提交即落到搜索视图，侧栏高亮跟着走
      submitOnlineQuery: (onlineQuery) => set({ onlineQuery, onlineView: "search" }),
      openOnlineViewer: (onlineViewer) => set({ onlineViewer }),
      closeOnlineViewer: () => set({ onlineViewer: null }),
      // 账号切换：列表、查看器与收藏态都清掉，等新账号重新请求
      resetOnlineSession: () =>
        set((state) => ({
          onlineSession: state.onlineSession + 1,
          onlineLists: {},
          onlineFeedPagination: null,
          onlineSourceKey: null,
          onlineViewer: null,
          onlineAuthor: null,
          onlineBookmarks: {},
        })),
      setOnlineSessionChanging: (onlineSessionChanging) => set({ onlineSessionChanging }),
      registerOnlineFeedPagination: (key, pagination) => {
        const registration = { key, pagination };
        set({ onlineFeedPagination: registration });
        return () => set((state) => state.onlineFeedPagination === registration
          ? { onlineFeedPagination: null }
          : state);
      },
      setOnlineList: (key, items) =>
        set((state) => ({ onlineLists: { ...state.onlineLists, [key]: items } })),
      setOnlineBookmark: (illustId, bookmarked) =>
        set((state) => ({
          onlineBookmarks: { ...state.onlineBookmarks, [illustId]: bookmarked },
        })),
      setOnlineSourceKey: (onlineSourceKey) => set({ onlineSourceKey }),
      setMuteRules: (rules) => set({ muteTags: rules.tags, muteUsers: rules.users }),
      setOnlineRankMode: (onlineRankMode) => set({ onlineRankMode }),
      setOnlineFollowRestrict: (onlineFollowRestrict) => set({ onlineFollowRestrict }),
      setOnlineRecommendedMode: (onlineRecommendedMode) => set({ onlineRecommendedMode }),
      setOnlineRankModes: (modes) =>
        set((state) => {
          const next = modes.filter(Boolean);
          if (next.length === 0) return { onlineRankModes: state.onlineRankModes };
          return {
            onlineRankModes: next,
            // 当前模式被取消勾选时切到第一个，避免停在看不见的榜单上
            onlineRankMode: next.includes(state.onlineRankMode)
              ? state.onlineRankMode
              : (next[0] ?? state.onlineRankMode),
          };
        }),
      patchOnlineSearch: (patch) =>
        set((state) => ({
          onlineAuthorMatch: patch.authorMatch ?? state.onlineAuthorMatch,
          onlineSearchTarget: patch.target ?? state.onlineSearchTarget,
          onlineSearchSort: patch.sort ?? state.onlineSearchSort,
          onlineSearchBookmarkMin: patch.bookmarkMin ?? state.onlineSearchBookmarkMin,
          onlineSearchStart: patch.start ?? state.onlineSearchStart,
          onlineSearchEnd: patch.end ?? state.onlineSearchEnd,
        })),
      // 点作者名：切到「作者页」并记住是谁
      openOnlineAuthor: (id, name) => set((state) => ({
        onlineAuthor: {
          id,
          name,
          source: state.onlineView === "mine" ? (state.onlineAuthor?.source ?? "mine") : state.onlineView,
        },
        onlineView: "mine",
        onlineViewer: null,
      })),
      clearOnlineAuthor: () => set({ onlineAuthor: null }),
      returnFromOnlineAuthor: () => set((state) => ({
        onlineView: state.onlineAuthor?.source ?? "mine",
        onlineAuthor: null,
      })),
      addOnlineDownload: (task) =>
        set((state) => ({
          onlineDownloads: [
            ...state.onlineDownloads.filter((row) => row.illust_id !== task.illust_id),
            task,
          ],
        })),
      clearOnlineDownloadHistory: () => set((state) => ({
        onlineDownloads: state.onlineDownloads.filter((task) => task.status === "paused" || isOnlineDownloadActive(task.status)),
      })),
      patchOnlineDownload: (illustId, patch) =>
        set((state) => ({
          onlineDownloads: state.onlineDownloads.map((row) =>
            row.illust_id === illustId ? { ...row, ...patch } : row,
          ),
        })),
      toggleLayout: () =>
        set((state) => ({ layout: state.layout === "grid" ? "masonry" : "grid" })),
      toggleOnlineLayout: () => set((state) => ({
        onlineLayout: (state.onlineLayout ?? state.layout) === "grid" ? "masonry" : "grid",
      })),
      toggleSidebar: () => set((s) => ({ sidebarCollapsed: !s.sidebarCollapsed })),
      setTheme: (theme) => set({ theme }),
      // 三态循环：浅色 → 深色 → 跟随系统
      cycleTheme: () =>
        set((s) => ({
          theme: s.theme === "light" ? "dark" : s.theme === "dark" ? "system" : "light",
        })),
      toggleSafeMode: () => set((s) => ({ safeMode: !s.safeMode })),
      setSafeModePolicy: (safeModePolicy) => set({ safeModePolicy }),
      setShowSpacePreviewHint: (showSpacePreviewHint) => set({ showSpacePreviewHint }),
      setAutoDownloadOnBookmark: (autoDownloadOnBookmark) => set({ autoDownloadOnBookmark }),
      setSettingsOpen: (settingsOpen, section) => set({ settingsOpen, settingsSection: section ?? null }),
      pushToast: (toast) => {
        const id = nextToastId++;
        set((state) => ({ toasts: [...state.toasts, { ...toast, id }] }));
        window.setTimeout(() => {
          set((state) => ({ toasts: state.toasts.filter((item) => item.id !== id) }));
        }, TOAST_AUTO_DISMISS_MS);
      },
      dismissToast: (id) =>
        set((state) => ({ toasts: state.toasts.filter((item) => item.id !== id) })),

      // 查看器里点标签/收藏夹：先切视图，再把目标交给对应视图消费
      openTag: (name) =>
        set({
          view: "tags",
          pendingTag: name,
          pendingFavorite: null,
          pendingAuthor: null,
        }),
      openFavorite: (id, name) =>
        set({
          view: "favorites",
          pendingFavorite: { id, name },
          pendingTag: null,
          pendingAuthor: null,
        }),
      openAuthor: (id, name) =>
        set({
          view: "authors",
          pendingAuthor: { id, name },
          pendingTag: null,
          pendingFavorite: null,
        }),
      consumePending: () =>
        set({ pendingTag: null, pendingFavorite: null, pendingAuthor: null }),

      setScanOpen: (scanOpen) => set({ scanOpen }),
      // 只接受同一 id 更大的 revision；终态/已收起任务的迟到事件一律丢弃
      upsertTask: (task) =>
        set((state) => applyTaskUpdate(state.tasks, state.taskRevisions, task) ?? {}),
      // 收起卡片但保留 revision 墓碑，迟到事件不能把它复活
      removeTask: (id) =>
        set((state) => {
          if (!(id in state.tasks)) return {};
          const tasks = { ...state.tasks };
          delete tasks[id];
          return { tasks };
        }),
      setScanResult: (scanResult) => set({ scanResult }),
      bumpStats: () => set((state) => ({ statsEpoch: state.statsEpoch + 1 })),
      // 普通写操作只刷新侧栏统计：已访问列表保持现状，只有显式刷新 / 页内局部 refreshKey 才重取
      bumpData: () => set((state) => ({ statsEpoch: state.statsEpoch + 1 })),
      markArtworkImported: () => set((state) => ({
        artworkImportEpoch: state.artworkImportEpoch + 1,
      })),
      // 整库替换：所有已访问列表下次进入时重取，避免继续展示旧库内容
      bumpLibrary: () =>
        set((state) => ({
          libraryEpoch: state.libraryEpoch + 1,
          statsEpoch: state.statsEpoch + 1,
        })),
      bumpAuthors: () => set((state) => ({ authorsEpoch: state.authorsEpoch + 1 })),

      setQ: (q) => set({ q }),
      setPageSearch: (key, value) =>
        set((state) => ({ pageSearch: { ...state.pageSearch, [key]: value } })),
      // 点当前排序项切换升降序，点其他项改字段并重置为降序；
      // 随机每次点都重抽种子，且不参与升降序
      setSort: (sort) =>
        set((s) => {
          if (sort === "random") {
            return { sort, order: "desc" as const, randomSeed: nextRandomSeed() };
          }
          if (s.sort === sort) {
            return { order: s.order === "desc" ? ("asc" as const) : ("desc" as const) };
          }
          return { sort, order: "desc" as const };
        }),
      toggleOrder: () => set((s) => ({ order: s.order === "desc" ? "asc" : "desc" })),
      setArtworkFilters: (filters) => set(filters),
    }),
    {
      name: "pixmanager-ui",
      // 折叠状态、主题、安全模式、布局需要跨重启保持；筛选条件每次从默认值开始。
      // 排序也记住，但随机种子不记——重启后重新抽，顺序自然不同。
      // 模式也记住：上次停在在线面就重新打开在线面。
      partialize: (state) => ({
        sidebarCollapsed: state.sidebarCollapsed,
        theme: state.theme,
        pauseHistory: state.pauseHistory,
        wheelPages: state.wheelPages,
        safeMode: state.safeMode,
        safeModePolicy: state.safeModePolicy,
        showSpacePreviewHint: state.showSpacePreviewHint,
        layout: state.layout,
        onlineLayout: state.onlineLayout,
        sort: state.sort,
        order: state.order,
        mode: state.mode,
        onlineView: state.onlineView,
        onlineRankMode: state.onlineRankMode,
        onlineAuthorMatch: state.onlineAuthorMatch,
        onlineSearchTarget: state.onlineSearchTarget,
        onlineRankModes: state.onlineRankModes,
        onlineDownloads: state.onlineDownloads.map((task): OnlineDownloadTask => ({
          ...task,
          control: undefined,
          status: task.status === "running" || task.status === "waiting" ? "paused"
            : isOnlineDownloadActive(task.status) ? "interrupted" : task.status,
        })),
      }),
    },
  ),
);
