import { useEffect, useMemo, useRef, useState } from "react";
import { AlertTriangle, CheckSquare, Search, Square, X } from "lucide-react";

import type { ArtworkIntegrityStatus, BatchItemInput } from "../../types/ipc";
import { Button, TriButton } from "../ui";
import { useKeyboardLayer } from "../dialog/useKeyboardLayer";

export interface BatchConfirmCandidate {
  pixiv_id: number;
  title: string | null;
  author_name?: string | null;
  thumb_url?: string | null;
  is_r18?: boolean;
  remote_page_count?: number | null;
  integrity: ArtworkIntegrityStatus;
}

type FilterTab =
  | "all"
  | "download"
  | "missing"
  | "unknown"
  | "ambiguous"
  | "complete"
  | "queued"
  | "issue";

const ROW_HEIGHT = 48;
const OVERSCAN = 8;

function classifyTab(status: ArtworkIntegrityStatus): FilterTab {
  switch (status.kind) {
    case "not_downloaded":
      return "download";
    case "confirmed_missing_pages":
      return "missing";
    case "remote_count_unknown":
      return "unknown";
    case "page_ambiguous":
      return "ambiguous";
    case "already_complete":
      return "complete";
    case "in_queue":
    case "running":
      return "queued";
    case "file_corrupted":
    case "storage_offline":
    case "work_unavailable":
      return "issue";
  }
}

function isDefaultSelected(status: ArtworkIntegrityStatus): boolean {
  return status.kind === "not_downloaded" || status.kind === "confirmed_missing_pages";
}

function statusBadgeText(status: ArtworkIntegrityStatus): { label: string; tone: string } {
  switch (status.kind) {
    case "not_downloaded":
      return { label: "未下载", tone: "text-accent-text" };
    case "confirmed_missing_pages":
      return {
        label: `缺页 (${status.local_pages}/${status.remote_total})`,
        tone: "text-warning-text",
      };
    case "remote_count_unknown":
      return { label: `待核验 (本地 ${status.local_pages} 页)`, tone: "text-text-2" };
    case "page_ambiguous":
      return { label: "页码歧义", tone: "text-warning-text" };
    case "already_complete":
      return { label: "已完整", tone: "text-text-3" };
    case "in_queue":
      return { label: "已在队列", tone: "text-text-3" };
    case "running":
      return { label: "下载中", tone: "text-accent-text" };
    case "file_corrupted":
      return { label: "文件异常", tone: "text-danger-text" };
    case "storage_offline":
      return { label: "目录离线", tone: "text-danger-text" };
    case "work_unavailable":
      return { label: status.has_local_files ? "已删(保留本地)" : "不可访问", tone: "text-text-3" };
  }
}

export interface BatchConfirmDialogProps {
  open: boolean;
  title: string;
  sourceLabel: string;
  filterNotice?: string | null;
  candidates: BatchConfirmCandidate[];
  busy?: boolean;
  confirmLabel?: string;
  onCancel: () => void;
  onConfirm: (selected: BatchItemInput[], unselectedIds: number[]) => void;
}

/**
 * 统一大批量下载确认弹窗（带轻量虚拟滚动，支持 5,000+ 条流畅筛选与勾选）。
 * 所有批量入口在写入可执行下载队列前均须经由此弹窗显式确认。
 */
