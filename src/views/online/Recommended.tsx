import { Sparkles } from "lucide-react";

import { EmptyState } from "../../components/common/EmptyState";
import { useTabScroll } from "../../components/layout/ViewStack";
import { WebSessionButton } from "../../components/online/WebSessionButton";
import { OnlineFeed } from "../../components/online/OnlineFeed";
import { useOnlineAuth, useOnlineContentFilters } from "../../components/online/OnlineAuth";
import { ONLINE_LABELS } from "../../components/online/nav";
import { Button } from "../../components/ui";
import { CMD, call } from "../../lib/ipc";
import { useUi } from "../../stores/ui";
import type { OnlinePage } from "../../types/ipc";
import { OnlineEmpty } from "./OnlineEmpty";

/**
 * 推荐：两种来源，顶栏切换。
 *
 * - 插画推荐：`/v1/illust/recommended`，App 接口，按账号口味给一页；
 * - R18 发现：网页版 `/discovery?mode=r18` 的 ajax 数据，需要网页会话 cookie。
 */
export function Recommended() {
  const { hasToken, accountId } = useOnlineAuth();
  const revision = useUi((state) => state.discoveryRevision);
  const { contentFilters, savingContentFilters, applyContentFilters } = useOnlineContentFilters();
  const openViewer = useUi((state) => state.openOnlineViewer);
  const mode = useUi((state) => state.onlineRecommendedMode);
  const setMode = useUi((state) => state.setOnlineRecommendedMode);
  const active = useUi((state) => state.mode === "online" && state.onlineView === "recommended");
  const refreshSignal = useUi((state) => state.onlineViewActivate.recommended);

  useTabScroll(mode, active && hasToken === true);
  if (!hasToken) return <OnlineEmpty label={ONLINE_LABELS.recommended} icon={Sparkles} />;

  return (
    <>
      <div hidden={mode !== "home"}>
        <OnlineFeed
          feedKey="recommended"
          active={active && mode === "home"}
          refreshSignal={refreshSignal}
          load={(cursor) => call<OnlinePage>(CMD.onlineRecommended, { cursor })}
          onOpen={openViewer}
          emptyTitle="今天没有推荐"
          emptyHint="换个时间再来，或者去排行榜看看。"
        />
      </div>
      <div hidden={mode !== "r18"}>
        <OnlineFeed
          key={revision}
          feedKey="recommended:r18"
          sessionAction={<WebSessionButton accountId={accountId} />}
          discovery
          active={active && mode === "r18"}
          blockedView={contentFilters.r18 === "hide" && (
            <EmptyState title="当前筛选排除了 R18 作品" hint="可以返回推荐，或调整 R18 筛选后查看发现页。">
              <div className="flex flex-wrap justify-center gap-2">
                <Button onClick={() => setMode("home")}>返回推荐</Button>
                <Button variant="primary" disabled={savingContentFilters}
                  onClick={() => void applyContentFilters({ ...contentFilters, r18: "all" })}>将 R18 改为全部</Button>
              </div>
            </EmptyState>
          )}
          refreshSignal={refreshSignal}
          load={(cursor) => call<OnlinePage>(CMD.onlineDiscovery, { mode: "r18", cursor })}
          onOpen={openViewer}
          emptyTitle="暂未获取到 R18 作品"
          emptyHint="请检查 Pixiv 网页端的浏览设置。若最近修改过设置，可更新网页会话后再试。"
        />
      </div>
    </>
  );
}
