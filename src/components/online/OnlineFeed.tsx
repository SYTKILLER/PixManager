import { useCallback, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState, type ReactNode } from "react";
import { Loader2 } from "lucide-react";

import { CMD, call, isAppError } from "../../lib/ipc";
import {
  createFeed,
  feedReducer,
  visibleFeedItems,
  type FeedState,
} from "../../lib/feedSession";
import { isOnlineIllustMuted } from "../../lib/mute";
import { matchesOnlineContentFilters, ONLINE_CONTENT_FILTER_DEFAULTS } from "../../lib/onlineFilters";
import { downloadOnlineIllust } from "../../lib/onlineDownload";
import { useUi } from "../../stores/ui";
import type { AppError, OnlineIllust, OnlinePage } from "../../types/ipc";
import type { MenuItem } from "../common/ContextMenu";
import { EmptyState } from "../common/EmptyState";
import { useScrollToTop } from "../layout/ViewStack";
import { Button } from "../ui";
import { SkeletonGrid } from "../wall/SkeletonGrid";
import { useOnlineContentFilters } from "./OnlineAuth";
import { TileRetryScope } from "./BulkRetryButton";
import { OnlineGrid } from "./OnlineGrid";

interface OnlineFeedProps {
  /** 换筛选条件时改这个值：列表清空并从第一页重来 */
  feedKey: string;
  load: (cursor?: string) => Promise<OnlinePage>;
  onOpen: (item: OnlineIllust) => void;
  onRemoveHistory?: (item: OnlineIllust) => void;
  emptyTitle: string;
  emptyHint?: string;
  onClearSearch?: () => void;
  bookmarkMin?: number;
  searchFilter?: (item: OnlineIllust) => boolean;
  discovery?: boolean;
  sessionAction?: ReactNode;
  showRanks?: boolean;
  /** 所在分区是否在前台（在线模式 + 当前页）：隐藏时不发请求 */
  active?: boolean;
  /** 筛选与来源冲突时显示提示，保留已加载的列表。 */
  blockedView?: ReactNode;
  /** 侧栏重复点击当前项的计数：变化时重取首屏（保留筛选/搜索词） */
  refreshSignal?: number;
  /** 可选多选与双向范围下载支持（用于「我的收藏」） */
  selectionMode?: boolean;
  selectedIds?: ReadonlySet<number>;
  onToggleSelect?: (item: OnlineIllust, shiftKey: boolean) => void;
  onRangeDownloadNewer?: (item: OnlineIllust) => void;
  onRangeDownloadOlder?: (item: OnlineIllust) => void;
  extraMenuItemsFor?: (item: OnlineIllust) => MenuItem[];
  onFeedSnapshot?: (snap: { rawItems: OnlineIllust[]; visibleItems: OnlineIllust[]; nextCursor: string | null; hasMore: boolean }) => void;
}

function normalizeError(reason: unknown): AppError {
  return isAppError(reason) ? reason : { code: "INTERNAL", message: String(reason) };
}

/**
 * 在线列表本体：所有在线分区共用。
 *
 * 游标分页（Pixiv 的 `next_url`），底部哨兵提前 800px 取下一页；
 * 请求状态在 `lib/feedSession.ts` 的纯 reducer 里：同一时间只允许一个在途请求，
 * 刷新/换账号后迟到的旧响应按请求 id 与账号代数丢弃。
 *
 * 列表在这里只挂载一次（上层 `ViewStack` 不卸载已访问页面），
 * 所以切走再回来不会重新取数；重复点当前侧栏项才用 `refreshSignal` 刷新首屏。
 */
