import { Lock } from "lucide-react";

import { useUi } from "../../stores/ui";
import { IconButton } from "../ui";

export function ViewerSafeModeButton({ className }: { className?: string }) {
  const safeMode = useUi((state) => state.safeMode);
  const toggleSafeMode = useUi((state) => state.toggleSafeMode);

  return (
    <IconButton
      className={className ? `viewer-safe-mode ${className}` : "viewer-safe-mode"}
      active={safeMode}
      label={safeMode ? "关闭安全模式" : "开启安全模式"}
      onClick={toggleSafeMode}
    >
      <Lock size={14} />
    </IconButton>
  );
}
