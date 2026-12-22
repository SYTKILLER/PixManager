import { Channel, convertFileSrc } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState, useSyncExternalStore } from "react";

import { CMD, call, isAppError } from "./ipc";
import { cachedPath, forgetPath, noteAccess, rememberPath, trackImage } from "./onlineCache";

// 静态图按 URL 缓存，动图按作品 ID 缓存。
type AssetKey = string | number;

type UgoiraTransferProgress =
  | { phase: "downloading"; received: number; total: number | null }
  | { phase: "encoding"; processed: number; total: number };

type UgoiraProgress = UgoiraTransferProgress | { phase: "displaying" };

interface AssetRequest {
  task: Promise<string>;
  progress?: UgoiraProgress;
}

const inflight = new Map<AssetKey, AssetRequest>();
const progressListeners = new Set<() => void>();
let previewVersion = Date.now();

function resolveOnlineAsset(key: AssetKey, refresh = false, thumbnailId?: number): Promise<string> {
  const hit = cachedPath(key);
  if (hit) return Promise.resolve(hit);

  const pending = inflight.get(key);
  if (pending) return pending.task;

  const preview = typeof key === "number";
  const reportProgress = (progress: UgoiraProgress) => {
    const current = inflight.get(key);
    if (!current || current.task !== task || current.progress?.phase === "displaying") return;
    current.progress = progress;
    progressListeners.forEach((notify) => notify());
  };
  const request = preview
    ? call<string>(CMD.onlineUgoiraPreview, {
        illustId: key,
        refresh,
        onProgress: new Channel<UgoiraTransferProgress>(reportProgress),
      })
    : call<string>(CMD.onlineImage, { url: key, thumbnailId, manualRetry: refresh });
  const task: Promise<string> = request
    .then(async (path) => {
      const name = noteAccess(key, path);
      const asset = convertFileSrc(path);
      // 同名 GIF 重新生成后，WebView 需要重新读取文件。
      const src = preview ? `${asset}?v=${++previewVersion}` : asset;
      if (preview) {
        reportProgress({ phase: "displaying" });
        const image = new Image();
        image.src = src;
        try {
          await image.decode();
        } catch {
          throw { code: "DECODE", message: "动图解码失败" };
        }
      }
      rememberPath(key, name, src);
      return src;
    })
    .finally(() => {
      if (inflight.get(key)?.task === task) inflight.delete(key);
    });

  inflight.set(key, { task });
  return task;
}

/** Pixiv 图片由后端带 Referer 下载，再通过本地 asset 协议显示。 */
export function resolveOnlineImage(url: string): Promise<string> {
  return resolveOnlineAsset(url);
}

export interface OnlineImageState {
  src: string | null;
  error: boolean;
  message: string | null;
  retry: () => void;
  handleImageError: () => void;
}

interface AssetResult {
  key: AssetKey;
  src: string | null;
  message: string | null;
}

function useOnlineAsset(key: AssetKey | null | undefined, thumbnailId?: number): OnlineImageState {
  const [result, setResult] = useState<AssetResult | null>(() => {
    const hit = key ? cachedPath(key, true) : undefined;
    return key && hit ? { key, src: hit, message: null } : null;
  });
  const [attempt, setAttempt] = useState<{ refreshKey: AssetKey | null }>({ refreshKey: null });

  useEffect(() => key ? trackImage(key) : undefined, [key]);

  useEffect(() => {
    if (!key) {
      setResult(null);
      return undefined;
    }
    const hit = cachedPath(key);
    if (hit) {
      setResult({ key, src: hit, message: null });
      return undefined;
    }

    let cancelled = false;
    setResult(null);
    resolveOnlineAsset(key, attempt.refreshKey === key, thumbnailId)
      .then((src) => {
        if (!cancelled) setResult({ key, src, message: null });
      })
      .catch((reason: unknown) => {
        if (cancelled) return;
        const message = isAppError(reason) ? reason.message : String(reason);
        setResult({ key, src: null, message });
      });
    return () => {
      cancelled = true;
    };
  }, [key, attempt, thumbnailId]);

  const retry = useCallback(() => {
    if (!key) return;
    forgetPath(key);
    setResult(null);
    setAttempt({ refreshKey: key });
  }, [key]);

  const handleImageError = useCallback(() => {
    if (!key) return;
    forgetPath(key);
    const message = typeof key === "number" ? "动图解码失败" : "图片解码失败，请重试";
    setResult({ key, src: null, message });
  }, [key]);

  const current = result?.key === key ? result : null;
  return {
    src: current?.src ?? null,
    error: current !== null && current.message !== null,
    message: current?.message ?? null,
    retry,
    handleImageError,
  };
}

export function useOnlineImage(url: string | null | undefined, thumbnailId?: number): OnlineImageState {
  return useOnlineAsset(url, thumbnailId);
}

export function useOnlineUgoira(illustId: number | null): OnlineImageState {
  return useOnlineAsset(illustId);
}

function subscribeToUgoiraProgress(notify: () => void) {
  progressListeners.add(notify);
  return () => {
    progressListeners.delete(notify);
  };
}

export function useOnlineUgoiraProgress(illustId: number) {
  return useSyncExternalStore(subscribeToUgoiraProgress, () => inflight.get(illustId)?.progress ?? null);
}
