import { useState, type ReactNode } from "react";
import { RefreshCw } from "lucide-react";

import { isAppError } from "../../lib/ipc";
import { taskIpc } from "../../lib/ipcTyped";
import { useUi, type PageSearchKey } from "../../stores/ui";
import { IconButton } from "../ui";
import { ToolbarSearch, TopbarLayout } from "./TopbarLayout";

const PAGES: Record<PageSearchKey, { title: string; search: string; unit: string }> = {
  authors: { title: "作者", search: "搜索作者", unit: "位作者" },
  tags: { title: "标签", search: "搜索标签", unit: "个标签" },
  favorites: { title: "本地收藏", search: "搜索收藏夹", unit: "个收藏夹" },
  bookmarkSubs: { title: "收藏订阅", search: "搜索订阅", unit: "个订阅" },
};

function RefreshAvatarsButton() {
  const [refreshing, setRefreshing] = useState(false);
  const bumpAuthors = useUi((state) => state.bumpAuthors);
  const pushToast = useUi((state) => state.pushToast);

  const refresh = async () => {
    if (refreshing) return;
    setRefreshing(true);
    try {
      const updated = await taskIpc.refreshAvatars();
      bumpAuthors();
      pushToast({ tone: "info", title: `已更新 ${updated} 个头像` });
    } catch (reason: unknown) {
      pushToast({ tone: "error", title: "更新头像失败", detail: isAppError(reason) ? reason.message : String(reason) });
    } finally {
      setRefreshing(false);
    }
  };

  return (
    <IconButton label={refreshing ? "正在更新作者头像" : "更新作者头像"} disabled={refreshing} onClick={refresh}>
      <RefreshCw size={16} aria-hidden="true" />
    </IconButton>
  );
}

export function PageTopbar({ view, total, children, searchPlaceholder }: { view: PageSearchKey; total?: number; children?: ReactNode; searchPlaceholder?: string }) {
  const value = useUi((state) => state.pageSearch[view]);
  const setPageSearch = useUi((state) => state.setPageSearch);
  const { title, search, unit } = PAGES[view];

  return (
    <TopbarLayout title={title} count={total === undefined ? undefined : `${total} ${unit}`} search={(
      <ToolbarSearch value={value} placeholder={searchPlaceholder ?? search}
        onChange={(next) => setPageSearch(view, next)} onClear={() => setPageSearch(view, "")} />
    )}>
      {children}
      {view === "authors" && <RefreshAvatarsButton />}
    </TopbarLayout>
  );
}
