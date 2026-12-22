import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowLeft, ChevronDown, ChevronUp, RefreshCw } from "lucide-react";

import { useOnlineImage } from "../../lib/onlineImage";
import type { OnlineIllust } from "../../types/ipc";
import { Button, IconButton } from "../ui";
import { masonryLayout, type MasonryCardLayout } from "./relatedMasonry";
import { browseGroup, COMPACT_LIMIT, type RelatedScroll } from "./relatedTrail";
import "./OnlineRelated.css";

interface OnlineRelatedProps {
  illustId: number;
  /** 详情栏标题：展开后沿用同一标题 */
  title: string;
  /** 展开为占满侧栏内容区的双列面板 */
  expanded: boolean;
  /** 评论面板打开时隐藏；组件保持挂载，返回详情不重新拉数据 */
  visible: boolean;
  /** 首批相关推荐；null 表示还没拿到响应 */
  items: OnlineIllust[] | null;
  /** 请求失败；与 items 一起区分「加载中 / 空 / 失败」 */
  failed: boolean;
  /** 返回上一层时要落回的推荐滚动位置 */
  restore: RelatedScroll | null;
  /** 有返回栈时才显示「返回上一层」 */
  canGoBack: boolean;
  onToggle: () => void;
  onBack: () => void;
  onRetry: () => void;
  /** 返回位置已落定：上层把一次性 restore 清掉，之后收起 / 展开仍从开头开始 */
  onRestored: () => void;
  /** 打开推荐：带上当时实际可浏览的那组与滚动位置，供上层建栈 */
  onOpen: (
    item: OnlineIllust,
    group: OnlineIllust[],
    meta: { expanded: boolean; scroll: RelatedScroll },
  ) => void;
}

const SKELETONS = [0, 1, 2, 3, 4, 5];
const PANEL_ID = "online-related-panel";
const EXPAND_ID = "online-related-expand";
const COLLAPSE_ID = "online-related-collapse";

/** 紧凑横条里的 96px 方图 */
function RelatedTile({
  item,
  onOpen,
}: {
  item: OnlineIllust;
  onOpen: (item: OnlineIllust) => void;
}) {
  const image = useOnlineImage(item.url_square);
  return (
    <button
      type="button"
      className="w-24 shrink-0 text-left"
      title={item.title}
      onClick={() => onOpen(item)}
    >
      <div className="h-24 w-24 overflow-hidden rounded bg-surface-2">
        {image.src && <img src={image.src} data-r18={item.is_r18 || undefined} alt="" className="h-full w-full object-cover" />}
      </div>
      <p className="mt-1 truncate text-micro" style={{ color: "var(--viewer-text-2)" }}>
        {item.title}
      </p>
    </button>
  );
}

/**
 * 展开态的双列瀑布流大卡：图片按原图比例铺满。
 *
 * 复用首页 `.wall-tile` 与 `.wall-tile-title`：平时只显示图片，
 * 指针悬停或键盘聚焦时标题与作者在图内底部渐变浮出；
 * 浮层绝对定位、不占高度，也不拦点击（标题超长单行截断）。
 */
function RelatedCard({
  item,
  layout,
  onOpen,
}: {
  item: OnlineIllust;
  layout: MasonryCardLayout;
  onOpen: (item: OnlineIllust) => void;
}) {
  const image = useOnlineImage(item.url_medium || item.url_square);
  return (
    <button
      type="button"
      className="wall-tile viewer-related-card min-w-0 text-left"
      title={item.title}
      data-index={layout.index}
      data-column={layout.column}
      style={{
        gridColumn: layout.column + 1,
        gridRow: `${layout.rowStart} / span ${layout.rowSpan}`,
      }}
      onClick={() => onOpen(item)}
    >
      <div
        className={
          layout.fallback ? "viewer-related-thumb is-fallback" : "viewer-related-thumb"
        }
        style={{ aspectRatio: String(layout.ratio) }}
      >
        {image.src && <img src={image.src} data-r18={item.is_r18 || undefined} alt="" className="h-full w-full" />}
        <div className="wall-tile-title viewer-related-caption">
          <span className="viewer-related-title">{item.title}</span>
          <span className="viewer-related-author">{item.user_name}</span>
        </div>
      </div>
    </button>
  );
}

