import { Channel } from "@tauri-apps/api/core";
import { create } from "zustand";

import { isOnlineDownloadActive, useUi } from "../stores/ui";
import type { OnlineIllust, OnlineDownloadProgress, OnlineDownloadReport } from "../types/ipc";
import { CMD, call, isAppError } from "./ipc";

export function isOnlineIllustDownloaded(illustId: number) {
  return call<boolean>(CMD.onlineIsDownloaded, { illustId });
}

type DownloadItem = Pick<OnlineIllust, "illust_id" | "title" | "url_square" | "is_r18">;
type Action = "pause" | "cancel";
type Attempt = { id: number; token: number; ready: boolean };

// 只有一个传输槽。高频数据不进入持久化的 UI store。
type LiveDownload = Extract<OnlineDownloadProgress, { phase: "transfer" }> & { id: number };
export const useLiveDownload = create<{ current: LiveDownload | null }>(() => ({ current: null }));

let active: Attempt | undefined;
let sequence = Date.now();
const find = (id: number) => useUi.getState().onlineDownloads.find((task) => task.illust_id === id);

export function downloadOnlineIllust(item: DownloadItem) {
  const { onlineSessionChanging, addOnlineDownload, patchOnlineDownload } = useUi.getState();
  const existing = find(item.illust_id);
  if (onlineSessionChanging || existing?.control || isOnlineDownloadActive(existing?.status)) return;
  if (existing?.status === "paused") {
    patchOnlineDownload(item.illust_id, { status: "waiting" });
  } else {
    const { illust_id, title, url_square, is_r18 } = item;
    addOnlineDownload({ illust_id, title, url_square, is_r18, status: "waiting" });
  }
  pump();
}

// 列表顺序就是调度顺序。等待后端结束当前请求后再放行下一件。
function pump() {
  if (active) return;
  const next = useUi.getState().onlineDownloads.find((task) => task.status === "waiting" && !task.control);
  if (!next) return;
  active = { id: next.illust_id, token: ++sequence, ready: false };
  void runDownload(active);
}

async function sendControl(id: number, action: Action, attempt?: Attempt) {
  const { patchOnlineDownload, pushToast } = useUi.getState();
  try {
    const accepted = await call<boolean>(CMD.onlineControlDownload, {
      illustId: id, action, attempt: attempt?.token ?? null,
    });
    if (attempt && active !== attempt) return;
    if (!accepted) throw new Error("任务状态已变化");
    if (!attempt) patchOnlineDownload(id, { status: "cancelled", control: undefined, snapshot: undefined });
  } catch (reason) {
    if (attempt && active !== attempt) return;
    patchOnlineDownload(id, { control: undefined });
    if (!attempt) pump();
    pushToast({ tone: "error", title: "无法操作下载任务", detail: isAppError(reason) ? reason.message : String(reason) });
  }
}

export function stopDownload(id: number, action: Action) {
  const task = find(id);
  if (!task || task.control) return;
  const canPause = task.status === "waiting" || task.status === "running";
  if (!canPause && !(action === "cancel" && (task.status === "paused" || task.status === "encoding"))) return;
  const { patchOnlineDownload } = useUi.getState();
  if (active?.id === id) {
    patchOnlineDownload(id, { control: action });
    if (active.ready) void sendControl(id, action, active);
  } else if (action === "pause") {
    patchOnlineDownload(id, { status: "paused" });
  } else {
    patchOnlineDownload(id, { control: action });
    void sendControl(id, action);
  }
}

export function pauseAll() {
  const current = active?.id;
  useUi.setState(({ onlineDownloads }) => ({
    onlineDownloads: onlineDownloads.map((task) =>
      task.illust_id !== current && task.status === "waiting" && !task.control
        ? { ...task, status: "paused" as const } : task),
  }));
  if (current !== undefined) stopDownload(current, "pause");
}

export function startAll() {
  if (useUi.getState().onlineSessionChanging) return;
  useUi.setState(({ onlineDownloads }) => ({
    onlineDownloads: onlineDownloads.map((task) =>
      task.status === "paused" && !task.control ? { ...task, status: "waiting" as const } : task),
  }));
  pump();
}

async function runDownload(attempt: Attempt) {
  const illustId = attempt.id;
  const { patchOnlineDownload, markArtworkImported } = useUi.getState();
  try {
    const onProgress = new Channel<OnlineDownloadProgress>((progress) => {
      if (active !== attempt) return;
      if (progress.phase === "transfer") {
        useLiveDownload.setState({ current: { ...progress, id: illustId } });
        return;
      }
      patchOnlineDownload(illustId, { status: progress.phase });
      if (!attempt.ready) {
        attempt.ready = true;
        const pending = find(illustId)?.control;
        if (pending) void sendControl(illustId, pending, attempt);
      }
    });
    const report = await call<OnlineDownloadReport>(CMD.onlineDownload, {
      illustId, attempt: attempt.token, onProgress,
    });
    patchOnlineDownload(illustId, {
      status: "done", control: undefined, snapshot: undefined,
      message: `${report.pages} 页已入库`, directory: report.directory,
    });
    markArtworkImported();
  } catch (reason) {
    const code = isAppError(reason) ? reason.code : undefined;
    const live = useLiveDownload.getState().current;
    const snapshot = live
      ? { completed: live.completed, pages: live.pages, percent: live.percent }
      : find(illustId)?.snapshot;
    patchOnlineDownload(illustId, {
      status: code === "PAUSED" ? "paused" : code === "CANCELLED" ? "cancelled" : "failed",
      control: undefined,
      snapshot: code === "PAUSED" ? snapshot : undefined,
      message: isAppError(reason) ? reason.message : String(reason),
    });
  } finally {
    useLiveDownload.setState({ current: null });
    active = undefined;
    pump();
  }
}
