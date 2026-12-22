import type { AppError, OnlineIllust, OnlinePage } from "../types/ipc";

/**
 * 在线列表的请求状态机（纯函数，`scripts/test-refresh.mjs` 覆盖）。
 *
 * 三条不变规则：
 *   1. 同一时间只允许一个在途请求；重复点刷新在首屏在跑时合并成一次。
 *   2. 响应必须同时匹配「请求 id」和「账号代数」，刷新/换账号后迟到的旧响应
 *      一律丢弃，不会把上一账号或上一份查询的结果混进当前列表。
 *   3. 首屏只请求一次：切走再回来保持已加载数据；失败后不自动重试，等显式重试。
 */

/** 一次在线列表请求；cursor 为 null 表示首屏 */
export interface FeedRequest {
  id: number;
  cursor: string | null;
}

export interface FeedState {
  /** 当前查询（feedKey）：换筛选/搜索词/排序/账号时整体重置 */
  key: string;
  /** 发起请求时的账号代数：换账号后迟到的响应必须丢弃 */
  session: number;
  items: OnlineIllust[];
  /** 最近一批去重后追加的作品在 items 中的起点。 */
  lastBatchStart: number;
  /** 出现过的作品 id：翻页去重 */
  seen: number[];
  next: string | null;
  hasMore: boolean;
  error: AppError | null;
  /** 唯一在途请求；null = 空闲 */
  pending: FeedRequest | null;
  loadingFirst: boolean;
  loadingMore: boolean;
  /** 首屏已经请求过（成功或失败）：回到该页不再自动重拉 */
  loaded: boolean;
  /** R18 发现连续空批次：保留「再加载一批」入口 */
  repeatedBatch: boolean;
  /** 请求 id 序列；放在 state 里让 reducer 保持纯函数 */
  seq: number;
}

export function createFeed(key: string, session: number): FeedState {
  return {
    key,
    session,
    items: [],
    lastBatchStart: 0,
    seen: [],
    next: null,
    hasMore: true,
    error: null,
    pending: null,
    loadingFirst: false,
    loadingMore: false,
    loaded: false,
    repeatedBatch: false,
    seq: 0,
  };
}

export function visibleFeedItems(
  feed: Pick<FeedState, "items" | "lastBatchStart" | "hasMore" | "loaded" | "repeatedBatch">,
  matches: (item: OnlineIllust) => boolean,
  pauseOnEmptyBatch: boolean,
  bookmarkMin = 0,
) {
  let batchMatches = false;
  const items = feed.items.filter((item, index) => {
    // Pixiv 可能忽略收藏下限。保留原始批次和游标，让用户能继续翻页。
    if (bookmarkMin > 0 && !(item.total_bookmarks >= bookmarkMin)) return false;
    if (!matches(item)) return false;
    if (index >= feed.lastBatchStart) batchMatches = true;
    return true;
  });
  const pause = pauseOnEmptyBatch || bookmarkMin > 0;
  const manual = feed.hasMore && (feed.repeatedBatch || (pause && feed.loaded && !batchMatches));
  return { items, manual };
}

export type FeedAction =
  | { type: "enter"; key: string; session: number; active: boolean }
  | { type: "refresh"; active: boolean }
  | { type: "loadMore"; active: boolean }
  | { type: "retry"; active: boolean }
  | { type: "result"; requestId: number; session: number; page: OnlinePage; discovery: boolean }
  | { type: "failure"; requestId: number; session: number; error: AppError }
  | { type: "bookmark"; illustId: number; bookmarked: boolean };

/** 首屏（或手动刷新）：清空累积结果，从第一页重取。 */
function startFirst(state: FeedState): FeedState {
  // 首屏已经在跑：连续点击合并成一次请求，不再打接口
  if (state.pending?.cursor === null) return state;
  const id = state.seq + 1;
  return {
    ...state,
    seq: id,
    items: [],
    lastBatchStart: 0,
    seen: [],
    next: null,
    hasMore: true,
    error: null,
    repeatedBatch: false,
    pending: { id, cursor: null },
    loadingFirst: true,
    loadingMore: false,
  };
}

/** 追加下一页；有在途请求或没有下一页时什么都不做。 */
function startMore(state: FeedState): FeedState {
  if (state.pending || !state.hasMore || state.next === null) return state;
  const id = state.seq + 1;
  return { ...state, seq: id, pending: { id, cursor: state.next }, loadingMore: true };
}

/** 换查询 / 换账号的重置：清空列表但保留请求 id 序列，避免旧请求 id 与新请求撞号。 */
function resetFeed(state: FeedState, key: string, session: number): FeedState {
  return { ...createFeed(key, session), seq: state.seq };
}

export function feedReducer(state: FeedState, action: FeedAction): FeedState {
  switch (action.type) {
    case "enter": {
      // 隐藏的分区不发请求：等它回到前台再补
      if (!action.active) return state;
      // 换账号：上一账号的数据一律不能留下
      if (state.session !== action.session) {
        return startFirst(resetFeed(state, action.key, action.session));
      }
      // 换查询（新筛选/搜索/排序）：自然地从第一页加载
      if (state.key !== action.key) {
        return startFirst(resetFeed(state, action.key, action.session));
      }
      // 同一个查询：已经加载过或正在加载就保持原列表，切页回来不重拉
      if (state.loaded || state.pending) return state;
      return startFirst(state);
    }
    case "refresh":
      if (!action.active) return state;
      return startFirst(state);
    case "loadMore":
      if (!action.active || state.error) return state;
      return startMore(state);
    case "retry": {
      if (!action.active || state.pending) return state;
      if (state.items.length === 0) return startFirst(state);
      return startMore({ ...state, error: null });
    }
    case "result": {
      if (action.session !== state.session) return state;
      if (state.pending?.id !== action.requestId) return state;
      const cursor = state.pending.cursor;
      const known = new Set(state.seen);
      // 同一批里也可能重复出现同一个作品 id：接收时逐个登记，先到先得
      const fresh: OnlineIllust[] = [];
      for (const item of action.page.items) {
        if (known.has(item.illust_id)) continue;
        known.add(item.illust_id);
        fresh.push(item);
      }
      const items = cursor === null ? fresh : [...state.items, ...fresh];
      const hasMore =
        action.page.next !== null && action.page.next !== cursor && action.page.items.length > 0;
      return {
        ...state,
        items,
        lastBatchStart: cursor === null ? 0 : state.items.length,
        seen: [...state.seen, ...fresh.map((item) => item.illust_id)],
        next: action.page.next,
        hasMore,
        error: null,
        pending: null,
        loadingFirst: false,
        loadingMore: false,
        loaded: true,
        // 发现页会重复给同一批：保持 hasMore，但停下自动加载，改由按钮触发
        repeatedBatch: action.discovery && hasMore && fresh.length === 0,
      };
    }
    case "failure": {
      if (action.session !== state.session) return state;
      if (state.pending?.id !== action.requestId) return state;
      // 首屏失败保留「重试」按钮；追加失败保留游标，重试会再取同一页
      return {
        ...state,
        pending: null,
        loadingFirst: false,
        loadingMore: false,
        error: action.error,
        loaded: true,
      };
    }
    case "bookmark":
      return {
        ...state,
        items: state.items.map((item) =>
          item.illust_id === action.illustId
            ? { ...item, is_bookmarked: action.bookmarked }
            : item,
        ),
      };
    default:
      return state;
  }
}
