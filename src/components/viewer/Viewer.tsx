import { useCallback, useEffect, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";

import { CMD, call, isAppError } from "../../lib/ipc";
import { useUi } from "../../stores/ui";
import type { AppError, ArtworkDetail } from "../../types/ipc";
import { CoverImage } from "../common/CoverImage";
import { ContextMenu } from "../common/ContextMenu";
import { DeleteArtworkDialog } from "../dialog/DeleteArtworkDialog";
import { FavoritePicker } from "./FavoritePicker";
import { ViewerFrame } from "./ViewerFrame";
import { ViewerInfo } from "./ViewerInfo";

interface ViewerProps {
  /** 当前列表上下文，用于作品间导航 */
  artworkIds: number[];
  initialIndex: number;
  onClose: () => void;
  /** 作品被删除或收藏夹变化后，让列表重新取数 */
  onChanged: () => void;
  /** 还有未加载的作品时为 true */
  hasMore?: boolean;
  /** 走到最后一件时请求下一批 */
  onLoadMore?: () => void;
  loadingMore?: boolean;
  loadMoreError?: string;
  onRetryLoadMore?: () => void;
}

export function Viewer({
  artworkIds,
  initialIndex,
  onClose,
  onChanged,
  hasMore = false,
  onLoadMore,
  loadingMore = false,
  loadMoreError,
  onRetryLoadMore,
}: ViewerProps) {
  const [index, setIndex] = useState(initialIndex);
  const [page, setPage] = useState(0);
  const [detailState, setDetail] = useState<ArtworkDetail | null>(null);
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const [error, setError] = useState<AppError | null>(null);
  const [favoriteOpen, setFavoriteOpen] = useState(false);
  const [deleteOpen, setDeleteOpen] = useState(false);
  const [reloadKey, setReloadKey] = useState(0);
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);

  const openTag = useUi((state) => state.openTag);
  const openFavorite = useUi((state) => state.openFavorite);
  const openAuthor = useUi((state) => state.openAuthor);
  const cycleTheme = useUi((state) => state.cycleTheme);
  const setSettingsOpen = useUi((state) => state.setSettingsOpen);

  const currentId = artworkIds[index];
  const detail = detailState?.id === currentId ? detailState : null;

  useEffect(() => {
    if (currentId === undefined) return;
    let cancelled = false;
    setDetail(null);
    setPage(0);
    setError(null);

    call<ArtworkDetail>(CMD.getArtwork, { artworkId: currentId })
      .then((result) => {
        if (!cancelled) setDetail(result);
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setError(isAppError(reason) ? reason : { code: "INTERNAL", message: String(reason) });
        }
      });

    return () => {
      cancelled = true;
    };
  }, [currentId, reloadKey]);

  // 换作品一律回到第一页：否则页码会短暂停留在上一件的页数上，
  // 下一条键盘事件就可能把新作品翻到一个不存在的页
  const goPrev = useCallback(() => {
    setPage(0);
    setIndex((current) => Math.max(0, current - 1));
  }, []);

  const goNext = useCallback(() => {
    setPage(0);
    setIndex((current) => Math.min(artworkIds.length - 1, current + 1));
  }, [artworkIds.length]);

  const isZip = detail?.storage_mode === "zip";
  const imagePath = isZip
    ? (detail?.cover_path ?? null)
    : (detail?.images[page]?.path ?? null);
  const src = imagePath ? convertFileSrc(imagePath) : null;

  return (
    <ViewerFrame
      title={detail?.title ?? "作品查看器"}
      artworkKey={currentId}
      index={index}
      count={artworkIds.length}
      page={isZip ? 0 : page}
      pageCount={isZip ? 1 : (detail?.images.length || 1)}
      image={{
        webm: imagePath?.toLowerCase().endsWith(".webm"),
        src: src === failedSrc ? null : src,
        isR18: detail?.is_r18,
        loading: !detail && !error,
        error: Boolean(src && src === failedSrc) || (!detail && Boolean(error)),
        onError: () => setFailedSrc(src),
        onRetry: () => {
          setFailedSrc(null);
          setReloadKey((key) => key + 1);
        },
      }}
      thumbnail={(index) => {
        if (isZip) {
          return <CoverImage src={detail?.cover_path ? convertFileSrc(detail.cover_path) : null} isR18={detail?.is_r18} />;
        }
        const path = detail?.images[index]?.path;
        return <CoverImage src={path ? convertFileSrc(path) : null} isR18={detail?.is_r18} />;
      }}
      error={error?.message}
      pagination={hasMore && onLoadMore ? {
        loading: loadingMore,
        error: loadMoreError,
        loadMore: onLoadMore,
        retry: onRetryLoadMore ?? onLoadMore,
      } : undefined}
      onClose={onClose}
      onPage={setPage}
      onPrev={goPrev}
      onNext={goNext}
      onFavorite={() => { if (detail) setFavoriteOpen(true); }}
      onContextMenu={(event) => {
        event.preventDefault();
        event.stopPropagation();
        setMenu({ x: event.clientX, y: event.clientY });
      }}
      info={(
        <ViewerInfo
          detail={detail}
          onFavorite={() => setFavoriteOpen(true)}
          onDelete={() => setDeleteOpen(true)}
          onOpenTag={(name) => {
            onClose();
            openTag(name);
          }}
          onOpenFavorite={(favorite) => {
            onClose();
            openFavorite(favorite.id, favorite.name);
          }}
          onOpenAuthor={(authorId, name) => {
            onClose();
            openAuthor(authorId, name);
          }}
          onArchiveChanged={() => {
            setPage(0);
            setFailedSrc(null);
            setReloadKey((key) => key + 1);
            onChanged();
          }}
        />
      )}
    >
      {favoriteOpen && detail && (
        <FavoritePicker
          artworkIds={[detail.id]}
          onClose={() => setFavoriteOpen(false)}
          onSaved={() => {
            setFavoriteOpen(false);
            // 重新拉一次详情，让检视栏的「已收藏」按钮和「所在收藏夹」同步
            setReloadKey((key) => key + 1);
            onChanged();
          }}
        />
      )}

      {menu && (
        <ContextMenu
          x={menu.x}
          y={menu.y}
          onClose={() => setMenu(null)}
          items={[
            { label: "上一作品", disabled: index <= 0, onSelect: goPrev },
            {
              label: "下一作品",
              disabled: index >= artworkIds.length - 1,
              onSelect: goNext,
            },
            {
              label: "在文件夹中定位",
              disabled: !(isZip ? detail?.local_path : (detail?.images[0]?.path ?? detail?.local_path)),
              separatorBefore: true,
              onSelect: () => {
                const path = isZip ? detail?.local_path : (detail?.images[0]?.path ?? detail?.local_path);
                if (!path) return;
                call(CMD.openInFolder, { path }).catch(() => undefined);
              },
            },
            { label: "收藏", onSelect: () => setFavoriteOpen(true) },
            { label: "删除作品", danger: true, onSelect: () => setDeleteOpen(true) },
            { label: "切换主题", separatorBefore: true, onSelect: cycleTheme },
            { label: "打开设置", onSelect: () => setSettingsOpen(true) },
            { label: "关闭查看器", separatorBefore: true, onSelect: onClose },
          ]}
        />
      )}

      {deleteOpen && currentId !== undefined && (
        <DeleteArtworkDialog
          key={currentId}
          artworkIds={[currentId]}
          title={detail?.title || (detail ? `Pixiv ${detail.pixiv_id}` : undefined)}
          onCancel={() => setDeleteOpen(false)}
          onDone={() => {
            onChanged();
            onClose();
          }}
        />
      )}
    </ViewerFrame>
  );
}
