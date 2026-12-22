import { ContextMenu, type MenuItem } from "../common/ContextMenu";
import { copyImage } from "../../lib/copyImage";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  Bookmark,
  Download,
  ExternalLink,
  Eye,
  Heart,
} from "lucide-react";

import { changeHistory } from "../../lib/onlineHistory";
import { CMD, call, isAppError } from "../../lib/ipc";
import { downloadOnlineIllust, isOnlineIllustDownloaded } from "../../lib/onlineDownload";
import { matchesOnlineContentFilters } from "../../lib/onlineFilters";
import { resolveOnlineImage, useOnlineImage, useOnlineUgoira } from "../../lib/onlineImage";
import { openIllustPage } from "../../lib/pixivWeb";
import { isOnlineDownloadActive, useUi } from "../../stores/ui";
import type { OnlineDetail, OnlineIllust, OnlinePage } from "../../types/ipc";
import { AuthorRow, BadgeRow, DescBlock, SectionTitle, TagList } from "../viewer/info";
import { ViewerFrame } from "../viewer/ViewerFrame";
import { CoverImage } from "../common/CoverImage";
import { Button, IconButton, SegmentedControl } from "../ui";
import { useOnlineAuth, useOnlineContentFilters } from "./OnlineAuth";
import { OnlineComments } from "./OnlineComments";
import { OnlineRelated } from "./OnlineRelated";
import { OnlineUgoiraProgress } from "./OnlineUgoiraProgress";
import {
  currentGroup,
  groupHas,
  popTrail,
  pushTrail,
  relatedGroup,
  type RelatedScroll,
  type TrailEntry,
} from "./relatedTrail";

/** 相关推荐按作品缓存：返回上一层时直接复用同一批数据，不再请求 */
interface RelatedCacheEntry {
  items: OnlineIllust[] | null;
  failed: boolean;
}

interface OpenMeta {
  expanded: boolean;
  scroll: RelatedScroll;
}

function pageUrl(detail: OnlineDetail, page: number, original: boolean) {
  return (original && detail.original_urls[page]) || detail.image_urls[page] || null;
}

