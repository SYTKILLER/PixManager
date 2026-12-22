import { TrendingUp } from "lucide-react";

import { OnlineFeed } from "../../components/online/OnlineFeed";
import { useOnlineAuth } from "../../components/online/OnlineAuth";
import { ONLINE_LABELS } from "../../components/online/nav";
import { CMD, call } from "../../lib/ipc";
import { useUi } from "../../stores/ui";
import type { OnlinePage } from "../../types/ipc";
import { OnlineEmpty } from "./OnlineEmpty";

/**
 * 排行榜：模式在顶栏下拉里选（日/周/月/性别/原创/新人/R18），
 * 换模式即重取第一页；可选榜单由「自定义榜单」决定。
 */
export function Ranking() {
  const { hasToken } = useOnlineAuth();
  const openViewer = useUi((state) => state.openOnlineViewer);
  const mode = useUi((state) => state.onlineRankMode);
  const active = useUi((state) => state.mode === "online" && state.onlineView === "ranking");
  const refreshSignal = useUi((state) => state.onlineViewActivate.ranking);

  if (!hasToken) return <OnlineEmpty label={ONLINE_LABELS.ranking} icon={TrendingUp} />;

  return (
    <OnlineFeed
      feedKey={`ranking:${mode}`}
      active={active}
      refreshSignal={refreshSignal}
      showRanks
      load={(cursor) => call<OnlinePage>(CMD.onlineRanking, { mode, cursor })}
      onOpen={openViewer}
      emptyTitle="榜单是空的"
      emptyHint="换一个榜单或稍后再试。"
    />
  );
}
