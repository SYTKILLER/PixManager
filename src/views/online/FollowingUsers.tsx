import { useCallback, useEffect, useRef, useState } from "react";
import { Users } from "lucide-react";

import { AuthorCard } from "../../components/common/AuthorCard";
import { CoverImage } from "../../components/common/CoverImage";
import { EmptyState } from "../../components/common/EmptyState";
import { TileRetryScope } from "../../components/online/BulkRetryButton";
import { useFailedTileRetry } from "../../lib/failedTiles";
import { useScrollToTop } from "../../components/layout/ViewStack";
import { useOnlineAuth, useOnlineContentFilters } from "../../components/online/OnlineAuth";
import { Button } from "../../components/ui";
import { ONLINE_LABELS } from "../../components/online/nav";
import { CMD, call, isAppError } from "../../lib/ipc";
import { useOnlineImage } from "../../lib/onlineImage";
import { matchesOnlineContentFilters } from "../../lib/onlineFilters";
import { useUi } from "../../stores/ui";
import type { OnlineUserBrief, OnlineUserCover, OnlineUserPage } from "../../types/ipc";
import { OnlineEmpty } from "./OnlineEmpty";

function OnlineCover({ cover }: { cover: OnlineUserCover }) {
  const image = useOnlineImage(cover.url);
  const markLoaded = useFailedTileRetry(cover.url, image.error, image.retry, "cover");
  return <CoverImage onLoad={markLoaded} src={image.src} isR18={cover.is_r18} onError={image.handleImageError} />;
}

function FollowingCard({ user, active, onOpen }: { user: OnlineUserBrief; active: boolean; onOpen: () => void }) {
  const element = useRef<HTMLDivElement>(null);
  const [seen, setSeen] = useState(false);
  useEffect(() => {
    if (!element.current || seen || !active) return;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      observer.disconnect();
      setSeen(true);
    }, { rootMargin: "300px 0px" });
    observer.observe(element.current);
    return () => observer.disconnect();
  }, [active, seen]);
  const avatar = useOnlineImage(seen ? user.avatar : null);
  const avatarLoaded = useFailedTileRetry(user.avatar, avatar.error, avatar.retry, `avatar:${user.user_id}`);
  const { contentFilters } = useOnlineContentFilters();
  const covers = seen ? user.covers?.filter((cover) => matchesOnlineContentFilters(cover, contentFilters)).slice(0, 3) : undefined;

  return (
    <div ref={element}>
      <AuthorCard name={user.name} userId={user.user_id} avatar={avatar.src} avatarLoad={avatarLoaded} avatarError={avatar.handleImageError}
        covers={covers?.map((cover) => <OnlineCover key={cover.url} cover={cover} />) ?? []}
        onOpen={onOpen} />
    </div>
  );
}

/**
 * 关注列表：当前账号关注的作者。公开 / 私密在顶栏切换。
 * 点一位作者进作者页（复用「我的主页」那套视图）。
 *
 * 和在线列表同一套规则：切走再回来保留已加载的作者与游标；
 * 重复点「关注」才清空重取。
 */
