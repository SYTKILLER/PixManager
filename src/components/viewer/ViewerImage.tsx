import { useEffect, useLayoutEffect, useImperativeHandle, useRef, useState, type ReactNode, type Ref, type RefObject } from "react";
import { ChevronLeft, ChevronRight, Loader2, Minus, Plus } from "lucide-react";

import { PageNavigation } from "./PageNavigation";
import { useUi } from "../../stores/ui";
import { Button, IconButton } from "../ui";

/** 供查看器把键盘 `+` / `-` 转成缩放操作 */
export interface ViewerImageHandle {
  zoomIn: () => void;
  zoomOut: () => void;
}

interface ViewerImageProps {
  artworkKey: number;
  src: string | null;
  zoomKey?: string;
  webm?: boolean;
  isR18?: boolean;
  pageIndex: number;
  pageCount: number;
  onPageChange: (page: number) => void;
  onPrevArtwork: () => void;
  onNextArtwork: () => void;
  canPrevArtwork: boolean;
  canNextArtwork: boolean;
  /** 图片还在取（在线模式要先后端落盘）：显示载入态，而不是「无图片」 */
  loading?: boolean;
  /** 放在图片上方，可与图片一起显示。 */
  loadingIndicator?: ReactNode;
  /** 浏览器实际解码失败时通知外层，用于清缓存并显示重试入口 */
  onError?: () => void;
  /** 图片已确认失败：显示重试按钮而不是「无图片」 */
  error?: boolean;
  onRetry?: () => void;
  ref?: Ref<ViewerImageHandle>;
  stageRef: RefObject<HTMLDivElement | null>;
  blocked: boolean;
  previewing: boolean;
  showPreviewHint: boolean;
  thumbnail?: (page: number) => ReactNode;
}

const MIN_SCALE = 0.2;
const MAX_SCALE = 5;
/** 滚轮与加减号的单步缩放倍率 */
const ZOOM_STEP = 1.25;
/** 拖出边界时的阻尼系数：实际位移 = 边界 + 超出量 × 该系数 */
const OVERSCROLL_DAMP = 0.35;
const SETTLE_MS = 260;

interface Metrics {
  /** 图片当前（已应用 transform）的渲染尺寸 */
  scaledW: number;
  scaledH: number;
  boxW: number;
  boxH: number;
}

/**
 * 把偏移限制在「图片还能看见」的范围内。
 * `damp` 为 0 时是硬边界（回弹用），大于 0 时允许橡皮筋式越界。
 */
function clampOffset(
  x: number,
  y: number,
  metrics: Metrics,
  damp: number,
): { x: number; y: number } {
  // 图片比容器小：余量是居中留白；比容器大：余量是可平移距离
  const limitX = Math.abs(metrics.boxW - metrics.scaledW) / 2;
  const limitY = Math.abs(metrics.boxH - metrics.scaledH) / 2;

  const apply = (value: number, limit: number) => {
    const overflow = Math.abs(value) - limit;
    if (overflow <= 0) return value;
    return Math.sign(value) * (limit + overflow * damp);
  };

  return { x: apply(x, limitX), y: apply(y, limitY) };
}

/**
 * 图片区：滚轮 / 加减号缩放 0.2×–5×、拖拽平移（带弹性边界）、双击复位（`06-界面规格.md` §8）。
 */
