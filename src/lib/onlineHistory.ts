import type { OnlineIllust } from "../types/ipc";
import { call, CMD, isAppError } from "./ipc";
import { useUi } from "../stores/ui";

type Change = { kind: "visit"; item: OnlineIllust; page: number } | { kind: "remove"; id: number } | { kind: "clear" };

// 快速翻页、关闭查看器和清空历史必须按操作顺序落盘。
let pending = Promise.resolve();
export function changeHistory(account: string, action: Change) {
  const session = useUi.getState().onlineSession;
  const job = pending.then(() => call<void>(CMD.changeOnlineHistory, { account, action }));
  pending = job.catch((reason) => {
    if (session === useUi.getState().onlineSession) {
      useUi.getState().pushToast({ tone: "error", title: "浏览历史更新失败",
        detail: isAppError(reason) ? reason.message : String(reason) });
    }
  });
  return job;
}

export async function readHistory(account: string) {
  await pending;
  return call<OnlineIllust[]>(CMD.onlineHistory, { account });
}
