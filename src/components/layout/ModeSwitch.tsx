import { useEffect, useState } from "react";

import { useUi } from "../../stores/ui";
import { OnlineShell } from "../online/OnlineShell";
import { AppShell } from "./AppShell";

/**
 * 本地 / 在线外壳切换。
 *
 * 两套外壳都留在 DOM 里（在线面首次切换才挂载），只切 `hidden`；
 * 切回时列表状态不丢。
 */
export function ModeSwitch() {
  const mode = useUi((state) => state.mode);
  const [onlineMounted, setOnlineMounted] = useState(mode === "online");

  useEffect(() => {
    if (mode === "online") setOnlineMounted(true);
  }, [mode]);

  return (
    <div className="h-full">
      <div className="h-full" hidden={mode !== "local"}>
        <AppShell />
      </div>
      {onlineMounted && (
        <div className="h-full" hidden={mode !== "online"}>
          <OnlineShell />
        </div>
      )}
    </div>
  );
}
