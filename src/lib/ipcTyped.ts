import { listen } from "@tauri-apps/api/event";
import type { UnlistenFn } from "@tauri-apps/api/event";

import type {
  AccountIdArgs,
  AccountView,
  BundleImportReport,
  CancelTaskArgs,
  CheckAllBookmarkSubsArgs,
  CheckBookmarkSubArgs,
  DataSizes,
  ExportDataBundleArgs,
  ImportDataBundleArgs,
  ImportLegacyArgs,
  LegacyImportReport,
  RegenerateThumbnailsArgs,
  RelinkReport,
  RenameAccountArgs,
  RepairReport,
  ScanDirectoryArgs,
  ScanResult,
  SubBatch,
  SubResult,
  SyncArtworksArgs,
  SyncMetadataArgs,
  SyncReport,
  TaskProgress,
  WebLoginResult,
} from "../types/ipc";
import { CMD, EVENT, call } from "./ipc";

/**
 * 任务 / 账号 / 备份三条链路的命令契约：命令名 → 参数 → 返回。
 *
 * 只收录这三条链路；其它调用继续走 `call<T>(cmd, args)` 兼容入口，
 * 迁移时不用改动它们的签名。
 *
 * 参数类型必须与 Rust 命令形参的 camelCase 形式一致（Tauri 侧转换），
 * 例如 Rust 的 `task_id` 对应这里的 `taskId`。
 */
export interface CommandContract {
  // ── 任务生命周期 ────────────────────────────────
  [CMD.taskSnapshot]: { args: void; result: TaskProgress[] };
  [CMD.cancelTask]: { args: CancelTaskArgs; result: boolean };
  // 会占任务槽位的长任务：进度与取消都走 task-progress / cancel_task
  [CMD.scanDirectory]: { args: ScanDirectoryArgs; result: ScanResult };
  [CMD.syncMetadata]: { args: SyncMetadataArgs; result: SyncReport };
  [CMD.syncArtworks]: { args: SyncArtworksArgs; result: SyncReport };
  [CMD.checkBookmarkSub]: { args: CheckBookmarkSubArgs; result: SubResult };
  [CMD.checkAllBookmarkSubs]: { args: CheckAllBookmarkSubsArgs; result: SubBatch };
  [CMD.repairIncompleteImages]: { args: void; result: RepairReport };
  [CMD.refreshAuthorAvatars]: { args: void; result: number };
  [CMD.regenerateThumbnails]: { args: RegenerateThumbnailsArgs; result: number };
  // ── 账号 ────────────────────────────────────────
  [CMD.listAccounts]: { args: void; result: AccountView[] };
  [CMD.switchAccount]: { args: AccountIdArgs; result: void };
  [CMD.removeAccount]: { args: AccountIdArgs; result: void };
  [CMD.renameAccount]: { args: RenameAccountArgs; result: void };
  [CMD.refreshWebSession]: { args: AccountIdArgs; result: void };
  [CMD.webLoginStart]: { args: void; result: void };
  // ── 备份 / 数据迁移 ─────────────────────────────
  [CMD.dataSizes]: { args: void; result: DataSizes };
  [CMD.exportDataBundle]: { args: ExportDataBundleArgs; result: string };
  [CMD.importDataBundle]: { args: ImportDataBundleArgs; result: BundleImportReport };
  [CMD.relinkImages]: { args: void; result: RelinkReport };
  [CMD.importLegacy]: { args: ImportLegacyArgs; result: LegacyImportReport };
}

type ArgsOf<K extends keyof CommandContract> = CommandContract[K]["args"];

/**
 * 类型化 `invoke`：参数与返回都由 CommandContract 决定。
 *
 * 无参命令只允许传命令名；参数多写/少写字段或返回类型用错都会在编译期报错，
 * 避免再靠调用方手写 `call<T>` 的泛型来对齐 Rust 结构。
 */
export function invokeTyped<K extends keyof CommandContract>(
  command: K,
  ...args: ArgsOf<K> extends void ? [] : [ArgsOf<K>]
): Promise<CommandContract[K]["result"]> {
  const payload =
    args.length > 0 ? (args[0] as unknown as Record<string, unknown>) : undefined;
  return call<CommandContract[K]["result"]>(command, payload);
}

/** 任务链路的正常调用点：入口命令、快照/取消、进度事件。 */
export const taskIpc = {
  snapshot: () => invokeTyped(CMD.taskSnapshot),
  cancel: (taskId: number) => invokeTyped(CMD.cancelTask, { taskId } satisfies CancelTaskArgs),
  scan: (args: ScanDirectoryArgs) => invokeTyped(CMD.scanDirectory, args),
  syncMetadata: (full = false) =>
    invokeTyped(CMD.syncMetadata, { full } satisfies SyncMetadataArgs),
  syncArtworks: (artworkIds: number[]) =>
    invokeTyped(CMD.syncArtworks, { artworkIds } satisfies SyncArtworksArgs),
  checkSub: (pixivUserId: number, full = false) =>
    invokeTyped(CMD.checkBookmarkSub, { pixivUserId, full } satisfies CheckBookmarkSubArgs),
  checkAllSubs: (full = false) =>
    invokeTyped(CMD.checkAllBookmarkSubs, { full } satisfies CheckAllBookmarkSubsArgs),
  repairImages: () => invokeTyped(CMD.repairIncompleteImages),
  refreshAvatars: () => invokeTyped(CMD.refreshAuthorAvatars),
  regenerateThumbnails: (artworkIds: number[]) =>
    invokeTyped(CMD.regenerateThumbnails, { artworkIds } satisfies RegenerateThumbnailsArgs),
  /** 订阅 task-progress；payload 是带唯一 id 的完整快照。 */
  onProgress: (handler: (task: TaskProgress) => void): Promise<UnlistenFn> =>
    listen<TaskProgress>(EVENT.taskProgress, (event) => handler(event.payload)),
};

/** 账号链路：列表、切换、改名、删除与网页登录事件。 */
export const accountIpc = {
  list: () => invokeTyped(CMD.listAccounts),
  switchTo: (id: string) => invokeTyped(CMD.switchAccount, { id } satisfies AccountIdArgs),
  remove: (id: string) => invokeTyped(CMD.removeAccount, { id } satisfies AccountIdArgs),
  rename: (id: string, name: string) =>
    invokeTyped(CMD.renameAccount, { id, name } satisfies RenameAccountArgs),
  refreshWebSession: (id: string) => invokeTyped(CMD.refreshWebSession, { id } satisfies AccountIdArgs),
  startWebLogin: () => invokeTyped(CMD.webLoginStart),
  /** 网页登录窗口关闭后由后端回传结果。 */
  onWebLoginResult: (handler: (result: WebLoginResult) => void): Promise<UnlistenFn> =>
    listen<WebLoginResult>(EVENT.webLoginResult, (event) => handler(event.payload)),
};

/** 备份 / 迁移链路：数据大小、导出、导入、重关联与旧项目导入。 */
export const backupIpc = {
  dataSizes: () => invokeTyped(CMD.dataSizes),
  exportBundle: (destDir: string) =>
    invokeTyped(CMD.exportDataBundle, { destDir } satisfies ExportDataBundleArgs),
  importBundle: (zipPath: string, relink = true) =>
    invokeTyped(CMD.importDataBundle, { zipPath, relink } satisfies ImportDataBundleArgs),
  relinkImages: () => invokeTyped(CMD.relinkImages),
  importLegacy: (args: ImportLegacyArgs) => invokeTyped(CMD.importLegacy, args),
};
