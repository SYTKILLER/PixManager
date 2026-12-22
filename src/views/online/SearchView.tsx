import { useEffect, useMemo, useState } from "react";
import { Search } from "lucide-react";

import { OnlineFeed } from "../../components/online/OnlineFeed";
import { useOnlineAuth } from "../../components/online/OnlineAuth";
import { ONLINE_LABELS } from "../../components/online/nav";
import { CMD, call } from "../../lib/ipc";
import {
  addCondition, describe, emptySearch, matchesSearch, mergedSearch, normalize,
  rankAuthors, readHistory, type SearchQuery,
} from "../../lib/onlineSearch";
import { Button, TriButton } from "../../components/ui";
import { useUi } from "../../stores/ui";
import type { OnlinePage, OnlineUserBrief, OnlineUserPage } from "../../types/ipc";
import { OnlineEmpty } from "./OnlineEmpty";

const HISTORY_KEY = "pixmanager.online-search-history";

function recent() {
  try { return readHistory(localStorage.getItem(HISTORY_KEY)); } catch { return []; }
}

function Authors({ query, word, related, active }: {
  query: SearchQuery; word: string; related: boolean; active: boolean;
}) {
  const mode = useUi((s) => s.onlineAuthorMatch);
  const submit = useUi((s) => s.submitOnlineQuery);
  const [users, setUsers] = useState<OnlineUserBrief[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [request, setRequest] = useState<{ cursor?: string } | null>({});
  const [error, setError] = useState(false);

  useEffect(() => {
    if (!request || !active) return;
    let cancelled = false;
    call<OnlineUserPage>(CMD.onlineSearchUsers, { word, cursor: request.cursor }).then((page) => {
      if (cancelled) return;
      const more = page.next !== request.cursor ? page.next : null;
      const all = [...new Map([...users, ...page.items].map((user) => [user.user_id, user])).values()];
      const ranked = rankAuthors(all, word, mode);
      const exact = ranked.filter((u) => normalize(u.name) === normalize(word));
      if (!related && mode !== "fuzzy" && !more && exact.length === 1) {
        const user = exact[0];
        submit({ ...query, conditions: addCondition(query.conditions, { kind: "author", id: user.user_id, name: user.name }) });
      }
      setUsers(ranked);
      setNext(more);
      setRequest(null);
    }).catch(() => {
      if (!cancelled) { setError(true); setRequest(null); }
    });
    return () => { cancelled = true; };
  }, [active, request, word, users, mode, related, query, submit]);

  if (related && !users.length && !error) return null;
  return (
    <section className="page-content flex flex-wrap items-center gap-2 text-label">
      <span className="text-text-2">{related ? "相关作者" : "选择作者"}</span>
      {(related ? users.slice(0, 4) : users).map((user) => (
        <TriButton key={user.user_id} active={false} onClick={() => submit({
          ...query, keyword: related ? "" : query.keyword,
          conditions: addCondition(query.conditions, { kind: "author", id: user.user_id, name: user.name }),
        })}>
          {user.name} · UID {user.user_id}
        </TriButton>
      ))}
      {error ? <Button onClick={() => { setError(false); setRequest({ cursor: next ?? undefined }); }}>作者加载失败，重试</Button>
        : request ? <span>正在查找作者…</span>
        : related ? next || users.length > 4 ? <Button onClick={() => submit({
          conditions: [{ kind: "author", name: word }], keyword: "",
        })}>更多作者</Button> : null
        : next ? <Button onClick={() => setRequest({ cursor: next })}>继续查找</Button>
        : !users.length && <span>没有匹配的作者，请检查名称或调整作者匹配方式。</span>}
    </section>
  );
}

export function SearchView() {
  const { hasToken } = useOnlineAuth();
  const query = useUi((s) => s.onlineQuery);
  const submit = useUi((s) => s.submitOnlineQuery);
  const active = useUi((s) => s.mode === "online" && s.onlineView === "search");
  const session = useUi((s) => s.onlineSession);
  const mode = useUi((s) => s.onlineAuthorMatch);
  const target = useUi((s) => s.onlineSearchTarget);
  const [history, setHistory] = useState(recent);
  const label = describe(query);

  useEffect(() => {
    if (!label) return;
    const key = JSON.stringify(query);
    setHistory((old) => [query, ...old.filter((q) => JSON.stringify(q) !== key)].slice(0, 12));
  }, [query, label]);
  useEffect(() => {
    try { localStorage.setItem(HISTORY_KEY, JSON.stringify(history)); } catch { /* 可禁用历史存储 */ }
  }, [history]);

  if (!hasToken) return <OnlineEmpty label={ONLINE_LABELS.search} icon={Search} query={label} />;
  if (!label) return (
    <div className="page-content flex flex-col gap-4">
      <p className="text-subheading text-text">搜索 Pixiv</p>
      <p className="text-label text-text-2">输入 @作者或 #标签，用 ↑ ↓ 选择候选，回车确认。按 Tab 固定条件后可继续输入关键词。</p>
      {!!history.length && <>
        <p className="text-micro text-text-3">最近搜索</p>
        <div className="flex flex-wrap gap-2">
          {history.map((q) => <TriButton key={JSON.stringify(q)} active={false} onClick={() => submit(q)}>
            {describe(q)}
          </TriButton>)}
          <Button onClick={() => setHistory([])}>清空记录</Button>
        </div>
      </>}
    </div>
  );

  const author = query.conditions.find((c) => c.kind === "author");
  const combined = !query.conditions.length && target === "all";
  return (
    <>
      {(combined || (author && !author.id)) && <Authors key={JSON.stringify([query, session, mode])}
        query={query} word={author?.name ?? query.keyword} related={combined} active={active} />}
      {(!author || author.id) && <Results query={query} authorId={author?.id} active={active} />}
    </>
  );
}

function Results({ query, authorId, active }: { query: SearchQuery; authorId?: number; active: boolean }) {
  const openViewer = useUi((s) => s.openOnlineViewer);
  const submit = useUi((s) => s.submitOnlineQuery);
  const refresh = useUi((s) => s.onlineViewActivate.search);
  const target = useUi((s) => s.onlineSearchTarget);
  const sort = useUi((s) => s.onlineSearchSort);
  const bookmarkMin = Number(useUi((s) => s.onlineSearchBookmarkMin)) || 0;
  const start = useUi((s) => s.onlineSearchStart);
  const end = useUi((s) => s.onlineSearchEnd);
  const session = useUi((s) => s.onlineSession);
  const [retry, setRetry] = useState(0);
  const [warning, setWarning] = useState<{ key: string; failed: number[] }>();
  const tag = query.conditions.find((c) => c.kind === "tag")?.name;
  const order = authorId ? "date_desc" : sort;
  const feedKey = "search:" + JSON.stringify([query, target, order, bookmarkMin, start, end, retry, session]);
  const word = tag ?? query.keyword;
  const load = useMemo(() => {
    const search = (scope: string) => (cursor?: string) => call<OnlinePage>(CMD.onlineSearch, {
      word, sort: order, target: scope, startDate: start || null, endDate: end || null,
      bookmarkMin: bookmarkMin || null, cursor,
    });
    if (!authorId && (tag || target !== "all")) return search(tag ? "exact" : target);
    const authorPage = (manga: boolean) => (cursor?: string) =>
      call<OnlinePage>(CMD.onlineUserIllusts, { userId: authorId, cursor, manga });
    const sources: Parameters<typeof mergedSearch>[0] = authorId
      ? [authorPage(false), authorPage(true)]
      : [search("partial"), search("title")];
    return mergedSearch(sources, order, (failed) => setWarning({ key: feedKey, failed }));
  }, [feedKey, authorId, tag, target, word, order, start, end, bookmarkMin]);
  const filter = useMemo(() => authorId || (tag && (query.keyword || query.conditions.length > 1))
    ? (item: OnlinePage["items"][number]) => matchesSearch(item, query, start, end)
    : undefined, [authorId, tag, query, start, end]);
  return (
    <>
      {authorId && <p className="page-content text-label text-text-2">UID {authorId} · 插画和漫画按最新发布展示，附加条件在已加载作品中筛选。</p>}
      {warning?.key === feedKey && warning.failed.length > 0 && <div className="page-content text-label" role="status">
        {(authorId ? ["插画", "漫画"] : ["标签", "标题和简介"])[warning.failed[0]]}加载失败，已展示其他结果。
        <Button onClick={() => setRetry((n) => n + 1)}>重新搜索</Button>
      </div>}
      <OnlineFeed feedKey={feedKey} active={active} bookmarkMin={bookmarkMin} searchFilter={filter}
        refreshSignal={refresh} load={load} onOpen={openViewer} emptyTitle="没有搜到作品"
        emptyHint="换个关键词、放宽筛选，或用日文原名再试一次。" onClearSearch={() => submit(emptySearch)} />
    </>
  );
}
