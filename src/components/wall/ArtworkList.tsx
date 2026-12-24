import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Images, Loader2, ScanLine, Search } from "lucide-react";

import { CMD, call, isAppError } from "../../lib/ipc";
import { taskIpc } from "../../lib/ipcTyped";
import { ARTWORK_FILTER_DEFAULTS, useUi } from "../../stores/ui";
import type { AppError, ArtworkCard, ListQuery, Page } from "../../types/ipc";
import { BatchBar } from "../batch/BatchBar";
import { ContextMenu } from "../common/ContextMenu";
import { EmptyState } from "../common/EmptyState";
import { PageBackButton } from "../layout/PageBackButton";
import { useScrollToTop } from "../layout/ViewStack";
import { DeleteArtworkDialog } from "../dialog/DeleteArtworkDialog";
import { Dialog } from "../dialog/Dialog";
import { hasKeyboardLayer, isEditingText } from "../dialog/useKeyboardLayer";
import { Topbar } from "../topbar/Topbar";
import { Button } from "../ui";
import { FavoritePicker } from "../viewer/FavoritePicker";
import { Viewer } from "../viewer/Viewer";
import { SkeletonGrid } from "./SkeletonGrid";
import { WallGrid } from "./WallGrid";

const PAGE_SIZE = 60;
const REFRESH_BATCH_PAGES = Math.floor(1800 / PAGE_SIZE);
const SEARCH_DEBOUNCE_MS = 300;
const IMPORT_IDLE_MS = 250;
const IMPORT_MAX_WAIT_MS = 1500;

interface ArtworkListProps {
  /** 固定筛选：作者页带 author_id、标签页带 tag、收藏夹带 favorite_id */
  extraQuery?: Partial<ListQuery>;
  /** 子视图的标题与返回入口 */
  heading?: string;
  onBack?: () => void;
  /** 列表变化后通知外层（例如删空了要回列表） */
  onChanged?: () => void;
  /** 所在页面是否在前台：隐藏时暂停加载，回到前台只补一次 */
  active?: boolean;
  /** 侧栏重复点击当前项的计数：变化时重取当前查询首屏（保留筛选与随机种子） */
  refreshSignal?: number;
  /** 作品入库后，在前台复查已加载的页。 */
  refreshOnImport?: boolean;
}

interface ListRequest {
  key: string;
  page: number;
  retry: number;
  replace?: boolean;
}

/**
 * 作品列表本体，所有作品视图共用。
 *
 * 无限滚动：每批 60 条，底部哨兵进入视口就取下一批并追加。
 * 筛选条件变化会清空累积结果、退回第 1 批——否则新旧条件的结果会混在一起。
 *
 * 列表只在首次访问时挂载（`ViewStack` 不卸载已访问页面），切页回来保持
 * 已加载数据与分页。重复点当前侧栏项会刷新首屏，在线入库会在相关列表回到前台时复查已加载的页。
 * 已发出的请求可以在页面隐藏时完成。
 */
