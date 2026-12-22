import type { OnlineViewKey, ViewKey } from "../stores/ui";

/**
 * 侧栏点击策略（纯函数，`scripts/test-refresh.mjs` 覆盖）：
 *
 * - 点别的项 = 普通导航，只换页；
 * - 点当前项 = 重复激活，交给该页决定「刷新首屏」还是「从子列表回父页」；
 * - 程序化导航（查看器点标签/作者/收藏夹、`setView`）不经过这里，
 *   所以永远不会触发手动刷新。
 */
export type SidebarIntent = "navigate" | "repeat";

export function planLocalSidebar(current: ViewKey, target: ViewKey): SidebarIntent {
  return current === target ? "repeat" : "navigate";
}

/** 重复点击当前根侧栏项时，页面自己的决定 */
export type RepeatIntent = "back-to-parent" | "refresh";

export function planRepeat(nested: boolean): RepeatIntent {
  return nested ? "back-to-parent" : "refresh";
}

export type OnlineSidebarIntent = "navigate" | "repeat" | "back-to-self";

/**
 * 在线侧栏：正在看别的作者主页时点「我的主页」是普通地回自己，
 * 不是刷新别人的列表；其余重复点击才刷新当前查询。
 */
export function planOnlineSidebar(
  current: OnlineViewKey,
  target: OnlineViewKey,
  viewingOtherAuthor: boolean,
): OnlineSidebarIntent {
  if (current !== target) return "navigate";
  if (target === "mine" && viewingOtherAuthor) return "back-to-self";
  return "repeat";
}
