import { useId, useRef, type MouseEventHandler, type ReactNode } from "react";
import { Ellipsis } from "lucide-react";

interface ActionItem {
  label: string;
  icon?: ReactNode;
  disabled?: boolean;
  danger?: boolean;
  title?: string;
  onSelect: MouseEventHandler<HTMLButtonElement>;
}

export function ActionMenu({ label, items, showLabel = false, side = "bottom", footer }: {
  label: string;
  items: readonly ActionItem[];
  showLabel?: boolean;
  side?: "right" | "bottom";
  footer?: ReactNode;
}) {
  const id = useId();
  const panel = useRef<HTMLDivElement>(null);

  return (
    <>
      <button
        type="button"
        className={showLabel ? "nav-item" : "icon-btn"}
        aria-label={label}
        title={label}
        popoverTarget={id}
      >
        <Ellipsis size={16} aria-hidden="true" />
        {showLabel && <span>{label}</span>}
      </button>
      <div ref={panel} id={id} popover="auto" className="app-popover action-menu" data-side={side} role="group" aria-label={label}>
        {items.map((item) => (
          <button
            key={item.label}
            type="button"
            className="ctx-item"
            title={item.title}
            disabled={item.disabled}
            data-danger={item.danger}
            onClick={(event) => {
              panel.current?.hidePopover();
              item.onSelect(event);
            }}
          >
            {item.icon}
            {item.label}
          </button>
        ))}
        {footer && <div className="action-menu-footer">{footer}</div>}
      </div>
    </>
  );
}
