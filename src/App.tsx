import { useEffect, useLayoutEffect, useState } from "react";
import { TaskProgress } from "./components/scan/TaskProgress";
import { ToastHost } from "./components/ui";
import { NotificationStack } from "./components/ui/NotificationStack";
import { UpdateToast } from "./components/update/UpdateToast";
import { ScanDialog } from "./components/scan/ScanDialog";
import { ScanResultDialog } from "./components/scan/ScanResultDialog";
import { Dialog } from "./components/dialog/Dialog";
import { ModeSwitch } from "./components/layout/ModeSwitch";
import { SettingsPanel } from "./components/settings/SettingsPanel";
import { applyTheme, watchSystemTheme } from "./lib/theme";
import { CMD, call } from "./lib/ipc";
import { taskIpc } from "./lib/ipcTyped";
import { refreshMuteRules } from "./lib/mute";
import { isTaskActive, useUi } from "./stores/ui";
import type { SettingsView } from "./types/ipc";

export default function App() {
  const theme = useUi((state) => state.theme);
  const safeMode = useUi((state) => state.safeMode);
  const safeModePolicy = useUi((state) => state.safeModePolicy);
  const upsertTask = useUi((state) => state.upsertTask);

  useEffect(() => {
    applyTheme(theme);
    if (theme !== "system") return undefined;
    return watchSystemTheme(() => applyTheme("system"));
  }, [theme]);

  useLayoutEffect(() => {
    document.documentElement.dataset.safeMode = safeMode ? safeModePolicy : "off";
  }, [safeMode, safeModePolicy]);

  // 屏蔽规则只存后端：启动拉一次，在线列表据此过滤
  useEffect(() => {
    void refreshMuteRules().catch(() => undefined);
  }, []);

  // 所有后台任务共用一条事件通道：payload 是带 revision 的完整快照，按 id 落到 store。
  // 同步与订阅可以并行，前端不假设同一时间只有一个任务。
  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;

    const boot = async () => {
      // 先完成监听注册，再取启动快照：注册期间产生的事件不能漏。
      try {
        const unlisten = await taskIpc.onProgress(upsertTask);
        if (disposed) {
          unlisten();
          return;
        }
        stop = unlisten;
      } catch {
        // 监听失败仍继续取快照：至少恢复当前正在跑的任务
      }

      try {
        // 事件可能在页面重载/错过时丢失：用快照补一次正在跑的任务。
        // 终态任务不在这里恢复，避免重开应用后弹出上次的结果；
        // revision 由 store 校验，晚到的旧快照不会覆盖新事件。
        const snapshot = await taskIpc.snapshot();
        if (!disposed) snapshot.filter(isTaskActive).forEach(upsertTask);
      } catch {
        // 快照失败只影响重载后的恢复，不影响已注册的事件
      }
    };

    void boot();

    return () => {
      disposed = true;
      stop?.();
    };
  }, [upsertTask]);

  // 启动迁移提示：旧库被修掉「按内容去重」的索引时，提醒跑一次校验
  const [startupNotice, setStartupNotice] = useState<string | null>(null);
  useEffect(() => {
    void call<string | null>(CMD.takeStartupNotice)
      .then((notice) => {
        if (notice) setStartupNotice(notice);
      })
      .catch(() => undefined);

    // 在线「收藏后自动下载」开关存在设置文件里：启动时同步一次到全局状态
    void call<SettingsView>(CMD.getSettings)
      .then((view) => {
        useUi.getState().setAutoDownloadOnBookmark(view.online_auto_download_on_bookmark);
      })
      .catch(() => undefined);
  }, []);

  return (
    <>
      <ModeSwitch />
      {/* 设置面板放在两套外壳之外：两种模式都能打开，切模式时状态不重建 */}
      <SettingsPanel />
      <ScanDialog />
      <ScanResultDialog />
      <NotificationStack>
        <TaskProgress />
        <UpdateToast />
        <ToastHost />
      </NotificationStack>
      <Dialog
        open={startupNotice !== null}
        title="数据库已升级"
        confirmLabel="知道了"
        onCancel={() => setStartupNotice(null)}
        onConfirm={() => setStartupNotice(null)}
      >
        <p className="text-body text-text-2">{startupNotice}</p>
      </Dialog>
    </>
  );
}
