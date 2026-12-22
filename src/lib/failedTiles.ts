import { createContext, useContext, useLayoutEffect, useMemo } from "react";

import { createFailedTiles, createTileRetry } from "./tileRetry";
import { CMD, call } from "./ipc";

// 页面隐藏时传入 null，撤销注册和定时器，保留组件内的重试进度。
export const FailedTilesContext = createContext<ReturnType<typeof createFailedTiles> | null>(null);

export function useFailedTileRetry(
  resource: string | null | undefined,
  failed: boolean,
  retry: () => void,
  logId: string | number,
) {
  const tiles = useContext(FailedTilesContext);
  const state = useMemo(createTileRetry, [resource]);

  useLayoutEffect(() => {
    if (!tiles || !resource || !failed) return;
    const unregister = tiles.register(retry);
    const cancel = state.schedule((attempt) => {
      void call(CMD.logFrontend, {
        level: "warn",
        message: `thumbnail id=${logId} auto_retry=${attempt}`,
      }).catch(() => undefined);
      retry();
    });
    return () => {
      cancel();
      unregister();
    };
  }, [tiles, resource, failed, retry, logId, state]);

  // 只有 img 的 load 事件才能确认解码成功。收到本地路径时仍可能解码失败。
  return state.loaded;
}
