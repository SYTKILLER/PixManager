import { Bookmark, Check, Download } from "lucide-react";
import { memo, useEffect, useMemo, useRef, useState } from "react";

import { downloadOnlineIllust } from "../../lib/onlineDownload";
import { useFailedTileRetry } from "../../lib/failedTiles";
import { useOnlineImage } from "../../lib/onlineImage";
import { createPreviewLoader, selectPreview } from "../../lib/onlinePreview";
import { CMD, call, isAppError } from "../../lib/ipc";
import { muteTag, muteUser } from "../../lib/mute";
import { openIllustPage } from "../../lib/pixivWeb";
import type { Layout } from "../../stores/ui";
import type { OnlineDetail, OnlineIllust } from "../../types/ipc";
import { ContextMenu, type MenuItem } from "../common/ContextMenu";
import { Dialog } from "../dialog/Dialog";
import { TriButton } from "../ui";
import { WallAction, WallCard } from "../wall/WallCard";
import { useOnlineAuth } from "./OnlineAuth";

interface OnlineCardProps {
  item: OnlineIllust;
  layout: Layout;
  rank?: number;
  onOpen: (item: OnlineIllust) => void;
  onBookmark: (item: OnlineIllust) => void;
  bookmarked: boolean;
  onRemoveHistory?: (item: OnlineIllust) => void;
  selectionMode?: boolean;
  selected?: boolean;
  onToggleSelect?: (item: OnlineIllust, shiftKey: boolean) => void;
  onRangeDownloadNewer?: (item: OnlineIllust) => void;
  onRangeDownloadOlder?: (item: OnlineIllust) => void;
  extraMenuItems?: MenuItem[];
}

const observePreview = createPreviewLoader((illustId) => call<OnlineDetail>(CMD.onlineIllustDetail, { illustId }));

