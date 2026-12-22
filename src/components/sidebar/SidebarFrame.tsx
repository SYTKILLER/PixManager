import { Globe, HardDrive, Lock, Monitor, Moon, PanelLeftClose, PanelLeftOpen, Settings, Sun, type LucideIcon } from "lucide-react";
import type { ButtonHTMLAttributes, ReactNode } from "react";

import { useUi } from "../../stores/ui";
import { IconButton, SegmentedControl } from "../ui";

const THEME_META = {
  light: { label: "浅色", Icon: Sun },
  dark: { label: "深色", Icon: Moon },
  system: { label: "跟随系统", Icon: Monitor },
};
const MODE_OPTIONS = [{ value: "local", label: "本地" }, { value: "online", label: "在线" }];

interface SidebarItemProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  label: string;
  icon: LucideIcon;
  active?: boolean;
}

export function SidebarItem({ label, icon: Icon, active, title = label, className, ...props }: SidebarItemProps) {
  const collapsed = useUi((state) => state.sidebarCollapsed);
  return (
    <button
      {...props}
      type="button"
      className={className ? `nav-item ${className}` : "nav-item"}
      data-active={active}
      aria-label={label}
      title={title}
    >
      <Icon size={16} aria-hidden="true" />
      {!collapsed && <span>{label}</span>}
    </button>
  );
}

export function SidebarFrame({ online = false, status, children }: {
  online?: boolean;
  status?: ReactNode;
  children: ReactNode;
}) {
  const collapsed = useUi((state) => state.sidebarCollapsed);
  const toggleSidebar = useUi((state) => state.toggleSidebar);
  const theme = useUi((state) => state.theme);
  const safeMode = useUi((state) => state.safeMode);
  const setMode = useUi((state) => state.setMode);
  const toggleSafeMode = useUi((state) => state.toggleSafeMode);
  const cycleTheme = useUi((state) => state.cycleTheme);
  const setSettingsOpen = useUi((state) => state.setSettingsOpen);
  const { label: themeLabel, Icon: ThemeIcon } = THEME_META[theme];

  return (
    <aside className="app-rail" data-collapsed={collapsed}>
      <div className="rail-mode">
        {collapsed ? (
          <SidebarItem label={online ? "返回本地" : "切换到在线模式"} icon={online ? HardDrive : Globe}
            onClick={() => setMode(online ? "local" : "online")} />
        ) : (
          <SegmentedControl ariaLabel="浏览模式" value={online ? "online" : "local"} options={MODE_OPTIONS}
            onChange={(value) => setMode(value === "online" ? "online" : "local")} />
        )}
      </div>
      <div className="rail-navigation">{children}</div>
      <div className="rail-footer">
        {!collapsed && status && <p className="rail-status">{status}</p>}
        <SidebarItem
          label="安全模式"
          icon={Lock}
          active={safeMode}
          aria-pressed={safeMode}
          title={safeMode ? "关闭安全模式" : "开启安全模式"}
          onClick={toggleSafeMode}
        />
        <div className="rail-settings">
          <SidebarItem label="设置" icon={Settings} onClick={() => setSettingsOpen(true)} />
          <IconButton label={`主题：${themeLabel}，点击切换`} onClick={cycleTheme}>
            <ThemeIcon size={15} aria-hidden="true" />
          </IconButton>
          <IconButton label={collapsed ? "展开侧栏" : "折叠侧栏"} aria-expanded={!collapsed} onClick={toggleSidebar}>
            {collapsed ? <PanelLeftOpen size={16} /> : <PanelLeftClose size={16} />}
          </IconButton>
        </div>
      </div>
    </aside>
  );
}
