import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";

import {
  emptySession,
  enterView,
  recordScroll,
  resetScroll,
  scrollFor,
  type ViewSession,
} from "../../lib/viewSession";

interface ScrollRegion {
  /** 该页的滚动容器；视图内部切子页时用它保存/恢复位置 */
  get: () => HTMLElement | null;
  /** 手动刷新首屏后回到顶部（同时清掉记住的位置） */
  toTop: () => void;
}

const ScrollRegionContext = createContext<ScrollRegion>({
  get: () => null,
  toTop: () => undefined,
});

/** 同一视图内切换分类时分别记住位置，跨视图恢复仍由 ViewStack 负责。 */
export function useTabScroll(tab: string, active: boolean) {
  const { get } = useContext(ScrollRegionContext);
  const positions = useRef(new Map<string, number>());
  const previous = useRef(tab);
  useLayoutEffect(() => {
    const element = get();
    if (!active || !element) return;
    if (previous.current !== tab) element.scrollTop = positions.current.get(tab) ?? 0;
    previous.current = tab;
  }, [active, get, tab]);

  // 首次挂载时父级容器的 ref 在子级布局效果之后才就绪。
  useEffect(() => {
    const element = get();
    if (!active || !element) return;
    const record = () => positions.current.set(tab, element.scrollTop);
    element.addEventListener("scroll", record);
    return () => element.removeEventListener("scroll", record);
  }, [active, get, tab]);
}

/** 重复点当前侧栏项、重取首屏后回到顶部 */
export function useScrollToTop(): ScrollRegion["toTop"] {
  return useContext(ScrollRegionContext).toTop;
}

/**
 * 根列表 ↔ 子列表的滚动位置：
 * 滚到一半点进作者页时子页从顶部开始，返回时根列表回到原位置。
 * 进子页前调用返回的 `remember()`。
 */
export function useSubpageScroll(nested: boolean): () => void {
  const { get: getRegion, toTop } = useContext(ScrollRegionContext);
  const rootTop = useRef(0);
  const lastNested = useRef(nested);

  useLayoutEffect(() => {
    const element = getRegion();
    if (!element) {
      lastNested.current = nested;
      return;
    }
    if (nested && !lastNested.current) toTop();
    else if (!nested && lastNested.current) element.scrollTop = rootTop.current;
    lastNested.current = nested;
  }, [getRegion, nested, toTop]);

  return useCallback(() => {
    rootTop.current = getRegion()?.scrollTop ?? 0;
  }, [getRegion]);
}

interface ViewStackProps<K extends string> {
  active: K;
  /** 全部页面与固定顺序（未访问过的先不挂载） */
  order: readonly K[];
  /** 外壳是否可见（本地 / 在线模式互斥）：不可见时不记录滚动位置 */
  visible: boolean;
  render: (key: K) => ReactNode;
}

/**
 * 页面栈：首次访问才挂载，之后只切显示、不卸载。
 *
 * 这样切页回来时组件状态（已加载列表、分页游标、滚动位置、筛选）都还在，
 * 不会因为重新挂载而重拉数据。滚动容器仍是外壳里的单个 <main>：
 * 切页时按页保存/恢复 scrollTop，被隐藏页面（含本地/在线切换）不记录归零事件。
 */
export function ViewStack<K extends string>({
  active,
  order,
  visible,
  render,
}: ViewStackProps<K>) {
  const sessionRef = useRef<ViewSession>(emptySession());
  const [mounted, setMounted] = useState<K[]>(() => [active]);
  const scrollRef = useRef<HTMLElement>(null);
  const regions = useRef(new Map<K, ScrollRegion>());
  // 滚动事件在提交之后才到，用 ref 读当前页与可见性，避免旧闭包记错页
  const activeRef = useRef(active);
  activeRef.current = active;
  const visibleRef = useRef(visible);
  visibleRef.current = visible;

  useEffect(() => {
    const next = enterView(sessionRef.current, active);
    if (next === sessionRef.current) return;
    sessionRef.current = next;
    setMounted([...next.mounted] as K[]);
  }, [active]);

  // 切回已访问过的页面：恢复上次的滚动位置
  useLayoutEffect(() => {
    if (!visible) return;
    const element = scrollRef.current;
    if (element) element.scrollTop = scrollFor(sessionRef.current, active);
  }, [active, visible]);

  const regionFor = (key: K): ScrollRegion => {
    const existing = regions.current.get(key);
    if (existing) return existing;
    const region: ScrollRegion = {
      get: () => scrollRef.current,
      toTop: () => {
        sessionRef.current = resetScroll(sessionRef.current, key);
        if (scrollRef.current) scrollRef.current.scrollTop = 0;
      },
    };
    regions.current.set(key, region);
    return region;
  };

  const visibleKeys = order.filter((key) => key === active || mounted.includes(key));

  return (
    <main
      ref={scrollRef}
      className="view-scroll min-h-0 min-w-0 flex-1 overflow-y-auto"
      onScroll={(event) => {
        // 只记当前可见页；被隐藏（含本地/在线切换）时的归零事件一律忽略
        if (!visibleRef.current) return;
        sessionRef.current = recordScroll(
          sessionRef.current,
          activeRef.current,
          event.currentTarget.scrollTop,
        );
      }}
    >
      {visibleKeys.map((key) => (
        // h-full 让页内的空状态仍按整屏高度垂直居中；超长列表靠溢出撑高滚动区
        <div key={key} className="h-full" style={{ display: key === active ? "block" : "none" }}>
          <ScrollRegionContext.Provider value={regionFor(key)}>
            {render(key)}
          </ScrollRegionContext.Provider>
        </div>
      ))}
    </main>
  );
}