/**
 * 相关作品：收起时是信息区底部的紧凑横条，展开后占满侧栏内容区。
 *
 * 数据由查看器按作品缓存后传进来（同一批父组数据返回时直接复用）；
 * 点推荐时把「当时能看见的那组」和滚动位置一起交出去，交给查看器建栈。
 */
export function OnlineRelated({
  illustId,
  title,
  expanded,
  visible,
  items,
  failed,
  restore,
  canGoBack,
  onToggle,
  onBack,
  onRetry,
  onRestored,
  onOpen,
}: OnlineRelatedProps) {
  const scrollerRef = useRef<HTMLDivElement>(null);
  const expandedScrollerRef = useRef<HTMLDivElement>(null);
  const masonryRef = useRef<HTMLDivElement>(null);
  const [masonryWidth, setMasonryWidth] = useState(0);
  const firstRender = useRef(true);
  /** 本次挂载的位置已落定：避免加载完成 / 重渲染时把用户滚动拉回去 */
  const positioned = useRef(false);

  const list = items ?? [];
  const loading = items === null && !failed;
  const group = browseGroup(list, expanded);
  const masonry = masonryLayout(group, masonryWidth);

  const readScroll = (): RelatedScroll => ({
    top: expandedScrollerRef.current?.scrollTop ?? 0,
    left: scrollerRef.current?.scrollLeft ?? 0,
  });

  const openFrom = (item: OnlineIllust) => {
    onOpen(item, group, { expanded, scroll: readScroll() });
  };

  // 展开 / 收起后把焦点交给对应的按钮：键盘操作不会掉回面板外
  useEffect(() => {
    if (firstRender.current) {
      firstRender.current = false;
      return;
    }
    document.getElementById(expanded ? COLLAPSE_ID : EXPAND_ID)?.focus();
  }, [expanded]);

  // 布局变化（换作品 / 展开收起）后重新定位一次
  useEffect(() => {
    positioned.current = false;
  }, [illustId, expanded]);

  // 瀑布流按容器实际宽度算列宽：展开面板宽度变化时重新排一次
  useLayoutEffect(() => {
    const el = masonryRef.current;
    if (!el) return undefined;
    const measure = () => {
      const next = el.clientWidth;
      setMasonryWidth((current) => (Math.abs(current - next) >= 0.5 ? next : current));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [expanded, visible, loading, failed, group.length]);

  // 位置：返回上一层时落回入组前的滚动位置，否则从开头开始。
  // 数据没就绪时先不落定，等 items 到了再试一次。
  useEffect(() => {
    if (positioned.current || (restore && loading)) return;
    const el = expanded ? expandedScrollerRef.current : scrollerRef.current;
    if (!el) return;
    // 量到真实列宽后恢复位置。窗口尺寸变化时，滚动容器会限制到当前范围。
    if (expanded && group.length > 0 && masonryWidth <= 0) return;
    if (expanded) el.scrollTop = restore?.top ?? 0;
    else el.scrollLeft = restore?.left ?? 0;
    positioned.current = true;
    if (restore) onRestored();
  }, [illustId, expanded, group.length, loading, restore, onRestored, masonryWidth]);

  // 展开态换作品：焦点交给仍可见的「收起」。
  // 点击的推荐卡片随旧列表一起卸载，不补焦点就会掉到 body。
  useEffect(() => {
    if (!expanded) return;
    document.getElementById(COLLAPSE_ID)?.focus();
  }, [illustId, expanded]);

  // 滚轮转横向：React 的 onWheel 在根部是 passive，preventDefault 无效，必须手动挂非 passive
  useEffect(() => {
    const el = scrollerRef.current;
    if (!el) return undefined;
    const onWheel = (event: WheelEvent) => {
      if (Math.abs(event.deltaY) <= Math.abs(event.deltaX)) return;
      event.preventDefault();
      el.scrollLeft += event.deltaY;
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [expanded, visible, failed, loading]);

  if (!visible) return null;
  // 收起态没有相关数据时整条隐藏，维持原有信息区高度；
  // 失败时保留标题行和重试入口，不能把失败状态一起藏掉。
  if (!expanded && !loading && list.length === 0 && !failed) return null;

  // 骨架只留图片块：展开态卡片平时也只有图片，加载中不应先冒出两行标题占位
  const gridSkeleton = SKELETONS.map((key) => (
    <div
      key={key}
      className="w-full rounded-thumb bg-surface-2"
      style={{ aspectRatio: "4 / 5" }}
    />
  ));

  return (
    <section
      id={PANEL_ID}
      aria-label="相关作品"
      className={expanded ? "flex min-h-0 flex-1 flex-col border-t" : "shrink-0 border-t"}
      style={{ borderColor: "var(--viewer-line)" }}
    >
      {expanded ? (
        <>
          {/* 展开态顶部：沿用详情栏标题 + 返回上一层 + 收起 */}
          <div className="flex shrink-0 items-start justify-between gap-3 px-5 pb-3 pt-4">
            <div className="min-w-0">
              <p className="section-title text-micro" style={{ color: "var(--viewer-text-2)" }}>
                相关作品
              </p>
              <p
                className="mt-1 line-clamp-2 text-subheading"
                title={title}
                style={{ color: "var(--viewer-text)" }}
              >
                {title}
              </p>
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <Button
                id={COLLAPSE_ID}
                aria-expanded
                aria-controls={PANEL_ID}
                icon={<ChevronDown size={14} />}
                onClick={onToggle}
              >
                收起
              </Button>
              {canGoBack && (
                <IconButton label="返回上一层" onClick={onBack}>
                  <ArrowLeft size={16} />
                </IconButton>
              )}
            </div>
          </div>

          <div
            ref={expandedScrollerRef}
            className="scroll-y-hidden min-h-0 flex-1 overflow-y-auto px-5 pb-5"
          >
            {loading ? (
              <div className="grid grid-cols-2 gap-x-3 gap-y-3">{gridSkeleton}</div>
            ) : failed ? (
              <div className="flex flex-col items-start gap-2 py-2">
                <p className="text-micro text-danger">相关作品加载失败</p>
                <Button icon={<RefreshCw size={14} />} onClick={onRetry}>
                  重试
                </Button>
              </div>
            ) : list.length === 0 ? (
              <p className="py-8 text-center text-micro" style={{ color: "var(--viewer-text-2)" }}>
                暂无相关作品
              </p>
            ) : (
              <div
                ref={masonryRef}
                className="grid grid-cols-2 gap-x-3 viewer-related-masonry"
              >
                {group.map((item, index) => (
                  <RelatedCard
                    key={item.illust_id}
                    item={item}
                    layout={masonry.cards[index]}
                    onOpen={openFrom}
                  />
                ))}
              </div>
            )}
          </div>
        </>
      ) : (
        <>
          <div className="flex items-center justify-between gap-2 px-4 pb-2 pt-3">
            <p className="section-title text-micro" style={{ color: "var(--viewer-text-2)" }}>
              相关作品
            </p>
            <Button
              id={EXPAND_ID}
              aria-expanded={false}
              aria-controls={PANEL_ID}
              icon={<ChevronUp size={14} />}
              onClick={onToggle}
            >
              展开
            </Button>
          </div>
          {failed ? (
            <div className="flex items-center justify-between gap-3 px-4 pb-3">
              <p className="text-micro text-danger">相关作品加载失败</p>
              <Button icon={<RefreshCw size={14} />} onClick={onRetry}>
                重试
              </Button>
            </div>
          ) : (
            <div ref={scrollerRef} className="scroll-x-hidden flex gap-2 overflow-x-auto px-4 pb-3">
              {loading
                ? SKELETONS.slice(0, 4).map((key) => (
                    <div key={key} className="h-24 w-24 shrink-0 rounded bg-surface-2" />
                  ))
                : group.slice(0, COMPACT_LIMIT).map((item) => (
                    <RelatedTile key={item.illust_id} item={item} onOpen={openFrom} />
                  ))}
            </div>
          )}
        </>
      )}
    </section>
  );
}
