import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronUp } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";

import { sanitizeRichText } from "../../../lib/richText";

function handleRichLink(event: React.MouseEvent<HTMLDivElement>) {
  const anchor = (event.target as HTMLElement).closest("a");
  if (!anchor) return;
  event.preventDefault();
  const href = anchor.getAttribute("href");
  if (href) openUrl(href).catch(() => undefined);
}

/** 描述：默认 3 行摘要，不足 3 行不显示展开按钮 */
export function DescBlock({ html, color }: { html: string; color?: string }) {
  const [open, setOpen] = useState(false);
  const [canToggle, setCanToggle] = useState(false);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    // 展开后不再限高，scrollHeight 与 clientHeight 相等；
    // 此时必须保留收起按钮，否则「收起」永远消失。
    if (open) return;
    setCanToggle(el.scrollHeight > el.clientHeight + 4);
  }, [html, open]);

  return (
    <>
      <div
        ref={ref}
        className={`viewer-rich ${open ? "" : "line-clamp-3"}`}
        style={{ color: color ?? "var(--viewer-text)" }}
        onClick={handleRichLink}
        // 内容已经过 sanitizeRichText 白名单重建
        dangerouslySetInnerHTML={{ __html: sanitizeRichText(html) }}
      />
      {canToggle && (
        <button
          type="button"
          className="mt-2 flex items-center gap-1 text-micro"
          style={{ color: "var(--viewer-text-2)" }}
          onClick={() => setOpen((value) => !value)}
        >
          {open ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
          {open ? "收起" : "展开全文"}
        </button>
      )}
    </>
  );
}