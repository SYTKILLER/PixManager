import { useEffect, useId, useLayoutEffect, useRef, useState, type ComponentProps, type MouseEventHandler, type ReactNode } from "react";
import { ArrowLeft, PanelRightClose, PanelRightOpen } from "lucide-react";

import { useUi, type ListPagination } from "../../stores/ui";
import { isEditingText, useKeyboardLayer } from "../dialog/useKeyboardLayer";
import { Button, IconButton } from "../ui";
import { ViewerImage, type ViewerImageHandle } from "./ViewerImage";
import { ViewerSafeModeButton } from "./ViewerSafeModeButton";

function isPreviewKey(event: KeyboardEvent) {
  return event.key.toLowerCase() === "c";
}

interface ViewerFrameProps {
  title: string;
  artworkKey: number;
  online?: boolean;
  info: ReactNode;
  index: number;
  count: number;
  page: number;
  pageCount: number;
  image: Pick<ComponentProps<typeof ViewerImage>, "src" | "zoomKey" | "webm" | "isR18" | "loading" | "loadingIndicator" | "error" | "onError" | "onRetry">;
  mediaStatus?: ReactNode;
  thumbnail?: (page: number) => ReactNode;
  error?: string;
  pagination?: ListPagination;
  onClose: () => void;
  onPage: (page: number) => void;
  onPrev: () => void;
  onNext: () => void;
  onFavorite: () => void;
  onContextMenu?: MouseEventHandler<HTMLDivElement>;
  children?: ReactNode;
}

