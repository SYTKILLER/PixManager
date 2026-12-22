import type { OnlineContentFilters, OnlineIllust, TriState } from "../types/ipc";

export const ONLINE_CONTENT_FILTER_DEFAULTS: OnlineContentFilters = { r18: "all", ai: "all" };

function matchesFilter(filter: TriState, marked: boolean) {
  return filter === "all" || marked === (filter === "only");
}

export function matchesOnlineContentFilters(
  item: Pick<OnlineIllust, "is_r18" | "ai_type">,
  filters: OnlineContentFilters,
) {
  return matchesFilter(filters.r18, item.is_r18) && matchesFilter(filters.ai, item.ai_type === 2);
}
