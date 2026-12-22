import { useLayoutEffect, useMemo, useRef, useState, type ReactElement } from "react";

import { layoutWall, visibleCards, type WallSize } from "../../lib/wallLayout";
import type { Layout } from "../../stores/ui";

const SCROLL_STEP = 240;
const OVERSCAN = 480;

interface ArtworkWallProps<T> {
  items: T[];
  layout: Layout;
  aspectRatio: (item: T) => number | undefined;
  renderCard: (item: T) => ReactElement;
}

export function ArtworkWall<T>({ items, layout, aspectRatio, renderCard }: ArtworkWallProps<T>) {
  const containerRef = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState<WallSize | null>(null);
  const [range, setRange] = useState({ start: 0, end: 0 });
  const [focused, setFocused] = useState(-1);
  const previous = useRef<{ items: T[]; wall: ReturnType<typeof layoutWall> } | null>(null);
  const scrollOffset = useRef(0);

  useLayoutEffect(() => {
    const element = containerRef.current;
    const root = element?.closest<HTMLElement>(".view-scroll");
    if (!element || !root) return;

    const updateRange = (event?: Event) => {
      // 多个分页共享滚动容器，隐藏期间保留上一次测量，供切回时恢复滚动位置。
      if (!element.clientWidth) return;
      const offset = root.getBoundingClientRect().top - element.getBoundingClientRect().top;
      if (event) scrollOffset.current = offset;
      const start = Math.floor(offset / SCROLL_STEP) * SCROLL_STEP - OVERSCAN;
      const end = Math.ceil((offset + root.clientHeight) / SCROLL_STEP) * SCROLL_STEP + OVERSCAN;
      setRange((old) => old.start === start && old.end === end ? old : { start, end });
    };
    const measure = () => {
      const width = element.getBoundingClientRect().width;
      if (!width) return;
      const style = getComputedStyle(element);
      const gap = parseFloat(style.columnGap);
      // 网格和骨架屏共用 CSS 断点。瀑布流沿用最小列宽 210px。
      const columns = layout === "grid" ? style.gridTemplateColumns.split(" ").length
        : Math.max(1, Math.floor((width + gap) / (210 + gap)));
      const caption = parseFloat(style.getPropertyValue("--wall-caption"));
      setSize((old) => old && old.width === width && old.columns === columns && old.gap === gap && old.caption === caption
        ? old : { width, columns, gap, caption });
      updateRange();
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    observer.observe(root);
    root.addEventListener("scroll", updateRange, { passive: true });
    window.addEventListener("resize", measure);
    return () => {
      observer.disconnect();
      root.removeEventListener("scroll", updateRange);
      window.removeEventListener("resize", measure);
    };
  }, [layout]);

  const wall = useMemo(() => size && layoutWall(items, layout, size, aspectRatio), [items, layout, size, aspectRatio]);
  useLayoutEffect(() => {
    const prior = previous.current;
    previous.current = wall && { items, wall };
    const element = containerRef.current;
    const root = element?.closest<HTMLElement>(".view-scroll");
    if (!element?.clientWidth || !root || !wall) return;
    // 列表缩短时浏览器会先限制 scrollTop，定位必须使用上次滚动的偏移量。
    const offset = scrollOffset.current;
    const current = root.getBoundingClientRect().top - element.getBoundingClientRect().top;
    scrollOffset.current = current;
    if (prior?.items !== items || prior.wall === wall || offset <= 0) return;
    const anchor = visibleCards(prior.wall, offset, offset + root.clientHeight)
      .find((card) => card.top >= offset);
    if (!anchor) return;
    const delta = wall.positions[anchor.index].top - anchor.top;
    root.scrollTop += offset + delta - current;
    const next = root.getBoundingClientRect().top - element.getBoundingClientRect().top;
    scrollOffset.current = next;
    setRange({ start: next - OVERSCAN, end: next + root.clientHeight + OVERSCAN });
  }, [wall, items]);

  return (
    <div ref={containerRef} className="grid-wall virtual-wall" style={{ height: wall?.height }}>
      {wall && visibleCards(wall, range.start, range.end, focused).map(({ index, top, left }) => {
        const card = renderCard(items[index]);
        return (
          <div key={card.key ?? index} className="absolute" style={{ top, left, width: wall.cardWidth }}
            onFocusCapture={() => setFocused(index)} onBlurCapture={() => setFocused(-1)}>
            {card}
          </div>
        );
      })}
    </div>
  );
}
