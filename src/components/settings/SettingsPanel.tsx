import { useEffect, useRef, useState } from "react";
import { useKeyboardLayer } from "../dialog/useKeyboardLayer";
import { X } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";

import { Dialog } from "../dialog/Dialog";
import { Button, IconButton } from "../ui";
import { CMD, call, isAppError } from "../../lib/ipc";
import { accountIpc, backupIpc } from "../../lib/ipcTyped";
import { clearOnlineImageCache, maintainOnlineCache } from "../../lib/onlineCache";
import { changeOnlineSession } from "../../lib/onlineSession";
import { muteTag, muteUser, unmuteTag, unmuteUser } from "../../lib/mute";
import { useUi, type SettingsSection } from "../../stores/ui";
import type {
  AccountView,
  AppInfo,
  DataSizes,
  OnlineCacheStats,
  CacheKind,
  SelfBookmarkCheck,
  SettingsInput,
  SettingsView,
  UpdateInfo,
} from "../../types/ipc";
import { AboutSection } from "./sections/AboutSection";
import { BrowseSection } from "./sections/BrowseSection";
import { GeneralSection } from "./sections/GeneralSection";
import { NetworkSection } from "./sections/NetworkSection";
import { StorageSection } from "./sections/StorageSection";

const TABS = [
  { key: "general", label: "通用" },
  { key: "network", label: "网络与账号" },
  { key: "browse", label: "浏览与内容" },
  { key: "storage", label: "存储与备份" },
  { key: "about", label: "关于" },
] as const;

/** 已保存的设置快照，用来判断有没有未保存的修改 */
interface SettingsSnapshot {
  dir: string;
  mode: string;
  proxy: string;
  mirror: string;
  delay: string;
  concurrency: string;
  quality: string;
  previewQuality: string;
  detailQuality: string;
  onlineConcurrency: string;
  onlineDelay: string;
  cacheLimit: string;
  checkOnStart: boolean;
  ugoiraWebm: boolean;
  ffmpegDir: string;
  autoDownloadOnBookmark: boolean;
}

/**
 * 设置面板（`06-界面规格.md` §9）。
 *
 * 五个页签：通用 / 网络与账号 / 浏览与内容 / 存储与备份 / 关于。
 * 所有页签的字段统一在底部「保存」提交；有未保存修改时关闭会先确认。
 * 壳只持有状态、快照与 IPC 调用，展示全部下放到 sections/。
 */
