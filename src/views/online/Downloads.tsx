import { useCallback, useEffect, useState } from "react";
import { Check, CircleAlert, CircleX, Clock, Download, FileUp, FolderOpen, Loader2, Pause, Play, RotateCw, Trash2, X } from "lucide-react";

import { ImportLinksModal } from "../../components/batch/ImportLinksModal";
import { CoverImage } from "../../components/common/CoverImage";
import { EmptyState } from "../../components/common/EmptyState";
import { Button, IconButton } from "../../components/ui";
import { CMD, call, isAppError } from "../../lib/ipc";
import { downloadOnlineIllust, pauseAll, startAll, stopDownload, useLiveDownload } from "../../lib/onlineDownload";
import { useOnlineImage } from "../../lib/onlineImage";
import { isOnlineDownloadActive, useUi, type OnlineDownloadTask } from "../../stores/ui";
import type { QueueListResponse } from "../../types/ipc";

const STATUS = {
  paused: { label: "已暂停", Icon: Pause, color: "text-text-2" },
  waiting: { label: "等待中", Icon: Clock, color: "text-text-2" },
  encoding: { label: "转换中", Icon: Loader2, color: "text-text-2 animate-spin" },
  importing: { label: "入库中", Icon: Loader2, color: "text-text-2 animate-spin" },
  running: { label: "下载中", Icon: Loader2, color: "text-text-2 animate-spin" },
  done: { label: "已入库", Icon: Check, color: "text-accent-text" },
  failed: { label: "失败", Icon: CircleAlert, color: "text-danger-text" },
  interrupted: { label: "已中断", Icon: CircleAlert, color: "text-text-2" },
  cancelled: { label: "已取消", Icon: CircleX, color: "text-text-2" },
};

function formatSpeed(bytes: number) {
  const unit = bytes >= 1e9 ? 3 : bytes >= 1e6 ? 2 : 1;
  return (bytes / 1000 ** unit).toFixed(1) + " " + ["", "KB", "MB", "GB"][unit] + "/s";
}

function DownloadStatus({ task }: { task: OnlineDownloadTask }) {
  const live = useLiveDownload((state) => state.current?.id === task.illust_id ? state.current : null);
  const { label, Icon, color } = STATUS[task.status];
  const paused = task.status === "paused";
  const running = task.status === "running";
  const progress = paused ? task.snapshot : running ? live ?? task.snapshot : undefined;
  if (!progress) {
    return (
      <span className="inline-flex items-center gap-2 text-text-2">
        <Icon size={16} aria-hidden="true" className={color} />
        <span className={task.status === "failed" ? "text-danger-text" : undefined}>{running ? "准备中" : label}</span>
      </span>
    );
  }

  const { completed, pages, percent } = progress;
  const title = paused ? "已暂停" : !live ? "准备中" : pages > 1 ? "" : label;
  return (
    <div className="max-w-sm text-text-2 tabular-nums">
      <div className="flex flex-wrap items-center justify-between gap-x-2">
        <span>{title}{pages > 1 && ` ${completed} / ${pages} 页`}</span>
        {running && live && <span className="text-label">{formatSpeed(live.bytes_per_second)}</span>}
      </div>
      <div className="mt-1 flex items-center gap-2 text-label">
        {percent === null && paused
          ? <div className="h-1 w-full rounded-full bg-surface-2" />
          : <progress aria-label={paused ? "暂停时进度" : "下载进度"} max={100} value={percent ?? undefined}
              className="h-1.5 min-w-0 flex-1" style={{ accentColor: paused ? "var(--color-text-2)" : "var(--color-accent)" }} />}
        {percent !== null && <span>{percent}%</span>}
      </div>
    </div>
  );
}

function DownloadRow({ task }: { task: OnlineDownloadTask }) {
  const image = useOnlineImage(task.url_square);
  const pushToast = useUi((state) => state.pushToast);
  const canPause = task.status === "waiting" || task.status === "running";
  const canCancel = canPause || task.status === "paused" || task.status === "encoding";
  const retry = task.status === "failed" || task.status === "interrupted" || task.status === "cancelled";
  const remove = () => useUi.setState(({ onlineDownloads }) => ({
    onlineDownloads: onlineDownloads.filter((row) => row !== task),
  }));

  const openFolder = (path: string) => {
    void call(CMD.openInFolder, { path }).catch((reason: unknown) => {
      pushToast({ tone: "error", title: "打开下载文件夹失败", detail: isAppError(reason) ? reason.message : String(reason) });
    });
  };

  return (
    <tr>
      <td>
        <div className="flex items-center gap-3">
          <span className="relative h-12 w-12 shrink-0 overflow-hidden rounded-thumb bg-surface-2">
            <CoverImage src={image.src} isR18={task.is_r18} onError={image.handleImageError} />
          </span>
          <div className="min-w-0">
            <p className="truncate-1 text-body" title={task.title}>{task.title || `Pixiv ${task.illust_id}`}</p>
            <p className="text-label text-text-2 tabular-nums">{task.status === "done" ? task.message : `Pixiv ${task.illust_id}`}</p>
          </div>
        </div>
      </td>
      <td>
        <DownloadStatus task={task} />
        {task.status === "failed" && task.message && <p className="break-words text-label text-text-2">{task.message}</p>}
      </td>
      <td className="text-right">
        <div className="flex justify-end gap-2">
          {canPause && <IconButton label="暂停" disabled={!!task.control} onClick={() => stopDownload(task.illust_id, "pause")}><Pause size={16} /></IconButton>}
          {task.status === "paused" && <IconButton label="开始" disabled={!!task.control} onClick={() => downloadOnlineIllust(task)}><Play size={16} /></IconButton>}
          {canCancel && <IconButton label="取消下载" disabled={!!task.control} onClick={() => stopDownload(task.illust_id, "cancel")}><X size={16} /></IconButton>}
          {retry && <>
            <IconButton label={task.status === "cancelled" ? "重新下载" : "重试"} onClick={() => downloadOnlineIllust(task)}><RotateCw size={16} /></IconButton>
            <IconButton label="移除记录" onClick={remove}><Trash2 size={16} /></IconButton>
          </>}
        </div>
        {task.status === "done" && task.directory && (
          <Button icon={<FolderOpen size={16} />} onClick={() => task.directory && openFolder(task.directory)}>打开文件夹</Button>
        )}
      </td>
    </tr>
  );
}