export function FollowingUsers() {
  const { hasToken } = useOnlineAuth();
  const restrict = useUi((state) => state.onlineFollowRestrict);
  const openAuthor = useUi((state) => state.openOnlineAuthor);
  const active = useUi(
    (state) => state.mode === "online" && state.onlineView === "followingUsers",
  );
  const refreshSignal = useUi((state) => state.onlineViewActivate.followingUsers);

  const [items, setItems] = useState<OnlineUserBrief[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [loadedOnce, setLoadedOnce] = useState(false);
  const [reloadKey, setReloadKey] = useState(0);

  const inflight = useRef(false);
  const generation = useRef(0);
  const sentinel = useRef<HTMLDivElement>(null);
  const loadedKey = useRef<string | null>(null);
  const lastSignal = useRef(refreshSignal);
  const scrollToTop = useScrollToTop();
  // 清缓存是异步的：回调里要重新确认还在前台、账号也还有效
  const activeRef = useRef(active);
  activeRef.current = active;
  const tokenRef = useRef(hasToken);
  tokenRef.current = hasToken;
  // 连续点击只认最后一次：每次点击自增，清缓存回来时只有最新一次能触发重取
  const refreshToken = useRef(0);
  // 离开过分区就作废离开前点下的刷新
  const visit = useRef(0);
  useEffect(() => {
    if (!active) visit.current += 1;
  }, [active]);

  const load = useCallback(
    async (cursor?: string) => {
      if (inflight.current) return;
      inflight.current = true;
      setLoading(true);
      setError(null);
      const started = generation.current;
      try {
        const page = await call<OnlineUserPage>(CMD.onlineFollowingUsers, { restrict, cursor });
        if (started !== generation.current) return;
        setItems((previous) => {
          const seen = new Set(previous.map((row) => row.user_id));
          return [...previous, ...page.items.filter((row) => !seen.has(row.user_id))];
        });
        setNext(page.next);
        setError(null);
      } catch (reason: unknown) {
        if (started !== generation.current) return;
        setError(isAppError(reason) ? reason.message : String(reason));
      } finally {
        if (started === generation.current) {
          inflight.current = false;
          setLoading(false);
          setLoadedOnce(true);
        }
      }
    },
    [restrict],
  );

  // 换筛选 / 回到前台：同一查询只加载一次；隐藏或没有 token 时不发列表请求
  const listKey = `${restrict}|${reloadKey}`;
  useEffect(() => {
    if (hasToken !== true || !active || loadedKey.current === listKey) return;
    loadedKey.current = listKey;
    generation.current += 1;
    inflight.current = false;
    setItems([]);
    setNext(null);
    setError(null);
    setLoadedOnce(false);
    void load(undefined);
  }, [active, hasToken, listKey, load]);

  // 侧栏重复点击「关注」：先越过后端 TTL 缓存，再刷新第一页
  useEffect(() => {
    if (refreshSignal === lastSignal.current) return;
    lastSignal.current = refreshSignal;
    if (!active || hasToken !== true) return;
    scrollToTop();
    const token = ++refreshToken.current;
    const visitAtClick = visit.current;
    void call(CMD.onlineApiCacheClear)
      .catch(() => undefined)
      .then(() => {
        if (token !== refreshToken.current || visit.current !== visitAtClick) return;
        // 期间可能已经离开该分区或换了账号：不能在旧列表上重建
        if (!activeRef.current || tokenRef.current !== true) return;
        setReloadKey((value) => value + 1);
      });
  }, [active, hasToken, refreshSignal, scrollToTop]);

  useEffect(() => {
    const element = sentinel.current;
    if (!element || !active || error) return undefined;
    const observer = new IntersectionObserver(
      (entries) => {
        if (!entries[0]?.isIntersecting) return;
        if (inflight.current || !next || loading) return;
        void load(next);
      },
      { rootMargin: "600px 0px" },
    );
    observer.observe(element);
    return () => observer.disconnect();
  }, [active, error, load, next, loading]);

  if (!hasToken) return <OnlineEmpty label={ONLINE_LABELS.followingUsers} icon={Users} />;

  return (
    <div className="page-content flex min-h-full flex-col gap-4">
      {items.length > 0 && (
        <TileRetryScope active={active}>
          <div className="author-grid">
            {items.map((user) => (
              <FollowingCard key={user.user_id} user={user} active={active} onOpen={() => openAuthor(user.user_id, user.name)} />
            ))}
          </div>
        </TileRetryScope>
      )}
      {error ? (
        <EmptyState title={items.length ? "加载更多失败" : "加载关注失败"} hint={error}>
          <Button onClick={() => void load(next ?? undefined)}>重试</Button>
        </EmptyState>
      ) : items.length === 0 && loadedOnce && !loading ? (
        <EmptyState title={restrict === "public" ? "还没有关注任何人" : "没有私密关注"} icon={Users}
          hint={restrict === "public" ? "在作者主页关注后，作者会显示在这里。" : "私密关注仅自己可见。"} />
      ) : (
        <div ref={sentinel} className="flex min-h-10 items-center justify-center text-label text-text-2" role="status">
          {loading ? "加载中…" : next && <Button onClick={() => void load(next)}>加载更多</Button>}
        </div>
      )}
    </div>
  );
}
