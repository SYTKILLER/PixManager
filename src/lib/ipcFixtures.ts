/**
 * 载荷夹具的编译期断言。
 *
 * `src/types/ipc.fixtures.json` 由 Rust 序列化生成（`pnpm ipc:fixtures`），
 * 这里把每个类型赋给对应 TS 接口：
 *   - 字段缺失或类型不符 → `pnpm build` 的 tsc 阶段直接报错；
 *   - 夹具多出字段        → scripts/check-ipc.mjs 的双向键集比对报错。
 * 本文件不参与打包，只用于类型检查；新增字段时先改接口、再重新生成夹具。
 */
import fixture from "../types/ipc.fixtures.json";
import type {
  AccountView,
  BundleImportReport,
  DataSizes,
  LegacyImportReport,
  RelinkReport,
  RepairReport,
  ScanResult,
  SubBatch,
  SubResult,
  SyncReport,
  TaskProgress,
  WebLoginResult,
} from "../types/ipc";

export const ipcPayloadFixtures = {
  // JSON 导入会把 kind/state 的字面量放宽成 string；这里用断言保留字段完整性检查。
  taskProgress: fixture.TaskProgress as TaskProgress,
  webLoginResult: fixture.WebLoginResult satisfies WebLoginResult,
  accountView: fixture.AccountView satisfies AccountView,
  dataSizes: fixture.DataSizes satisfies DataSizes,
  relinkReport: fixture.RelinkReport satisfies RelinkReport,
  bundleImportReport: fixture.BundleImportReport satisfies BundleImportReport,
  scanResult: fixture.ScanResult satisfies ScanResult,
  syncReport: fixture.SyncReport satisfies SyncReport,
  subBatch: fixture.SubBatch satisfies SubBatch,
  subResult: fixture.SubResult satisfies SubResult,
  repairReport: fixture.RepairReport satisfies RepairReport,
  legacyImportReport: fixture.LegacyImportReport satisfies LegacyImportReport,
};
