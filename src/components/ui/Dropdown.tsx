import { useEffect, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, ReactNode } from "react";
import { ChevronDown } from "lucide-react";

export interface DropdownItem<K extends string = string> {
  key: K;
  label: string;
  hint?: string;
}

export interface DropdownProps<K extends string = string> {
  /** 触发按钮内容，如「排序：添加时间 ↓」 */
  label: ReactNode;
  items: readonly DropdownItem<K>[];
  value: string;
  onChange: (key: K) => void;
  /** tri：三态筛选按钮（默认）；box：盒式输入外观 */
  variant?: "tri" | "box";
  /** 可选的无障碍名称；不传则由触发按钮内容充当 */
  ariaLabel?: string;
  active?: boolean;
}

/** 与弹层 `w-44` 一致 */
const MENU_WIDTH = 176;
const MENU_GAP = 8;

/**
 * 下拉菜单原语。
 *
 * 触发按钮默认用 `.tri-btn`；`variant="box"` 时用 `.box-input` 外观。
 * 弹层沿用排序菜单的现有类，并带 `.pop-shadow`。弹层用 fixed 定位，
 * 不会被顶栏筛选组的 `overflow-x-auto` 裁掉；视口滚动/缩放时自动收起。
 * 键盘：打开时焦点落在当前项，↑/↓ 循环移动，Enter/空格（原生按钮行为）
 * 选中并关闭，Esc 关闭并把焦点还给触发按钮，点击外部关闭。
 */
export function Dropdown<K extends string>({
  label,
  items,
  value,
  onChange,
  variant = "tri",
  ariaLabel,
  active,
}: DropdownProps<K>) {
  const [position, setPosition] = useState<{ left: number; top: number } | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const open = position !== null;

  const close = (restoreFocus: boolean) => {
    setPosition(null);
    if (restoreFocus) triggerRef.current?.focus();
  };

  const openMenu = () => {
    const rect = triggerRef.current?.getBoundingClientRect();
    if (!rect) return;
    setPosition({
      left: Math.max(4, Math.min(rect.left, window.innerWidth - MENU_WIDTH - 4)),
      top: rect.bottom + MENU_GAP,
    });
  };

  useEffect(() => {
    if (!position) return;

    // 打开时落到当前选中项；没有匹配项则落到第一项
    const currentIndex = items.findIndex((item) => item.key === value);
    itemRefs.current[currentIndex >= 0 ? currentIndex : 0]?.focus();

    const onPointerDown = (event: PointerEvent) => {
      const node = event.target as Node;
      if (menuRef.current?.contains(node) || triggerRef.current?.contains(node)) return;
      setPosition(null);
    };
    const dismiss = () => setPosition(null);

    document.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("resize", dismiss);
    window.addEventListener("scroll", dismiss, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("resize", dismiss);
      window.removeEventListener("scroll", dismiss, true);
    };
    // 只在打开瞬间定位与聚焦；items/value 后续变化不应抢走焦点
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [position]);

  const moveFocus = (delta: number) => {
    const count = items.length;
    if (count === 0) return;
    const activeIndex = itemRefs.current.findIndex((node) => node === document.activeElement);
    const start = activeIndex >= 0 ? activeIndex : 0;
    const next = (((start + delta) % count) + count) % count;
    itemRefs.current[next]?.focus();
  };

  const select = (key: K) => {
    onChange(key);
    close(true);
  };

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      moveFocus(1);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      moveFocus(-1);
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close(true);
    }
  };

  const triggerClass =
    variant === "box"
      ? "box-input flex items-center justify-between gap-2 text-left"
      : "tri-btn inline-flex items-center gap-1";

  return (
    <div className="relative">
      <button
        ref={triggerRef}
        type="button"
        className={triggerClass}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={ariaLabel}
        data-active={active}
        onClick={() => {
          if (open) setPosition(null);
          else openMenu();
        }}
        onKeyDown={(event) => {
          if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
          event.preventDefault();
          if (!open) openMenu();
        }}
      >
        {variant === "box" ? <span className="truncate-1">{label}</span> : label}
        {variant === "box" && <ChevronDown size={14} className="shrink-0" />}
      </button>

      {position && (
        <div
          ref={menuRef}
          role="menu"
          className="pop-shadow fixed z-20 w-44 rounded-btn border border-line bg-surface p-1"
          style={{ left: position.left, top: position.top }}
          onKeyDown={onKeyDown}
        >
          {items.map((item, index) => (
            <button
              key={item.key}
              ref={(node) => {
                itemRefs.current[index] = node;
              }}
              type="button"
              role="menuitemradio"
              aria-checked={item.key === value}
              className="flex w-full items-center justify-between rounded-btn px-3 py-2 text-label text-text-2 hover:bg-surface-2"
              onClick={() => select(item.key)}
            >
              <span>{item.label}</span>
              {item.hint && <span className="text-micro text-text-3">{item.hint}</span>}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
