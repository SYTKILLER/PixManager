import { useCallback, useRef, useState } from "react";
import { Bookmark, CheckSquare, Download, Loader2, X } from "lucide-react";

import { BatchConfirmDialog, type BatchConfirmCandidate } from "../../components/batch/BatchConfirmDialog";
import { OnlineFeed } from "../../components/online/OnlineFeed";
import { useOnlineAuth } from "../../components/online/OnlineAuth";
import { ONLINE_LABELS } from "../../components/online/nav";
import { Button, TriButton } from "../../components/ui";
import { CMD, call, isAppError } from "../../lib/ipc";
import { useUi } from "../../stores/ui";
import type {
  ArtworkIntegrityReport,
  BatchItemInput,
  ConfirmBatchReport,
  OnlineIllust,
  OnlinePage,
} from "../../types/ipc";
import { OnlineEmpty } from "./OnlineEmpty";

interface FeedSnapshot {
  rawItems: OnlineIllust[];
  visibleItems: OnlineIllust[];
  nextCursor: string | null;
  hasMore: boolean;
}

/** 我的 Pixiv 收藏（`/v1/user/bookmarks/illust`），支持多选、Shift 连选与双向范围下载。 */
export function Bookmarks() {
  const { hasToken } = useOnlineAuth();
  const openViewer = useUi((state) => state.openOnlineViewer);
  const pushToast = useUi((state) => state.pushToast);
  const [restrict, setRestrict] = useState<"public" | "private">("public");
  const active = useUi((state) => state.mode === "online" && state.onlineView === "bookmarks");
  const refreshSignal = useUi((state) => state.onlineViewActivate.bookmarks);

  const [selectionMode, setSelectionMode] = useState(false);
  const [selectedIds, setSelectedIds] = useState<Set<number>>(new Set());
  const [lastClickedId, setLastClickedId] = useState<number | null>(null);
  const [useFilteredOnly, setUseFilteredOnly] = useState(true);
  const [fetchingOlder, setFetchingOlder] = useState<{ pages: number; count: number } | null>(null);
  const cancelOlderRef = useRef(false);

  const snapRef = useRef<FeedSnapshot>({
    rawItems: [],
    visibleItems: [],
    nextCursor: null,
    hasMore: false,
  });
  const [snapMeta, setSnapMeta] = useState({ raw: 0, visible: 0 });

  const [confirmState, setConfirmState] = useState<{
    title: string;
    sourceLabel: string;
    filterNotice: string | null;
    candidates: BatchConfirmCandidate[];
  } | null>(null);
  const [confirmBusy, setConfirmBusy] = useState(false);

  const handleFeedSnapshot = useCallback((snap: FeedSnapshot) => {
    snapRef.current = snap;
    setSnapMeta((prev) =>
      prev.raw === snap.rawItems.length && prev.visible === snap.visibleItems.length
        ? prev
        : { raw: snap.rawItems.length, visible: snap.visibleItems.length },
    );
  }, []);

  const switchRestrict = (next: "public" | "private") => {
    setRestrict(next);
    setSelectedIds(new Set());
    setLastClickedId(null);
  };

  const toggleSelect = useCallback(
    (item: OnlineIllust, shiftKey: boolean) => {
      const list = snapRef.current.visibleItems;
      setSelectedIds((prev) => {
        const next = new Set(prev);
        if (shiftKey && lastClickedId !== null) {
          const a = list.findIndex((x) => x.illust_id === lastClickedId);
          const b = list.findIndex((x) => x.illust_id === item.illust_id);
          if (a >= 0 && b >= 0) {
            const [lo, hi] = a <= b ? [a, b] : [b, a];
            for (let i = lo; i <= hi; i += 1) next.add(list[i].illust_id);
            return next;
          }
        }
        if (next.has(item.illust_id)) next.delete(item.illust_id);
        else next.add(item.illust_id);
        return next;
      });
      setLastClickedId(item.illust_id);
    },
    [lastClickedId],
  );

  const openConfirmFor = useCallback(
    async (items: OnlineIllust[], title: string, sourceLabel: string, filterNotice: string | null) => {
      if (items.length === 0) {
        pushToast({ title: "范围内没有可处理的作品", tone: "info" });
        return;
      }
      const uniqueMap = new Map<number, OnlineIllust>();
      for (const it of items) {
        if (!uniqueMap.has(it.illust_id)) uniqueMap.set(it.illust_id, it);
      }
      const uniqueItems = Array.from(uniqueMap.values());
      const knownRemoteCounts: Record<number, number> = {};
      for (const it of uniqueItems) {
        if (it.page_count > 0) knownRemoteCounts[it.illust_id] = it.page_count;
      }
      try {
        const reports = await call<ArtworkIntegrityReport[]>(CMD.queueCheckIntegrity, {
          request: {
            pixiv_ids: uniqueItems.map((it) => it.illust_id),
            known_remote_counts: knownRemoteCounts,
          },
        });
        const reportMap = new Map(reports.map((r) => [r.pixiv_id, r]));
        const candidates: BatchConfirmCandidate[] = uniqueItems.map((it) => ({
          pixiv_id: it.illust_id,
          title: it.title || null,
          author_name: it.user_name || null,
          thumb_url: it.url_square || null,
          is_r18: it.is_r18,
          remote_page_count: it.page_count > 0 ? it.page_count : null,
          integrity: reportMap.get(it.illust_id)?.status ?? { kind: "not_downloaded" },
        }));
        setConfirmState({ title, sourceLabel, filterNotice, candidates });
      } catch (reason) {
        pushToast({
          title: "完整性检查失败",
          detail: isAppError(reason) ? reason.message : String(reason),
          tone: "error",
        });
      }
    },
    [pushToast],
  );

  const hasActiveFilter = snapMeta.visible < snapMeta.raw;

  const activeFilterNotice = (scopeLabel: string) =>
    hasActiveFilter
      ? useFilteredOnly
        ? `当前启用了筛选条件（${snapMeta.visible}/${snapMeta.raw} 可见），${scopeLabel}仅包含筛选可见作品。`
        : `当前启用了筛选条件，但你选择了「下载实际收藏全量」，${scopeLabel}包含全部未筛选收藏。`
      : null;

  const downloadSelected = () => {
    const pool = useFilteredOnly ? snapRef.current.visibleItems : snapRef.current.rawItems;
    const picked = pool.filter((it) => selectedIds.has(it.illust_id));
    void openConfirmFor(
      picked,
      "确认批量下载收藏",
      `我的${restrict === "public" ? "公开" : "私密"}收藏（手动勾选）`,
      activeFilterNotice("本次"),
    );
  };

  // 时间线「之后」= 列表顶部直到并包含该作品（更新 ↑）
  const rangeDownloadNewer = useCallback(
    (anchor: OnlineIllust) => {
      const pool = useFilteredOnly ? snapRef.current.visibleItems : snapRef.current.rawItems;
      const idx = pool.findIndex((x) => x.illust_id === anchor.illust_id);
      if (idx < 0) {
        // 如果该作品被筛选隐藏但在原始列表中，回退到原始列表定位
        const rawIdx = snapRef.current.rawItems.findIndex((x) => x.illust_id === anchor.illust_id);
        if (rawIdx < 0) return;
        const slice = snapRef.current.rawItems.slice(0, rawIdx + 1);
        void openConfirmFor(
          slice,
          "确认范围下载（此作品及之后收藏的 · 更新 ↑）",
          `我的${restrict === "public" ? "公开" : "私密"}收藏`,
          "已在原始收藏列表中定位并截取至顶部。",
        );
        return;
      }
      const slice = pool.slice(0, idx + 1);
      void openConfirmFor(
        slice,
        "确认范围下载（此作品及之后收藏的 · 更新 ↑）",
        `我的${restrict === "public" ? "公开" : "私密"}收藏`,
        activeFilterNotice("本范围"),
      );
    },
    [openConfirmFor, restrict, useFilteredOnly],
  );

  // 时间线「之前」= 该作品之后已加载项 + 自动沿游标向更早方向拉取（更早 ↓）
  const rangeDownloadOlder = useCallback(
    async (anchor: OnlineIllust) => {
      if (fetchingOlder) return;
      const snap = snapRef.current;
      const rawIdx = snap.rawItems.findIndex((x) => x.illust_id === anchor.illust_id);
      if (rawIdx < 0) return;

      cancelOlderRef.current = false;
      const visibleSet = new Set(snap.visibleItems.map((x) => x.illust_id));
      const collected: OnlineIllust[] = snap.rawItems.slice(rawIdx);
      let cursor = snap.hasMore ? snap.nextCursor : null;
      let pages = 0;
      const MAX_RANGE_PAGES = 50;

      if (cursor) {
        setFetchingOlder({ pages: 0, count: collected.length });
        while (cursor && pages < MAX_RANGE_PAGES && !cancelOlderRef.current) {
          try {
            const page: OnlinePage = await call<OnlinePage>(CMD.onlineBookmarks, { cursor, restrict });
            pages += 1;
            for (const it of page.items) collected.push(it);
            setFetchingOlder({ pages, count: collected.length });
            cursor = page.next ?? null;
          } catch (reason) {
            pushToast({
              title: "拉取更早收藏中断",
              detail: isAppError(reason) ? reason.message : String(reason),
              tone: "error",
            });
            break;
          }
        }
        setFetchingOlder(null);
      }

      const finalItems =
        hasActiveFilter && useFilteredOnly
          ? collected.filter((it) => visibleSet.has(it.illust_id) || !snap.rawItems.some((r) => r.illust_id === it.illust_id))
          : collected;

      const noticeParts: string[] = [];
      if (cancelOlderRef.current) noticeParts.push("拉取已提前取消，以下为已获取范围。");
      if (pages >= MAX_RANGE_PAGES && cursor) noticeParts.push(`已达单次拉取上限 ${MAX_RANGE_PAGES} 页，仍有更早收藏未拉取。`);
      const filterMsg = activeFilterNotice("本范围");
      if (filterMsg) noticeParts.push(filterMsg);

      void openConfirmFor(
        finalItems,
        "确认范围下载（此作品及之前收藏的 · 更早 ↓）",
        `我的${restrict === "public" ? "公开" : "私密"}收藏`,
        noticeParts.length > 0 ? noticeParts.join(" ") : null,
      );
    },
    [fetchingOlder, hasActiveFilter, openConfirmFor, pushToast, restrict, useFilteredOnly],
  );

  const handleConfirmBatch = async (selected: BatchItemInput[]) => {
    setConfirmBusy(true);
    try {
      const report = await call<ConfirmBatchReport>(CMD.queueConfirmBatch, {
        request: {
          source: "bookmark_batch",
          filter_summary: `我的${restrict === "public" ? "公开" : "私密"}收藏批量下载`,
          items: selected,
        },
      });
      pushToast({
        title: `已加入持久化队列 ${report.enqueued} 件`,
        detail: report.skipped_existing > 0 ? `跳过重复项 ${report.skipped_existing} 件` : undefined,
        tone: "info",
      });
      setConfirmState(null);
      setSelectedIds(new Set());
      setSelectionMode(false);
    } catch (reason) {
      pushToast({
        title: "加入队列失败",
        detail: isAppError(reason) ? reason.message : String(reason),
        tone: "error",
      });
    } finally {
      setConfirmBusy(false);
    }
  };

  if (!hasToken) return <OnlineEmpty label={ONLINE_LABELS.bookmarks} icon={Bookmark} />;

  const singleSelectedItem =
    selectedIds.size === 1
      ? snapRef.current.rawItems.find((it) => selectedIds.has(it.illust_id)) ?? null
      : null;

  return (
    <div className="flex flex-col pb-16">
      <div className="flex flex-wrap items-center gap-2 px-6 pt-4">
        <TriButton active={restrict === "public"} onClick={() => switchRestrict("public")}>
          公开
        </TriButton>
        <TriButton active={restrict === "private"} onClick={() => switchRestrict("private")}>
          私密
        </TriButton>
        <span className="text-micro text-text-3">私密收藏只有当前账号能读</span>

        <div className="ml-auto flex flex-wrap items-center gap-2">
          {fetchingOlder && (
            <div className="flex items-center gap-2 rounded bg-surface-2 px-2.5 py-1 text-micro text-text-2">
              <Loader2 size={13} className="animate-spin" />
              <span>已向更早翻页 {fetchingOlder.pages} 页（{fetchingOlder.count} 件）</span>
              <button
                type="button"
                className="text-danger-text hover:underline"
                onClick={() => { cancelOlderRef.current = true; }}
              >
                停止
              </button>
            </div>
          )}
          <Button
            icon={<CheckSquare size={14} />}
            variant={selectionMode ? "primary" : "outline"}
            onClick={() => {
              setSelectionMode((v) => !v);
              if (selectionMode) {
                setSelectedIds(new Set());
                setLastClickedId(null);
              }
            }}
          >
            {selectionMode ? "退出多选" : "批量选择"}
          </Button>
        </div>
      </div>

      <OnlineFeed
        feedKey={`bookmarks:${restrict}`}
        active={active}
        refreshSignal={refreshSignal}
        load={(cursor) => call<OnlinePage>(CMD.onlineBookmarks, { cursor, restrict })}
        onOpen={openViewer}
        emptyTitle={restrict === "public" ? "公开收藏是空的" : "私密收藏是空的"}
        emptyHint="在作品卡片上点收藏，就会出现在这里。"
        selectionMode={selectionMode}
        selectedIds={selectedIds}
        onToggleSelect={toggleSelect}
        onRangeDownloadNewer={rangeDownloadNewer}
        onRangeDownloadOlder={(item) => void rangeDownloadOlder(item)}
        onFeedSnapshot={handleFeedSnapshot}
      />

      {selectionMode && (
        <div className="fixed bottom-4 left-1/2 z-[60] flex max-w-[94vw] -translate-x-1/2 flex-wrap items-center gap-2 rounded-card border border-line bg-surface px-4 py-2.5 shadow-lg">
          <span className="text-label text-text tabular-nums">
            已选 {selectedIds.size} 件
          </span>
          {hasActiveFilter && (
            <TriButton active={useFilteredOnly} onClick={() => setUseFilteredOnly((v) => !v)}>
              {useFilteredOnly ? "仅当前可见" : "实际收藏全量"}
            </TriButton>
          )}
          <Button
            onClick={() =>
              setSelectedIds(new Set(snapRef.current.visibleItems.map((x) => x.illust_id)))
            }
          >
            全选当前可见
          </Button>
          <Button
            onClick={() =>
              setSelectedIds(new Set(snapRef.current.rawItems.map((x) => x.illust_id)))
            }
          >
            全选已加载
          </Button>
          <Button onClick={() => setSelectedIds(new Set())}>清空</Button>
          {singleSelectedItem && (
            <>
              <Button onClick={() => rangeDownloadNewer(singleSelectedItem)}>
                此作品及之后（更新 ↑）
              </Button>
              <Button onClick={() => void rangeDownloadOlder(singleSelectedItem)}>
                此作品及之前（更早 ↓）
              </Button>
            </>
          )}
          <Button
            variant="primary"
            icon={<Download size={14} />}
            disabled={selectedIds.size === 0}
            onClick={downloadSelected}
          >
            下载选中
          </Button>
          <button
            type="button"
            aria-label="退出多选"
            className="rounded p-1 text-text-3 hover:bg-surface-2 hover:text-text"
            onClick={() => {
              setSelectionMode(false);
              setSelectedIds(new Set());
            }}
          >
            <X size={15} />
          </button>
        </div>
      )}

      {confirmState && (
        <BatchConfirmDialog
          open
          title={confirmState.title}
          sourceLabel={confirmState.sourceLabel}
          filterNotice={confirmState.filterNotice}
          candidates={confirmState.candidates}
          busy={confirmBusy}
          onCancel={() => setConfirmState(null)}
          onConfirm={(selected) => void handleConfirmBatch(selected)}
        />
      )}
    </div>
  );
}