function OnlineCardView({
  item,
  layout,
  rank,
  onOpen,
  onBookmark,
  bookmarked,
  onRemoveHistory,
  selectionMode,
  selected,
  onToggleSelect,
  onRangeDownloadNewer,
  onRangeDownloadOlder,
  extraMenuItems,
}: OnlineCardProps) {
  const { previewQuality } = useOnlineAuth();
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const [tagPicker, setTagPicker] = useState(false);
  const [mutedHere, setMutedHere] = useState<ReadonlySet<string>>(new Set());
  const [muteError, setMuteError] = useState<string | null>(null);

  const cardRef = useRef<HTMLDivElement>(null);
  const source = useMemo(() => selectPreview(item, previewQuality), [
    item.illust_id, item.url_square, item.url_medium, item.url_large, item.url_original, previewQuality,
  ]);
  const [ready, setReady] = useState<{ source: typeof source; url: string } | null>(null);

  useEffect(() => {
    const card = cardRef.current;
    if (card) return observePreview(card, source, (url) => setReady({ source, url }));
  }, [source]);

  // 卡片复用或切换画质时，旧地址不能触发新一轮图片 IPC。
  const preferred = ready?.source === source ? ready.url : null;
  const { src, error: imageError, retry, handleImageError } = useOnlineImage(preferred, item.illust_id);
  const markLoaded = useFailedTileRetry(preferred, imageError, retry, item.illust_id);
  const ratio = item.width > 0 && item.height > 0 ? item.width / item.height : undefined;

  const fail = (reason: unknown) => {
    setMuteError(isAppError(reason) ? reason.message : String(reason));
  };

  const menuItems: MenuItem[] = [
    { label: "打开", onSelect: () => onOpen(item) },
    ...(onRemoveHistory ? [{ label: "从浏览历史移除", onSelect: () => onRemoveHistory(item) }] : []),
    {
      label: bookmarked ? "取消收藏" : "收藏",
      onSelect: () => onBookmark(item),
    },
    { label: "下载到本地库", onSelect: () => downloadOnlineIllust(item) },
    ...(onRangeDownloadNewer ? [{ label: "下载此作品及之后收藏的（更新 ↑）", onSelect: () => onRangeDownloadNewer(item) }] : []),
    ...(onRangeDownloadOlder ? [{ label: "下载此作品及之前收藏的（更早 ↓）", onSelect: () => onRangeDownloadOlder(item) }] : []),
    ...(extraMenuItems ?? []),
    {
      label: "屏蔽该作者",
      danger: true,
      separatorBefore: true,
      onSelect: () => {
        void muteUser(item.user_id, item.user_name).catch(fail);
      },
    },
    {
      label: "屏蔽标签…",
      danger: true,
      onSelect: () => setTagPicker(true),
    },
    { label: "在浏览器打开", separatorBefore: true, onSelect: () => openIllustPage(item.illust_id) },
    {
      label: "复制作品链接",
      onSelect: () => {
        void navigator.clipboard
          ?.writeText(`https://www.pixiv.net/artworks/${item.illust_id}`)
          .catch(() => undefined);
      },
    },
  ];

  return (
    <div
      className="relative"
      onClickCapture={
        selectionMode && onToggleSelect
          ? (event) => {
              event.preventDefault();
              event.stopPropagation();
              onToggleSelect(item, event.shiftKey);
            }
          : undefined
      }
    >
      {selectionMode && (
        <div
          className={`pointer-events-none absolute left-2 top-2 z-20 flex h-6 w-6 items-center justify-center rounded border shadow-sm ${
            selected
              ? "border-accent bg-accent text-white"
              : "border-white/70 bg-black/45 text-transparent"
          }`}
        >
          <Check size={14} />
        </div>
      )}
      <WallCard
        cardRef={cardRef}
        layout={layout}
        rank={rank}
        title={item.title || `Pixiv ${item.illust_id}`}
        author={item.user_name || "未知作者"}
        stats={String(item.total_bookmarks)}
        src={src}
        aspectRatio={ratio}
        badges={{ r18: item.is_r18, ai: item.ai_type === 2, gif: item.is_ugoira, manga: item.artwork_type === "manga", pages: item.page_count }}
        onImageLoad={markLoaded}
        onImageError={handleImageError}
        onImageStatus={(status, attempt) => {
          void call(CMD.logFrontend, {
            level: status === "recovered" ? "info" : "warn",
            message: `thumbnail id=${item.illust_id} ${status} local_retry=${attempt}`,
          }).catch(() => undefined);
        }}
        onRetryImage={imageError ? retry : undefined}
        onOpen={() => onOpen(item)}
        onContextMenu={(event) => {
          event.preventDefault();
          setMenu({ x: event.clientX, y: event.clientY });
        }}
        actions={(
          <>
            <WallAction label={bookmarked ? "取消收藏" : "收藏"} active={bookmarked} onClick={() => onBookmark(item)}>
              <Bookmark size={11} fill={bookmarked ? "currentColor" : "none"} />
            </WallAction>
            <WallAction label="下载到本地库" onClick={() => downloadOnlineIllust(item)}>
              <Download size={11} />
            </WallAction>
          </>
        )}
      />

      {menu && (
        <ContextMenu x={menu.x} y={menu.y} items={menuItems} onClose={() => setMenu(null)} />
      )}

      <Dialog
        open={tagPicker}
        title="屏蔽标签"
        confirmLabel="完成"
        onConfirm={() => setTagPicker(false)}
        onCancel={() => setTagPicker(false)}
      >
        <div className="flex flex-col gap-3">
          <p className="text-micro text-text-2">
            屏蔽后，带这个标签的作品不再出现在在线列表里（本地画廊不受影响）。点一下即生效。
          </p>
          <div className="flex flex-wrap gap-2">
            {item.tags.map((tag) => (
              <TriButton
                key={tag}
                active={mutedHere.has(tag)}
                disabled={mutedHere.has(tag)}
                onClick={() => {
                  setMutedHere((previous) => new Set(previous).add(tag));
                  void muteTag(tag).catch((reason) => {
                    setMutedHere((previous) => {
                      const next = new Set(previous);
                      next.delete(tag);
                      return next;
                    });
                    fail(reason);
                  });
                }}
              >
                {tag}
              </TriButton>
            ))}
          </div>
          {muteError && <p className="text-micro text-danger">{muteError}</p>}
        </div>
      </Dialog>
    </div>
  );
}

/**
 * 默认浅比较：回调 prop 变化时正常重渲染；父级 OnlineGrid 已用 ref 包装回调，
 * 追加分页时引用稳定，已有卡片仍会命中缓存。
 */
export const OnlineCard = memo(OnlineCardView);
