import { convertFileSrc } from "@tauri-apps/api/core";
import { Star, Trash2 } from "lucide-react";
import { memo, type MouseEvent } from "react";

import type { Layout } from "../../stores/ui";
import type { ArtworkCard as Card } from "../../types/ipc";
import { WallAction, WallCard } from "./WallCard";

interface ArtworkCardProps {
  card: Card;
  layout?: Layout;
  aspectRatio?: number;
  selected?: boolean;
  onOpen?: (card: Card) => void;
  onToggle?: (card: Card) => void;
  onFavorite?: (card: Card) => void;
  onDelete?: (card: Card) => void;
  onContextMenu?: (card: Card, event: MouseEvent<HTMLElement>) => void;
}

/**
 * 本地图片必须经 `convertFileSrc` 转换，WebView 不允许直接读 `file://`。
 * 路径不在 assetProtocol scope 内时会静默返回空白，所以拿不到就退化成占位。
 */
function mediaSrc(path: string | null): string | null {
  if (!path) return null;
  try {
    return convertFileSrc(path);
  } catch {
    return null;
  }
}

function ArtworkCardView({
  card,
  layout = "grid",
  aspectRatio,
  selected = false,
  onOpen,
  onToggle,
  onFavorite,
  onDelete,
  onContextMenu,
}: ArtworkCardProps) {
  return (
    <WallCard
      layout={layout}
      aspectRatio={aspectRatio}
      title={card.title ?? `Pixiv ${card.pixiv_id}`}
      author={card.pixiv_id > 0 ? card.author_name ?? "未知作者" : undefined}
      src={mediaSrc(card.cover_path?.toLowerCase().endsWith(".webm") ? null : card.cover_path)}
      badges={{
        r18: card.is_r18,
        ai: card.ai_type === 2,
        gif: card.is_gif,
        webm: card.is_webm,
        deleted: card.pixiv_status === "deleted",
        pages: card.page_count,
      }}
      selected={selected}
      onOpen={onOpen ? () => onOpen(card) : undefined}
      onSelect={onToggle ? () => onToggle(card) : undefined}
      onContextMenu={onContextMenu ? (event) => onContextMenu(card, event) : undefined}
      actions={(onFavorite || onDelete) && (
        <>
          {onFavorite && (
            <WallAction label={card.is_favorited ? "已收藏" : "收藏"} active={card.is_favorited} onClick={() => onFavorite(card)}>
              <Star size={11} fill={card.is_favorited ? "currentColor" : "none"} />
            </WallAction>
          )}
          {onDelete && (
            <WallAction label="删除" danger onClick={() => onDelete(card)}>
              <Trash2 size={11} />
            </WallAction>
          )}
        </>
      )}
    />
  );
}

export const ArtworkCard = memo(ArtworkCardView);
