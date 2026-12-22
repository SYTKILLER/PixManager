import { useUi } from "../stores/ui";
import { CMD, call } from "./ipc";

export async function changeOnlineSession<T>(change: () => Promise<T>): Promise<T> {
  const state = useUi.getState();
  if (state.onlineSessionChanging) throw new Error("正在更新在线账号");

  state.setOnlineSessionChanging(true);
  state.resetOnlineSession();
  try {
    const result = await change();
    await call(CMD.onlineResetClient);
    return result;
  } finally {
    state.setOnlineSessionChanging(false);
  }
}