export function ViewerFrame({
  title, artworkKey, online = false, info, index, count, page, pageCount, image, mediaStatus, thumbnail, error, pagination,
  onClose, onPage, onPrev, onNext, onFavorite, onContextMenu, children,
}: ViewerFrameProps) {
  const inspectorId = useId();
  const panelRef = useRef<HTMLDivElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const imageRef = useRef<ViewerImageHandle>(null);
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [previewTarget, setPreviewTarget] = useState<string | null>(null);
  const mode = useUi((state) => state.mode);
  const safeMode = useUi((state) => state.safeMode);
  const policy = useUi((state) => state.safeModePolicy);
  const showPreviewHint = useUi((state) => state.showSpacePreviewHint);
  const visible = mode === (online ? "online" : "local");
  const blocked = safeMode && (policy === "all" || Boolean(image.isR18));
  const target = visible && blocked && image.src && !image.error ? JSON.stringify([artworkKey, page, image.src]) : null;
  const previewing = target !== null && target === previewTarget;
  const canPrev = index > 0;
  const canNext = index >= 0 && index < count - 1;
  const atEnd = index >= 0 && index === count - 1;

  // 换图立即结束当前预览。松开 C 键后再次按下即可预览新图。
  useLayoutEffect(() => setPreviewTarget(null), [target]);

  useLayoutEffect(() => {
    if (!visible) return;
    const release = () => setPreviewTarget(null);
    const releasePreviewKey = (event: KeyboardEvent) => {
      if (isPreviewKey(event)) release();
    };
    window.addEventListener("keyup", releasePreviewKey, true);
    window.addEventListener("blur", release);
    return () => {
      window.removeEventListener("keyup", releasePreviewKey, true);
      window.removeEventListener("blur", release);
    };
  }, [visible]);

  const requestedAt = useRef<number | null>(null);
  useEffect(() => {
    if (!atEnd || !pagination) {
      requestedAt.current = null;
      return;
    }
    if (!visible || pagination.loading || pagination.error || pagination.manual || requestedAt.current === count) return;
    requestedAt.current = count;
    pagination.loadMore();
  }, [visible, atEnd, count, pagination]);

  useKeyboardLayer(panelRef, {
    open: visible,
    initialFocus: stageRef,
    onEscape: (event) => {
      if (!isEditingText(event.target)) onClose();
    },
    onKeyDown: (event) => {
      if (isEditingText(event.target) || event.ctrlKey || event.metaKey || event.altKey) return;
      if (isPreviewKey(event)) {
        if (!target || event.repeat || event.shiftKey) return;
        const mainImage = stageRef.current?.querySelector<HTMLImageElement | HTMLVideoElement>(".viewer-primary-image");
        if (mainImage instanceof HTMLVideoElement ? mainImage.readyState >= 2 : mainImage?.complete && mainImage.naturalWidth > 0) {
          event.preventDefault();
          setPreviewTarget(target);
        }
        return;
      }
      if (event.key === "+" || event.key === "=" || event.code === "NumpadAdd") {
        event.preventDefault();
        imageRef.current?.zoomIn();
        return;
      }
      if (event.key === "-" || event.key === "_" || event.code === "NumpadSubtract") {
        event.preventDefault();
        imageRef.current?.zoomOut();
        return;
      }
      switch (event.key) {
        case "ArrowLeft":
          if (page > 0) onPage(page - 1);
          else if (canPrev) onPrev();
          break;
        case "ArrowRight":
          if (page < pageCount - 1) onPage(page + 1);
          else if (canNext) onNext();
          break;
        case "ArrowUp":
        case ",":
          onPage(Math.max(0, page - 1));
          break;
        case "ArrowDown":
        case ".":
          onPage(Math.min(pageCount - 1, page + 1));
          break;
        case "f":
        case "F":
          onFavorite();
          break;
        default:
          return;
      }
      event.preventDefault();
    },
  });

  return (
    <div ref={panelRef} role="dialog" aria-modal="true" aria-label={title} tabIndex={-1}
      className="pa-viewer fixed inset-0 z-40 flex" onBlur={() => setPreviewTarget(null)} onContextMenu={onContextMenu}>
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        <div className="viewer-toolbar">
          <div className="flex min-w-0 items-center gap-2">
            <Button className="viewer-back" icon={<ArrowLeft size={16} aria-hidden="true" />} onClick={onClose}
              title="关闭查看器（Esc）">{online ? "在线浏览" : "画廊"}</Button>
            {count > 0 && <span className="shrink-0 text-label tabular-nums">{index + 1} / {count}</span>}
            {error && <span className="truncate text-label text-danger-text" role="alert" title={error}>{error}</span>}
          </div>
          {!inspectorOpen && <p className="truncate-1 text-center text-body" title={title}>{title}</p>}
          <div className="viewer-toolbar-buttons">
            {mediaStatus}
            {atEnd && pagination && (
              pagination.loading ? <span role="status" className="text-label">加载中…</span> :
              pagination.error ? <Button title={pagination.error} onClick={pagination.retry}>重试加载</Button> :
              <Button onClick={pagination.manual ? pagination.retry : pagination.loadMore}>
                {pagination.manual ? "再加载一批" : "加载更多"}
              </Button>
            )}
            <ViewerSafeModeButton />
            <IconButton label={inspectorOpen ? "收起检视栏" : "展开检视栏"} aria-expanded={inspectorOpen}
              aria-controls={inspectorId} active={inspectorOpen} onClick={() => setInspectorOpen((open) => !open)}>
              {inspectorOpen ? <PanelRightClose size={17} /> : <PanelRightOpen size={17} />}
            </IconButton>
          </div>
        </div>
        <ViewerImage artworkKey={artworkKey} ref={imageRef} stageRef={stageRef} {...image} blocked={blocked} previewing={previewing}
          showPreviewHint={showPreviewHint} thumbnail={thumbnail}
          pageIndex={page} pageCount={pageCount} onPageChange={onPage}
          onPrevArtwork={onPrev} onNextArtwork={onNext} canPrevArtwork={canPrev} canNextArtwork={canNext} />
      </div>
      <aside id={inspectorId} aria-label="作品检视栏" className="viewer-inspector" hidden={!inspectorOpen}>
        {info}
      </aside>
      {children}
    </div>
  );
}
