import type { OnlineIllust } from "../../types/ipc";

/**
 * 展开态相关推荐的双列瀑布流。
 *
 * 卡片高度只由原图 width / height 推出来：图片区按原比例预留空间，
 * 解码完成后不会再改变布局；标题浮层绝对定位在图上，不参与高度计算。
 * 每张卡按顺序放进当前较矮的那一列，两列底边尽量齐平。
 * 这里只做纯布局计算，方便离线核验。
 */

export const MASONRY_COLUMNS = 2;
/** 与展开面板的 gap-x-3 一致 */
export const MASONRY_GAP_X = 12;
/** 卡片之间的纵向间距，与两列之间的横向间距保持一致 */
export const MASONRY_GAP_Y = 12;
/** 尺寸缺失时的占位比例（4:5），图片以 contain 显示，不强行裁切 */
export const FALLBACK_RATIO = 4 / 5;
/** 极端比例会撑出超长卡片，按这个范围兜底 */
const MIN_RATIO = 0.2;
const MAX_RATIO = 5;

export interface MasonryCardLayout {
  /** 在响应里的顺序，用来核验阅读顺序 */
  index: number;
  column: number;
  /** CSS grid 行号（1 起） */
  rowStart: number;
  rowSpan: number;
  ratio: number;
  /** 尺寸缺失或异常：使用占位比例并以 contain 显示 */
  fallback: boolean;
  /** 预估卡片高度（只有图片区；标题浮层不占高度） */
  height: number;
}

export interface MasonryLayout {
  cards: MasonryCardLayout[];
  /** 两列中较高一列的内容高度 */
  height: number;
}

/** 原图比例；异常尺寸退回 4:5，极端比例收进可用范围 */
export function imageAspect(width: number, height: number): { ratio: number; fallback: boolean } {
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
    return { ratio: FALLBACK_RATIO, fallback: true };
  }
  const ratio = width / height;
  if (!Number.isFinite(ratio) || ratio <= 0) {
    return { ratio: FALLBACK_RATIO, fallback: true };
  }
  if (ratio < MIN_RATIO) return { ratio: MIN_RATIO, fallback: true };
  if (ratio > MAX_RATIO) return { ratio: MAX_RATIO, fallback: true };
  return { ratio, fallback: false };
}

/**
 * 按「当前较矮列」排布。两列高度相同时优先左列，保证同样的输入总是得到
 * 同样的结果；DOM 顺序保持响应顺序，键盘与读屏仍按原列表顺序走。
 */
export function masonryLayout(items: OnlineIllust[], width: number): MasonryLayout {
  if (items.length === 0) return { cards: [], height: 0 };

  const contentWidth = Number.isFinite(width) && width > 0 ? width : 320;
  const columnWidth = Math.max(
    1,
    (contentWidth - MASONRY_GAP_X * (MASONRY_COLUMNS - 1)) / MASONRY_COLUMNS,
  );
  const bottoms = new Array<number>(MASONRY_COLUMNS).fill(0);

  const cards = items.map((item, index) => {
    const { ratio, fallback } = imageAspect(item.width, item.height);
    const height = columnWidth / ratio;

    let column = 0;
    for (let candidate = 1; candidate < MASONRY_COLUMNS; candidate += 1) {
      if (bottoms[candidate] < bottoms[column]) column = candidate;
    }
    const top = bottoms[column];
    bottoms[column] = top + height + MASONRY_GAP_Y;

    return {
      index,
      column,
      rowStart: Math.round(top) + 1,
      rowSpan: Math.max(1, Math.ceil(height)),
      ratio,
      fallback,
      height,
    };
  });

  return { cards, height: Math.max(...bottoms) - MASONRY_GAP_Y };
}