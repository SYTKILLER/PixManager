import { Activity } from "lucide-react";

import { OnlineFeed } from "../../components/online/OnlineFeed";
import { useOnlineAuth } from "../../components/online/OnlineAuth";
import { ONLINE_LABELS } from "../../components/online/nav";
import { CMD, call } from "../../lib/ipc";
import { useUi } from "../../stores/ui";
import type { OnlinePage } from "../../types/ipc";
import { OnlineEmpty } from "./OnlineEmpty";

/**
 * 动态：已关注作者的新作（`/v2/illust/follow`）。
 * 公开 / 私密关注在顶栏切换。
 */
export function Following() {
  const { hasToken } = useOnlineAuth();
  const openViewer = useUi((state) => state.openOnlineViewer);
  const restrict = useUi((state) => state.onlineFollowRestrict);
  const active = useUi((state) => state.mode === "online" && state.onlineView === "following");
  const refreshSignal = useUi((state) => state.onlineViewActivate.following);

  if (!hasToken) return <OnlineEmpty label={ONLINE_LABELS.following} icon={Activity} />;

  return (
    <OnlineFeed
      feedKey={`following:${restrict}`}
      active={active}
      refreshSignal={refreshSignal}
      load={(cursor) => call<OnlinePage>(CMD.onlineFollowing, { cursor, restrict })}
      onOpen={openViewer}
      emptyTitle="关注的人还没有新作"
      emptyHint="去搜索或推荐里关注几位作者，新作品会出现在这里。"
    />
  );
}
