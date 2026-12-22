import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import { CMD, call, isAppError } from "../../lib/ipc";
import { ONLINE_CONTENT_FILTER_DEFAULTS } from "../../lib/onlineFilters";
import { useUi } from "../../stores/ui";
import type { OnlineContentFilters, SettingsInput, SettingsView } from "../../types/ipc";

export type PreviewQuality = "medium" | "large" | "original";
export type DetailQuality = "large" | "original";

interface OnlineAuthValue {
  accountId: string | null;
  /** null = 还在读设置 */
  hasToken: boolean | null;
  error: string | null;
  /** 列表缩略图质量（设置 → 在线 → 列表画质） */
  previewQuality: PreviewQuality;
  /** 查看器画质（设置 → 在线 → 详情画质） */
  detailQuality: DetailQuality;
  /** 重新读一次；设置面板关掉后调用 */
  refresh: () => void;
}

function asPreviewQuality(value: string | undefined): PreviewQuality {
  return value === "large" || value === "original" ? value : "medium";
}

function asDetailQuality(value: string | undefined): DetailQuality {
  return value === "original" ? "original" : "large";
}

const OnlineAuthContext = createContext<OnlineAuthValue>({
  accountId: null,
  hasToken: null,
  error: null,
  previewQuality: "medium",
  detailQuality: "large",
  refresh: () => undefined,
});

interface OnlineContentFilterValue {
  contentFilters: OnlineContentFilters;
  canFilterContent: boolean;
  savingContentFilters: boolean;
  applyContentFilters: (filters: OnlineContentFilters) => Promise<boolean>;
}

const OnlineContentFilterContext = createContext<OnlineContentFilterValue>({
  contentFilters: ONLINE_CONTENT_FILTER_DEFAULTS,
  canFilterContent: false,
  savingContentFilters: false,
  applyContentFilters: async () => false,
});

export function useOnlineAuth(): OnlineAuthValue {
  return useContext(OnlineAuthContext);
}

export function useOnlineContentFilters() {
  return useContext(OnlineContentFilterContext);
}

/**
 * 提供在线账号状态、画质和内容筛选偏好。
 * 设置面板关闭后重新读取配置，应用刚保存的账号和画质。
 */
export function OnlineAuthProvider({ children }: { children: ReactNode }) {
  const settingsOpen = useUi((state) => state.settingsOpen);
  const [settings, setSettings] = useState<SettingsView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [savingContentFilters, setSavingContentFilters] = useState(false);
  const savePending = useRef(false);
  const firstPass = useRef(true);
  const requestId = useRef(0);
  const accountId = settings?.active_account_id;
  const contentFilters = settings?.online_content_filters ?? ONLINE_CONTENT_FILTER_DEFAULTS;

  const refresh = useCallback(() => {
    const request = ++requestId.current;
    setError(null);
    // 设置里改过 token / 代理 / 画质：让后端丢掉缓存的在线客户端，下次请求重建
    call(CMD.onlineResetClient).catch(() => undefined);
    call<SettingsView>(CMD.getSettings)
      .then((value) => {
        if (request !== requestId.current) return;
        setSettings(value);
      })
      .catch((reason: unknown) => {
        if (request !== requestId.current) return;
        setSettings(null);
        setError(isAppError(reason) ? reason.message : String(reason));
      });
  }, []);

  const applyContentFilters = useCallback(async (filters: OnlineContentFilters) => {
    if (!accountId || savePending.current) return false;
    if (filters.r18 === contentFilters.r18 && filters.ai === contentFilters.ai) return true;

    savePending.current = true;
    setSavingContentFilters(true);
    const session = useUi.getState().onlineSession;
    try {
      const input: SettingsInput = { online_content_filters: { account_id: accountId, filters } };
      const updated = await call<SettingsView>(CMD.saveSettings, { input });
      if (session !== useUi.getState().onlineSession || updated.active_account_id !== accountId) return false;
      // 保存结果优先于在此之前发起的设置读取。
      requestId.current += 1;
      setSettings(updated);
      setError(null);
      return true;
    } catch (reason: unknown) {
      if (session === useUi.getState().onlineSession) {
        useUi.getState().pushToast({
          title: "保存内容筛选失败",
          detail: isAppError(reason) ? reason.message : String(reason),
          tone: "error",
        });
      }
      return false;
    } finally {
      savePending.current = false;
      setSavingContentFilters(false);
    }
  }, [accountId, contentFilters]);

  useEffect(() => {
    refresh();
  }, [refresh]);

  useEffect(() => {
    if (firstPass.current) {
      firstPass.current = false;
      return;
    }
    if (!settingsOpen) refresh();
  }, [settingsOpen, refresh]);

  const hasToken = settings?.has_token ?? null;
  const previewQuality = asPreviewQuality(settings?.online_preview_quality);
  const detailQuality = asDetailQuality(settings?.online_detail_quality);
  const auth = useMemo(() => ({ accountId: accountId ?? null, hasToken, error, previewQuality, detailQuality, refresh }),
    [accountId, hasToken, error, previewQuality, detailQuality, refresh]);
  const canFilterContent = Boolean(hasToken && accountId);
  const filters = useMemo(() => ({ contentFilters, canFilterContent, savingContentFilters, applyContentFilters }),
    [contentFilters, canFilterContent, savingContentFilters, applyContentFilters]);

  return (
    <OnlineAuthContext.Provider value={auth}>
      <OnlineContentFilterContext.Provider value={filters}>
        {children}
      </OnlineContentFilterContext.Provider>
    </OnlineAuthContext.Provider>
  );
}