export function OnlineFeed({
  feedKey,
  load,
  onOpen,
  onRemoveHistory,
  emptyTitle,
  emptyHint,
  onClearSearch,
  bookmarkMin = 0,
  searchFilter,
  discovery = false,
  sessionAction,
  showRanks = false,
  active: viewActive = true,
  blockedView,
  refreshSignal,
  selectionMode,
  selectedIds,
  onToggleSelect,
  onRangeDownloadNewer,
  onRangeDownloadOlder,
  extraMenuItemsFor,
  onFeedSnapshot,
}: OnlineFeedProps) {
  const { contentFilters, savingContentFilters, applyContentFilters } = useOnlineContentFilters();
  const hasContentFilters = contentFilters.r18 !== "all" || contentFilters.ai !== "all";
  const active = viewActive && !blockedView;
  const session = useUi((state) => state.onlineSession);
  const [feed, dispatch] = useReducer(
    feedReducer,
    undefined,
    (): FeedState => createFeed(feedKey, useUi.getState().onlineSession),
  );
  const currentFeed = feed.key === feedKey && feed.session === session;
  const [bookmarkError, setBookmarkError] = useState<string | null>(null);
  const [busy, setBusy] = useState<ReadonlySet<number>>(new Set());

  const loadRef = useRef(load);
  loadRef.current = load;
  const sentinelRef = useRef<HTMLDivElement>(null);
  const scrollToTop = useScrollToTop();
  // 清缓存是异步的：回调里必须重新确认自己还在前台、查询也没换
  const activeRef = useRef(active);
  activeRef.current = active;
  const feedKeyRef = useRef(feedKey);
  feedKeyRef.current = feedKey;

  // 首次访问 / 换筛选 / 换账号 / 回到前台：只在需要时拉首屏，隐藏时不发请求
  useEffect(() => {
    dispatch({ type: "enter", key: feedKey, session, active });
  }, [active, feedKey, session]);

  // 一旦离开过该分区，就作废「离开前点下、还在等清缓存」的刷新
  const visit = useRef(0);
  useEffect(() => {
    if (!active) visit.current += 1;
  }, [active]);

  // 侧栏重复点击：清掉后端 API 缓存后重取首屏。缓存 TTL 是 2–5 分钟，
  // 不清的话「手动刷新」会拿到同一份旧列表。
  const lastSignal = useRef(refreshSignal ?? 0);
  const refreshToken = useRef(0);
  useEffect(() => {
    if (refreshSignal === undefined || refreshSignal === lastSignal.current) return;
    lastSignal.current = refreshSignal;
    if (!active) return;
    scrollToTop();
    if (discovery) {
      dispatch({ type: "refresh", active: true });
      return;
    }
    const token = ++refreshToken.current;
    const visitAtClick = visit.current;
    const targetKey = feedKey;
    void call(CMD.onlineApiCacheClear)
      .catch(() => undefined)
      .then(() => {
        // 清缓存期间可能又点了一次（交给更新的 token）、离开过分区、或换了查询：
        // 旧 feed 上都不能再补发请求
        if (token !== refreshToken.current || visit.current !== visitAtClick) return;
        if (!activeRef.current || feedKeyRef.current !== targetKey) return;
        dispatch({ type: "refresh", active: true });
      });
  }, [active, discovery, feedKey, refreshSignal, scrollToTop]);

  // 有在途请求就发起 IPC；请求身份由 reducer 分配，effect 只负责「真的只发一次」
  const started = useRef(0);
  useEffect(() => {
    const request = feed.pending;
    if (!active || !currentFeed || !request || started.current === request.id) return;
    started.current = request.id;
    const requestSession = feed.session;
    loadRef.current(request.cursor ?? undefined)
      .then((page) =>
        dispatch({
          type: "result",
          requestId: request.id,
          session: requestSession,
          page,
          discovery,
        }),
      )
      .catch((reason: unknown) =>
        dispatch({
          type: "failure",
          requestId: request.id,
          session: requestSession,
          error: normalizeError(reason),
        }),
      );
  }, [active, currentFeed, discovery, feed.pending, feed.session]);

  // 显式重试：首屏失败时先重建客户端（启动时网络/代理可能还没就绪），
  // 再按游标重取；不做定时自动重试，避免首屏失败后反复打接口。
  const retryPage = useCallback(async () => {
    if (!active || feed.pending) return;
    if (!discovery && feed.items.length === 0) {
      await call(CMD.onlineResetClient).catch(() => undefined);
    }
    dispatch({ type: "retry", active: true });
  }, [active, discovery, feed.items.length, feed.pending]);

  const loadMore = useCallback(() => {
    dispatch({ type: "loadMore", active: activeRef.current });
  }, []);

  const muteTags = useUi((state) => state.muteTags);
  const muteUsers = useUi((state) => state.muteUsers);
  const onlineBookmarks = useUi((state) => state.onlineBookmarks);
  const { items, lastBatchStart, hasMore, loaded, repeatedBatch } = feed;
  const { items: matchingItems, manual } = useMemo(() => visibleFeedItems(
    { items, lastBatchStart, hasMore, loaded, repeatedBatch },
    (item) => (!searchFilter || searchFilter(item)) && matchesOnlineContentFilters(item, contentFilters) && !isOnlineIllustMuted(item, muteTags, muteUsers),
    hasContentFilters || Boolean(searchFilter) || feedKey.startsWith("search:"),
    bookmarkMin,
  ), [feedKey, searchFilter, bookmarkMin, items, lastBatchStart, hasMore, loaded, repeatedBatch, contentFilters, muteTags, muteUsers, hasContentFilters]);
  const visible = useMemo(() => matchingItems.map((item) => {
    const bookmarked = onlineBookmarks[item.illust_id];
    return bookmarked === undefined ? item : { ...item, is_bookmarked: bookmarked };
  }), [matchingItems, onlineBookmarks]);

  const registerPagination = useUi((state) => state.registerOnlineFeedPagination);
  useLayoutEffect(() => {
    if (!active || !currentFeed || !feed.loaded || !feed.hasMore) return;
    return registerPagination(feedKey, {
      loading: feed.loadingMore,
      error: feed.error?.message,
      manual,
      loadMore,
      retry: () => void retryPage(),
    });
  }, [active, currentFeed, feed.error, feed.hasMore, feed.loaded, feed.loadingMore,
    feedKey, loadMore, manual, registerPagination, retryPage]);

  // 追加时复用观察器。底部持续可见时只触发一次，离开再进入才自动加载下一批。
  const autoPage = active && currentFeed && !feed.error && feed.hasMore && Boolean(feed.next) && !manual;
  useLayoutEffect(() => {
    const sentinel = sentinelRef.current;
    if (!sentinel || !autoPage) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries[entries.length - 1]?.isIntersecting) loadMore();
      },
      { rootMargin: "800px 0px" },
    );
    observer.observe(sentinel);
    return () => observer.disconnect();
  }, [autoPage, loadMore]);

  const setOnlineBookmark = useUi((state) => state.setOnlineBookmark);

  const toggleBookmark = async (item: OnlineIllust) => {
    if (busy.has(item.illust_id) || session !== useUi.getState().onlineSession) return;
    const nextBookmarked = !item.is_bookmarked;
    setBusy((previous) => new Set(previous).add(item.illust_id));
    try {
      await call(CMD.onlineSetBookmark, {
        illustId: item.illust_id,
        bookmarked: nextBookmarked,
      });
      if (session !== useUi.getState().onlineSession) return;
      dispatch({
        type: "bookmark",
        illustId: item.illust_id,
        bookmarked: nextBookmarked,
      });
      setOnlineBookmark(item.illust_id, nextBookmarked);
      // 收藏成功且开关打开时，顺带入库一份（下载内部自己去重）
      if (nextBookmarked && useUi.getState().autoDownloadOnBookmark) {
        downloadOnlineIllust(item);
      }
      setBookmarkError(null);
    } catch (reason: unknown) {
      setBookmarkError(normalizeError(reason).message);
    } finally {
      setBusy((previous) => {
        const next = new Set(previous);
        next.delete(item.illust_id);
        return next;
      });
    }
  };

  // 查看器使用同一份筛选后的列表切换作品。
  // 已加载的原始列表继续提供分页游标。
  const setOnlineList = useUi((state) => state.setOnlineList);
  useLayoutEffect(() => {
    if (currentFeed && session === useUi.getState().onlineSession) {
      setOnlineList(feedKey, visible);
      onFeedSnapshot?.({
        rawItems: feed.items,
        visibleItems: visible,
        nextCursor: feed.next ?? null,
        hasMore: feed.hasMore,
      });
    }
  }, [currentFeed, feed.hasMore, feed.items, feed.next, feedKey, onFeedSnapshot, session, setOnlineList, visible]);

  // 打开查看器前记下来源分区，多份列表同时存在时才知道该用哪份
  const setOnlineSourceKey = useUi((state) => state.setOnlineSourceKey);
  const handleOpen = useCallback(
    (item: OnlineIllust) => {
      setOnlineSourceKey(feedKey);
      onOpen(item);
    },
    [feedKey, onOpen, setOnlineSourceKey],
  );

  const ranks = useMemo(() => showRanks
    ? new Map(feed.items.map((item, index) => [item.illust_id, index + 1]))
    : undefined, [feed.items, showRanks]);
  const loading = feed.loadingFirst || feed.loadingMore;
  // 首屏请求由 effect 发起：在它真正开始前（loaded=false）也按加载中显示，
  // 避免刚切到该分区时闪一下空状态。
  const firstLoading = feed.loadingFirst || (!feed.loaded && !feed.error);
  const hasFilters = Boolean(searchFilter) || hasContentFilters || bookmarkMin > 0;
  const filteredEmpty = hasFilters && feed.items.length > 0;
  const filterHint = bookmarkMin > 0 && !visible.length
    ? `收藏量下限为 ${bookmarkMin}。${manual ? "可以继续加载下一批，或在顶栏调整筛选条件。" : "可以在顶栏调整筛选条件。"}`
    : undefined;
  const clearContentFilters = () => void applyContentFilters(ONLINE_CONTENT_FILTER_DEFAULTS);

  const sessionError = feed.error?.code === "WEB_SESSION_MISSING" || feed.error?.code === "WEB_SESSION_REJECTED";
  if (blockedView) return <div className="page-content flex min-h-full flex-col">{blockedView}</div>;
  if (!currentFeed) return <div className="page-content"><SkeletonGrid count={12} /></div>;

  // 虚拟作品墙不参与滚动锚定，底部加载区也必须排除，否则追加后浏览器会跟着它滚到底。
  return (
    <div className="page-content flex min-h-full flex-col gap-4" style={{ overflowAnchor: "none" }}>
      {bookmarkError && <p className="text-micro text-danger">{bookmarkError}</p>}

      {visible.length === 0 && firstLoading && <SkeletonGrid count={12} />}

      {feed.items.length === 0 && !firstLoading && feed.error && (
        <EmptyState title={sessionError ? "需要更新网页会话" : "加载失败"} hint={feed.error.message}>
          <div className="flex flex-wrap justify-center gap-2">
            <Button onClick={() => void retryPage()}>重试</Button>
            {sessionError && sessionAction}
          </div>
        </EmptyState>
      )}

      {visible.length === 0 && !firstLoading && !feed.error && (
        <EmptyState title={filteredEmpty ? "当前没有符合筛选条件的作品" : emptyTitle}
          hint={filteredEmpty ? filterHint ?? (manual ? "本批没有匹配作品，可以继续加载下一批。" : emptyHint) : emptyHint}>
          {!filteredEmpty && sessionAction && (
            <div className="flex flex-wrap justify-center gap-2">
              <Button onClick={() => dispatch({ type: "refresh", active })}>重新加载</Button>
              {sessionAction}
            </div>
          )}
          {hasContentFilters && !manual && (
            <Button disabled={savingContentFilters} onClick={clearContentFilters}>
              清除内容筛选
            </Button>
          )}
          {onClearSearch && <Button onClick={onClearSearch}>清除搜索</Button>}
        </EmptyState>
      )}

      {visible.length > 0 && (
        <TileRetryScope active={active}>
          <OnlineGrid
            items={visible}
            onOpen={handleOpen}
            onRemoveHistory={onRemoveHistory}
            onBookmark={toggleBookmark}
            ranks={ranks}
            selectionMode={selectionMode}
            selectedIds={selectedIds}
            onToggleSelect={onToggleSelect}
            onRangeDownloadNewer={onRangeDownloadNewer}
            onRangeDownloadOlder={onRangeDownloadOlder}
            extraMenuItemsFor={extraMenuItemsFor}
          />
        </TileRetryScope>
      )}

      <div ref={sentinelRef} className="flex min-h-10 flex-wrap items-center justify-center gap-2">
        {loading && feed.items.length > 0 && (
          <Loader2 size={16} className="animate-spin text-text-3" />
        )}
        {!loading && feed.error && feed.items.length > 0 && (
          <>
            <span role="status" className="text-micro text-danger">
              加载更多失败：{feed.error.message}
            </span>
            <Button onClick={() => void retryPage()}>重试</Button>
            {sessionError && sessionAction}
          </>
        )}
        {!loading && !feed.error && feed.hasMore && feed.next && (
          manual ? (
            <>
              {hasFilters && !feed.repeatedBatch && visible.length > 0 && (
                <span role="status" className="text-micro text-text-2">本批没有新增符合筛选条件的作品</span>
              )}
              <Button onClick={loadMore}>{feed.repeatedBatch || bookmarkMin > 0 ? "再加载一批" : "加载更多"}</Button>
              {hasContentFilters && (
                <Button disabled={savingContentFilters} onClick={clearContentFilters}>清除内容筛选</Button>
              )}
            </>
          ) : <button type="button" className="quiet-link" onClick={loadMore}>加载更多</button>
        )}
        {!loading && !feed.error && !feed.hasMore && feed.items.length > 0 && (
          <span className="text-micro text-text-3">没有更多了</span>
        )}
      </div>
    </div>
  );
}
