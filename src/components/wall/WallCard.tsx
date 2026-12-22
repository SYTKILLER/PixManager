import { BookOpen, Check, Layers, RotateCw } from "lucide-react";
import { useEffect, useRef, useState, type CSSProperties, type MouseEventHandler, type ReactNode, type Ref } from "react";

import type { Layout } from "../../stores/ui";
import { BadgeRow, type BadgeRowProps } from "../viewer/info";

interface WallCardProps {
  cardRef?: Ref<HTMLDivElement>;
  layout: Layout;
  rank?: number;
  title: string;
  author?: string;
  stats?: ReactNode;
  src: string | null;
  aspectRatio?: number;
  onImageLoad?: () => void;
  onImageError?: () => void;
  onImageStatus?: (status: "display_failed" | "recovered" | "exhausted", attempt: number) => void;
  onRetryImage?: () => void;
  badges: BadgeRowProps;
  actions?: ReactNode;
  selected?: boolean;
  onSelect?: () => void;
  onOpen?: () => void;
  onContextMenu?: MouseEventHandler<HTMLDivElement>;
}

const localRetryDelays = [200, 800];
let revision = Date.now();

function OnlineThumbnail({ src, r18, style, onLoad, onError, onStatus }: {
  src: string;
  r18?: boolean;
  style: CSSProperties;
  onLoad?: () => void;
  onError: () => void;
  onStatus: WallCardProps["onImageStatus"];
}) {
  const image = useRef<HTMLImageElement>(null);
  const timer = useRef<number | undefined>(undefined);
  const [attempt, setAttempt] = useState({ index: 0, url: src });
  useEffect(() => () => window.clearTimeout(timer.current), []);

  return (
    <img
      key={attempt.index}
      ref={image}
      src={attempt.url}
      data-r18={r18 || undefined}
      alt=""
      loading="eager"
      decoding="async"
      className="online-tile-img"
      style={style}
      onLoad={({ currentTarget }) => {
        if (image.current !== currentTarget || currentTarget.dataset.loaded) return;
        window.clearTimeout(timer.current);
        timer.current = undefined;
        currentTarget.style.visibility = "";
        currentTarget.dataset.loaded = "true";
        onLoad?.();
        if (attempt.index > 0) onStatus?.("recovered", attempt.index);
      }}
      onError={({ currentTarget }) => {
        if (image.current !== currentTarget || currentTarget.dataset.loaded || timer.current !== undefined) return;
        currentTarget.style.visibility = "hidden";
        const delay = localRetryDelays[attempt.index];
        if (delay === undefined) {
          onStatus?.("exhausted", attempt.index);
          onError();
          return;
        }
        if (attempt.index === 0) onStatus?.("display_failed", 0);
        // src 是后端返回的本地资源。先重建节点，再绕过 WebView 的同地址缓存。
        timer.current = window.setTimeout(() => {
          timer.current = undefined;
          if (image.current !== currentTarget || currentTarget.dataset.loaded) return;
          const index = attempt.index + 1;
          const url = index === 1 ? src : src + (src.includes("?") ? "&" : "?") + "v=" + ++revision;
          setAttempt({ index, url });
        }, delay);
      }}
    />
  );
}

