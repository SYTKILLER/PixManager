import { useEffect, useState } from "react";
import { UserRound } from "lucide-react";

import { EmptyState } from "../../components/common/EmptyState";
import { useOnlineAuth } from "../../components/online/OnlineAuth";
import { ONLINE_LABELS } from "../../components/online/nav";
import { CMD, call, isAppError } from "../../lib/ipc";
import { Button } from "../../components/ui";
import { useUi } from "../../stores/ui";
import type { OnlineSelf } from "../../types/ipc";
import { OnlineAuthorView } from "./OnlineAuthorView";
import { OnlineEmpty } from "./OnlineEmpty";

/** 当前账号的公开主页与作品。 */
export function Mine() {
  const { hasToken } = useOnlineAuth();
  const active = useUi((state) => state.mode === "online" && state.onlineView === "mine" && !state.onlineAuthor);
  const refreshSignal = useUi((state) => state.onlineViewActivate.mine);
  const [self, setSelf] = useState<OnlineSelf | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    // 只看自己主页时才需要认账号；切到这个分区才请求，避免隐藏页面偷偷发请求
    if (!hasToken || !active || self !== null) return undefined;
    let cancelled = false;
    setError(null);
    call<OnlineSelf>(CMD.onlineSelf)
      .then((value) => {
        if (!cancelled) setSelf(value);
      })
      .catch((reason: unknown) => {
        if (!cancelled) setError(isAppError(reason) ? reason.message : String(reason));
      });
    return () => {
      cancelled = true;
    };
  }, [active, hasToken, attempt, self]);

  if (!hasToken) return <OnlineEmpty label={ONLINE_LABELS.mine} icon={UserRound} />;

  const userId = self?.user_id ?? null;
  if (userId === null) {
    return (
      <EmptyState
        title={error ? "账号识别失败" : "正在识别账号…"}
        hint={error ?? undefined}
        icon={UserRound}
      >
        {error && (
          <Button onClick={() => setAttempt((value) => value + 1)}>
            重试
          </Button>
        )}
      </EmptyState>
    );
  }

  return (
    <OnlineAuthorView
      userId={userId}
      active={active}
      refreshSignal={refreshSignal}
    />
  );
}
