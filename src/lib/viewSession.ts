/**
 * 视图像会话：记住哪些页面已经挂载过、各自滚动到哪里。
 *
 * 已挂载的页面不卸载（`ViewStack` 只切显示），所以切回同一页不会重新挂载、
 * 也不会重新取数；滚动位置由这里按页保存，被隐藏时浏览器把 `scrollTop`
 * 归零不会覆盖记住的值。
 */
export interface ViewSession {
  /** 首次访问过的页面，顺序即挂载顺序 */
  readonly mounted: readonly string[];
  /** 每页最后一次可见时的 scrollTop */
  readonly scroll: Readonly<Record<string, number>>;
}

export function emptySession(): ViewSession {
  return { mounted: [], scroll: {} };
}

/** 进入某页：已经挂载过的保持原样（不重建 = 不重拉数据）。 */
export function enterView(session: ViewSession, key: string): ViewSession {
  if (session.mounted.includes(key)) return session;
  return { ...session, mounted: [...session.mounted, key] };
}

/** 记录滚动位置；只接受有限非负值，避免被隐藏时的 0 或 NaN 污染。 */
export function recordScroll(session: ViewSession, key: string, top: number): ViewSession {
  if (!Number.isFinite(top) || top < 0) return session;
  if (session.scroll[key] === top) return session;
  return { ...session, scroll: { ...session.scroll, [key]: top } };
}

export function scrollFor(session: ViewSession, key: string): number {
  return session.scroll[key] ?? 0;
}

/** 手动刷新后回到顶部：连同记住的位置一起清掉。 */
export function resetScroll(session: ViewSession, key: string): ViewSession {
  if (!(key in session.scroll)) return session;
  const scroll = { ...session.scroll };
  delete scroll[key];
  return { ...session, scroll };
}
