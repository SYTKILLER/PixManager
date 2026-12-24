import { useEffect, useRef, useState } from "react";

import {
  Bell,
  Bookmark,
  FolderCog,
  FolderOpen,
  Heart,
  Images,
  RefreshCw,
  ScanLine,
  Tag,
  Users,
  Wrench,
  type LucideIcon,
} from "lucide-react";

import { Dialog } from "../dialog/Dialog";
import { CMD, call, isAppError } from "../../lib/ipc";
import { taskIpc } from "../../lib/ipcTyped";
import { planLocalSidebar } from "../../lib/viewNav";
import { activeTaskOf, useUi, type ViewKey } from "../../stores/ui";
import type { BackfillThumbnailsReport, Stats } from "../../types/ipc";
import { ActionMenu } from "../ui/ActionMenu";
import { SidebarFrame, SidebarItem } from "./SidebarFrame";

const NAV: ReadonlyArray<{ key: ViewKey; label: string; Icon: LucideIcon }> = [
  { key: "gallery", label: "画廊", Icon: Images },
  { key: "authors", label: "作者", Icon: Users },
  { key: "tags", label: "标签", Icon: Tag },
  { key: "favorites", label: "本地收藏", Icon: Heart },
  { key: "bookmarkSubs", label: "收藏订阅", Icon: Bookmark },
  { key: "local", label: "本地作品", Icon: FolderOpen },
  { key: "organizer", label: "本地整理", Icon: FolderCog },
];

