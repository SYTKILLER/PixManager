import { useUi } from "../../stores/ui";
import { planOnlineSidebar } from "../../lib/viewNav";
import { SidebarFrame, SidebarItem } from "../sidebar/SidebarFrame";
import { useOnlineAuth } from "./OnlineAuth";
import { ONLINE_NAV } from "./nav";

export function OnlineSidebar() {
  const view = useUi((state) => state.onlineView);
  const setOnlineView = useUi((state) => state.setOnlineView);
  const activateOnlineView = useUi((state) => state.activateOnlineView);
  const clearOnlineAuthor = useUi((state) => state.clearOnlineAuthor);
  const onlineAuthor = useUi((state) => state.onlineAuthor);
  const { error, hasToken } = useOnlineAuth();

  const status = error ? "账号读取失败" : hasToken === null ? "正在读取账号…" : hasToken ? "已连接 Pixiv" : "未连接 Pixiv";

  return (
    <SidebarFrame online status={status}>
      <nav aria-label="在线导航" className="rail-items">
        {ONLINE_NAV.map(({ key, label, Icon }) => (
          <SidebarItem
            key={key}
            label={label}
            icon={Icon}
            active={view === key}
            aria-current={view === key ? "page" : undefined}
            onClick={() => {
              // 正在看别的作者时点「我的主页」= 普通地回自己，不是刷新别人的列表
              const intent = planOnlineSidebar(view, key, onlineAuthor !== null);
              if (intent === "back-to-self") {
                clearOnlineAuthor();
                return;
              }
              if (intent === "navigate") {
                if (key === "mine") clearOnlineAuthor();
                setOnlineView(key);
                return;
              }
              // 重复点击当前项：刷新当前查询（保留筛选与搜索词）
              activateOnlineView(key);
            }}
          />
        ))}
      </nav>

    </SidebarFrame>
  );
}
