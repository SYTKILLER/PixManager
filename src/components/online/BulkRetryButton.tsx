import { RotateCw } from "lucide-react";
import { useState, useSyncExternalStore, type ReactNode } from "react";

import { FailedTilesContext } from "../../lib/failedTiles";
import { createFailedTiles } from "../../lib/tileRetry";
import { Button } from "../ui";

export function TileRetryScope({ active, children }: { active: boolean; children: ReactNode }) {
  const [tiles] = useState(createFailedTiles);
  return (
    <FailedTilesContext.Provider value={active ? tiles : null}>
      {children}
      {active && <BulkRetryButton tiles={tiles} />}
    </FailedTilesContext.Provider>
  );
}

function BulkRetryButton({ tiles }: { tiles: ReturnType<typeof createFailedTiles> }) {
  const count = useSyncExternalStore(tiles.subscribe, tiles.count);
  if (!count) return null;
  return (
    <div className="pointer-events-none fixed inset-x-0 bottom-5 z-40 flex justify-center">
      <Button variant="primary" className="pointer-events-auto rounded-full px-5 shadow-lg" onClick={tiles.retryAll}>
        <RotateCw size={14} aria-hidden="true" />
        重试失败图片（{count}）
      </Button>
    </div>
  );
}