export function ArtworkList({
  extraQuery,
  heading,
  onBack,
  onChanged,
  active = true,
  refreshSignal,
  refreshOnImport = false,
}: ArtworkListProps) {
  const q = useUi((state) => state.q);
  const sort = useUi((state) => state.sort);
  const order = useUi((state) => state.order);
  // 随机种子由 store 持有：同一轮翻页顺序稳定，点「随机」时换新种子
  const randomSeed = useUi((state) => state.randomSeed);
  const r18 = useUi((state) => state.r18);
  const ai = useUi((state) => state.ai);
  const gif = useUi((state) => state.gif);
  const deletedOnly = useUi((state) => state.deletedOnly);
  const layout = useUi((state) => state.layout);
  const setQ = useUi((state) => state.setQ);
  const setArtworkFilters = useUi((state) => state.setArtworkFilters);
  const setScanOpen = useUi((state) => state.setScanOpen);
  const cycleTheme = useUi((state) => state.cycleTheme);
  const setSettingsOpen = useUi((state) => state.setSettingsOpen);
  const bumpData = useUi((state) => state.bumpData);
  const libraryEpoch = useUi((state) => state.libraryEpoch);
  const importEpoch = useUi((state) => refreshOnImport ? state.artworkImportEpoch : 0);

  const [debouncedQ, setDebouncedQ] = useState(q);
  const [items, setItems] = useState<ArtworkCard[]>([]);
  const [loadedPage, setLoadedPage] = useState(0);
  const [request, setRequest] = useState<ListRequest | null>(null);
  const [total, setTotal] = useState(0);
  const [totalPages, setTotalPages] = useState(1);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<AppError | null>(null);
  const [refreshKey, setRefreshKey] = useState(0);

  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [viewer, setViewer] = useState<{ ids: number[]; index: number } | null>(null);
  const [batchFavoriteOpen, setBatchFavoriteOpen] = useState(false);
  const [favoriteIds, setFavoriteIds] = useState<number[]>([]);
  const [deleteIds, setDeleteIds] = useState<number[] | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; card: ArtworkCard } | null>(null);
  const [blankMenu, setBlankMenu] = useState<{ x: number; y: number } | null>(null);
  const [syncNotice, setSyncNotice] = useState<string | null>(null);

  const sentinelRef = useRef<HTMLDivElement>(null);
  // 防止同一批被重复请求（快速滚动时哨兵会连续触发）
  const inFlight = useRef(false);
  // 已发起过首屏的查询键：回到同一页不重拉；隐藏期间的改动等回到前台再补
  const loadedKey = useRef<string | null>(null);
  const handledImport = useRef(importEpoch);
  const pendingSince = useRef<number | null>(null);
  // 侧栏重复点击的刷新信号
  const lastRefresh = useRef(refreshSignal ?? 0);
  // 后台按需补齐缩略图后的自动轻刷计数（每批最多自动复查 3 次，避免坏图死循环）
  const coverRetryCount = useRef(0);
  const scrollToTop = useScrollToTop();

  const queryKey = JSON.stringify({
    page_size: PAGE_SIZE,
    q: debouncedQ.trim() || undefined,
    sort,
    order,
    r18,
    ai,
    gif,
    deleted_only: deletedOnly,
    seed: sort === "random" ? randomSeed : undefined,
    ...extraQuery,
  } satisfies ListQuery);
  const listKey = JSON.stringify([queryKey, refreshKey, libraryEpoch]);

  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQ(q), SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [q]);

  // 查询或整库版本变化 / 回到前台：同一查询只清空重取一次；隐藏时不发请求
  useEffect(() => {
    if (!active) return;
    if (loadedKey.current !== listKey) {
      loadedKey.current = listKey;
      coverRetryCount.current = 0;
      setLoadedPage(0);
      handledImport.current = importEpoch;
      pendingSince.current = null;
      setRequest({ key: listKey, page: 1, retry: 0 });
      setItems([]);
      setSelected(new Set());
      setTotal(0);
      setTotalPages(1);
    }
  }, [active, importEpoch, listKey]);

  // 合并短时间内的入库通知。持续入库时定期刷新，且不抢占翻页或正在执行的复查。
  useEffect(() => {
    if (!active || viewer || handledImport.current === importEpoch) return;
    const now = performance.now();
    pendingSince.current ??= now;
    if (loading || loadingMore || error) return;

    const remaining = IMPORT_MAX_WAIT_MS - (now - pendingSince.current);
    const timer = setTimeout(() => {
      if (inFlight.current) return;
      handledImport.current = importEpoch;
      pendingSince.current = null;
      setRequest({ key: listKey, page: Math.max(1, loadedPage), retry: 0, replace: true });
    }, Math.max(0, Math.min(IMPORT_IDLE_MS, remaining)));
    return () => clearTimeout(timer);
  }, [active, viewer, importEpoch, listKey, loadedPage, loading, loadingMore, error]);

  // 只在请求对应的查询仍是当前查询时发请求。
  // 注意不要依赖 active：切页离开时已经发出的请求继续结算，切回来也不会重发；
  // 查询真的变化（listKey 改变）时 cleanup 会把它作废。
  useEffect(() => {
    if (!request || request.key !== listKey) return;
    const { page: fetchPage, replace } = request;

    let cancelled = false;
    const query: ListQuery = JSON.parse(queryKey);
    const command = query.q ? CMD.searchArtworks : CMD.listArtworks;

    inFlight.current = true;
    setError(null);
    setLoading(fetchPage === 1 && !replace);
    setLoadingMore(fetchPage > 1 || Boolean(replace));

    const fetchPages = async () => {
      const incoming: ArtworkCard[] = [];
      let next = replace ? 1 : fetchPage;
      let result: Page<ArtworkCard>;
      do {
        const args = { query: { ...query, page: next } };
        result = replace
          ? await call<Page<ArtworkCard>>(CMD.refreshArtworks, {
              ...args, pageCount: Math.min(REFRESH_BATCH_PAGES, fetchPage - next + 1),
            })
          : await call<Page<ArtworkCard>>(command, args);
        incoming.push(...result.items);
        next = result.page + 1;
      } while (replace && !cancelled && next <= Math.min(fetchPage, result.total_pages));
      if (cancelled) return;
      if (!replace) coverRetryCount.current = 0;
      setLoadedPage(result.page);
      setItems((previous) => {
        const merged = new Map((replace || fetchPage === 1 ? [] : previous).map((card) => [card.id, card]));
        for (const card of incoming) if (!merged.has(card.id)) merged.set(card.id, card);
        return [...merged.values()];
      });
      setTotal(result.total);
      setTotalPages(result.total_pages);
    };

    void fetchPages()
      .catch((reason: unknown) => {
        if (cancelled) return;
        if (fetchPage === 1 && !replace && isAppError(reason) && reason.code === "NOT_FOUND") {
          setLoadedPage(1);
          setTotalPages(0);
          return;
        }
        setError(isAppError(reason) ? reason : { code: "INTERNAL", message: String(reason) });
        // 失败后不自动重试：等用户点「重试」或重新点侧栏项
      })
      .finally(() => {
        if (cancelled) return;
        inFlight.current = false;
        setLoading(false);
        setLoadingMore(false);
      });

    return () => {
      cancelled = true;
      inFlight.current = false;
    };
  }, [request, listKey, queryKey]);

  // 画廊当前已加载卡片中若有缺失缩略图，后端已在 LAZY_COVER_POOL 异步生成；
  // 延迟 1.5s 原地轻刷（不丢滚动位置），自动把刚生成好的 400px 缩略图填上。
  useEffect(() => {
    if (!active || viewer || loading || loadingMore || error) return;
    if (coverRetryCount.current >= 3) return;
    if (!items.some((card) => !card.cover_path)) return;

    const timer = window.setTimeout(() => {
      if (inFlight.current) return;
      coverRetryCount.current += 1;
      setRequest({
        key: listKey,
        page: Math.max(1, loadedPage),
        retry: coverRetryCount.current,
        replace: true,
      });
    }, 1500);
    return () => window.clearTimeout(timer);
  }, [active, viewer, loading, loadingMore, error, items, listKey, loadedPage]);

  // 侧栏重复点击当前项：回到第一页重取（筛选、排序、随机种子都不动）
  useEffect(() => {
    if (refreshSignal === undefined || refreshSignal === lastRefresh.current) return;
    lastRefresh.current = refreshSignal;
    if (!active) return;
    scrollToTop();
    setRefreshKey((key) => key + 1);
  }, [active, refreshSignal, scrollToTop]);

  const loadMore = useCallback(() => {
    if (!active || inFlight.current || loading || error || loadedPage >= totalPages) return;
    inFlight.current = true;
    setRequest({ key: listKey, page: loadedPage + 1, retry: 0 });
  }, [active, listKey, loadedPage, loading, error, totalPages]);

  const retryPage = () => {
    if (!active || inFlight.current || !request || request.key !== listKey) return;
    inFlight.current = true;
    setRequest({ ...request, retry: request.retry + 1 });
  };

  // 追加一页只更新回调。重新 observe 会把仍在预取区的哨兵当成一次新进入。
  const latestLoadMore = useRef(loadMore);
  useLayoutEffect(() => {
    latestLoadMore.current = loadMore;
  }, [loadMore]);

  const observeMore = active && items.length > 0 && !error && loadedPage < totalPages;
  useEffect(() => {
    const sentinel = sentinelRef.current;
    const root = sentinel?.closest<HTMLElement>(".view-scroll");
    if (!observeMore || !sentinel || !root) return;

    const observer = new IntersectionObserver(
      (entries) => {
        if (entries[entries.length - 1]?.isIntersecting) latestLoadMore.current();
      },
      { root, rootMargin: "0px 0px 800px 0px" },
    );

    observer.observe(sentinel);
    return () => observer.disconnect();
  }, [observeMore, listKey]);

  const selectAll = useCallback(() => setSelected(new Set(items.map((card) => card.id))), [items]);

  useEffect(() => {
    if (!active) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || hasKeyboardLayer() || isEditingText(event.target)) return;
      if (document.querySelector(":popover-open")) return;
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a") {
        event.preventDefault();
        selectAll();
      } else if (event.key === "Escape" && selected.size > 0) {
        event.preventDefault();
        setSelected(new Set());
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [active, selectAll, selected.size]);

  const keyword = debouncedQ.trim();
  const hasFilters = r18 !== "all" || ai !== "all" || gif !== "all" || deletedOnly;
  const localFiles = extraQuery?.scope === "local";

  const toggleSelect = (card: ArtworkCard) => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(card.id)) next.delete(card.id);
      else next.add(card.id);
      return next;
    });
  };

  const openViewer = (card: ArtworkCard) => {
    const index = items.findIndex((item) => item.id === card.id);
    setViewer({ ids: items.map((item) => item.id), index: index < 0 ? 0 : index });
  };

  const refresh = useCallback(() => {
    setRefreshKey((key) => key + 1);
    bumpData();
    onChanged?.();
  }, [onChanged, bumpData]);

  // 重新生成缩略图（覆盖已有文件）
  const regenerateThumbnailsFor = async (ids: number[]) => {
    if (ids.length === 0) return;
    try {
      await taskIpc.regenerateThumbnails(ids);
      setSelected(new Set());
      refresh();
    } catch (reason: unknown) {
      setSyncNotice(isAppError(reason) ? reason.message : String(reason));
    }
  };

  // 强制重新同步这些作品的元数据；服务器返回已删除时只打标记、保留元数据
  const syncMetadataFor = async (ids: number[]) => {
    if (ids.length === 0) return;
    // 进度与取消由后端任务实例统一推送，这里只负责结果提示与刷新
    try {
      const report = await taskIpc.syncArtworks(ids);
      setSyncNotice(`成功 ${report.synced} · 已删除 ${report.deleted} · 失败 ${report.failed}`);
      setSelected(new Set());
      refresh();
    } catch (reason: unknown) {
      setSyncNotice(isAppError(reason) ? reason.message : String(reason));
    }
  };

  // 累加后把新的作品 id 补进查看器的导航列表，保持当前 index 不动
  useEffect(() => {
    if (!viewer) return;
    const ids = items.map((item) => item.id);
    setViewer((current) => {
      if (!current) return current;
      if (current.ids.length === ids.length) return current;
      return { ...current, ids };
    });
  }, [items]);

  const hasMore = loadedPage < totalPages;

  return (
    <div className="flex min-h-full flex-col">
      <Topbar
        title={heading ?? (localFiles ? "本地作品" : "画廊")}
        count={loadedPage > 0 ? `${total} ${localFiles ? "个文件" : "件作品"}` : undefined}
        back={onBack && <PageBackButton onBack={onBack} />}
        localFiles={localFiles}
        batch={selected.size > 0 && (
          <BatchBar
            count={selected.size}
            onSelectAll={selectAll}
            onClear={() => setSelected(new Set())}
            onFavorite={() => {
              setFavoriteIds([...selected]);
              setBatchFavoriteOpen(true);
            }}
            onDelete={() => setDeleteIds([...selected])}
            onRegenerateThumbnails={() => regenerateThumbnailsFor([...selected])}
            onSyncMetadata={() => syncMetadataFor([...selected])}
          />
        )}
      />
      <div
        className="page-content artwork-list-content flex flex-1 flex-col"
        data-selecting={selected.size > 0 || undefined}
        onContextMenu={(event) => {
          const target = event.target as HTMLElement | null;
          if (target?.closest(".wall-card, .wall-tile")) return;
          event.preventDefault();
          setBlankMenu({ x: event.clientX, y: event.clientY });
        }}
      >
        {loading && items.length === 0 ? (
          <SkeletonGrid />
        ) : items.length === 0 && error ? (
          <EmptyState title="加载失败" hint={error.message}>
            <Button onClick={retryPage}>重试</Button>
          </EmptyState>
        ) : items.length === 0 ? (
          keyword || hasFilters ? (
            <EmptyState icon={Search} title={keyword ? `找不到「${keyword}」相关作品` : "没有符合条件的作品"}
              hint="换个关键词，或调整筛选条件。">
              <div className="flex gap-2">
                {keyword && <Button onClick={() => setQ("")}>清除搜索</Button>}
                {hasFilters && <Button onClick={() => setArtworkFilters(ARTWORK_FILTER_DEFAULTS)}>清除筛选</Button>}
              </div>
            </EmptyState>
          ) : (
            <EmptyState icon={Images} title="还没有作品" hint="扫描本地图片目录，或导入旧项目数据。">
              <div className="flex gap-2">
                <Button variant="primary" icon={<ScanLine size={16} />} onClick={() => setScanOpen(true)}>扫描图片</Button>
                <Button onClick={() => setSettingsOpen(true, "storage")}>导入旧项目</Button>
              </div>
            </EmptyState>
          )
        ) : (
          <>
            <WallGrid
              items={items}
              layout={layout}
              selected={selected}
              onOpen={openViewer}
              onToggle={toggleSelect}
              onFavorite={(card) => {
                setFavoriteIds([card.id]);
                setBatchFavoriteOpen(true);
              }}
              onDelete={(card) => setDeleteIds([card.id])}
              onContextMenu={(card, event) => {
                event.preventDefault();
                setMenu({ x: event.clientX, y: event.clientY, card });
              }}
            />

            {/* 哨兵：进入视口就取下一批 */}
            <div ref={sentinelRef} className="h-px w-full" aria-hidden="true" />

            <div className="flex min-h-14 flex-wrap items-center justify-center gap-2 text-micro text-text-2">
              {error ? (
                <>
                  <span role="status" className="text-danger">加载更多失败：{error.message}</span>
                  <Button onClick={retryPage}>重试</Button>
                </>
              ) : loadingMore ? (
                <>
                  <Loader2 size={13} className="animate-spin" />
                  加载中…
                </>
              ) : hasMore ? (
                /* 哨兵还没触发时的兜底入口，键盘与读屏用户也能继续 */
                <button type="button" className="quiet-link" onClick={loadMore}>
                  加载更多
                </button>
              ) : (
                <span className="text-text-3">已全部加载 · 共 {total} 件</span>
              )}
            </div>
          </>
        )}

      </div>

      {viewer && (
        <Viewer
          artworkIds={viewer.ids}
          initialIndex={viewer.index}
          hasMore={hasMore}
          onLoadMore={loadMore}
          loadingMore={loadingMore}
          loadMoreError={loadedPage > 0 ? error?.message : undefined}
          onRetryLoadMore={retryPage}
          onClose={() => setViewer(null)}
          onChanged={refresh}
        />
      )}

      {batchFavoriteOpen && (
        <FavoritePicker
          artworkIds={favoriteIds}
          onClose={() => setBatchFavoriteOpen(false)}
          onSaved={() => {
            setBatchFavoriteOpen(false);
            refresh();
          }}
        />
      )}

      {blankMenu && (
        <ContextMenu
          x={blankMenu.x}
          y={blankMenu.y}
          onClose={() => setBlankMenu(null)}
          items={[
            { label: "切换主题", onSelect: cycleTheme },
            { label: "打开设置", onSelect: () => setSettingsOpen(true) },
          ]}
        />
      )}

      {menu && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          onClose={() => setMenu(null)}
          items={[
            { label: "查看", onSelect: () => openViewer(menu.card) },
            {
              label: "在文件夹中定位",
              disabled: !menu.card.source_path,
              onSelect: () => {
                const path = menu.card.source_path;
                if (!path) return;
                call(CMD.openInFolder, { path }).catch(() => undefined);
              },
            },
            {
              label: "收藏",
              onSelect: () => {
                setFavoriteIds([menu.card.id]);
                setBatchFavoriteOpen(true);
              },
            },
            {
              label: "复制 Pixiv ID",
              disabled: menu.card.pixiv_id < 0,
              onSelect: () => {
                navigator.clipboard?.writeText(String(menu.card.pixiv_id)).catch(() => undefined);
              },
            },
            {
              label: "重新生成缩略图",
              onSelect: () => regenerateThumbnailsFor([menu.card.id]),
            },
            {
              label: "重新同步元数据",
              disabled: menu.card.pixiv_id < 0,
              onSelect: () => syncMetadataFor([menu.card.id]),
            },
            {
              label: "删除",
              danger: true,
              separatorBefore: true,
              onSelect: () => setDeleteIds([menu.card.id]),
            },
          ]}
        />
      )}

      {deleteIds && (
        <DeleteArtworkDialog
          artworkIds={deleteIds}
          onCancel={() => setDeleteIds(null)}
          onDone={() => {
            setDeleteIds(null);
            setSelected(new Set());
            refresh();
          }}
        />
      )}

      <Dialog
        open={syncNotice !== null}
        title="重新同步元数据"
        confirmLabel="知道了"
        onCancel={() => setSyncNotice(null)}
        onConfirm={() => setSyncNotice(null)}
      >
        <p className="text-micro text-text-2">{syncNotice}</p>
      </Dialog>
    </div>
  );
}
