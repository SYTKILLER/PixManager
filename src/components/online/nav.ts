import {
  Activity,
  Bookmark,
  Download,
  History,
  Search,
  Sparkles,
  TrendingUp,
  UserRound,
  Users,
  type LucideIcon,
} from "lucide-react";

import type { OnlineViewKey } from "../../stores/ui";

/** 在线模式的侧栏条目；顶栏右侧的分区名也从这里取，避免两处文案走散 */
export const ONLINE_NAV: ReadonlyArray<{ key: OnlineViewKey; label: string; Icon: LucideIcon }> = [
  { key: "recommended", label: "推荐", Icon: Sparkles },
  { key: "ranking", label: "排行榜", Icon: TrendingUp },
  { key: "following", label: "动态", Icon: Activity },
  { key: "followingUsers", label: "关注", Icon: Users },
  { key: "search", label: "搜索", Icon: Search },
  { key: "bookmarks", label: "我的收藏", Icon: Bookmark },
  { key: "mine", label: "我的主页", Icon: UserRound },
  { key: "history", label: "浏览历史", Icon: History },
  { key: "downloads", label: "下载队列", Icon: Download },
];

export const ONLINE_LABELS = Object.fromEntries(
  ONLINE_NAV.map(({ key, label }) => [key, label]),
) as Record<OnlineViewKey, string>;