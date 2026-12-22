import { useState } from "react";
import { Bookmark } from "lucide-react";

import { OnlineFeed } from "../../components/online/OnlineFeed";
import { useOnlineAuth } from "../../components/online/OnlineAuth";
import { ONLINE_LABELS } from "../../components/online/nav";
import { CMD, call } from "../../lib/ipc";
import { TriButton } from "../../components/ui";
import { useUi } from "../../stores/ui";
import type { OnlinePage } from "../../types/ipc";
import { OnlineEmpty } from "./OnlineEmpty";

/** 我的 Pixiv 收藏（`/v1/user/bookmarks/illust`），公开 / 私密分开看 */
export function Bookmarks() {
  const { hasToken } = useOnlineAuth();
  const openViewer = useUi((state) => state.openOnlineViewer);
  const [restrict, setRestrict] = useState<"public" | "private">("public");
  const active = useUi((state) => state.mode === "online" && state.onlineView === "bookmarks");
  const refreshSignal = useUi((state) => state.onlineViewActivate.bookmarks);

  if (!hasToken) return <OnlineEmpty label={ONLINE_LABELS.bookmarks} icon={Bookmark} />;

  return (
    <div className="flex flex-col">
      <div className="flex flex-wrap items-center gap-2 px-6 pt-4">
        <TriButton active={restrict === "public"} onClick={() => setRestrict("public")}>
          公开
        </TriButton>
        <TriButton active={restrict === "private"} onClick={() => setRestrict("private")}>
          私密
        </TriButton>
        <span className="text-micro text-text-3">私密收藏只有当前账号能读</span>
      </div>
      <OnlineFeed
        feedKey={`bookmarks:${restrict}`}
        active={active}
        refreshSignal={refreshSignal}
        load={(cursor) => call<OnlinePage>(CMD.onlineBookmarks, { cursor, restrict })}
        onOpen={openViewer}
        emptyTitle={restrict === "public" ? "公开收藏是空的" : "私密收藏是空的"}
        emptyHint="在作品卡片上点收藏，就会出现在这里。"
      />
    </div>
  );
}