export function WallCard({
  cardRef, layout, rank, title, author, stats, src, aspectRatio, onImageLoad, onImageError, onImageStatus, onRetryImage,
  badges, actions, selected = false, onSelect, onOpen, onContextMenu,
}: WallCardProps) {
  const grid = layout === "grid";
  const imageStyle: CSSProperties = {
    position: "absolute", inset: 0, width: "100%", height: "100%",
    objectFit: grid || aspectRatio !== undefined ? "cover" : "contain",
  };
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const meta = (
    <span className="flex items-center gap-2 text-label">
      <span className="truncate-1 flex-1">{author}</span>
      {stats && <span className="shrink-0">{stats}</span>}
    </span>
  );
  const media = (
    <>
      {src && src !== failedSrc ? (
        onImageError ? (
          <OnlineThumbnail key={src} src={src} r18={badges.r18} style={imageStyle}
            onLoad={onImageLoad} onError={onImageError} onStatus={onImageStatus} />
        ) : (
          <img src={src} data-r18={badges.r18 || undefined} alt="" loading="lazy" decoding="async"
            onError={() => setFailedSrc(src)} style={imageStyle} />
        )
      ) : onRetryImage ? (
        <button
          type="button"
          className="wall-tile-placeholder absolute inset-0 z-[2] h-full border-0 bg-transparent p-0"
          aria-label="图片加载失败，点击重试"
          title="图片加载失败，点击重试"
          onClick={(event) => {
            event.stopPropagation();
            onRetryImage();
          }}
        >
          <RotateCw size={14} />
        </button>
      ) : (
        <span className="wall-tile-placeholder absolute inset-0 h-full">
          {onImageError ? null : "无缩略图"}
        </span>
      )}
      <div className={`absolute left-1.5 top-1.5 flex items-start gap-1${onSelect ? " wall-selectable-badges" : ""}`}>
        {rank !== undefined && <span className="badge badge-rank tabular-nums" aria-label={`第 ${rank} 位`}>{String(rank).padStart(2, "0")}</span>}
        <BadgeRow {...badges} pages={grid ? undefined : badges.pages} className="gap-1" />
      </div>
      {actions && (
        <div className="wall-actions absolute right-1.5 top-1.5 z-[2] flex gap-1.5">
          {actions}
        </div>
      )}
      {onSelect && (
        <button type="button" className="wall-check absolute left-1.5 top-1.5 z-[2]"
          data-checked={selected} role="checkbox" aria-checked={selected} aria-label="选择此作品" onClick={onSelect}>
          {selected && <Check size={14} aria-hidden="true" />}
        </button>
      )}
    </>
  );

  return (
    <div
      ref={cardRef}
      className={grid ? "wall-card" : "wall-tile"}
      style={grid ? undefined : { aspectRatio: aspectRatio ?? 0.75 }}
      data-selected={selected}
      onContextMenu={onContextMenu}
    >
      <button
        type="button"
        className="wall-open"
        title={title}
        aria-label={title}
        onClick={(event) => {
          if (onSelect && (event.ctrlKey || event.metaKey)) onSelect();
          else onOpen?.();
        }}
        onKeyDown={(event) => {
          if (event.key !== " " || !onSelect) return;
          event.preventDefault();
          if (!event.repeat) onSelect();
        }}
      />
      {grid ? (
        <>
          <div className="relative aspect-square overflow-hidden rounded-thumb bg-surface-2">{media}</div>
          <div className="mt-1.5">
            <div className="flex items-center justify-between gap-2">
              <p className="truncate-1 text-control-title">{title}</p>
              {badges.pages != null && (badges.manga || badges.pages > 1) && (
                <span className="flex shrink-0 items-center gap-1 text-label text-text-2 tabular-nums" title={`${badges.manga ? "漫画 · " : ""}${badges.pages} 页`}>
                  {badges.manga ? <BookOpen size={12} aria-label="漫画" /> : <Layers size={12} aria-hidden="true" />} {badges.pages}
                </span>
              )}
            </div>
            {(author || stats) && <div className="text-text-2">{meta}</div>}
          </div>
        </>
      ) : (
        <>
          {media}
          <div className="wall-tile-title">
            <div className="truncate-1">{title}</div>
            {stats && meta}
          </div>
        </>
      )}
    </div>
  );
}

export function WallAction({ label, active, danger, onClick, children }: {
  label: string;
  active?: boolean;
  danger?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      className={danger ? "wall-action wall-action-danger" : "wall-action"}
      title={label}
      aria-label={label}
      aria-pressed={active}
      style={active ? { color: "var(--color-accent-text)", borderColor: "var(--color-accent)" } : undefined}
      onClick={(event) => {
        event.stopPropagation();
        onClick();
      }}
    >
      {children}
    </button>
  );
}
