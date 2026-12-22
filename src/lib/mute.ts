import { CMD, call } from "./ipc";
import { useUi } from "../stores/ui";
import type { MuteRules, OnlineIllust } from "../types/ipc";

/**
 * 屏蔽规则：后端把标签/作者规则存进资料库，本地画廊在 SQL 里过滤，
 * 在线列表在前端过滤（这样翻页游标和「还有没有下一页」不受影响）。
 */

/** 标签比较统一去空白、忽略大小写：Pixiv 的标签大小写经常不统一 */
function sameTag(left: string, right: string): boolean {
  return left.trim().toLowerCase() === right.trim().toLowerCase();
}

export function isOnlineIllustMuted(
  item: OnlineIllust,
  tags: string[],
  users: { user_id: number }[],
): boolean {
  if (users.some((user) => user.user_id === item.user_id)) return true;
  return item.tags.some((tag) => tags.some((muted) => sameTag(muted, tag)));
}

/** 拉一次全量规则，写进 store；启动和增删之后都走它。 */
export async function refreshMuteRules(): Promise<MuteRules> {
  const rules = await call<MuteRules>(CMD.muteList);
  useUi.getState().setMuteRules(rules);
  return rules;
}

/** 屏蔽只影响在线列表：改完规则后靠 store 变化让列表重算，本地画廊不动。 */
function apply(rules: MuteRules) {
  useUi.getState().setMuteRules(rules);
}

export async function muteTag(name: string): Promise<void> {
  apply(await call<MuteRules>(CMD.muteAddTag, { name }));
}

export async function unmuteTag(name: string): Promise<void> {
  apply(await call<MuteRules>(CMD.muteRemoveTag, { name }));
}

export async function muteUser(userId: number, name?: string | null): Promise<void> {
  apply(await call<MuteRules>(CMD.muteAddUser, { userId, name: name ?? null }));
}

export async function unmuteUser(userId: number): Promise<void> {
  apply(await call<MuteRules>(CMD.muteRemoveUser, { userId }));
}