export function Sidebar() {
  const collapsed = useUi((s) => s.sidebarCollapsed);
  const view = useUi((s) => s.view);
  const setView = useUi((s) => s.setView);
  const activateView = useUi((s) => s.activateView);
  const setScanOpen = useUi((s) => s.setScanOpen);
  const pushToast = useUi((s) => s.pushToast);
  const statsEpoch = useUi((s) => s.statsEpoch);
  const importEpoch = useUi((s) => s.artworkImportEpoch);
  const [statsImport, setStatsImport] = useState(importEpoch);
  const pendingSince = useRef<number | null>(null);
  useEffect(() => {
    if (statsImport === importEpoch) return;
    const now = performance.now();
    pendingSince.current ??= now;
    const remaining = 1500 - (now - pendingSince.current);
    const timer = window.setTimeout(() => {
      pendingSince.current = null;
      setStatsImport(importEpoch);
    }, Math.max(0, Math.min(250, remaining)));
    return () => window.clearTimeout(timer);
  }, [importEpoch, statsImport]);
  const scanResult = useUi((s) => s.scanResult);

  // 统计只算 Pixiv 作品：本地文件（pixiv_id < 0）后端 SQL 里已经排除。
  // 统计只在数据版本/扫描结果变化时重取；切页不需要重新统计。
  const [stats, setStats] = useState<Stats | null>(null);
  useEffect(() => {
    let cancelled = false;
    call<Stats>(CMD.getStats)
      .then((value) => {
        if (!cancelled) setStats(value);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [statsEpoch, scanResult, statsImport]);

  const tasks = useUi((s) => s.tasks);
  const bumpData = useUi((s) => s.bumpData);
  const bumpLibrary = useUi((s) => s.bumpLibrary);

  const [thumbRunning, setThumbRunning] = useState(false);

  // 「补齐缺失缩略图」：多核并行补齐全库缺失的 400px 封面（兼容普通图片与 ZIP 归档）
  const runBackfillThumbnails = async () => {
    if (thumbRunning) return;
    if (activeTaskOf(tasks, "scan")) {
      pushToast({
        tone: "info",
        title: "有扫描或缩略图任务在运行，请稍候",
        detail: "同类任务不能同时跑两次",
      });
      return;
    }
    setThumbRunning(true);
    try {
      const report = await call<BackfillThumbnailsReport>(CMD.backfillMissingThumbnails);
      pushToast({
        tone: report.failed > 0 ? "error" : "info",
        title: report.cancelled ? "已取消补齐缩略图" : "缩略图补齐完成",
        detail:
          report.total_missing === 0
            ? "所有作品都已有 400px 缩略图，无需补齐"
            : `新增 ${report.generated} / ${report.total_missing} · 失败 ${report.failed}`,
      });
      if (report.generated > 0) bumpLibrary();
    } catch (reason: unknown) {
      pushToast({
        tone: "error",
        title: "补齐缩略图失败",
        detail: isAppError(reason) ? reason.message : String(reason),
      });
    } finally {
      setThumbRunning(false);
    }
  };

  const [syncing, setSyncing] = useState(false);
  const [syncError, setSyncError] = useState<string | null>(null);

  // 同步元数据：默认只补「没同步过 / 上次失败」的作品；Shift+点击走全量重同步
  const runSync = async (full = false) => {
    if (syncing) return;
    if (activeTaskOf(tasks, "sync")) {
      pushToast({
        tone: "info",
        title: "有同步任务在运行，请稍候",
        detail: "同类任务不能同时跑两次",
      });
      return;
    }
    setSyncing(true);
    setSyncError(null);
    try {
      const report = await taskIpc.syncMetadata(full);
      const stats = `成功 ${report.synced} · 已删除 ${report.deleted} · 失败 ${report.failed}`;
      pushToast({
        tone: report.auth_error ? "error" : "info",
        title: "同步完成",
        // 授权失败时把原因原文附在统计后面，换行显示
        detail: report.auth_error ? `${stats}\n${report.auth_error}` : stats,
      });
      // 同步会补标题/作者/标签，画廊里的卡片要立刻更新
      bumpData();
    } catch (reason: unknown) {
      setSyncError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setSyncing(false);
    }
  };

  const [subRunning, setSubRunning] = useState(false);
  const [subError, setSubError] = useState<string | null>(null);

  // 「订阅更新」：检查所有启用的订阅，发现新作品就下载 → 入库 → 缩略图 → 元数据
  const runSubs = async () => {
    if (subRunning) return;
    // 订阅与补缺页共用后端的下载槽，二者只能有一个在跑；同步可以并行
    if (activeTaskOf(tasks, ["subs", "repair"])) {
      pushToast({
        tone: "info",
        title: "有下载任务在运行，请稍候",
        detail: "订阅更新与校验图片不能同时跑",
      });
      return;
    }
    setSubRunning(true);
    setSubError(null);
    try {
      const batch = await taskIpc.checkAllSubs(false);
      const { results, checked, interrupted, cancelled, check_failed: failed, unchecked_subscriptions: unchecked } = batch;
      const newFound = results.reduce((sum, row) => sum + row.new_found, 0);
      const downloaded = results.reduce((sum, row) => sum + row.downloaded, 0);
      pushToast({
        tone: failed > 0 ? "error" : "info",
        title: cancelled ? "订阅更新已取消" : failed > 0 ? "订阅更新未完整" : "订阅更新完成",
        detail: [
          `检查成功 ${checked} 条 · 异常 ${failed} 条 · 取消 ${interrupted} 条 · 未检查 ${unchecked} 条`,
          `新增 ${newFound} 件 · 下载 ${downloaded} 件`,
          results.find((row) => row.error)?.error,
        ].filter(Boolean).join("\n"),
      });
      if (downloaded > 0) useUi.getState().markArtworkImported();
    } catch (reason: unknown) {
      setSubError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setSubRunning(false);
    }
  };

  const [repairRunning, setRepairRunning] = useState(false);
  const [repairError, setRepairError] = useState<string | null>(null);

  // 「校验图片」：全库找图片数少于 page_count 的作品，逐件和远端核对补页。
  // 并发沿用设置里的图片并发上限，已齐全的作品不会重新下载。
  const runRepair = async () => {
    if (repairRunning) return;
    if (activeTaskOf(tasks, ["subs", "repair"])) {
      pushToast({
        tone: "info",
        title: "有下载任务在运行，请稍候",
        detail: "订阅更新与校验图片不能同时跑",
      });
      return;
    }
    setRepairRunning(true);
    setRepairError(null);
    try {
      const report = await taskIpc.repairImages();
      pushToast({
        tone: "info",
        title: "校验完成",
        detail: `检查 ${report.checked} · 补齐 ${report.repaired} · 失败 ${report.failed}`,
      });
      bumpData();
    } catch (reason: unknown) {
      setRepairError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setRepairRunning(false);
    }
  };

  return (
    <>
      <SidebarFrame>
        <nav aria-label="本地导航" className="rail-items">
          {NAV.map(({ key, label, Icon }) => (
            <SidebarItem
              key={key}
              label={label}
              icon={Icon}
              active={view === key}
              aria-current={view === key ? "page" : undefined}
              onClick={() => {
                // 点当前页：交给该页刷新首屏（或在子列表里回到父页）
                if (planLocalSidebar(view, key) === "repeat") activateView(key);
                else setView(key);
              }}
            />
          ))}
        </nav>

        <div className="rail-library">
          <ActionMenu label="管理资料库" side="right" showLabel={!collapsed}
            footer={stats && `${stats.artworks} 件作品 · ${stats.images} 张图 · ${stats.authors} 位作者`}
            items={[
              { label: "扫描图片", icon: <ScanLine size={16} />, onSelect: () => setScanOpen(true) },
              { label: "补齐缺失缩略图", icon: <Images size={16} />, disabled: thumbRunning, onSelect: () => void runBackfillThumbnails() },
              { label: "同步元数据", icon: <RefreshCw size={16} />, disabled: syncing,
                title: "按住 Shift 点击可全量同步", onSelect: (event) => void runSync(event.shiftKey) },
              { label: "订阅更新", icon: <Bell size={16} />, disabled: subRunning, onSelect: runSubs },
              { label: "校验图片", icon: <Wrench size={16} />, disabled: repairRunning, onSelect: runRepair },
            ]} />
        </div>
      </SidebarFrame>

      <Dialog
        open={syncError !== null}
        title="同步失败"
        confirmLabel="知道了"
        onCancel={() => setSyncError(null)}
        onConfirm={() => setSyncError(null)}
      >
        <p className="text-micro text-danger">{syncError}</p>
      </Dialog>

      <Dialog
        open={subError !== null}
        title="订阅更新失败"
        confirmLabel="知道了"
        onCancel={() => setSubError(null)}
        onConfirm={() => setSubError(null)}
      >
        <p className="text-micro text-danger">{subError}</p>
      </Dialog>

      <Dialog
        open={repairError !== null}
        title="校验失败"
        confirmLabel="知道了"
        onCancel={() => setRepairError(null)}
        onConfirm={() => setRepairError(null)}
      >
        <p className="text-micro text-danger">{repairError}</p>
      </Dialog>
    </>
  );
}
