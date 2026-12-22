import { useEffect, useState } from "react";
import { UserCheck, UserPlus } from "lucide-react";

import { PageBackButton } from "../../components/layout/PageBackButton";
import { useScrollToTop, useTabScroll } from "../../components/layout/ViewStack";
import { OnlineFeed } from "../../components/online/OnlineFeed";
import { Button, SegmentedControl } from "../../components/ui";
import { CMD, call, isAppError } from "../../lib/ipc";
import { useOnlineImage } from "../../lib/onlineImage";
import { openUserPage } from "../../lib/pixivWeb";
import { useUi } from "../../stores/ui";
import type { OnlinePage, OnlineUser } from "../../types/ipc";

/** 在线作者页：头像 + 作品数 + 关注 + 作品瀑布流 */
export function OnlineAuthorView({
  userId,
  active = true,
  refreshSignal,
  onBack,
}: {
  userId: number;
  active?: boolean;
  refreshSignal?: number;
  onBack?: () => void;
}) {
  const [type, setType] = useState("illust");
  useTabScroll(type, active);
  const [user, setUser] = useState<OnlineUser | null>(null);
  const [userError, setUserError] = useState<string | null>(null);
  const [followed, setFollowed] = useState(false);
  const [followBusy, setFollowBusy] = useState(false);
  const [followError, setFollowError] = useState<string | null>(null);
  const { src: avatar, handleImageError: handleAvatarError } = useOnlineImage(user?.avatar);
  const openViewer = useUi((state) => state.openOnlineViewer);

  useEffect(() => {
    let cancelled = false;
    setUser(null);
    setUserError(null);
    setFollowError(null);
    call<OnlineUser>(CMD.onlineUserDetail, { userId })
      .then((value) => {
        if (cancelled) return;
        setUser(value);
        setFollowed(value.is_followed);
        setUserError(null);
      })
      .catch((reason: unknown) => {
        if (cancelled) return;
        setUserError(isAppError(reason) ? reason.message : String(reason));
      });
    return () => {
      cancelled = true;
    };
  }, [userId]);

  const toggleFollow = async () => {
    if (!user || followBusy) return;
    setFollowBusy(true);
    try {
      await call(CMD.onlineFollowUser, { userId: user.user_id, follow: !followed });
      setFollowed((value) => !value);
      setFollowError(null);
    } catch (reason: unknown) {
      setFollowError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setFollowBusy(false);
    }
  };

  return (
    <div className="flex flex-col">
      <div className="flex flex-wrap items-center gap-4 px-6 pt-5">
        {onBack && <PageBackButton onBack={onBack} />}
        <span className="flex h-14 w-14 shrink-0 items-center justify-center overflow-hidden rounded-full bg-surface-2 text-subheading text-text-2">
          {avatar ? (
            <img
              src={avatar}
              alt=""
              className="h-full w-full object-cover"
              onError={handleAvatarError}
            />
          ) : (
            ((user?.name ?? "").trim().charAt(0) || "?").toUpperCase()
          )}
        </span>
        <div className="min-w-0">
          <p className="truncate-1 text-subheading text-text">{user?.name ?? "…"}</p>
          <p className="text-micro text-text-2">
            {user
              ? `${user.total_illusts} 插画${user.total_manga == null ? "" : " · " + user.total_manga + " 漫画"} · ${user.total_follows} 关注`
              : "正在读取作者信息…"}
          </p>
        </div>
        <div className="ml-auto flex shrink-0 items-center gap-2">
          <Button
            disabled={!user || followBusy}
            onClick={() => void toggleFollow()}
            title={followed ? "取消关注（公开关注）" : "关注该作者（公开关注）"}
            icon={followed ? <UserCheck size={14} /> : <UserPlus size={14} />}
          >
            {followed ? "已关注" : "关注"}
          </Button>
          <Button
            onClick={() => openUserPage(userId)}
            title="在系统浏览器打开作者主页"
          >
            在浏览器打开
          </Button>
        </div>
      </div>

      {userError && <p className="mt-2 px-6 text-micro text-danger">{userError}</p>}
      {followError && <p className="mt-2 px-6 text-micro text-danger">{followError}</p>}

      <div className="px-6 pt-4">
        <SegmentedControl ariaLabel="作品类型" value={type}
          options={[{ value: "illust", label: "插画" }, { value: "manga", label: "漫画" }]}
          onChange={setType} />
      </div>
      {["illust", "manga"].map((source) => (
        <div key={userId + source} hidden={type !== source}>
          <OnlineFeed
            feedKey={`author:${userId}:${source}`}
            active={active && type === source}
            refreshSignal={refreshSignal}
            load={(cursor) => call<OnlinePage>(CMD.onlineUserIllusts, { userId, cursor, manga: source === "manga" })}
            onOpen={openViewer}
            emptyTitle={source === "manga" ? "这位作者还没有公开漫画" : "这位作者还没有公开插画"}
            emptyHint="切换作品类型，或者去推荐与排行榜看看。"
          />
        </div>
      ))}
    </div>
  );
}

/** 作者详情使用独立的滚动位置，回退时交还来源页。 */
export function VisitedOnlineAuthor() {
  const author = useUi((state) => state.onlineAuthor);
  const active = useUi((state) => state.mode === "online" && state.onlineView === "mine" && Boolean(state.onlineAuthor));
  const onBack = useUi((state) => state.returnFromOnlineAuthor);
  const scrollToTop = useScrollToTop();
  const authorId = author?.id;

  useEffect(() => {
    if (authorId !== undefined) scrollToTop();
  }, [authorId, scrollToTop]);

  return authorId === undefined ? null : (
    <OnlineAuthorView key={authorId} userId={authorId} active={active} onBack={onBack} />
  );
}