export function Downloads() {
  const tasks = useUi((state) => state.onlineDownloads);
  const clearHistory = useUi((state) => state.clearOnlineDownloadHistory);
  const pushToast = useUi((state) => state.pushToast);
  const [importOpen, setImportOpen] = useState(false);
  const [persisted, setPersisted] = useState<QueueListResponse | null>(null);

  const loadPersisted = useCallback(() => {
    void call<QueueListResponse>(CMD.queueList, { limit: 200 })
      .then(setPersisted)
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    loadPersisted();
  }, [loadPersisted]);

  const runQueueAction = async (action: string, pixivIds?: number[]) => {
    try {
      await call(CMD.queueAction, { action, pixivIds: pixivIds ?? null });
      loadPersisted();
    } catch (reason) {
      pushToast({
        tone: "error",
        title: "队列操作失败",
        detail: isAppError(reason) ? reason.message : String(reason),
      });
    }
  };

  const hasPersisted = Boolean(persisted && persisted.summary.total > 0);

  return (
    <div className="page-content flex flex-col gap-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Button variant="primary" icon={<FileUp size={15} />} onClick={() => setImportOpen(true)}>
          导入链接 / 聊天记录
        </Button>
        <div className="flex gap-2">
          <Button onClick={pauseAll} disabled={!tasks.some((t) => !t.control && (t.status === "waiting" || t.status === "running"))}>全部暂停</Button>
          <Button onClick={startAll} disabled={!tasks.some((t) => !t.control && t.status === "paused")}>全部开始</Button>
          <Button onClick={clearHistory} disabled={tasks.every((task) => task.status === "paused" || isOnlineDownloadActive(task.status))}>
            清空记录
          </Button>
        </div>
      </div>

      {hasPersisted && persisted && (
        <section className="rounded-card border border-line bg-surface p-4">
          <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
            <div className="text-label text-text">
              持久化批次队列（等待 {persisted.summary.pending} · 运行 {persisted.summary.running} · 暂停 {persisted.summary.paused} · 失败/退避 {persisted.summary.failed + persisted.summary.retry_wait}）
            </div>
            <div className="flex gap-2">
              <Button onClick={() => void runQueueAction("pause")}>暂停全部</Button>
              <Button onClick={() => void runQueueAction("resume")}>继续全部</Button>
              <Button onClick={() => void runQueueAction("retry")}>重试失败</Button>
              <Button onClick={() => void runQueueAction("clear_finished")}>清理已结束</Button>
              <Button onClick={loadPersisted}>刷新</Button>
            </div>
          </div>
          <div className="max-h-64 overflow-y-auto">
            <table className="library-table w-full">
              <thead>
                <tr>
                  <th scope="col">作品 ID</th>
                  <th scope="col">来源</th>
                  <th scope="col">状态</th>
                  <th scope="col">说明</th>
                </tr>
              </thead>
              <tbody>
                {persisted.items.map((row) => (
                  <tr key={row.id}>
                    <td className="tabular-nums text-label">{row.title || `Pixiv ${row.pixiv_id}`}</td>
                    <td className="text-micro text-text-3">{row.source}</td>
                    <td className="text-micro text-text-2">{row.state}</td>
                    <td className="max-w-[260px] truncate text-micro text-text-3" title={row.last_error ?? undefined}>
                      {row.last_error || (row.missing_pages?.length ? `待补 ${row.missing_pages.length} 页` : "—")}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      )}

      {tasks.length === 0 ? (
        !hasPersisted ? (
          <EmptyState title="还没有下载任务" hint="从作品卡片、查看器下载作品，或点击左上角批量导入 Pixiv 链接。" icon={Download} />
        ) : null
      ) : (
        <table className="library-table download-table">
          <thead><tr><th scope="col">作品</th><th scope="col">状态</th><th scope="col"><span className="sr-only">操作</span></th></tr></thead>
          <tbody>{tasks.map((task) => <DownloadRow key={task.illust_id} task={task} />)}</tbody>
        </table>
      )}

      <ImportLinksModal
        open={importOpen}
        onClose={() => setImportOpen(false)}
        onEnqueued={loadPersisted}
      />
    </div>
  );
}
