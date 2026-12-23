import { useUi } from "../../stores/ui";
import { ONLINE_NAV } from "./nav";
import { VisitedOnlineAuthor } from "../../views/online/OnlineAuthorView";
import { ONLINE_VIEWS } from "../../views/online";
import { OnlineAuthProvider } from "./OnlineAuth";
import { OnlineSidebar } from "./OnlineSidebar";
import { OnlineTopbar } from "./OnlineTopbar";
import { OnlineViewer } from "./OnlineViewer";
import { BookmarkSyncWatcher } from "./BookmarkSyncWatcher";
import { ViewStack } from "../layout/ViewStack";

const VIEW_ORDER = [...ONLINE_NAV.map((item) => item.key), "author" as const];

/**
 * 在线模式外壳：与本地 `AppShell` 同一套三段式布局，
 * 侧栏、顶栏宽度与折叠状态共用同一批令牌，翻转过来不跳位置。
 */
export function OnlineShell() {
  const view = useUi((state) => state.onlineView === "mine" && state.onlineAuthor ? "author" : state.onlineView);
  const mode = useUi((state) => state.mode);
  const session = useUi((state) => state.onlineSession);
  const changing = useUi((state) => state.onlineSessionChanging);

  if (changing) {
    return <div className="grid h-full place-items-center bg-paper text-text-2" role="status">正在更新在线账号…</div>;
  }

  return (
    <OnlineAuthProvider key={session}>
      <div className="flex h-full overflow-hidden bg-paper text-text">
        <OnlineSidebar />
        <div className="flex min-w-0 flex-1 flex-col">
          <OnlineTopbar />
          {/* 访问过的分区只切显示不卸载：切回来保留列表、游标与滚动位置 */}
          <ViewStack
            active={view}
            order={VIEW_ORDER}
            visible={mode === "online"}
            render={(key) => {
              if (key === "author") return <VisitedOnlineAuthor />;
              const View = ONLINE_VIEWS[key];
              return <View />;
            }}
          />
        </div>
        {/* 查看器挂在两栏之外：整窗浮层，Esc / 点关闭回到列表 */}
        <OnlineViewer />
        <BookmarkSyncWatcher />
      </div>
    </OnlineAuthProvider>
  );
}
