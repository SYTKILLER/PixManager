import { useEffect, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { Users } from "lucide-react";

import { AuthorCard } from "../components/common/AuthorCard";
import { CoverImage } from "../components/common/CoverImage";
import { EmptyState } from "../components/common/EmptyState";
import { useScrollToTop, useSubpageScroll } from "../components/layout/ViewStack";
import { PageTopbar } from "../components/topbar/PageTopbar";
import { Button } from "../components/ui";
import { ArtworkList } from "../components/wall/ArtworkList";
import { CMD, call, isAppError } from "../lib/ipc";
import { planRepeat } from "../lib/viewNav";
import { useUi } from "../stores/ui";
import type { AuthorRow } from "../types/ipc";

const SEARCH_DEBOUNCE_MS = 300;

export function Authors() {
  const q = useUi((state) => state.pageSearch.authors);
  const setPageSearch = useUi((state) => state.setPageSearch);
  const active = useUi((state) => state.mode === "local" && state.view === "authors");
  // 重复点「作者列表」：在作者作品里就回父页，否则刷新作者列表
  const refreshSignal = useUi((state) => state.viewActivate.authors);
  const [rows, setRows] = useState<AuthorRow[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [current, setCurrent] = useState<AuthorRow | null>(null);
  const [reloadKey, setReloadKey] = useState(0);
  const [requestKey, setRequestKey] = useState<string | null>(null);
  const pendingAuthor = useUi((state) => state.pendingAuthor);
  const consumePending = useUi((state) => state.consumePending);
  // 整库被替换（恢复备份等）后已访问作者页必须重取；普通写操作不再影响列表
  const libraryEpoch = useUi((state) => state.libraryEpoch);
  // 页内「更新作者头像」需要立即看到新头像
  const authorsEpoch = useUi((state) => state.authorsEpoch);
  const rememberScroll = useSubpageScroll(current !== null);
  const scrollToTop = useScrollToTop();

  const listKey = `${q.trim()}|${libraryEpoch}|${authorsEpoch}|${reloadKey}`;
  const loadedKey = useRef<string | null>(null);
  const lastRefresh = useRef(refreshSignal);

  // 重复点击当前侧栏项：子列表回父页（父页数据还在，不重拉），根列表刷新首屏
  useEffect(() => {
    if (refreshSignal === lastRefresh.current) return;
    lastRefresh.current = refreshSignal;
    if (planRepeat(current !== null) === "back-to-parent") {
      setCurrent(null);
      return;
    }
    scrollToTop();
    setReloadKey((key) => key + 1);
  }, [current, refreshSignal, scrollToTop]);

  // 只在回到前台且查询变了时排一次防抖加载；离开页面前的请求继续结算，回来不重发
  useEffect(() => {
    if (!active || current !== null || loadedKey.current === listKey) return undefined;
    let cancelled = false;
    const timer = setTimeout(() => {
      if (cancelled) return;
      loadedKey.current = listKey;
      setRequestKey(listKey);
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [active, current, listKey]);

  // 请求对应的查询仍是当前查询时执行；查询变化会在 cleanup 里作废旧请求
  useEffect(() => {
    if (!requestKey || requestKey !== listKey) return undefined;
    let cancelled = false;
    setLoading(true);
    call<AuthorRow[]>(CMD.listAuthors, { q: q.trim() || undefined })
      .then((data) => {
        if (cancelled) return;
        setRows(data);
        setError(null);
      })
      .catch((reason: unknown) => {
        if (cancelled) return;
        setError(isAppError(reason) ? reason.message : String(reason));
        // 失败后不自动重试：换搜索词或重新点侧栏项才会再取
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [requestKey, listKey, q]);

  // 从查看器点作者名进来：直接打开该作者的作品列表。这里只用到 id 与 name，
  // 其余 AuthorRow 字段不会出现在作品列表里，给占位值即可。
  useEffect(() => {
    if (!pendingAuthor) return;
    setCurrent({
      id: pendingAuthor.id,
      pixiv_user_id: 0,
      name: pendingAuthor.name,
      artwork_count: 0,
      avatar_path: null,
      covers: [],
    });
    consumePending();
  }, [pendingAuthor, consumePending]);

  // 视图内切到该作者的作品，不再单独做作者信息头部
  if (current) {
    return (
      <ArtworkList
        refreshOnImport
        extraQuery={{ author_id: current.id }}
        heading={current.name}
        active={active}
        onChanged={() => setReloadKey((key) => key + 1)}
        onBack={() => setCurrent(null)}
      />
    );
  }

  return (
    <div className="flex min-h-full flex-col">
      <PageTopbar view="authors" total={!loading && !error ? rows.length : undefined} />
      <div className="page-content flex flex-1 flex-col">
        {error ? (
          <EmptyState title="加载失败" hint={error}>
            <Button onClick={() => setReloadKey((key) => key + 1)}>重试</Button>
          </EmptyState>
        ) : loading ? (
          <p className="py-8 text-center text-micro text-text-2">加载中…</p>
        ) : rows.length === 0 ? (
          <EmptyState icon={Users} title={q.trim() ? "没有匹配的作者" : "还没有作者"}
            hint={q.trim() ? "换个作者名或 Pixiv ID 试试。" : "扫描作品并同步元数据后，作者会显示在这里。"}>
            {q.trim() && <Button onClick={() => setPageSearch("authors", "")}>清除搜索</Button>}
          </EmptyState>
        ) : (
          <div className="author-grid">
            {rows.map((row) => (
              <AuthorCard
                key={row.id}
                name={row.name}
                userId={row.pixiv_user_id}
                avatar={row.avatar_path && !row.avatar_path.startsWith("http") ? convertFileSrc(row.avatar_path) : null}
                covers={row.covers.slice(0, 3).map((cover) => (
                  <CoverImage key={cover.path} src={convertFileSrc(cover.path)} isR18={cover.is_r18} />
                ))}
                count={row.artwork_count}
                onOpen={() => {
                  rememberScroll();
                  setCurrent(row);
                }}
              />
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
