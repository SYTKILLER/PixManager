/** Pixiv 官方榜单模式。key 直接作为 `/v1/illust/ranking?mode=` 的参数值。 */
export const RANK_MODES = [
  { key: "day", label: "日榜" },
  { key: "day_manga", label: "漫画日榜" },
  { key: "day_male", label: "男性向日榜" },
  { key: "day_female", label: "女性向日榜" },
  { key: "week", label: "周榜" },
  { key: "week_original", label: "原创周榜" },
  { key: "week_rookie", label: "新人周榜" },
  { key: "month", label: "月榜" },
  { key: "day_r18", label: "R18 日榜" },
  { key: "week_r18", label: "R18 周榜" },
  { key: "week_r18g", label: "R18G 周榜" },
] as const;

export type RankMode = (typeof RANK_MODES)[number]["key"];

export const RANK_MODE_LABELS: Record<string, string> = Object.fromEntries(
  RANK_MODES.map(({ key, label }) => [key, label]),
);

/** 默认显示的三个榜单，和以前的行为一致 */
export const DEFAULT_RANK_MODES: RankMode[] = ["day", "week", "month"];

export function isRankMode(value: string): value is RankMode {
  return RANK_MODES.some(({ key }) => key === value);
}