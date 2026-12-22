import { useEffect, useRef } from "react";
import { createPortal } from "react-dom";

import { useKeyboardLayer } from "../dialog/useKeyboardLayer";

export interface MenuItem {
  label: string;
  shortcut?: string;
  danger?: boolean;
  disabled?: boolean;
  onSelect: () => void;
  /** 该项之前画一条分隔线 */
  separatorBefore?: boolean;
}

interface ContextMenuProps {
  x: number;
  y: number;
  items: MenuItem[];
  onClose: () => void;
}

const MENU_WIDTH = 168;
const ITEM_HEIGHT = 30;
const SEPARATOR_HEIGHT = 9;

/**
 * 右键菜单。挂在 body 上，避免被容器的 overflow 裁掉；
 * 贴边时向内收，保证整块可见。浮层用 `.pop-shadow` 与底色分层。
 */
export function ContextMenu({ x, y, items, onClose }: ContextMenuProps) {
  const ref = useRef<HTMLDivElement>(null);
  useKeyboardLayer(ref, { level: 3, onEscape: onClose });

  useEffect(() => {
    const onPointerDown = (event: PointerEvent) => {
      if (ref.current?.contains(event.target as Node)) return;
      onClose();
    };
    document.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("blur", onClose);
    window.addEventListener("resize", onClose);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("blur", onClose);
      window.removeEventListener("resize", onClose);
    };
  }, [onClose]);

  const height = items.reduce(
    (total, item) => total + ITEM_HEIGHT + (item.separatorBefore ? SEPARATOR_HEIGHT : 0),
    8,
  );
  const left = Math.max(4, Math.min(x, window.innerWidth - MENU_WIDTH - 4));
  const top = Math.max(4, Math.min(y, window.innerHeight - height - 4));

  return createPortal(
    <div
      ref={ref}
      tabIndex={-1}
      className="ctx-menu pop-shadow"
      style={{ left, top }}
      role="menu"
      onContextMenu={(event) => event.preventDefault()}
    >
      {items.map((item, index) => (
        <div key={`${item.label}-${index}`}>
          {item.separatorBefore && <div className="ctx-sep" />}
          <button
            type="button"
            role="menuitem"
            className="ctx-item"
            data-danger={item.danger}
            disabled={item.disabled}
            onClick={() => {
              item.onSelect();
              onClose();
            }}
          >
            {item.shortcut && <span aria-hidden="true" className="float-right text-text-3">{item.shortcut}</span>}
            {item.label}
          </button>
        </div>
      ))}
    </div>,
    document.body,
  );
}
