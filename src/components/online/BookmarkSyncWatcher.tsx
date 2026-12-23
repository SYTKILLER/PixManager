import { useEffect, useState } from "react";
import { RefreshCw, X } from "lucide-react";

import { CMD, call, isAppError } from "../../lib/ipc";
import { useUi } from "../../stores/ui";
import type {
  BatchItemInput,
  BookmarkSyncCheckResponse,
  BookmarkSyncStatusResponse,
  ConfirmBatchReport,
} from "../../types/ipc";
import { BatchConfirmDialog, type BatchConfirmCandidate } from "../batch/BatchConfirmDialog";
import { Button, IconButton } from "../ui";
import { NotificationCard } from "../ui/NotificationStack";

const START_CHECK_DELAY_MS = 5000;

/**
 * 启动时自动检查双收藏流（public + private）是否有新收藏：
 * - 仅当当前账号已初始化锚点时触发，绝不静默开始下载；
 * - 发现新收藏或上次暂缓项时在右下角弹出轻提示，点击后进入统一确认弹窗；
 * - 取消勾选默认标记为 `deferred`（下次启动继续提醒）。
 */
export function BookmarkSyncWatcher() {
  const pushToast = useUi((state) => state.pushToast);
  const [notice, setNotice] = useState<BookmarkSyncCheckResponse | null>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let cancelled = false;
    const timer = setTimeout(() => {
      void (async () => {
        try {
          const status = await call<BookmarkSyncStatusResponse>(CMD.bookmarkSyncStatus);
          if (cancelled || !status.initialized) return;
          const result = await call<BookmarkSyncCheckResponse>(CMD.bookmarkSyncCheck, {
            maxPages: 20,
          });
          if (cancelled) return;
          if (result.pending_items.length > 0 || result.has_circuit_breaker) {
            setNotice(result);
          }
        } catch {
          // 启动自动检查失败保持静默，用户可随时在收藏页手动点击检查
        }
      })();
    }, START_CHECK_DELAY_MS);

    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, []);

  if (!notice) return null;

  const reportMap = new Map(notice.integrity_reports.map((r) => [r.pixiv_id, r]));
  const candidates: BatchConfirmCandidate[] = notice.pending_items.map((item) => ({
    pixiv_id: item.pixiv_id,
    title: item.title,
    author_name: item.author_name,
    thumb_url: item.thumb_url,
    is_r18: item.is_r18,
    remote_page_count: item.page_count,
    integrity: reportMap.get(item.pixiv_id)?.status ?? { kind: "not_downloaded" },
  }));

  const handleConfirm = async (selected: BatchItemInput[], unselectedIds: number[]) => {
    setBusy(true);
    try {
      const report = await call<ConfirmBatchReport>(CMD.queueConfirmBatch, {
        request: {
          source: "auto_sync",
          filter_summary: "自动发现的新收藏（双流同步）",
          items: selected,
        },
      });
      await call(CMD.bookmarkSyncResolve, {
        request: {
          queued_ids: selected.map((x) => x.pixiv_id),
          deferred_ids: unselectedIds,
          ignored_ids: [],
        },
      });
      pushToast({
        title: `已加入下载队列 ${report.enqueued} 件`,
        detail: unselectedIds.length > 0 ? `${unselectedIds.length} 件未勾选，已暂缓（下次启动继续提醒）` : undefined,
        tone: "info",
      });
      setDialogOpen(false);
      setNotice(null);
    } catch (reason) {
      pushToast({
        title: "确认新收藏下载失败",
        detail: isAppError(reason) ? reason.message : String(reason),
        tone: "error",
      });
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {!dialogOpen && (
        <NotificationCard>
          <div className="rounded-card border border-line bg-surface p-4 shadow-lg">
            <div className="flex items-start justify-between gap-2">
              <p className="text-label text-text">
                {notice.pending_items.length > 0
                  ? `发现 ${notice.pending_items.length} 件新收藏待确认下载`
                  : "收藏同步触发安全熔断"}
              </p>
              <IconButton label="关闭提示" onClick={() => setNotice(null)}>
                <X size={14} />
              </IconButton>
            </div>
            <p className="mt-1 text-micro text-text-2">
              {notice.has_circuit_breaker
                ? "部分收藏流未命中旧锚点，已停止推进节点以防误下旧收藏，请在收藏页检查或重设起点。"
                : "包含公开与私密收藏的新增项及上次暂缓项，确认后才会加入队列。"}
            </p>
            <div className="mt-3 flex items-center gap-2">
              {notice.pending_items.length > 0 && (
                <Button variant="primary" icon={<RefreshCw size={13} />} onClick={() => setDialogOpen(true)}>
                  查看并确认下载
                </Button>
              )}
              <Button onClick={() => setNotice(null)}>稍后处理</Button>
            </div>
          </div>
        </NotificationCard>
      )}

      {dialogOpen && (
        <BatchConfirmDialog
          open
          title="确认下载新收藏"
          sourceLabel="自动增量同步（公开 + 私密）"
          filterNotice={
            notice.has_circuit_breaker
              ? "注意：有收藏流触发了 20 页安全熔断，旧锚点未被推进。"
              : "提示：取消勾选的作品默认标记为暂缓（下次启动仍会提醒）。"
          }
          candidates={candidates}
          busy={busy}
          onCancel={() => setDialogOpen(false)}
          onConfirm={(selected, unselected) => void handleConfirm(selected, unselected)}
        />
      )}
    </>
  );
}
