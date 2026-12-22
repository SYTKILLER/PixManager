import type { ComponentType } from "react";

import type { OnlineViewKey } from "../../stores/ui";
import { Bookmarks } from "./Bookmarks";
import { HistoryView } from "./HistoryView";
import { Downloads } from "./Downloads";
import { Following } from "./Following";
import { FollowingUsers } from "./FollowingUsers";
import { Mine } from "./Mine";
import { Ranking } from "./Ranking";
import { Recommended } from "./Recommended";
import { SearchView } from "./SearchView";

/** 在线模式的分区视图表，与 `OnlineViewKey` 一一对应 */
export const ONLINE_VIEWS: Record<OnlineViewKey, ComponentType> = {
  recommended: Recommended,
  ranking: Ranking,
  following: Following,
  followingUsers: FollowingUsers,
  search: SearchView,
  bookmarks: Bookmarks,
  mine: Mine,
  history: HistoryView,
  downloads: Downloads,
};