export function ViewerImage({
  artworkKey,
  src,
  zoomKey,
  webm,
  isR18,
  pageIndex,
  pageCount,
  onPageChange,
  onPrevArtwork,
  onNextArtwork,
  canPrevArtwork,
  canNextArtwork,
  loading = false,
  loadingIndicator,
  onError,
  error = false,
  onRetry,
  ref,
  stageRef,
  blocked,
  previewing,
  showPreviewHint,
  thumbnail,
}: ViewerImageProps) {
  const [scale, setScale] = useState(1);
  const [offset, setOffset] = useState({ x: 0, y: 0 });
  const [settling, setSettling] = useState(false);

  const imgRef = useRef<HTMLImageElement>(null);
  const videoRef = useRef<HTMLVideoElement>(null);
  useEffect(() => {
    const video = videoRef.current;
    if (!video || !src) return;
    video.src = src;
    return () => {
      video.pause();
      video.removeAttribute("src");
      video.load();
    };
  }, [src, webm]);
  const dragOrigin = useRef<{ x: number; y: number } | null>(null);
  const metricsRef = useRef<Metrics | null>(null);
  // 松手回弹时需要用「当前真实偏移」，而 state 在闭包里是渲染快照
  const offsetRef = useRef(offset);
  offsetRef.current = offset;

  const measure = () => {
    const img = imgRef.current ?? videoRef.current;
    const box = stageRef.current;
    if (!img || !box) return null;
    const imgRect = img.getBoundingClientRect();
    const boxRect = box.getBoundingClientRect();
    return {
      scaledW: imgRect.width,
      scaledH: imgRect.height,
      boxW: boxRect.width,
      boxH: boxRect.height,
    };
  };

  const scaleRef = useRef(1);
  const reset = () => {
    dragOrigin.current = null;
    setSettling(false);
    scaleRef.current = 1;
    setScale(1);
    setOffset({ x: 0, y: 0 });
  };

  // 鼠标位置与图片中心都以画布中心为原点。连续滚轮事件可在同一帧内到达。
  const zoomBy = (factor: number, event?: WheelEvent) => {
    const current = scaleRef.current;
    const next = Math.min(MAX_SCALE, Math.max(MIN_SCALE, current * factor));
    if (current === next) return;
    if (Math.abs(next - 1) < 1e-6) {
      reset();
      return;
    }
    const box = stageRef.current?.getBoundingClientRect();
    const x = event && box ? event.clientX - box.left - box.width / 2 : 0;
    const y = event && box ? event.clientY - box.top - box.height / 2 : 0;
    const ratio = next / current;
    dragOrigin.current = null;
    setSettling(false);
    scaleRef.current = next;
    setScale(next);
    setOffset((old) => ({
      x: x + (old.x - x) * ratio,
      y: y + (old.y - y) * ratio,
    }));
  };

  useImperativeHandle(ref, () => ({
    zoomIn: () => {
      if (src) zoomBy(ZOOM_STEP);
    },
    zoomOut: () => {
      if (src) zoomBy(1 / ZOOM_STEP);
    },
  }));

  // 默认换源即复位，在线大图和同页原图共用一个缩放标识。
  const resetKey = zoomKey ?? src;
  useLayoutEffect(() => {
    reset();
    metricsRef.current = null;
  }, [resetKey]);

  // 新 transform 写入后、浏览器绘制前校正边界，避免先越界再跳回。
  useLayoutEffect(() => {
    const metrics = measure();
    if (!metrics) return;
    metricsRef.current = metrics;
    setOffset((current) => {
      const bounded = clampOffset(current.x, current.y, metrics, 0);
      return bounded.x === current.x && bounded.y === current.y ? current : bounded;
    });
  }, [scale]);

  // 窗口缩放和检视栏切换都会改变画布尺寸。
  useEffect(() => {
    const box = stageRef.current;
    if (!box) return;
    const observer = new ResizeObserver(() => {
      const metrics = measure();
      if (!metrics) return;
      metricsRef.current = metrics;
      setOffset((current) => clampOffset(current.x, current.y, metrics, 0));
    });
    observer.observe(box);
    return () => observer.disconnect();
  }, [stageRef]);

  // 回弹动画结束后关掉过渡，避免影响正常拖动的手感
  useEffect(() => {
    if (!settling) return;
    const timer = setTimeout(() => setSettling(false), SETTLE_MS);
    return () => clearTimeout(timer);
  }, [settling]);

  const wheelPages = useUi((state) => state.wheelPages);
  const lastStep = useRef(-Infinity);
  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const wheel = (event: WheelEvent) => {
      // Ctrl + 滚轮在 WebView 中也能缩放整页，只接管预览区域。
      event.preventDefault();
      if (!event.deltaY || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
      if (wheelPages === event.ctrlKey) {
        if (src) zoomBy(event.deltaY < 0 ? ZOOM_STEP : 1 / ZOOM_STEP, event);
        return;
      }
      // 触控板的惯性事件可能跨越换图，保留上次滚动时间，直到连续事件结束。
      const elapsed = event.timeStamp - lastStep.current;
      lastStep.current = event.timeStamp;
      if (elapsed < 120 || pageCount <= 1) return;
      const next = pageIndex + Math.sign(event.deltaY);
      if (next >= 0 && next < pageCount) onPageChange(next);
    };
    stage.addEventListener("wheel", wheel, { passive: false });
    return () => stage.removeEventListener("wheel", wheel);
  }, [stageRef, src, wheelPages, pageIndex, pageCount, onPageChange]);

  const onPointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
    // 1:1 原尺寸时图片正好贴合，没有可拖动的余量；缩放比不等于 1 就能拖
    if (event.button !== 0 || (event.target as Element).closest("button")) return;
    stageRef.current?.focus({ preventScroll: true });
    if (!src || scale === 1) return;
    metricsRef.current = measure();
    dragOrigin.current = { x: event.clientX - offset.x, y: event.clientY - offset.y };
    event.currentTarget.setPointerCapture(event.pointerId);
  };

  const onPointerMove = (event: React.PointerEvent<HTMLDivElement>) => {
    const origin = dragOrigin.current;
    const metrics = metricsRef.current;
    if (!origin || !metrics) return;

    const raw = { x: event.clientX - origin.x, y: event.clientY - origin.y };
    setOffset(clampOffset(raw.x, raw.y, metrics, OVERSCROLL_DAMP));
  };

  const onPointerUp = () => {
    const origin = dragOrigin.current;
    dragOrigin.current = null;
    if (!origin) return;

    const metrics = metricsRef.current;
    if (!metrics) return;

    // 松手时把橡皮筋拉回硬边界，并启用过渡做回弹
    const settled = clampOffset(offsetRef.current.x, offsetRef.current.y, metrics, 0);
    if (settled.x !== offsetRef.current.x || settled.y !== offsetRef.current.y) {
      setSettling(true);
      setOffset(settled);
    }
  };

  const mediaStyle = {
    transform: `translate(${offset.x}px, ${offset.y}px) scale(${scale})`,
    transition: settling ? "transform var(--dur-overlay) var(--ease)" : "none",
    cursor: scale === 1 ? (webm ? "pointer" : "default") : "grab",
  };
  const showSafetyNotice = showPreviewHint && Boolean(src && blocked && !previewing);

  return (
    <div className="viewer-media">
      <div ref={stageRef} tabIndex={0} role="region" aria-label="作品预览" className="viewer-stage"
        style={{ gridTemplate: "minmax(0, 1fr) / minmax(0, 1fr)" }} onPointerDown={onPointerDown}
        onPointerMove={onPointerMove} onPointerUp={onPointerUp} onPointerCancel={onPointerUp} onDoubleClick={reset}>
        {src && webm ? (
          <video key={src} ref={videoRef} autoPlay loop muted playsInline
            data-r18={isR18 || undefined} data-viewer-preview={previewing || undefined}
            className="viewer-primary-image select-none" style={mediaStyle}
            onLoadedMetadata={() => { metricsRef.current = measure(); }}
            onError={onError} aria-label="WebM 动图，点击暂停或播放"
            onClick={({ currentTarget }) => {
              if (currentTarget.paused) {
                void currentTarget.play().catch((err) => {
                  if (videoRef.current === currentTarget && err?.name !== "AbortError") onError?.();
                });
              } else currentTarget.pause();
            }} />
        ) : src ? (
          <img key={src} ref={imgRef} src={src} data-r18={isR18 || undefined} data-viewer-preview={previewing || undefined}
            alt="" draggable={false} onError={onError} onLoad={() => { metricsRef.current = measure(); }}
            className="viewer-primary-image select-none"
            style={mediaStyle} />
        ) : error ? (
          <Button onClick={onRetry}>{webm ? "WebM 播放失败，重试" : "图片加载失败，重试"}</Button>
        ) : loadingIndicator ? null : loading ? (
          <span className="inline-flex items-center gap-2 text-label" role="status"><Loader2 size={18} className="animate-spin" /> 加载中…</span>
        ) : (
          <p className="text-body">无图片</p>
        )}

        {(showSafetyNotice || loadingIndicator) && (
          <div className="viewer-stage-status">
            {showSafetyNotice && (
              <div className="viewer-safety-notice" role="status">
                <strong>安全模式已开启</strong>
                <span>按住 <kbd>C</kbd> 临时预览，松开恢复模糊</span>
              </div>
            )}
            {loadingIndicator}
          </div>
        )}
        {showPreviewHint && previewing && <p className="viewer-preview-notice" role="status">松开 C 键恢复模糊</p>}

        <button type="button" className="viewer-nav absolute left-5 top-1/2 -translate-y-1/2"
          onClick={onPrevArtwork} disabled={!canPrevArtwork} aria-label="上一个作品" title="上一个作品">
          <ChevronLeft size={19} />
        </button>
        <button type="button" className="viewer-nav absolute right-5 top-1/2 -translate-y-1/2"
          onClick={onNextArtwork} disabled={!canNextArtwork} aria-label="下一个作品" title="下一个作品">
          <ChevronRight size={19} />
        </button>
      </div>
      <div className="viewer-bottom">
        {pageCount > 1 && (
          <PageNavigation key={artworkKey} page={pageIndex} count={pageCount}
            thumbnail={thumbnail} onChange={onPageChange} />
        )}
        <div className="viewer-zoom" aria-label="图片缩放">
          <IconButton label="缩小图片" disabled={!src || scale <= MIN_SCALE} onClick={() => zoomBy(1 / ZOOM_STEP)}>
            <Minus size={16} />
          </IconButton>
          <button type="button" className="quiet-link tabular-nums" aria-label="适应窗口" disabled={!src} onClick={reset}>
            {scale === 1 ? "适应窗口" : `${Math.round(scale * 100)}%`}
          </button>
          <IconButton label="放大图片" disabled={!src || scale >= MAX_SCALE} onClick={() => zoomBy(ZOOM_STEP)}>
            <Plus size={16} />
          </IconButton>
        </div>
      </div>
    </div>
  );
}
