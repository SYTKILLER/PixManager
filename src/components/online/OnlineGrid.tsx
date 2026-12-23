import { useCallback, useLayoutEffect, useRef } from "react";

import { useUi } from "../../stores/ui";
import type { OnlineIllust } from "../../types/ipc";
import type { MenuItem } from "../common/ContextMenu";
import { ArtworkWall } from "../wall/ArtworkWall";
import { OnlineCard } from "./OnlineCard";

function coverAspectRatio(item: OnlineIllust) {
  return item.width > 0 && item.height > 0 ? item.width / item.height : undefined;
}

interface OnlineGridProps {
  items: OnlineIllust[];
  onOpen: (item: OnlineIllust) => void;
  onRemoveHistory?: (item: OnlineIllust) => void;
  onBookmark: (item: OnlineIllust) => void;
  ranks?: ReadonlyMap<number, number>;
  selectionMode?: boolean;
  selectedIds?: ReadonlySet<number>;
  onToggleSelect?: (item: OnlineIllust, shiftKey: boolean) => void;
  onRangeDownloadNewer?: (item: OnlineIllust) => void;
  onRangeDownloadOlder?: (item: OnlineIllust) => void;
  extraMenuItemsFor?: (item: OnlineIllust) => MenuItem[];
}

export function OnlineGrid({
  items,
  onOpen,
  onBookmark,
  onRemoveHistory,
  ranks,
  selectionMode,
  selectedIds,
  onToggleSelect,
  onRangeDownloadNewer,
  onRangeDownloadOlder,
  extraMenuItemsFor,
}: OnlineGridProps) {
  const layout = useUi((state) => state.onlineLayout ?? state.layout);

  // 回调走 ref：卡片 memo 后 props 保持稳定，追加分页不会重渲染已有卡片，
  // 回调里始终读到父级最近一次提交的状态。ref 放在布局 effect 里更新，
  // 并发渲染中途不会把尚未提交的回调暴露出去。
  const latest = useRef({ onOpen, onBookmark });
  useLayoutEffect(() => {
    latest.current = { onOpen, onBookmark };
  });
  const openCard = useCallback((item: OnlineIllust) => latest.current.onOpen(item), []);
  const bookmarkCard = useCallback((item: OnlineIllust) => latest.current.onBookmark(item), []);

  return (
    <ArtworkWall
      items={items}
      layout={layout}
      aspectRatio={coverAspectRatio}
      renderCard={(item) => (
        <OnlineCard
          key={item.illust_id}
          item={item}
          layout={layout}
          rank={ranks?.get(item.illust_id)}
          bookmarked={item.is_bookmarked}
          onOpen={openCard}
          onRemoveHistory={onRemoveHistory}
          onBookmark={bookmarkCard}
          selectionMode={selectionMode}
          selected={selectedIds?.has(item.illust_id)}
          onToggleSelect={onToggleSelect}
          onRangeDownloadNewer={onRangeDownloadNewer}
          onRangeDownloadOlder={onRangeDownloadOlder}
          extraMenuItems={extraMenuItemsFor?.(item)}
        />
      )}
    />
  );
}
