import type { Layout } from "../stores/ui";

interface Position {
  index: number;
  left: number;
  top: number;
  bottom: number;
}

export interface WallSize {
  width: number;
  columns: number;
  gap: number;
  caption: number;
}

/** 每列按纵坐标排列。滚动只查索引，不重新分列或遍历所有作品。 */
export function layoutWall<T>(items: T[], layout: Layout, size: WallSize, ratio: (item: T) => number | undefined) {
  const { columns, width, gap, caption } = size;
  const cardWidth = (width - (columns - 1) * gap) / columns;
  const lanes = Array.from({ length: columns }, (): Position[] => []);
  const heights = Array<number>(columns).fill(0);
  const positions = items.map((item, index) => {
    let lane = index % columns;
    let height = cardWidth + caption;
    if (layout === "masonry") {
      lane = 0;
      for (let i = 1; i < columns; i++) {
        if (heights[i] < heights[lane]) lane = i;
      }
      const aspect = ratio(item);
      height = cardWidth / (aspect && aspect > 0 && Number.isFinite(aspect) ? aspect : 0.75);
    }
    const top = heights[lane];
    const position = { index, left: lane * (cardWidth + gap), top, bottom: top + height };
    heights[lane] = position.bottom + gap;
    lanes[lane].push(position);
    return position;
  });
  return { lanes, positions, cardWidth, height: Math.max(0, Math.max(...heights) - gap) };
}

export function visibleCards(wall: ReturnType<typeof layoutWall>, start: number, end: number, focused = -1) {
  const visible: Position[] = [];
  for (const lane of wall.lanes) {
    let left = 0;
    let right = lane.length;
    while (left < right) {
      const mid = Math.floor((left + right) / 2);
      if (lane[mid].bottom < start) left = mid + 1;
      else right = mid;
    }
    for (let i = left; i < lane.length && lane[i].top <= end; i++) visible.push(lane[i]);
  }
  // 保留键盘焦点，避免滚动回收卡片时焦点跳回页面顶部。
  const pinned = wall.positions[focused];
  if (pinned && (pinned.bottom < start || pinned.top > end)) visible.push(pinned);
  return visible.sort((a, b) => a.index - b.index);
}
