import { isAppError } from "../../lib/ipc";
import { accountIpc } from "../../lib/ipcTyped";
import { useUi } from "../../stores/ui";
import { Button } from "../ui";

interface Props {
  accountId?: string | null;
  disabled?: boolean;
  onUpdated?: () => void;
}

/** 两个入口共用一次登录。仅更新发现页，其他在线列表沿用原会话。 */
export function WebSessionButton({ accountId, disabled, onUpdated }: Props) {
  const busy = useUi((s) => s.webSessionBusy);
  const changing = useUi((s) => s.onlineSessionChanging);
  const update = async () => {
    const state = useUi.getState();
    if (!accountId || state.webSessionBusy || state.onlineSessionChanging) return;
    useUi.setState({ webSessionBusy: true });
    try {
      await accountIpc.refreshWebSession(accountId);
      if (state.onlineSession !== useUi.getState().onlineSession) return;
      useUi.setState((s) => ({ discoveryRevision: s.discoveryRevision + 1 }));
      onUpdated?.();
      state.pushToast({ tone: "info", title: "当前账号的网页会话已更新" });
    } catch (error) {
      if (state.onlineSession !== useUi.getState().onlineSession) return;
      state.pushToast({
        tone: isAppError(error) && error.code === "CANCELLED" ? "info" : "error",
        title: "网页会话未更新",
        detail: isAppError(error) ? error.message : String(error),
      });
    } finally {
      useUi.setState({ webSessionBusy: false });
    }
  };
  return (
    <Button disabled={!accountId || disabled || busy || changing} onClick={() => void update()}
      title="请使用当前 Pixiv 账号登录，其他账号的会话不受影响">
      {busy ? "等待网页登录…" : "更新网页会话"}
    </Button>
  );
}
