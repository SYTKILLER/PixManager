import { useCallback, useLayoutEffect, useRef } from "react";
import type { MouseEvent } from "react";

import type { Layout } from "../../stores/ui";
import type { ArtworkCard as Card } from "../../types/ipc";
import { ArtworkCard } from "./ArtworkCard";
import { ArtworkWall } from "./ArtworkWall";

function coverAspectRatio(card: Card) {
  return card.cover_width && card.cover_height ? card.cover_width / card.cover_height : undefined;
}

interface WallGridProps {
  items: Card[];
  layout?: Layout;
  selected?: Set<number>;
  onOpen?: (card: Card) => void;
  onToggle?: (card: Card) => void;
  onFavorite?: (card: Card) => void;
  onDelete?: (card: Card) => void;
  onContextMenu?: (card: Card, event: MouseEvent<HTMLElement>) => void;
}

export function WallGrid({
  items,
  layout = "grid",
  selected,
  onOpen,
  onToggle,
  onFavorite,
  onDelete,
  onContextMenu,
}: WallGridProps) {
  // 回调统一走 ref：卡片 memo 后 props 保持稳定，父组件重渲染/追加分页
  // 不会把已有卡片全部重新渲染，同时闭包里始终是最新的父级状态。
  // ref 放在布局 effect 里更新，并发渲染中途不会把尚未提交的回调暴露出去。
  const latest = useRef({ onOpen, onToggle, onFavorite, onDelete, onContextMenu });
  useLayoutEffect(() => {
    latest.current = { onOpen, onToggle, onFavorite, onDelete, onContextMenu };
  });

  const openCard = useCallback((card: Card) => latest.current.onOpen?.(card), []);
  const toggleCard = useCallback((card: Card) => latest.current.onToggle?.(card), []);
  const favoriteCard = useCallback((card: Card) => latest.current.onFavorite?.(card), []);
  const deleteCard = useCallback((card: Card) => latest.current.onDelete?.(card), []);
  const contextMenuCard = useCallback(
    (card: Card, event: MouseEvent<HTMLElement>) => latest.current.onContextMenu?.(card, event),
    [],
  );

  const render = (card: Card) => (
    <ArtworkCard
      key={card.id}
      card={card}
      layout={layout}
      aspectRatio={coverAspectRatio(card)}
      selected={selected?.has(card.id) ?? false}
      onOpen={onOpen ? openCard : undefined}
      onToggle={onToggle ? toggleCard : undefined}
      onFavorite={onFavorite ? favoriteCard : undefined}
      onDelete={onDelete ? deleteCard : undefined}
      onContextMenu={onContextMenu ? contextMenuCard : undefined}
    />
  );

  return (
    <ArtworkWall
      items={items}
      layout={layout}
      aspectRatio={coverAspectRatio}
      renderCard={render}
    />
  );
}