export function SettingsPanel() {
  const open = useUi((state) => state.settingsOpen);
  const setOpen = useUi((state) => state.setSettingsOpen);
  const requestedSection = useUi((state) => state.settingsSection);
  const bumpData = useUi((state) => state.bumpData);
  const bumpLibrary = useUi((state) => state.bumpLibrary);
  const pushToast = useUi((state) => state.pushToast);

  const [tab, setTab] = useState<SettingsSection>("general");
  useEffect(() => {
    if (open && requestedSection) setTab(requestedSection);
  }, [open, requestedSection]);
  const [dir, setDir] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** 已保存的快照；为 null 表示还没加载完 */
  const [snapshot, setSnapshot] = useState<SettingsSnapshot | null>(null);
  /** 有未保存修改时点关闭，先弹确认框 */
  const [closePrompt, setClosePrompt] = useState(false);
  /** 「检查私密收藏」的诊断输出 */
  const [selfCheck, setSelfCheck] = useState<string | null>(null);
  const [selfChecking, setSelfChecking] = useState(false);
  /** 网页登录窗口状态 */
  const [webLoginBusy, setWebLoginBusy] = useState(false);
  const [webLoginMessage, setWebLoginMessage] = useState<string | null>(null);
  /** 多账号列表：打开设置时加载，增删改/切换后重新拉 */
  const [accounts, setAccounts] = useState<AccountView[]>([]);
  /** 账号弹窗打开时，Esc 只关弹窗，不关整个设置面板 */
  const [accountDialogOpen, setAccountDialogOpen] = useState(false);

  // 网络
  const [mode, setMode] = useState("system");
  const [proxy, setProxy] = useState("");
  const [mirror, setMirror] = useState("");
  const [token, setToken] = useState("");
  const [hasWebSession, setHasWebSession] = useState(false);
  const [delay, setDelay] = useState("200");
  const [concurrency, setConcurrency] = useState("2");
  /** 在线浏览图片质量（旧字段，只用于兼容旧配置，界面已改成分开设置） */
  const [quality, setQuality] = useState("medium");
  // 在线页：列表 / 详情画质分开
  const [previewQuality, setPreviewQuality] = useState("medium");
  const [detailQuality, setDetailQuality] = useState("large");
  const [onlineConcurrency, setOnlineConcurrency] = useState("4");
  const [onlineDelay, setOnlineDelay] = useState("600");
  /** 在线模式收藏后自动下载到本地库 */
  const [autoDownloadOnBookmark, setAutoDownloadOnBookmark] = useState(false);
  const [cacheStats, setCacheStats] = useState<OnlineCacheStats | null>(null);
  const [cacheLimit, setCacheLimit] = useState("512");
  const [cacheRevision, setCacheRevision] = useState(0);
  const [cacheBusy, setCacheBusy] = useState(false);

  // 屏蔽：规则存在后端资料库里，这里只负责增删入口
  const [tagDraft, setTagDraft] = useState("");
  const [userDraft, setUserDraft] = useState("");
  const [muteError, setMuteError] = useState<string | null>(null);
  const [muteBusy, setMuteBusy] = useState(false);

  const runMute = async (task: () => Promise<void>) => {
    if (muteBusy) return;
    setMuteBusy(true);
    try {
      await task();
      setMuteError(null);
    } catch (reason) {
      setMuteError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setMuteBusy(false);
    }
  };

  const addMuteTag = () => {
    const name = tagDraft.trim();
    if (!name) return;
    void runMute(async () => {
      await muteTag(name);
      setTagDraft("");
    });
  };

  const addMuteUser = () => {
    const id = Number(userDraft.trim());
    if (!Number.isInteger(id) || id <= 0) {
      setMuteError("用户 ID 必须是正整数");
      return;
    }
    void runMute(async () => {
      await muteUser(id, null);
      setUserDraft("");
    });
  };

  useEffect(() => {
    if (!open || tab !== "storage") return;
    let cancelled = false;
    setCacheStats(null);
    call<OnlineCacheStats>(CMD.onlineCacheStats)
      .then((stats) => { if (!cancelled) setCacheStats(stats); })
      .catch((reason) => { if (!cancelled) setError(isAppError(reason) ? reason.message : String(reason)); });
    return () => { cancelled = true; };
  }, [open, tab, cacheRevision]);

  const clearCache = async (category?: CacheKind) => {
    setCacheBusy(true);
    setError(null);
    try {
      const stats = await clearOnlineImageCache(category);
      setCacheStats(stats);
      const remaining = category ? stats.categories[category]?.files : stats.files;
      pushToast({ title: remaining ? "已保留使用中的缓存" : "缓存已清理", tone: "info" });
    } catch (reason) {
      setError(isAppError(reason) ? reason.message : String(reason));
      setCacheRevision((value) => value + 1);
    } finally {
      setCacheBusy(false);
    }
  };

  // 数据迁移
  const [sizes, setSizes] = useState<DataSizes | null>(null);
  const [migrating, setMigrating] = useState(false);
  const [migrationNotice, setMigrationNotice] = useState<string | null>(null);
  const [migrationError, setMigrationError] = useState<string | null>(null);
  const [pendingZip, setPendingZip] = useState<string | null>(null);
  const [pendingLegacy, setPendingLegacy] = useState(false);
  // 导入旧项目时用户选中的目录；确认框里回显，导入命令用它替代默认路径
  const [legacySource, setLegacySource] = useState<string | null>(null);

  // 关于页
  const [about, setAbout] = useState<AppInfo | null>(null);
  const [checking, setChecking] = useState(false);
  const [updateMessage, setUpdateMessage] = useState<string | null>(null);
  const [ffmpegDir, setFfmpegDir] = useState("");
  const [ugoiraWebm, setUgoiraWebm] = useState(false);
  const [checkOnStart, setCheckOnStart] = useState(true);

  const accountRequest = useRef(0);
  /** 账号列表与当前账号状态一起刷新。旧 token 账号在首次识别后补上 Pixiv ID。 */
  const loadAccounts = async () => {
    const request = ++accountRequest.current;
    const session = useUi.getState().onlineSession;
    const isCurrent = () => request === accountRequest.current && session === useUi.getState().onlineSession;
    try {
      const list = await accountIpc.list();
      if (!isCurrent()) return;
      setAccounts(list);
      const active = list.find((account) => account.is_active);
      setHasWebSession(active?.has_web_session ?? false);
      if (active?.has_token && !active.pixiv_user_id && !useUi.getState().onlineSessionChanging) {
        void call(CMD.onlineSelf)
          .then(() => isCurrent() ? accountIpc.list() : null)
          .then((updated) => { if (updated && isCurrent()) setAccounts(updated); })
          .catch(() => undefined);
      }
    } catch (reason: unknown) {
      if (isCurrent()) setError(isAppError(reason) ? reason.message : String(reason));
    }
  };

  // 每次打开都重新读一遍，避免显示被别的窗口改过的旧值
  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    call<SettingsView>(CMD.getSettings)
      .then((view) => {
        if (cancelled) return;
        const dirValue = view.image_source_dir ?? "";
        const modeValue = ["direct", "proxy", "system"].includes(view.mode)
          ? view.mode
          : "system";
        const proxyValue = view.proxy ?? "";
        const mirrorValue = view.image_mirror ?? "";
        const delayValue = String(view.sync_delay_ms);
        const concurrencyValue = String(view.image_concurrency);
        setDir(dirValue);
        setMode(modeValue);
        setProxy(proxyValue);
        setMirror(mirrorValue);
        setDelay(delayValue);
        setConcurrency(concurrencyValue);
        setQuality(view.online_image_quality);
        setPreviewQuality(view.online_preview_quality);
        setDetailQuality(view.online_detail_quality);
        setOnlineConcurrency(String(view.online_concurrency));
        setOnlineDelay(String(view.online_api_delay_ms));
        setCheckOnStart(view.check_update_on_start);
        setUgoiraWebm(view.ugoira_webm);
        setFfmpegDir(view.ffmpeg_dir ?? "");
        setAutoDownloadOnBookmark(view.online_auto_download_on_bookmark);
        setHasWebSession(view.has_web_session);
        setToken("");
        setCacheLimit(String(view.online_cache_mb));
        setError(null);
        setSnapshot({
          dir: dirValue.trim(),
          mode: modeValue,
          proxy: proxyValue.trim(),
          mirror: mirrorValue.trim(),
          delay: delayValue,
          concurrency: concurrencyValue,
          quality: view.online_image_quality,
          previewQuality: view.online_preview_quality,
          detailQuality: view.online_detail_quality,
          onlineConcurrency: String(view.online_concurrency),
          onlineDelay: String(view.online_api_delay_ms),
          cacheLimit: String(view.online_cache_mb),
          ugoiraWebm: view.ugoira_webm,
          ffmpegDir: view.ffmpeg_dir ?? "",
          checkOnStart: view.check_update_on_start,
          autoDownloadOnBookmark: view.online_auto_download_on_bookmark,
        });
      })
      .catch((reason: unknown) => {
        if (!cancelled) setError(isAppError(reason) ? reason.message : String(reason));
      });
    void loadAccounts();
    backupIpc.dataSizes()
      .then((value) => {
        if (!cancelled) setSizes(value);
      })
      .catch(() => undefined);
    call<AppInfo>(CMD.appInfo)
      .then((value) => {
        if (!cancelled) setAbout(value);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [open]);

  // 打开系统目录选择器；用户取消就保持原值
  const pick = async () => {
    try {
      const picked = await call<string | null>(CMD.pickDirectory);
      if (picked) {
        setDir(picked);
        setError(null);
      }
    } catch (reason: unknown) {
      setError(isAppError(reason) ? reason.message : String(reason));
    }
  };

  /** 统一保存：所有页签的字段一次提交 */
  const saveAll = async (): Promise<boolean> => {
    setBusy(true);
    setError(null);
    const limit = Number(cacheLimit);
    if (!Number.isInteger(limit) || limit < 64 || limit > 65536) {
      setTab("storage");
      setError("在线缓存上限请输入 64 至 65536 之间的整数（MB）。");
      setBusy(false);
      return false;
    }
    const nextDir = dir.trim();
    const nextDelay = Math.max(0, Math.floor(Number(delay) || 0));
    const nextConcurrency = Math.min(8, Math.max(1, Math.floor(Number(concurrency) || 2)));
    const nextToken = token.trim();
    try {
      const input: SettingsInput = {
        image_source_dir: nextDir,
        mode,
        proxy: proxy.trim(),
        image_mirror: mirror.trim(),
        // 同步 / 订阅下载共用的请求间隔，0 = 不限速
        sync_delay_ms: nextDelay,
        image_concurrency: nextConcurrency,
        online_preview_quality: previewQuality,
        online_detail_quality: detailQuality,
        online_concurrency: Math.min(8, Math.max(1, Math.floor(Number(onlineConcurrency) || 4))),
        online_cache_mb: limit,
        online_api_delay_ms: Math.min(2000, Math.max(200, Math.floor(Number(onlineDelay) || 600))),
        check_update_on_start: checkOnStart,
        ugoira_webm: ugoiraWebm,
        ffmpeg_dir: ffmpegDir,
        online_auto_download_on_bookmark: autoDownloadOnBookmark,
      };
      // token 框只用于「添加账号」：留空表示这次不新增账号
      if (nextToken) input.refresh_token = nextToken;

      const save = () => call(CMD.saveSettings, { input });
      if (nextToken) await changeOnlineSession(save);
      else await save();

      if (cacheLimit !== snapshot?.cacheLimit) {
        void maintainOnlineCache()
          .catch(() => setError("已保存上限，暂时无法整理图片缓存。"))
          .finally(() => setCacheRevision((value) => value + 1));
      }
      setDir(nextDir);
      setDelay(String(nextDelay));
      setConcurrency(String(nextConcurrency));
      setToken("");
      setSnapshot({
        dir: nextDir,
        mode,
        proxy: proxy.trim(),
        mirror: mirror.trim(),
        delay: String(nextDelay),
        concurrency: String(nextConcurrency),
        quality,
        previewQuality,
        detailQuality,
        onlineConcurrency: String(Math.min(8, Math.max(1, Math.floor(Number(onlineConcurrency) || 4)))),
        cacheLimit,
        onlineDelay: String(Math.min(2000, Math.max(200, Math.floor(Number(onlineDelay) || 600)))),
        checkOnStart,
        ugoiraWebm,
        ffmpegDir,
        autoDownloadOnBookmark,
      });
      // 收藏触发读的是全局状态，保存成功后立刻同步
      useUi.getState().setAutoDownloadOnBookmark(autoDownloadOnBookmark);
      if (nextToken) {
        // 后端保存 token 成功后会自动把当前账号加进「收藏订阅」，通知列表重新取数
        bumpData();
      }
      // 当前账号的 token / 网页会话状态可能变了，账号列表跟着刷新
      void loadAccounts();
      pushToast({ title: "设置已保存", tone: "info" });
      return true;
    } catch (reason: unknown) {
      setError(isAppError(reason) ? reason.message : String(reason));
      return false;
    } finally {
      setBusy(false);
    }
  };

  /** 有没有未保存的修改（token 输入框非空也算，因为它会被提交） */
  const dirty =
    snapshot !== null &&
    (dir.trim() !== snapshot.dir ||
      mode !== snapshot.mode ||
      proxy.trim() !== snapshot.proxy ||
      mirror.trim() !== snapshot.mirror ||
      delay.trim() !== snapshot.delay ||
      concurrency.trim() !== snapshot.concurrency ||
      quality !== snapshot.quality ||
      previewQuality !== snapshot.previewQuality ||
      detailQuality !== snapshot.detailQuality ||
      onlineConcurrency !== snapshot.onlineConcurrency ||
      onlineDelay !== snapshot.onlineDelay ||
      cacheLimit !== snapshot.cacheLimit ||
      ugoiraWebm !== snapshot.ugoiraWebm ||
      ffmpegDir !== snapshot.ffmpegDir ||
      checkOnStart !== snapshot.checkOnStart ||
      autoDownloadOnBookmark !== snapshot.autoDownloadOnBookmark ||
      // token 输入框留空表示「不新增账号」，填了就是未保存的改动
      token.trim() !== "");

  /** 放弃修改：所有快照字段回到已保存值，token 输入框清空 */
  const discardChanges = () => {
    if (!snapshot) return;
    setDir(snapshot.dir);
    setMode(snapshot.mode);
    setProxy(snapshot.proxy);
    setMirror(snapshot.mirror);
    setDelay(snapshot.delay);
    setConcurrency(snapshot.concurrency);
    setQuality(snapshot.quality);
    setPreviewQuality(snapshot.previewQuality);
    setDetailQuality(snapshot.detailQuality);
    setOnlineConcurrency(snapshot.onlineConcurrency);
    setOnlineDelay(snapshot.onlineDelay);
    setCacheLimit(snapshot.cacheLimit);
    setUgoiraWebm(snapshot.ugoiraWebm);
    setFfmpegDir(snapshot.ffmpegDir);
    setCheckOnStart(snapshot.checkOnStart);
    setAutoDownloadOnBookmark(snapshot.autoDownloadOnBookmark);
    setToken("");
    setError(null);
  };

  /** 关闭入口统一走这里：有未保存修改先确认 */
  const requestClose = () => {
    if (busy) return;
    if (dirty) {
      setClosePrompt(true);
      return;
    }
    setOpen(false);
  };

  const discardAndClose = () => {
    setClosePrompt(false);
    setToken("");
    setOpen(false);
  };

  const saveAndClose = async () => {
    const ok = await saveAll();
    setClosePrompt(false);
    if (ok) setOpen(false);
  };

  const panelRef = useRef<HTMLDivElement>(null);
  useKeyboardLayer(panelRef, {
    open,
    level: 1,
    onEscape: () => {
      if (!closePrompt && pendingZip === null && !pendingLegacy && !accountDialogOpen) requestClose();
    },
  });

  // 网页登录窗口的结果由后端事件回传，设置面板保持打开接收
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    accountIpc.onWebLoginResult((result) => {
      if (disposed) return;
      setWebLoginBusy(false);
      setWebLoginMessage(result.message);
      if (result.ok) {
        setHasWebSession(result.has_web_session);
        setToken("");
        useUi.getState().resetOnlineSession();
        // 账号行里的「网页会话」状态要跟着变
        void loadAccounts();
      }
    })
      .then((stop) => {
        if (disposed) stop();
        else unlisten = stop;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const startWebLogin = async () => {
    if (!snapshot) {
      setWebLoginMessage("网络设置尚未加载，请稍后重试。");
      return;
    }
    if (mode !== snapshot.mode || (mode === "proxy" && proxy.trim() !== snapshot.proxy)) {
      setWebLoginMessage("连接方式或代理地址已更改，请先保存设置，再登录 Pixiv。");
      return;
    }
    setWebLoginBusy(true);
    setWebLoginMessage(null);
    try {
      await accountIpc.startWebLogin();
    } catch (reason: unknown) {
      setWebLoginBusy(false);
      setWebLoginMessage(isAppError(reason) ? reason.message : String(reason));
    }
  };

  // 诊断「我的私密收藏」：认不出账号 / 接口不给数据，一次说清
  const diagnoseSelf = async () => {
    setSelfChecking(true);
    setSelfCheck(null);
    try {
      const result = await call<SelfBookmarkCheck>(CMD.diagnoseBookmarks);
      if (result.error) {
        const shape = result.auth_shape
          ? ` · 换票响应字段：${result.auth_shape.response_keys.join(",") || "空"}` +
            `（${result.auth_shape.has_user ? "含 user" : "无 user"}）`
          : "";
        setSelfCheck(`账号识别失败：${result.error}${shape}`);
      } else {
        const parts = [`当前账号：${result.name ?? "未知"}（ID ${result.user_id}）`];
        parts.push(
          result.private_error
            ? `私密收藏失败：${result.private_error}`
            : `私密收藏首页 ${result.private_count ?? 0} 件`,
        );
        parts.push(
          result.public_error
            ? `公开收藏失败：${result.public_error}`
            : `公开收藏首页 ${result.public_count ?? 0} 件`,
        );
        const privateSubs = result.subs.filter((sub) => sub.restrict === "private");
        parts.push(`订阅 ${result.subs.length} 条，私密 ${privateSubs.length} 条`);
        setSelfCheck(parts.join(" · "));
      }
    } catch (reason: unknown) {
      setSelfCheck(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setSelfChecking(false);
    }
  };

  const refreshSizes = () => {
    backupIpc.dataSizes()
      .then(setSizes)
      .catch(() => undefined);
  };

  const exportBundle = async () => {
    setMigrating(true);
    setMigrationError(null);
    setMigrationNotice(null);
    try {
      const target = await call<string | null>(CMD.pickDirectory);
      if (!target) return;
      const zip = await backupIpc.exportBundle(target);
      setMigrationNotice(`已导出：${zip}`);
      refreshSizes();
    } catch (reason: unknown) {
      setMigrationError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setMigrating(false);
    }
  };

  const chooseBundle = async () => {
    try {
      const zip = await call<string | null>(CMD.pickFile);
      if (zip) setPendingZip(zip);
    } catch (reason: unknown) {
      setMigrationError(isAppError(reason) ? reason.message : String(reason));
    }
  };

  const doImportBundle = async () => {
    if (!pendingZip) return;
    setMigrating(true);
    setMigrationError(null);
    setMigrationNotice(null);
    try {
      const report = await backupIpc.importBundle(pendingZip);
      const backup = report.backed_up_to ? ` · 旧库备份：${report.backed_up_to}` : "";
      const relinked = report.relinked ? ` · 重关联 ${report.relinked.relinked} 条` : "";
      setMigrationNotice(
        `导入完成：作品 ${report.artworks} · 图片 ${report.images} · 缩略图 ${report.thumbs_restored}${relinked}${backup}`,
      );
      setPendingZip(null);
      // 整库被替换：已访问列表必须整体失效，不能继续显示旧库内容
      bumpLibrary();
      refreshSizes();
    } catch (reason: unknown) {
      setMigrationError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setMigrating(false);
    }
  };

  // 点「导入旧项目数据」先选目录：不再依赖编译时写死的开发机路径
  const pickLegacySource = async () => {
    setMigrationError(null);
    setMigrationNotice(null);
    try {
      const picked = await call<string | null>(CMD.pickDirectory);
      if (!picked) return;
      setLegacySource(picked);
      setPendingLegacy(true);
    } catch (reason: unknown) {
      setMigrationError(isAppError(reason) ? reason.message : String(reason));
    }
  };

  const doImportLegacy = async () => {
    if (!legacySource) return;
    setMigrating(true);
    setMigrationError(null);
    setMigrationNotice(null);
    try {
      const report = await backupIpc.importLegacy({
        legacyDir: legacySource,
        includeThumbs: true,
        includeMetadata: true,
      });
      const backup = report.backed_up_to ? ` · 旧库备份：${report.backed_up_to}` : "";
      setMigrationNotice(
        `已导入旧项目数据：作品 ${report.artworks} · 图片 ${report.images} · 缩略图 ${report.thumbs_copied}${backup}`,
      );
      setPendingLegacy(false);
      setLegacySource(null);
      // 批量导入旧库：同样属于整库级替换
      bumpLibrary();
      refreshSizes();
    } catch (reason: unknown) {
      setMigrationError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setMigrating(false);
    }
  };

  const relinkNow = async () => {
    setMigrating(true);
    setMigrationError(null);
    setMigrationNotice(null);
    try {
      const report = await backupIpc.relinkImages();
      setMigrationNotice(
        `重新关联：更新 ${report.relinked} 条 · 仍缺失 ${report.missing} · 同名多份未动 ${report.ambiguous}`,
      );
      // 批量改写图片路径：缓存里的封面路径不能继续当真
      bumpLibrary();
    } catch (reason: unknown) {
      setMigrationError(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setMigrating(false);
    }
  };

  // 手动检查更新：结果与错误都直接显示在按钮旁边
  const checkNow = async () => {
    setChecking(true);
    setUpdateMessage(null);
    try {
      const info = await call<UpdateInfo>(CMD.checkUpdate);
      if (info.has_update) {
        setUpdateMessage(`发现新版本 ${info.latest}（当前 v${info.current}）`);
      } else if (info.notes === "暂无发布版本") {
        setUpdateMessage("仓库还没有发布版本");
      } else {
        setUpdateMessage(`已是最新版本（v${info.current}）`);
      }
    } catch (reason: unknown) {
      setUpdateMessage(isAppError(reason) ? reason.message : String(reason));
    } finally {
      setChecking(false);
    }
  };

  const openRepo = async () => {
    const url = about?.repo_url ?? "https://github.com/Tumber-ZM/PixOwO";
    try {
      await openUrl(url);
    } catch {
      // 浏览器打不开时静默，地址本身页面上也能复制
    }
  };

  if (!open) return null;

  const activeTab = TABS.find((item) => item.key === tab) ?? TABS[0];

  const section = (() => {
    switch (tab) {
      case "general":
        return (
          <GeneralSection
            ugoiraWebm={ugoiraWebm}
            ffmpegDir={ffmpegDir}
            onFfmpegDirChange={setFfmpegDir}
            onUgoiraWebmChange={setUgoiraWebm}
            dir={dir}
            onDirChange={setDir}
            onPickDirectory={() => void pick()}
            checkOnStart={checkOnStart}
            onCheckOnStartChange={setCheckOnStart}
          />
        );
      case "network":
        return (
          <NetworkSection
            accounts={accounts}
            onRefreshAccounts={() => { setWebLoginMessage(null); void loadAccounts(); }}
            onDialogOpenChange={setAccountDialogOpen}
            token={token}
            onTokenChange={setToken}
            hasWebSession={hasWebSession}
            webLoginBusy={webLoginBusy}
            webLoginMessage={webLoginMessage}
            onWebLogin={() => void startWebLogin()}
            selfChecking={selfChecking}
            selfCheck={selfCheck}
            onDiagnoseSelf={() => void diagnoseSelf()}
            busy={busy}
            mode={mode}
            onModeChange={setMode}
            proxy={proxy}
            onProxyChange={setProxy}
            mirror={mirror}
            onMirrorChange={setMirror}
            delay={delay}
            onDelayChange={setDelay}
            concurrency={concurrency}
            onConcurrencyChange={setConcurrency}
            onlineDelay={onlineDelay}
            onOnlineDelayChange={setOnlineDelay}
            onlineConcurrency={onlineConcurrency}
            onOnlineConcurrencyChange={setOnlineConcurrency}
          />
        );
      case "browse":
        return (
          <BrowseSection
            previewQuality={previewQuality}
            onPreviewQualityChange={setPreviewQuality}
            detailQuality={detailQuality}
            onDetailQualityChange={setDetailQuality}
            autoDownloadOnBookmark={autoDownloadOnBookmark}
            onAutoDownloadOnBookmarkChange={setAutoDownloadOnBookmark}
            tagDraft={tagDraft}
            onTagDraftChange={setTagDraft}
            userDraft={userDraft}
            onUserDraftChange={setUserDraft}
            onAddTag={addMuteTag}
            onAddUser={addMuteUser}
            muteBusy={muteBusy}
            muteError={muteError}
            onRemoveTag={(tag) => void runMute(() => unmuteTag(tag))}
            onRemoveUser={(userId) => void runMute(() => unmuteUser(userId))}
          />
        );
      case "storage":
        return (
          <StorageSection
            sizes={sizes}
            cacheStats={cacheStats}
            cacheLimit={cacheLimit}
            onCacheLimitChange={setCacheLimit}
            cacheBusy={cacheBusy || busy}
            onClearCache={clearCache}
            migrating={migrating}
            migrationNotice={migrationNotice}
            migrationError={migrationError}
            onExportBundle={() => void exportBundle()}
            onChooseBundle={() => void chooseBundle()}
            onPickLegacySource={() => void pickLegacySource()}
            onRelink={() => void relinkNow()}
          />
        );
      case "about":
        return (
          <AboutSection
            about={about}
            checking={checking}
            updateMessage={updateMessage}
            onCheckNow={() => void checkNow()}
            onOpenRepo={() => void openRepo()}
          />
        );
    }
  })();

  return (
    <>
      <div
        className="fixed inset-0 z-[60] flex items-center justify-center"
        style={{ background: "var(--color-overlay)" }}
        onClick={requestClose}
      >
        <div
          ref={panelRef}
          role="dialog"
          aria-modal="true"
          aria-label="设置"
          tabIndex={-1}
          className="settings-panel pop-shadow"
          data-section={tab}
          onClick={(event) => event.stopPropagation()}
        >
          <nav className="settings-nav" aria-label="设置分类">
            <p>设置</p>
            {TABS.map((item) => (
              <button key={item.key} type="button" className="nav-item w-full"
                data-active={tab === item.key} aria-current={tab === item.key ? "true" : undefined}
                onClick={() => setTab(item.key)}>
                {item.label}
              </button>
            ))}
          </nav>

          <div className="flex min-w-0 flex-1 flex-col">
            <div className="settings-header">
              <h2>{activeTab.label}</h2>
              <IconButton className="shrink-0" label="关闭设置" onClick={requestClose}>
                <X size={16} aria-hidden="true" />
              </IconButton>
            </div>
            <div className="settings-body" key={tab}>{section}</div>
            <div className="settings-footer">
              <div className="mr-auto min-w-0">
                {dirty && <span className="settings-dirty" role="status">有未保存修改</span>}
                {error && <p className="break-all text-label text-danger-text" role="alert">{error}</p>}
              </div>
              {dirty ? (
                <>
                  <Button disabled={busy} onClick={discardChanges}>放弃修改</Button>
                  <Button variant="primary" disabled={busy} onClick={() => void saveAll()}>
                    {busy ? "保存中…" : "保存"}
                  </Button>
                </>
              ) : (
                <Button onClick={requestClose} disabled={busy}>关闭</Button>
              )}
            </div>
          </div>
        </div>
      </div>

      <Dialog
        open={pendingZip !== null}
        title="导入数据包"
        confirmLabel="导入"
        busy={migrating}
        onCancel={() => setPendingZip(null)}
        onConfirm={doImportBundle}
      >
        <p className="text-body text-text">
          将用数据包里的数据库替换当前库，缩略图与元数据按同名合并。
        </p>
        <p className="mt-2 break-all text-micro text-text-3">{pendingZip}</p>
        <p className="mt-2 text-micro text-text-2">
          现有库会先自动备份为 library.db.bak-*，不会丢数据。
        </p>
      </Dialog>

      <Dialog
        open={pendingLegacy}
        title="导入旧项目数据"
        confirmLabel="导入"
        busy={migrating}
        onCancel={() => {
          setPendingLegacy(false);
          setLegacySource(null);
          setMigrationError(null);
        }}
        onConfirm={doImportLegacy}
      >
        <p className="text-body text-text">
          从下面的旧项目目录复制 archive.db、缩略图与元数据到当前数据目录：
        </p>
        <p className="mt-2 break-all rounded bg-surface-2 px-3 py-2 text-micro text-text-2">
          {legacySource}
        </p>
        <p className="mt-2 text-micro text-text-2">
          请先关闭旧版应用，避免复制时数据变化。程序会校验旧库副本，备份当前库后再替换。旧项目文件保持不变。
        </p>
        {migrationError && (
          <p className="mt-2 break-all text-micro text-danger">{migrationError}</p>
        )}
      </Dialog>

      <Dialog
        open={closePrompt}
        title="有未保存的修改"
        confirmLabel="保存并关闭"
        secondaryLabel="不保存"
        onSecondary={discardAndClose}
        onCancel={() => setClosePrompt(false)}
        onConfirm={saveAndClose}
        busy={busy}
      >
        <p className="text-body text-text">当前设置还没保存，直接关闭会丢掉这次的修改。</p>
      </Dialog>
    </>
  );
}