import { useEffect, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { Download, FolderOpen, Loader2 } from "lucide-react";
import { Button } from "../components/ui";
import { Dialog } from "../components/dialog/Dialog";
import { EmptyState } from "../components/common/EmptyState";
import { CoverImage } from "../components/common/CoverImage";
import { call, CMD, isAppError } from "../lib/ipc";
import { activeTaskOf, useUi } from "../stores/ui";

const labels = {
  waiting: "待下载", running: "下载中", encoding: "转换中", importing: "入库中",
  done: "已入库", failed: "失败", cancelled: "已取消",
};
interface RecordRow {
  id: number;
  title: string;
  source: string;
  source_id: number | null;
  status: keyof typeof labels;
  message: string;
  updated: string;
  path: string | null;
  cover: string | null;
  r18: boolean;
}

const size = 50;
const message = (e: unknown) => isAppError(e) ? e.message : String(e);

export function SubscriptionDownloads({ query, active }: { query: string; active: boolean }) {
  const [rows, setRows] = useState<RecordRow[] | null>(null);
  const [page, setPage] = useState(0);
  const [revision, setRevision] = useState(0);
  const [retrying, setRetrying] = useState<number | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [error, setError] = useState("");
  const running = useUi(s => Boolean(activeTaskOf(s.tasks, "subs")));
  const bump = useUi(s => s.markArtworkImported);
  const toast = useUi(s => s.pushToast);

  useEffect(() => {
    if (!active) return;
    let disposed = false;
    let timer = 0;
    const refresh = async () => {
      try {
        const data = await call<RecordRow[]>(CMD.subscriptionDownloads, { query, offset: page * size, clearFinished: false });
        if (disposed) return;
        if (!data.length && page > 0) setPage(page - 1);
        setRows(data);
        setError("");
      } catch (reason) {
        if (!disposed) setError(message(reason));
      }
      if (!disposed && running) timer = window.setTimeout(refresh, 1000);
    };
    timer = window.setTimeout(refresh, query ? 180 : 0);
    return () => { disposed = true; window.clearTimeout(timer); };
  }, [active, running, page, query, revision]);

  const retry = async (id: number) => {
    setRetrying(id);
    try {
      await call(CMD.retrySubscriptionDownload, { id });
      bump();
    } catch (e) {
      toast({ tone: "error", title: "订阅下载未完成", detail: message(e) });
    } finally {
      setRetrying(null);
      setRevision(n => n + 1);
    }
  };
  const clear = async () => {
    setConfirm(false);
    try {
      await call(CMD.subscriptionDownloads, { query: "", offset: 0, clearFinished: true });
      setPage(0);
      setRevision(n => n + 1);
    } catch (e) { setError(message(e)); }
  };
  const open = (path: string) => {
    void call(CMD.openInFolder, { path }).catch((e) =>
      toast({ tone: "error", title: "无法定位文件", detail: message(e) }));
  };
  return (
    <>
      <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
        <span className="text-label text-text-2">每件作品显示最近一次下载状态，待下载的作品会在检查订阅时继续处理。</span>
        <Button onClick={() => setConfirm(true)} disabled={!rows?.length}>清空已结束记录</Button>
      </div>
      {error ? <EmptyState title="读取记录失败" hint={error}>
        <Button onClick={() => setRevision(n => n + 1)}>重试</Button>
      </EmptyState> : !rows ? <p role="status">加载中…</p> : !rows.length ? (
        <EmptyState icon={Download} title={query ? "没有匹配的记录" : "还没有订阅下载记录"}
          hint={query ? "可以搜索作品标题、作品 ID、订阅名称或 UID。" : "检查收藏订阅后，需要下载或补页的作品会出现在这里。"} />
      ) : (
        <>
          <table className="library-table download-table">
            <thead><tr><th>作品</th><th>收藏来源</th><th>状态</th><th><span className="sr-only">操作</span></th></tr></thead>
            <tbody>{rows.slice(0, size).map(row => (
              <tr key={row.id}>
                <td><div className="flex items-center gap-3">
                  <span className="relative flex h-12 w-12 shrink-0 items-center justify-center overflow-hidden rounded-thumb bg-surface-2">
                    {row.cover ? <CoverImage src={convertFileSrc(row.cover)} isR18={row.r18} /> : <Download size={16} />}
                  </span>
                  <div className="min-w-0"><p className="truncate-1" title={row.title}>{row.title || "Pixiv " + row.id}</p>
                    <p className="text-label text-text-2">PID {row.id}</p></div>
                </div></td>
                <td><p className="truncate-1" title={row.source}>{row.source}</p>
                  {row.source_id && <p className="text-label text-text-2">UID {row.source_id}</p>}</td>
                <td><div className="flex items-center gap-1">
                  {["running", "encoding", "importing"].includes(row.status) && <Loader2 size={14} className="animate-spin" />}
                  <span className={row.status === "failed" ? "text-danger-text" : ""}>{labels[row.status]}</span>
                  {row.status === "done" && <span className="text-label text-text-2">{row.message}</span>}
                </div>
                  {row.status === "failed" && <p className="break-all text-label text-danger-text">{row.message}</p>}
                  <p className="text-label text-text-2">{row.updated}</p>
                </td>
                <td className="text-right">
                  {row.status === "done" && row.path && <Button icon={<FolderOpen size={16} />} onClick={() => open(row.path!)}>定位文件</Button>}
                  {["failed", "cancelled", "waiting"].includes(row.status) &&
                    <Button disabled={running || retrying !== null} onClick={() => void retry(row.id)}>
                      {row.id === retrying ? "下载中" : row.status === "waiting" ? "立即下载" : "重试"}
                    </Button>}
                </td>
              </tr>
            ))}</tbody>
          </table>
          {(page > 0 || rows.length > size) && <div className="mt-4 flex items-center justify-center gap-3">
            <Button disabled={!page} onClick={() => setPage(page - 1)}>上一页</Button>
            <span>第 {page + 1} 页</span>
            <Button disabled={rows.length <= size} onClick={() => setPage(page + 1)}>下一页</Button>
          </div>}
        </>
      )}
      <Dialog open={confirm} title="清空已结束的订阅下载记录？" confirmLabel="清空记录" danger
        onCancel={() => setConfirm(false)} onConfirm={() => void clear()}>
        将清空所有订阅的已结束记录。待处理和自动重试队列、已入库作品及原文件都会保留。
      </Dialog>
    </>
  );
}
