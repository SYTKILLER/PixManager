import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";

import { ChevronLeft, ChevronRight, LayoutGrid } from "lucide-react";
import { IconButton } from "../ui";
import { ThumbnailStrip } from "./ThumbnailStrip";
import { useKeyboardLayer } from "../dialog/useKeyboardLayer";

interface Props {
  page: number;
  count: number;
  thumbnail?: (page: number) => ReactNode;
  onChange: (page: number) => void;
}

const rowHeight = 158;

function PageSheet({ page, count, thumbnail, onChange, onClose }: Props & { onClose: () => void }) {
  const sheet = useRef<HTMLDivElement>(null);
  useKeyboardLayer(sheet, { initialFocus: sheet, onEscape: onClose });
  const [range, setRange] = useState({ columns: 1, start: 0, end: 0 });

  useLayoutEffect(() => {
    const el = sheet.current!;
    const update = (center: boolean) => {
      const columns = Math.max(1, Math.floor(el.clientWidth / 128));
      const height = Math.ceil(count / columns) * rowHeight;
      el.style.setProperty("--sheet-height", height + "px");
      if (center) el.scrollTop = (Math.floor(page / columns) + 0.5) * rowHeight - el.clientHeight / 2;
      const start = Math.max(0, Math.floor(el.scrollTop / rowHeight) - 1) * columns;
      const end = Math.min(count, (Math.ceil((el.scrollTop + el.clientHeight) / rowHeight) + 1) * columns);
      setRange(old => old.columns === columns && old.start === start && old.end === end ? old : { columns, start, end });
    };
    const scroll = () => update(false);
    const observer = new ResizeObserver(() => update(true));
    observer.observe(el);
    el.addEventListener("scroll", scroll);
    update(true);
    return () => {
      observer.disconnect();
      el.removeEventListener("scroll", scroll);
    };
  }, [page, count]);

  const { columns, start, end } = range;
  return (
    <div className="viewer-sheet" ref={sheet} role="region" aria-label="页面缩略图" tabIndex={0}>
      <div style={{ height: "var(--sheet-height)", paddingTop: start / columns * rowHeight,
        display: "grid", gridTemplateColumns: "repeat(" + columns + ", 1fr)", gridAutoRows: rowHeight }}>
        {Array.from({ length: end - start }, (_, i) => start + i).map(index => (
          <button key={index} type="button" className="viewer-thumbnail" aria-label={"第 " + (index + 1) + " 页"}
            aria-current={index === page ? "page" : undefined} onClick={() => onChange(index)}>
            <span aria-hidden="true">{index + 1}</span>
            {thumbnail?.(index)}
          </button>
        ))}
      </div>
    </div>
  );
}

function PageJump({ page, count, onChange }: { page: number; count: number; onChange: (index: number) => void }) {
  const [draft, setDraft] = useState<string | null>(null);
  return (
    <form className="viewer-page-jump" onSubmit={(event) => {
      event.preventDefault();
      const value = Number(draft);
      if (draft && Number.isInteger(value)) onChange(Math.max(1, Math.min(value, count)) - 1);
      event.currentTarget.querySelector("input")?.blur();
    }}>
      <input aria-label="跳转到页" title="输入页码并按 Enter 跳转，Esc 取消" inputMode="numeric"
        value={draft ?? String(page + 1)} style={{ width: Math.max(2, String(count).length) + 1 + "ch" }}
        onFocus={(event) => event.currentTarget.select()}
        onChange={(event) => {
          if (/^\d*$/.test(event.target.value)) setDraft(event.target.value);
        }}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault();
            event.currentTarget.blur();
          }
        }}
        onBlur={() => setDraft(null)} />
      <span> / {count}</span>
    </form>
  );
}

export function PageNavigation({ page, count, thumbnail, onChange }: Props) {
  const [open, setOpen] = useState(false);
  const center = (index: number) => Math.max(0, Math.min(index - 2, count - 5));
  const [start, setStart] = useState(() => center(page));
  const selected = useRef<number | null>(null);
  const panel = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    if (selected.current !== page) setStart(center(page));
    selected.current = null;
  }, [page, count]);

  useEffect(() => {
    if (!open) return;
    const dismiss = (event: MouseEvent) => {
      if (event.target instanceof Node && !panel.current?.contains(event.target)) setOpen(false);
    };
    document.addEventListener("click", dismiss, true);
    return () => document.removeEventListener("click", dismiss, true);
  }, [open]);

  const jump = (index: number) => {
    setOpen(false);
    setStart(center(index));
    onChange(index);
  };

  return (
    <div className="viewer-pagination" aria-label="作品页码" ref={panel}>
      <IconButton label="上一页" onClick={() => jump(page - 1)} disabled={page <= 0}>
        <ChevronLeft size={16} />
      </IconButton>
      <ThumbnailStrip sheetOpen={open} start={start} count={count} page={page} thumbnail={thumbnail}
        onBrowse={setStart} onSelect={index => {
          setOpen(false);
          selected.current = index === page ? null : index;
          onChange(index);
        }} />
      <IconButton label="下一页" onClick={() => jump(page + 1)} disabled={page >= count - 1}>
        <ChevronRight size={16} />
      </IconButton>
      {count > 20 && (
        <IconButton className="viewer-sheet-toggle" label="缩略图总览" aria-expanded={open} onClick={() => setOpen(!open)}>
          <LayoutGrid size={16} />
        </IconButton>
      )}
      <PageJump key={page} page={page} count={count} onChange={jump} />
      {open && <PageSheet page={page} count={count} thumbnail={thumbnail}
        onClose={() => setOpen(false)} onChange={jump} />}
    </div>
  );
}