/** 短篇加载其余所有页，长篇优先沿阅读方向加载三页，再补反向一页。 */
function useAdjacentPages(detail: OnlineDetail | null, page: number, original: boolean, ready: boolean) {
  const previous = useRef<{ id: number; page: number; direction: number } | null>(null);
  const slots = useRef<Array<Promise<unknown> | null>>([null, null]);
  useEffect(() => {
    if (!detail || detail.is_ugoira || detail.page_count < 2) {
      previous.current = null;
      return;
    }
    const last = previous.current;
    const direction = last?.id === detail.illust_id
      ? Math.sign(page - last.page) || last.direction
      : page === detail.page_count - 1 ? -1 : 1;
    previous.current = { id: detail.illust_id, page, direction };
    if (!ready) return;

    const offsets = detail.page_count <= 5 ? [1, 2, 3, 4, -1, -2, -3, -4] : [1, 2, 3, -1];
    const queue = offsets.map((step) => page + step * direction)
      .filter((index) => index >= 0 && index < detail.page_count)
      .map((index) => pageUrl(detail, index, original))
      .filter((url): url is string => Boolean(url));

    // 跨翻页共用两个下载位置。已发出的请求可复用，取消时丢弃未启动的任务。
    let cancelled = false;
    const timer = window.setTimeout(() => {
      slots.current.forEach(async (pending, index) => {
        await pending;
        while (!cancelled) {
          const url = queue.shift();
          if (!url) return;
          const request = resolveOnlineImage(url).catch(() => undefined);
          slots.current[index] = request;
          await request;
        }
      });
    }, 180);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [detail, page, original, ready]);
}

// Only rewrite standard Pixiv medium URLs. Keep the page path and API URL for fallback.
function navigationThumbnail(url: string) {
  return url.replace(
    /^https:\/\/i\.pximg\.net\/c\/540x540_(?:70|10_webp)\/(?=img-master\/img\/\d{4}\/(?:\d{2}\/){5}\d+_p\d+_master1200\.jpg$)/,
    "https://i.pximg.net/c/360x360_70/",
  );
}

function OnlinePageThumbnail({ url, isR18 }: { url: string | undefined; isR18?: boolean }) {
  // 跳页时只加载停留在缩略图条内的小图。
  const [ready, setReady] = useState<string>();
  useEffect(() => {
    if (!url) return;
    const timer = window.setTimeout(() => setReady(url), 120);
    return () => window.clearTimeout(timer);
  }, [url]);
  const [failed, setFailed] = useState<string>();
  const source = ready === url ? url : undefined;
  const small = source && navigationThumbnail(source);
  const image = useOnlineImage(small && failed !== small ? small : source);
  useEffect(() => {
    if (image.error && small && small !== source) setFailed(small);
  }, [image.error, small, source]);
  return <CoverImage src={image.src} isR18={isR18} onError={image.handleImageError} />;
}

const DOWNLOAD_LABELS = {
  idle: "下载",
  checking: "检查中…",
  paused: "继续下载",
  waiting: "等待中…",
  running: "下载中…",
  encoding: "转换中…",
  importing: "入库中",
  downloaded: "已下载",
};

/**
 * 在线作品查看器：信息栏 + 大图，翻页、收藏、跳作者。
 *
 * 大图与每页地址走 `online_illust_detail`（列表接口只给首图），
 * 图片经后端缓存后用 asset 协议显示。
 */
export function OnlineViewer() {
  const item = useUi((state) => state.onlineViewer);
  const close = useUi((state) => state.closeOnlineViewer);
  const openAuthor = useUi((state) => state.openOnlineAuthor);
  const openOnlineViewer = useUi((state) => state.openOnlineViewer);
  const submitOnlineQuery = useUi((state) => state.submitOnlineQuery);
  // 打开查看器的那个分区里的列表：用来切「上一个 / 下一个作品」
  const list = useUi((state) =>
    state.onlineSourceKey ? (state.onlineLists[state.onlineSourceKey] ?? null) : null,
  );
  const pagination = useUi((state) =>
    state.onlineFeedPagination?.key === state.onlineSourceKey ? state.onlineFeedPagination.pagination : undefined,
  );
  const onlineBookmarks = useUi((state) => state.onlineBookmarks);
  const setOnlineBookmark = useUi((state) => state.setOnlineBookmark);
  const session = useUi((state) => state.onlineSession);
  const { detailQuality, accountId } = useOnlineAuth();
  const record = useUi((s) => s.mode === "online" && !s.pauseHistory && !s.onlineSessionChanging);
  const { contentFilters } = useOnlineContentFilters();

  const illustId = item?.illust_id ?? null;

  const [detailState, setDetailState] = useState<OnlineDetail | null>(null);
  const [detailRetry, setDetailRetry] = useState(0);
  const refreshDetail = useRef(false);
  const [page, setPage] = useState(0);
  const [bookmarked, setBookmarked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [panel, setPanel] = useState<"detail" | "comments">("detail");
  /** 相关推荐展开时占满侧栏内容区；换作品保持展开，关闭查看器后回到紧凑条 */
  const [relatedExpanded, setRelatedExpanded] = useState(false);
  /** 推荐组的历史：每层记住入组前的作品、组、展开状态和滚动位置 */
  const [trail, setTrail] = useState<TrailEntry[]>([]);
  /** 返回上一层时的一次性滚动位置 */
  const [restore, setRestore] = useState<RelatedScroll | null>(null);
  /** 相关推荐按作品缓存：返回上一层复用同一批数据，不重复请求 */
  const [relatedMap, setRelatedMap] = useState<Record<number, RelatedCacheEntry>>({});
  const relatedRef = useRef<Record<number, RelatedCacheEntry>>({});
  const inflightRef = useRef(new Set<number>());

  // 详情按作品 id 对齐：切作品后旧详情立即失效，迟到响应也进不了新作品的界面
  const detail = detailState?.illust_id === item?.illust_id ? detailState : null;

  const artworkType = detail && detail.artwork_type !== "unknown" ? detail.artwork_type : item?.artwork_type;
  const isBookmarked = item ? (onlineBookmarks[item.illust_id] ?? bookmarked) : false;

  // 上一 / 下一作品只在「当前所在的那组」里走：根层是源列表，
  // 点推荐进来后是入组时抓到的那批推荐，组内两端就停住，不跨回来源列表。
  const group = currentGroup(trail);
  const relatedGroupItems = group.kind === "related" ? group.items : null;
  const groupList = useMemo(
    () => relatedGroupItems?.filter((row) => matchesOnlineContentFilters(row, contentFilters)) ?? list,
    [relatedGroupItems, list, contentFilters],
  );
  const related = illustId === null ? undefined : relatedMap[illustId];
  const relatedItems = useMemo(
    () => related?.items?.filter((row) => matchesOnlineContentFilters(row, contentFilters)) ?? null,
    [related?.items, contentFilters],
  );
  const index =
    item && groupList ? groupList.findIndex((row) => row.illust_id === item.illust_id) : -1;

  /** 打开作品；scroll 非空表示这是「返回上一层」，到父作品后要落回原滚动位置 */
  const openItem = useCallback(
    (next: OnlineIllust, scroll: RelatedScroll | null = null) => {
      setPage(0);
      setRestore(scroll);
      openOnlineViewer(next);
    },
    [openOnlineViewer],
  );

  const goPrev = useCallback(() => {
    if (index > 0 && groupList) openItem(groupList[index - 1]);
  }, [index, groupList, openItem]);

  const goNext = useCallback(() => {
    if (groupList && index >= 0 && index < groupList.length - 1) openItem(groupList[index + 1]);
  }, [index, groupList, openItem]);

  // ── 相关推荐数据：按作品缓存，迟到响应只写自己那一轮 ────────────
  const applyRelated = useCallback((id: number, next: RelatedCacheEntry) => {
    relatedRef.current = { ...relatedRef.current, [id]: next };
    setRelatedMap(relatedRef.current);
  }, []);

  // 关闭查看器 / 换账号：历史、缓存与飞行中的请求一起作废。
  // in-flight 换成全新集合，旧请求只能动到自己捕获的那一份。
  const resetRelated = useCallback(() => {
    relatedRef.current = {};
    inflightRef.current = new Set<number>();
    setRelatedMap({});
    setTrail([]);
    setRestore(null);
  }, []);

  // 先清后发：初始化与换账号的重置必须排在当前作品的请求之前
  useEffect(() => {
    if (!item) resetRelated();
  }, [item, resetRelated]);

  useEffect(() => {
    resetRelated();
  }, [session, resetRelated]);

  const requestRelated = useCallback(
    (id: number, force = false) => {
      // 捕获本轮集合：reset 之后，旧请求既写不进缓存，也删不掉新请求的 id
      const inflight = inflightRef.current;
      if (inflight.has(id)) return;
      if (!force && relatedRef.current[id]) return;
      inflight.add(id);
      const at = useUi.getState().onlineSession;
      const isCurrentRound = () =>
        inflightRef.current === inflight && useUi.getState().onlineSession === at;
      applyRelated(id, { items: null, failed: false });
      call<OnlinePage>(CMD.onlineIllustRelated, { illustId: id, cursor: null })
        .then((value) => {
          if (!isCurrentRound()) return;
          applyRelated(id, { items: value.items, failed: false });
        })
        .catch(() => {
          if (!isCurrentRound()) return;
          applyRelated(id, { items: null, failed: true });
        })
        .finally(() => {
          // 只清自己这一轮；集合已被替换时，这次删除与新一轮无关
          inflight.delete(id);
        });
    },
    [applyRelated],
  );

  // 换作品只补这一件的数据；命中缓存（比如返回上一层）直接复用
  useEffect(() => {
    if (illustId === null) return;
    requestRelated(illustId);
  }, [illustId, requestRelated]);

  // 从别处直接换到另一件作品时，旧历史不属于当前组，丢掉以免返回错位
  useEffect(() => {
    if (illustId === null) return;
    setTrail((prev) => {
      const top = prev[prev.length - 1];
      if (top && !groupHas(top.childGroup, illustId)) return [];
      return prev;
    });
  }, [illustId]);

  // 点推荐：把「当时实际能看见的那组」压栈；层内上一 / 下一只在这组里走
  const openFromRelated = useCallback(
    (next: OnlineIllust, members: OnlineIllust[], meta: OpenMeta) => {
      if (!item || next.illust_id === item.illust_id) return;
      setTrail((prev) =>
        pushTrail(prev, {
          parent: item,
          childGroup: relatedGroup(members),
          expanded: meta.expanded,
          scroll: meta.scroll,
        }),
      );
      // 展开态连续浏览：进去后保持展开
      setRelatedExpanded(meta.expanded);
      openItem(next);
    },
    [item, openItem],
  );

  // 返回上一层：作品、父组、展开状态与推荐滚动位置一起恢复
  const goBack = useCallback(() => {
    const top = trail[trail.length - 1];
    if (!top) return;
    setTrail((prev) => popTrail(prev));
    setRelatedExpanded(top.expanded);
    openItem(top.parent, top.scroll);
  }, [trail, openItem]);

  // 提前定义：键盘 `f` 要用，不能等渲染到按钮那里才有
  const toggleBookmark = useCallback(async () => {
    if (!item || busy || session !== useUi.getState().onlineSession) return;
    const nextBookmarked = !isBookmarked;
    setBusy(true);
    try {
      await call(CMD.onlineSetBookmark, {
        illustId: item.illust_id,
        bookmarked: nextBookmarked,
      });
      if (session !== useUi.getState().onlineSession) return;
      setBookmarked(nextBookmarked);
      setOnlineBookmark(item.illust_id, nextBookmarked);
      // 收藏成功且开关打开时，顺带入库一份（下载内部自己去重）
      if (nextBookmarked && useUi.getState().autoDownloadOnBookmark) {
        downloadOnlineIllust(item);
      }
      setError(null);
    } catch (reason: unknown) {
      setError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  }, [item, busy, isBookmarked, session, setOnlineBookmark]);

  useEffect(() => {
    if (!item) return undefined;
    setPage(Math.min(item.history_page ?? 0, Math.max(item.page_count - 1, 0)));
    setBookmarked(item.is_bookmarked);
  }, [item]);

  useEffect(() => {
    if (!item) return;
    const refresh = refreshDetail.current;
    refreshDetail.current = false;
    setDetailState(null);
    setError(null);
    let cancelled = false;
    call<OnlineDetail>(CMD.onlineIllustDetail, { illustId: item.illust_id, refresh })
      .then((value) => {
        if (!cancelled) {
          setPage((current) => Math.min(current, Math.max(value.page_count - 1, 0)));
          setDetailState(value);
        }
      })
      .catch((reason: unknown) => {
        if (!cancelled) setError(isAppError(reason) ? reason.message : String(reason));
      });
    return () => {
      cancelled = true;
    };
  }, [item, detailRetry]);

  // 只记录实际打开的在线作品，不记录列表预加载和相关推荐请求。
  useEffect(() => {
    if (!item || !detail || !accountId || !record) return;
    void changeHistory(accountId, { kind: "visit", item: { ...item, page_count: detail.page_count,
      artwork_type: artworkType,
      is_r18: item.is_r18 || detail.is_r18, is_bookmarked: isBookmarked }, page });
  }, [item, detail, accountId, record, page, isBookmarked, artworkType]);

  // 换作品就回详情：评论面板属于「上一件作品」，不跟着带过去
  useEffect(() => {
    setPanel("detail");
  }, [item?.illust_id]);

  // 关闭查看器后再打开默认回到详情 + 紧凑相关条
  useEffect(() => {
    if (!item) setRelatedExpanded(false);
  }, [item]);

  // 列表接口偶尔缺 user 字段（尤其是网页 discovery），详情里作者信息更完整
  const authorId = detail?.author_id || item?.user_id || 0;
  const authorName = detail?.author_name || item?.user_name || "";
  const authorAvatar = detail?.author_avatar ?? item?.user_avatar ?? null;
  const pageCount = detail?.page_count ?? item?.page_count ?? 1;
  // 只允许同页回退，缺图时不能拿相邻页或封面代替。
  const currentUrl = detail
    ? pageUrl(detail, page, detailQuality === "original")
    : page === 0 ? item?.url_large || null : null;
  const isUgoira = detail?.is_ugoira ?? item?.is_ugoira ?? false;
  const missingPage = !isUgoira && !currentUrl && Boolean(detail || error);
  const retryPage = () => {
    refreshDetail.current = true;
    setDetailRetry((count) => count + 1);
  };
  const coverUrl = isUgoira ? item?.url_medium || item?.url_square || currentUrl : currentUrl;
  const currentImage = useOnlineImage(coverUrl);
  // 仅当前页按需加载原图，保留大图供加载期间显示及失败回退。
  const originalUrl = !isUgoira && detailQuality !== "original" && detail?.original_urls[page] !== currentUrl
    ? detail?.original_urls[page] : undefined;
  const pageKey = originalUrl ? `${illustId}-${page}` : undefined;
  const [requested, setRequested] = useState<string>();
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const [notice, setNotice] = useState<{ text: string }>();
  const exportBlocked = useUi(s => s.safeMode && (s.safeModePolicy === "all" || !!item?.is_r18 || !!detail?.is_r18));
  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(undefined), 2200);
    return () => window.clearTimeout(timer);
  }, [notice]);
  useEffect(() => {
    setRequested(undefined);
    setMenu(null);
  }, [pageKey, illustId, page]);
  const viewingOriginal = !!pageKey && requested === pageKey;
  const original = useOnlineImage(viewingOriginal ? originalUrl : null);
  // 缓存路径可用时，浏览器可能还在解码。保留大图直到原图可绘制。
  const [decoded, setDecoded] = useState<string | null>(null);
  useEffect(() => {
    setDecoded(null);
    const source = original.src;
    if (!source) return;
    let active = true;
    const image = new Image();
    image.src = source;
    void image.decode().then(
      () => { if (active) setDecoded(source); },
      () => { if (active) original.handleImageError(); },
    );
    return () => {
      active = false;
      image.removeAttribute("src");
    };
  }, [original.src, original.handleImageError]);
  const originalSrc = decoded === original.src ? decoded : null;
  const animation = useOnlineUgoira(isUgoira ? illustId : null);
  // 头像同样要走后端缓存：WebView 直接请求 i.pximg.net 会被 Referer 校验拒绝
  const authorAvatarImage = useOnlineImage(authorAvatar);

  const online = useUi((state) => state.mode === "online");
  useAdjacentPages(detail, page, detailQuality === "original", online && Boolean(currentImage.src));

  const downloadTask = useUi((state) =>
    state.onlineDownloads.find((task) => task.illust_id === illustId),
  );
  const downloadLibraryKey = useUi((state) => `${state.libraryEpoch}:${state.artworkImportEpoch}:${state.statsEpoch}`);
  const downloadStatusKey = `${illustId}:${downloadLibraryKey}`;
  const [localDownload, setLocalDownload] = useState<{ key: string; downloaded: boolean }>();
  useEffect(() => {
    if (illustId === null) return;
    let disposed = false;
    void isOnlineIllustDownloaded(illustId).then(
      (downloaded) => {
        if (!disposed) setLocalDownload({ key: downloadStatusKey, downloaded });
      },
      () => {
        if (!disposed) setLocalDownload({ key: downloadStatusKey, downloaded: false });
      },
    );
    return () => { disposed = true; };
  }, [illustId, downloadStatusKey]);
  const checkingDownload = localDownload?.key !== downloadStatusKey;
  const downloaded = !checkingDownload && localDownload.downloaded;
  const status = downloadTask?.status;
  const downloadState = status === "paused" || status === "waiting" || status === "encoding" || status === "importing" || status === "running"
    ? status
    : checkingDownload ? "checking" : downloaded ? "downloaded" : "idle";

  if (!item) return null;

  const title = detail?.title ?? item.title;
  const isR18 = item.is_r18 || detail?.is_r18;
  const tags =
    detail?.tags ?? item.tags.map((name) => ({ name, translated_name: null as string | null }));
  const src = animation.src ?? originalSrc ?? currentImage.src;
  const displayedUrl = originalSrc ? originalUrl : currentUrl;
  const downloadDisabled = !!downloadTask?.control || checkingDownload || downloaded || isOnlineDownloadActive(status);
  const imageActions: MenuItem[] = [];
  if (pageKey) {
    imageActions.push(
      originalSrc ? { label: "回到大图", onSelect: () => setRequested(undefined) }
        : original.error ? { label: "重试加载原图", onSelect: original.retry }
        : viewingOriginal ? { label: "取消加载原图", onSelect: () => setRequested(undefined) }
        : { label: "查看原图", onSelect: () => setRequested(pageKey) },
    );
  }
  const report = async (action: () => Promise<unknown>, success: string, failure: string) => {
    try {
      if (await action() !== false) setNotice({ text: success });
    } catch {
      setNotice({ text: failure });
    }
  };
  if (!isUgoira && src && displayedUrl) {
    imageActions.push(
      { label: "复制图片", separatorBefore: !!pageKey, disabled: exportBlocked,
        onSelect: () => void report(() => copyImage(src), "已复制图片", "复制图片失败，请检查剪贴板权限") },
      { label: "图片另存为…", disabled: exportBlocked,
        onSelect: () => void report(() => call<boolean>(CMD.onlineSaveImage, {
          url: displayedUrl, illustId: item.illust_id, page,
          original: displayedUrl === detail?.original_urls[page],
        }), "已保存图片", "保存失败，请检查缓存和目标目录") },
    );
  }
  imageActions.push(
    { label: isBookmarked ? "取消收藏" : "收藏", shortcut: "F", separatorBefore: imageActions.length > 0,
      disabled: busy, onSelect: () => void toggleBookmark() },
    { label: downloadState === "idle" ? "下载到本地库" : DOWNLOAD_LABELS[downloadState],
      disabled: downloadDisabled, onSelect: () => downloadOnlineIllust(item) },
    { label: "复制作品链接", separatorBefore: true,
      onSelect: () => void report(() => navigator.clipboard.writeText(
        `https://www.pixiv.net/artworks/${item.illust_id}`), "已复制作品链接", "复制作品链接失败") },
    { label: "在浏览器打开", onSelect: () => openIllustPage(item.illust_id) },
  );
  const animationLoading = isUgoira && !animation.src && !animation.error;
  const mediaStatus = viewingOriginal ? (
    original.error ? (
      <Button onClick={original.retry} title={original.message ?? undefined}>原图加载失败，重试</Button>
    ) : originalSrc ? null : <span role="status">正在加载原图…</span>
  ) : isUgoira && currentImage.src && animation.error && (
    <Button onClick={animation.retry} title={animation.message ?? undefined}>
      动图加载失败，重试
    </Button>
  );

  return (
    <ViewerFrame
      online
      title={title}
      artworkKey={item.illust_id}
      index={index}
      count={index >= 0 ? (groupList?.length ?? 0) : 0}
      page={page}
      pageCount={pageCount}
      image={{
        src,
        zoomKey: pageKey,
        isR18,
        loading: !src && (isUgoira ? animationLoading : !missingPage && !currentImage.error),
        loadingIndicator: animationLoading ? <OnlineUgoiraProgress key={item.illust_id} illustId={item.illust_id} /> : undefined,
        onError: animation.src ? animation.handleImageError : originalSrc ? original.handleImageError : currentImage.handleImageError,
        error: isUgoira ? !src && animation.error : missingPage || currentImage.error,
        onRetry: isUgoira ? animation.retry : missingPage ? retryPage : currentImage.retry,
      }}
      mediaStatus={<>{notice && <span role="status" className="text-label">{notice.text}</span>}{mediaStatus}</>}
      onContextMenu={(event) => {
        if (!(event.target instanceof HTMLImageElement) ||
            !event.target.classList.contains("viewer-primary-image")) return;
        event.preventDefault();
        setMenu({ x: event.clientX, y: event.clientY });
      }}
      thumbnail={(index) => {
        const pageUrl = detail?.thumbnail_urls?.[index];
        // A list item may carry a large/original fallback in url_medium.
        const cover = index === 0 && item.url_medium !== item.url_original && item.url_medium !== item.url_large
          ? item.url_medium : undefined;
        const url = (pageUrl?.endsWith("_square1200.jpg") && cover) || pageUrl || cover
          || (index === 0 ? item.url_square : undefined);
        return <OnlinePageThumbnail url={online ? url : undefined} isR18={isR18} />;
      }}
      error={error ?? (missingPage ? `第 ${page + 1} 页缺少图片地址，请重试。` : undefined)}
      pagination={group.kind === "source" ? pagination : undefined}
      onClose={close}
      onPage={setPage}
      onPrev={goPrev}
      onNext={goNext}
      onFavorite={() => void toggleBookmark()}
      info={(<>
        <div className="viewer-inspector-tabs">
          <SegmentedControl ariaLabel="检视内容" value={panel === "comments" ? "comments" : relatedExpanded ? "related" : "detail"}
            options={[{ value: "detail", label: "信息" }, { value: "comments", label: "评论" }, { value: "related", label: "相关作品" }]}
            onChange={(value) => {
              setPanel(value === "comments" ? "comments" : "detail");
              if (value !== "comments") setRelatedExpanded(value === "related");
            }} />
        </div>
        {panel === "comments" && (
          <OnlineComments
            key={`comments-${item.illust_id}`}
            illustId={item.illust_id}
          />
        )}
        <div
          className={
            panel === "comments" || relatedExpanded
              ? "hidden"
              : "viewer-inspector-body"
          }
        >
          <div className="flex items-start justify-between gap-3">
            <h2 className="viewer-inspector-title truncate-1" title={title} style={{ color: "var(--viewer-text)" }}>
              {title}
            </h2>
            {trail.length > 0 && (
              <IconButton className="shrink-0" label="返回上一层" onClick={goBack}>
                <ArrowLeft size={16} />
              </IconButton>
            )}
          </div>

          {/* 作者行（有头像） */}
          <AuthorRow
            name={authorName}
            avatar={authorAvatarImage.src}
            onClick={() => openAuthor(authorId, authorName)}
          />

          {/* 徽章 */}
          <div className="mt-2">
            <BadgeRow
              r18={isR18}
              ai={item.ai_type === 2}
              gif={isUgoira}
              manga={artworkType === "manga"}
              pages={pageCount}
            />
          </div>

          {/* 数据条：图标 + 千分位数字，一行放下，不再占一整块 */}
          <div
            className="mt-2 flex items-center gap-4 text-label"
            style={{ color: "var(--viewer-text-2)" }}
          >
            <span className="inline-flex items-center gap-1">
              <Heart size={14} />
              {item.total_bookmarks.toLocaleString("en-US")}
            </span>
            <span className="inline-flex items-center gap-1">
              <Eye size={14} />
              {item.total_view.toLocaleString("en-US")}
            </span>
          </div>

          {/* 标签：可点搜索 */}
          {tags.length > 0 && (
            <section className="mt-3" aria-label="标签">
              <TagList
                tags={tags.map((tag) => ({
                  key: tag.name,
                  label: tag.translated_name ?? tag.name,
                  title: `搜索 #${tag.name}`,
                }))}
                onTag={(label) => {
                  // 列表显示翻译名，搜索仍用原始标签名（Pixiv 按原名匹配）
                  const name =
                    tags.find((tag) => (tag.translated_name ?? tag.name) === label)?.name ?? label;
                  close();
                  submitOnlineQuery({ conditions: [{ kind: "tag", name }], keyword: "" });
                }}
              />
            </section>
          )}

          {/* 描述 */}
          {detail?.description && (
            <section className="mt-4 border-t pt-4" style={{ borderColor: "var(--viewer-line)" }}>
              <SectionTitle>描述</SectionTitle>
              <DescBlock html={detail.description} color="var(--viewer-text-2)" />
            </section>
          )}

          <dl className="viewer-metadata tabular-nums">
            <div><dt>页数</dt><dd>{pageCount} 页</dd></div>
            <div><dt>尺寸</dt><dd>{(detail?.width ?? item.width) && (detail?.height ?? item.height)
              ? `${(detail?.width ?? item.width).toLocaleString()} × ${(detail?.height ?? item.height).toLocaleString()}` : "—"}</dd></div>
            <div><dt>发布于</dt><dd>{(detail?.create_date ?? item.create_date)?.slice(0, 10) ?? "—"}</dd></div>
            <div><dt>Pixiv ID</dt><dd>{item.illust_id}</dd></div>
          </dl>

        </div>

        {/* 相关推荐：收起时贴在内容区下方，展开时占满内容区；评论面板打开时隐藏但保留数据 */}
        <OnlineRelated
          key={item.illust_id}
          illustId={item.illust_id}
          title={title}
          expanded={relatedExpanded}
          visible={panel === "detail"}
          items={relatedItems}
          failed={related?.failed ?? false}
          restore={restore}
          canGoBack={trail.length > 0}
          onToggle={() => setRelatedExpanded((value) => !value)}
          onBack={goBack}
          onRetry={() => requestRelated(item.illust_id, true)}
          onRestored={() => setRestore(null)}
          onOpen={openFromRelated}
        />

        <div className="viewer-inspector-footer">
          <Button variant="primary" icon={<Download size={16} />} disabled={downloadDisabled}
            onClick={() => downloadOnlineIllust(item)}>
            {/* 各状态叠在同一格，由最宽的文案撑开按钮。 */}
            <span className="inline-grid place-items-center whitespace-nowrap">
              {Object.entries(DOWNLOAD_LABELS).map(([state, label]) => (
                <span key={state} className="col-start-1 row-start-1"
                  aria-hidden={state !== downloadState}
                  style={{ visibility: state === downloadState ? "visible" : "hidden" }}>
                  {label}
                </span>
              ))}
            </span>
          </Button>
          <IconButton label={isBookmarked ? "取消收藏（F）" : "收藏（F）"} active={isBookmarked} disabled={busy}
            onClick={() => void toggleBookmark()}>
            <Bookmark size={16} fill={isBookmarked ? "currentColor" : "none"} />
          </IconButton>
          <IconButton label="在浏览器打开" onClick={() => openIllustPage(item.illust_id)}>
            <ExternalLink size={16} />
          </IconButton>
          {!downloaded && downloadTask?.status === "failed" && (
            <span role="status" className="min-w-0 truncate-1 text-label text-danger-text" title={downloadTask.message}>下载失败</span>
          )}
        </div>
      </>)}
    >
      {menu && <ContextMenu {...menu} onClose={() => setMenu(null)} items={imageActions} />}
    </ViewerFrame>
  );
}
