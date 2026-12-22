import { useEffect, useLayoutEffect, useRef, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";

const visible = 5;
const step = 3;

interface Props {
  sheetOpen: boolean;
  start: number;
  count: number;
  page: number;
  thumbnail?: (page: number) => ReactNode;
  onBrowse: Dispatch<SetStateAction<number>>;
  onSelect: (page: number) => void;
}

interface Preview {
  index: number;
  src: string;
  r18?: string;
  left: number;
  width: number;
}

function useThumbnailPreview(strip: React.RefObject<HTMLDivElement | null>, disabled: boolean, page: number) {
  const [preview, setPreview] = useState<Preview | null>(null);

  useLayoutEffect(() => {
    if (disabled) return;
    const el = strip.current!;
    const media = el.closest(".viewer-media")!;
    let timer: number | undefined;
    let target: HTMLButtonElement | null = null;
    let expanded = false;
    let ready = false;
    let scrolling = false;
    let x = 0, y = 0;

    const reset = () => {
      clearTimeout(timer);
      target = null;
      ready = expanded = scrolling = false;
      setPreview(null);
    };
    const show = () => {
      if (!ready || !target || !el.contains(target)) return;
      const img = target.querySelector("img");
      if (!img?.naturalWidth) {
        setPreview(null);
        return;
      }
      // Reuse the resolved thumbnail and its safety marker, never the main image.
      const button = target.getBoundingClientRect();
      const bounds = media.getBoundingClientRect();
      const stripRect = el.getBoundingClientRect();
      // Keep the image above the strip with a small gap.
      const height = Math.min(bounds.height * 0.7, stripRect.top - bounds.top - 12);
      if (height <= 0) {
        setPreview(null);
        return;
      }
      const width = Math.min(400, bounds.width * 0.9, height * img.naturalWidth / img.naturalHeight);
      const half = width / 2 + 2;
      const center = Math.max(bounds.left + half, Math.min(bounds.right - half, button.left + button.width / 2));
      expanded = true;
      setPreview({
        index: Number(target.dataset.page), src: img.currentSrc || img.src, r18: img.dataset.r18,
        left: center - stripRect.left, width,
      });
    };
    const locate = (x: number, y: number) => {
      const button = document.elementFromPoint(x, y)?.closest("button");
      return button && el.contains(button) ? button : null;
    };
    const move = (event: PointerEvent) => {
      if (event.pointerType !== "mouse" || event.buttons) return;
      x = event.clientX;
      y = event.clientY;
      if (scrolling) return;
      const button = locate(x, y);
      if (button === target) return;
      clearTimeout(timer);
      target = button;
      ready = false;
      if (!button) {
        timer = window.setTimeout(reset, 80);
        return;
      }
      timer = window.setTimeout(() => { ready = true; show(); }, expanded ? 60 : 250);
    };
    const wheel = (event: WheelEvent) => {
      reset();
      scrolling = true;
      x = event.clientX;
      y = event.clientY;
      // The row may have moved under a stationary pointer.
      timer = window.setTimeout(() => {
        scrolling = false;
        target = locate(x, y);
        ready = true;
        show();
      }, 300);
    };
    const leave = () => {
      if (scrolling) return reset();
      target = null;
      clearTimeout(timer);
      timer = window.setTimeout(reset, 80);
    };
    const events = new AbortController();
    const { signal } = events;
    el.addEventListener("pointermove", move, { signal });
    el.addEventListener("pointerleave", leave, { signal });
    el.addEventListener("pointerdown", reset, { signal });
    el.addEventListener("click", reset, { signal });
    el.addEventListener("wheel", wheel, { passive: true, signal });
    el.addEventListener("load", event => {
      if (event.target instanceof HTMLImageElement && target?.contains(event.target)) show();
    }, { capture: true, signal });
    window.addEventListener("blur", reset, { signal });
    const resize = new ResizeObserver(show);
    resize.observe(media);
    return () => {
      events.abort();
      resize.disconnect();
      reset();
    };
  }, [strip, disabled, page]);

  return preview;
}

export function ThumbnailStrip({ sheetOpen, start, page, count, thumbnail, onBrowse, onSelect }: Props) {
  const strip = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; start: number; moved: boolean } | null>(null);
  const max = Math.max(0, count - visible);
  const [loadedStart, setLoadedStart] = useState(start);
  const [dragging, setDragging] = useState(false);
  const preview = useThumbnailPreview(strip, sheetOpen || dragging, page);
  const range = `${start + 1}–${start + visible} 页`;

  // Keep overlapping images mounted, but skip requests for pages we scroll past.
  useEffect(() => {
    if (loadedStart === start) return;
    const timer = setTimeout(() => setLoadedStart(start), 90);
    return () => clearTimeout(timer);
  }, [start, loadedStart]);

  useLayoutEffect(() => {
    if (!max) return;
    const el = strip.current!;
    let pixels = 0;
    let last = 0;
    const wheel = (event: WheelEvent) => {
      event.preventDefault();
      const delta = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.deltaY;
      if (event.timeStamp - last > 180 || pixels * delta < 0) pixels = 0;
      last = event.timeStamp;
      pixels += event.deltaMode ? Math.sign(delta) * 100 : delta;
      const pages = Math.trunc(pixels * step / 100);
      if (!pages) return;
      pixels -= pages * 100 / step;
      onBrowse(current => Math.max(0, Math.min(max, current + pages)));
    };
    el.addEventListener("wheel", wheel, { passive: false });
    return () => el.removeEventListener("wheel", wheel);
  }, [max, onBrowse]);

  const previous = useRef(start);
  useLayoutEffect(() => {
    const shift = start - previous.current;
    previous.current = start;
    if (!shift || Math.abs(shift) >= visible || dragging || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const row = strip.current!.firstElementChild as HTMLElement;
    const offset = shift * (row.children[1].getBoundingClientRect().left - row.children[0].getBoundingClientRect().left);
    const animation = row.animate([{ transform: `translateX(${offset}px)` }, { transform: "none" }],
      { duration: 130, easing: "ease-out" });
    return () => animation.cancel();
  }, [start, dragging]);

  return (
    <div className="viewer-strip" ref={strip} onDragStart={event => event.preventDefault()}>
      <div className="viewer-strip-row"
        onPointerDown={event => {
          if (!max || event.button !== 0 || !event.isPrimary) return;
          drag.current = { x: event.clientX, start, moved: false };
        }}
        onPointerMove={event => {
          const from = drag.current;
          if (!from || !(event.buttons & 1)) return;
          const dx = from.x - event.clientX;
          if (!from.moved && Math.abs(dx) < 6) return;
          from.moved = true;
          event.currentTarget.setPointerCapture(event.pointerId);
          setDragging(true);
          onBrowse(Math.max(0, Math.min(max, from.start + Math.round(dx * visible / event.currentTarget.clientWidth))));
        }}
        onLostPointerCapture={() => { drag.current = null; setDragging(false); }}
        onPointerUp={() => { drag.current = null; setDragging(false); }}>
        {Array.from({ length: Math.min(visible, count) }, (_, i) => start + i).map(index => (
          <button key={index} data-page={index} type="button" className="viewer-thumbnail" aria-label={`第 ${index + 1} 页`}
            aria-current={index === page ? "page" : undefined} onClick={() => onSelect(index)}>
            <span aria-hidden="true">{index + 1}</span>
            {index >= loadedStart && index < loadedStart + visible && thumbnail?.(index)}
          </button>
        ))}
      </div>
      {preview && preview.index >= start && preview.index < start + visible && (
        <div className="viewer-thumbnail-preview" aria-hidden="true"
          style={{ left: preview.left, width: preview.width }}>
          <img key={preview.src} src={preview.src} data-r18={preview.r18} alt="" />
        </div>
      )}
      {max > 0 && (
        <div className="viewer-strip-track">
          <input type="range" min={0} max={max} value={start} aria-label="浏览缩略图" aria-valuetext={range}
            style={{ "--thumb-width": visible / count * 100 + "%" } as React.CSSProperties}
            onChange={event => onBrowse(event.currentTarget.valueAsNumber)}
            onPointerDown={() => setDragging(true)}
            onPointerUp={event => { setDragging(false); event.currentTarget.blur(); }}
            onPointerCancel={() => setDragging(false)}
            onKeyDown={event => { if (event.key === "Escape") event.currentTarget.blur(); }} />
          <span aria-hidden="true">{range}</span>
        </div>
      )}
    </div>
  );
}