export function BatchConfirmDialog({
  open,
  title,
  sourceLabel,
  filterNotice,
  candidates,
  busy = false,
  confirmLabel = "确认加入队列",
  onCancel,
  onConfirm,
}: BatchConfirmDialogProps) {
  const panelRef = useRef<HTMLDivElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const [tab, setTab] = useState<FilterTab>("all");
  const [query, setQuery] = useState("");
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(360);
  const [selected, setSelected] = useState<Set<number>>(new Set());

  useKeyboardLayer(panelRef, {
    open,
    level: 2,
    onEscape: () => {
      if (!busy) onCancel();
    },
  });

  useEffect(() => {
    if (!open) return;
    const next = new Set<number>();
    for (const item of candidates) {
      if (isDefaultSelected(item.integrity)) {
        next.add(item.pixiv_id);
      }
    }
    setSelected(next);
    setTab("all");
    setQuery("");
    setScrollTop(0);
  }, [open, candidates]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!open || !el) return;
    const measure = () => setViewportHeight(el.clientHeight || 360);
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [open]);

  const counts = useMemo(() => {
    const c: Record<FilterTab, number> = {
      all: candidates.length,
      download: 0,
      missing: 0,
      unknown: 0,
      ambiguous: 0,
      complete: 0,
      queued: 0,
      issue: 0,
    };
    for (const item of candidates) {
      c[classifyTab(item.integrity)] += 1;
    }
    return c;
  }, [candidates]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return candidates.filter((item) => {
      if (tab !== "all" && classifyTab(item.integrity) !== tab) return false;
      if (!q) return true;
      return (
        String(item.pixiv_id).includes(q) ||
        (item.title ?? "").toLowerCase().includes(q) ||
        (item.author_name ?? "").toLowerCase().includes(q)
      );
    });
  }, [candidates, tab, query]);

  if (!open) return null;

  const totalHeight = filtered.length * ROW_HEIGHT;
  const startIndex = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN);
  const endIndex = Math.min(
    filtered.length,
    Math.ceil((scrollTop + viewportHeight) / ROW_HEIGHT) + OVERSCAN,
  );
  const visibleRows = filtered.slice(startIndex, endIndex);

  const estimatedPages = candidates.reduce((acc, item) => {
    if (!selected.has(item.pixiv_id)) return acc;
    if (item.integrity.kind === "confirmed_missing_pages") {
      return acc + item.integrity.missing_pages.length;
    }
    return acc + (item.remote_page_count ?? 1);
  }, 0);

  const toggleOne = (id: number) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const selectVisible = () => {
    setSelected((prev) => {
      const next = new Set(prev);
      for (const item of filtered) {
        if (item.integrity.kind !== "storage_offline") next.add(item.pixiv_id);
      }
      return next;
    });
  };

  const deselectVisible = () => {
    setSelected((prev) => {
      const next = new Set(prev);
      for (const item of filtered) next.delete(item.pixiv_id);
      return next;
    });
  };

  const selectDefaults = () => {
    const next = new Set<number>();
    for (const item of candidates) {
      if (isDefaultSelected(item.integrity)) next.add(item.pixiv_id);
    }
    setSelected(next);
  };

  const handleConfirm = () => {
    const chosen: BatchItemInput[] = [];
    const unselected: number[] = [];
    for (const item of candidates) {
      if (selected.has(item.pixiv_id)) {
        chosen.push({
          pixiv_id: item.pixiv_id,
          title: item.title,
          thumb_url: item.thumb_url ?? null,
          is_r18: Boolean(item.is_r18),
          remote_page_count: item.remote_page_count ?? null,
          missing_pages:
            item.integrity.kind === "confirmed_missing_pages"
              ? item.integrity.missing_pages
              : null,
        });
      } else {
        unselected.push(item.pixiv_id);
      }
    }
    onConfirm(chosen, unselected);
  };

  const tabs: { key: FilterTab; label: string }[] = [
    { key: "all", label: `全部 ${counts.all}` },
    { key: "download", label: `未下载 ${counts.download}` },
    { key: "missing", label: `缺页 ${counts.missing}` },
    { key: "unknown", label: `待核验 ${counts.unknown}` },
    { key: "ambiguous", label: `歧义 ${counts.ambiguous}` },
    { key: "complete", label: `已完整 ${counts.complete}` },
    { key: "queued", label: `队列中 ${counts.queued}` },
    { key: "issue", label: `异常 ${counts.issue}` },
  ];

  return (
    <div
      className="fixed inset-0 z-[75] flex items-center justify-center"
      style={{ background: "var(--color-overlay)" }}
      onClick={() => !busy && onCancel()}
    >
      <div
        ref={panelRef}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
        className="pop-shadow flex max-h-[86vh] w-[760px] max-w-[94vw] flex-col rounded-card border border-line bg-surface p-5"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-start justify-between gap-3">
          <div>
            <h2 className="text-subheading text-text">{title}</h2>
            <p className="mt-1 text-micro text-text-3">
              来源：{sourceLabel} · 已选 <span className="tabular-nums text-text">{selected.size}</span> / {candidates.length} 件
              （预估约 <span className="tabular-nums">{estimatedPages}</span> 页）
            </p>
          </div>
          <button
            type="button"
            aria-label="关闭"
            className="rounded p-1 text-text-3 hover:bg-surface-2 hover:text-text"
            onClick={onCancel}
            disabled={busy}
          >
            <X size={16} />
          </button>
        </div>

        {(filterNotice || counts.unknown > 0 || counts.ambiguous > 0 || counts.issue > 0) && (
          <div className="mt-3 flex flex-wrap items-center gap-x-4 gap-y-1 rounded border border-line bg-surface-2 px-3 py-2 text-micro text-text-2">
            {filterNotice && <span>{filterNotice}</span>}
            {counts.unknown > 0 && (
              <span className="inline-flex items-center gap-1">
                <AlertTriangle size={13} />
                {counts.unknown} 件缺少远端总页数（未自动勾选）
              </span>
            )}
            {counts.ambiguous > 0 && (
              <span className="inline-flex items-center gap-1 text-warning-text">
                <AlertTriangle size={13} />
                {counts.ambiguous} 件页码存在歧义（默认跳过）
              </span>
            )}
          </div>
        )}

        <div className="mt-3 flex flex-wrap items-center gap-1.5">
          {tabs.map((t) => (
            <TriButton
              key={t.key}
              active={tab === t.key}
              onClick={() => {
                setTab(t.key);
                if (scrollRef.current) scrollRef.current.scrollTop = 0;
                setScrollTop(0);
              }}
            >
              {t.label}
            </TriButton>
          ))}
        </div>

        <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
          <div className="relative min-w-[200px] flex-1">
            <Search size={14} className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-text-3" />
            <input
              type="text"
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                if (scrollRef.current) scrollRef.current.scrollTop = 0;
                setScrollTop(0);
              }}
              placeholder="筛选 ID / 标题 / 作者…"
              className="w-full rounded border border-line bg-surface-2 py-1.5 pl-8 pr-3 text-label text-text outline-none focus:border-accent"
            />
          </div>
          <div className="flex items-center gap-2">
            <Button onClick={selectDefaults} disabled={busy}>默认推荐</Button>
            <Button onClick={selectVisible} disabled={busy}>全选当前筛选</Button>
            <Button onClick={deselectVisible} disabled={busy}>清空当前筛选</Button>
          </div>
        </div>

        <div
          ref={scrollRef}
          className="mt-3 min-h-[240px] flex-1 overflow-y-auto rounded border border-line"
          onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
        >
          {filtered.length === 0 ? (
            <div className="flex h-full items-center justify-center py-12 text-label text-text-3">
              当前筛选条件下没有作品
            </div>
          ) : (
            <div style={{ height: totalHeight, position: "relative" }}>
              {visibleRows.map((item, idx) => {
                const rowIndex = startIndex + idx;
                const checked = selected.has(item.pixiv_id);
                const badge = statusBadgeText(item.integrity);
                return (
                  <button
                    key={item.pixiv_id}
                    type="button"
                    onClick={() => toggleOne(item.pixiv_id)}
                    style={{
                      position: "absolute",
                      top: rowIndex * ROW_HEIGHT,
                      left: 0,
                      right: 0,
                      height: ROW_HEIGHT,
                    }}
                    className="flex items-center gap-3 border-b border-line px-3 text-left transition-colors hover:bg-surface-2"
                  >
                    <span className={checked ? "text-accent-text" : "text-text-3"}>
                      {checked ? <CheckSquare size={16} /> : <Square size={16} />}
                    </span>
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-label text-text">
                        {item.title || `Pixiv ${item.pixiv_id}`}
                      </p>
                      <p className="truncate text-micro text-text-3 tabular-nums">
                        ID {item.pixiv_id}
                        {item.author_name ? ` · ${item.author_name}` : ""}
                        {item.remote_page_count ? ` · ${item.remote_page_count} 页` : ""}
                      </p>
                    </div>
                    <span className={`shrink-0 text-micro tabular-nums ${badge.tone}`}>
                      {badge.label}
                    </span>
                  </button>
                );
              })}
            </div>
          )}
        </div>

        <div className="mt-4 flex items-center justify-end gap-2">
          <Button onClick={onCancel} disabled={busy}>
            取消
          </Button>
          <Button
            variant="primary"
            onClick={handleConfirm}
            disabled={busy || selected.size === 0}
          >
            {confirmLabel}（{selected.size}）
          </Button>
        </div>
      </div>
    </div>
  );
}
