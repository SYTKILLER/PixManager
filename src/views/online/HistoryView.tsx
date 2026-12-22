import { useEffect, useRef, useState } from "react";
import { History } from "lucide-react";
import { Button, Switch, TriButton } from "../../components/ui";
import { Dialog } from "../../components/dialog/Dialog";
import { useOnlineAuth } from "../../components/online/OnlineAuth";
import { OnlineFeed } from "../../components/online/OnlineFeed";
import { changeHistory, readHistory } from "../../lib/onlineHistory";
import { useUi } from "../../stores/ui";
import { OnlineEmpty } from "./OnlineEmpty";

const ranges = ["全部", "今天", "昨天", "更早"] as const;
export function HistoryView() {
  const { accountId, hasToken } = useOnlineAuth();
  const active = useUi(s => s.mode === "online" && s.onlineView === "history" && !s.onlineSessionChanging);
  if (!active) return null;
  if (!accountId || !hasToken) return <OnlineEmpty label="浏览历史" icon={History} />;
  return <AccountHistory key={accountId} account={accountId} />;
}

function AccountHistory({ account }: { account: string }) {
  const pause = useUi(s => s.pauseHistory);
  const setPause = useUi(s => s.setPauseHistory);
  const open = useUi(s => s.openOnlineViewer);
  const viewing = useUi(s => Boolean(s.onlineViewer));
  const refresh = useUi(s => s.onlineViewActivate.history);
  const [range, setRange] = useState<typeof ranges[number]>("全部");
  const [revision, setRevision] = useState(0);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const wasViewing = useRef(viewing);
  useEffect(() => {
    if (wasViewing.current && !viewing) setRevision(n => n + 1);
    wasViewing.current = viewing;
  }, [viewing]);

  const load = async () => {
    const today = new Date();
    today.setHours(0, 0, 0, 0);
    const yesterday = new Date(today);
    yesterday.setDate(today.getDate() - 1);
    const rows = await readHistory(account);
    const items = rows.filter(row => {
      const when = (row.viewed_at ?? 0) * 1000;
      return range === "全部" || range === (when >= +today ? "今天" : when >= +yesterday ? "昨天" : "更早");
    });
    return { items, next: null };
  };
  const remove = async (id?: number) => {
    setBusy(true);
    try {
      await changeHistory(account, id === undefined ? { kind: "clear" } : { kind: "remove", id });
      setRevision(n => n + 1);
      setConfirm(false);
    } catch {
      // 写入失败已由 changeHistory 提示，保留列表供重试。
    } finally { setBusy(false); }
  };
  return (
    <>
      <div className="flex flex-wrap items-center gap-2 px-6 pt-4">
        {ranges.map(name => <TriButton key={name} active={range === name} onClick={() => setRange(name)}>{name}</TriButton>)}
        <span className="ml-auto text-label text-text-2">暂停记录</span>
        <Switch checked={pause} onChange={setPause} label="暂停记录浏览历史" />
        <Button disabled={busy} onClick={() => setConfirm(true)}>清空历史</Button>
      </div>
      <p className="px-6 pt-2 text-micro text-text-3">仅保存在本机，按账号保留最近 1000 件作品。右键可移除单条记录。</p>
      <OnlineFeed key={revision + ":" + refresh} feedKey={"history:" + range}
        load={load} onOpen={open} onRemoveHistory={item => void remove(item.illust_id)}
        emptyTitle="暂无浏览记录" emptyHint={pause ? "已暂停记录在线浏览历史。" : "在在线查看器中打开作品后，可从这里继续浏览。"} />
      <Dialog open={confirm} title="清空浏览历史？" danger busy={busy} confirmLabel="清空历史"
        onCancel={() => setConfirm(false)} onConfirm={() => void remove()}>
        将移除当前账号在本机的所有浏览记录，包括其他日期的记录。已下载的作品和收藏不受影响。
      </Dialog>
    </>
  );
}
