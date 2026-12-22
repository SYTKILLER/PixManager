import type { OnlineIllust } from "../../types/ipc";

/**
 * 相关推荐的分组与返回栈。
 *
 * 只放纯逻辑，方便单独核验：进入推荐时先把「当时实际可浏览的那组」定下来，
 * 之后组内上一 / 下一只在这组里走，返回时按栈恢复上层作品与滚动位置。
 */

/** 紧凑横条只露前 12 条；展开后是整批响应 */
export const COMPACT_LIMIT = 12;

/** 响应里偶发重复作品：按 id 去重，保持原有响应顺序 */
export function dedupeIllust(items: OnlineIllust[]): OnlineIllust[] {
  const seen = new Set<number>();
  const unique: OnlineIllust[] = [];
  for (const item of items) {
    if (seen.has(item.illust_id)) continue;
    seen.add(item.illust_id);
    unique.push(item);
  }
  return unique;
}

/** 当前布局下真正能浏览的那组：紧凑取首 12 条，展开取整批 */
export function browseGroup(items: OnlineIllust[], expanded: boolean): OnlineIllust[] {
  const unique = dedupeIllust(items);
  return expanded ? unique : unique.slice(0, COMPACT_LIMIT);
}

/** 相关列表的滚动位置：展开态用 top，紧凑条用 left */
export interface RelatedScroll {
  top: number;
  left: number;
}

/** 层内导航用的组；根层跟随查看器的源列表 */
export type NavGroup = { kind: "source" } | { kind: "related"; items: OnlineIllust[] };

export interface TrailEntry {
  /** 入组前的作品，返回时恢复到它 */
  parent: OnlineIllust;
  /** 点推荐进入的那组：层内上一 / 下一只在这组里走 */
  childGroup: NavGroup;
  /** 入组前的展开状态 */
  expanded: boolean;
  /** 入组前的推荐滚动位置 */
  scroll: RelatedScroll;
}

export const SOURCE_GROUP: NavGroup = { kind: "source" };

/** 当前作品所属的组：有栈就是栈顶的进入组，否则是源列表 */
export function currentGroup(trail: TrailEntry[]): NavGroup {
  const top = trail[trail.length - 1];
  return top ? top.childGroup : SOURCE_GROUP;
}

/** 当前作品是否还在这组里：外部直接换作品时用它决定是否丢掉旧历史 */
export function groupHas(group: NavGroup, illustId: number): boolean {
  return group.kind === "related"
    ? group.items.some((item) => item.illust_id === illustId)
    : false;
}

export function relatedGroup(items: OnlineIllust[]): NavGroup {
  return { kind: "related", items };
}

export function pushTrail(trail: TrailEntry[], entry: TrailEntry): TrailEntry[] {
  return [...trail, entry];
}

export function popTrail(trail: TrailEntry[]): TrailEntry[] {
  return trail.slice(0, -1);
}