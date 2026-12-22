import { useRef, type ReactNode } from "react";

import { Button } from "../ui";
import { useKeyboardLayer } from "./useKeyboardLayer";

interface DialogProps {
  open: boolean;
  title: string;
  children?: ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  /** 可选的第三个按钮，例如「不保存」 */
  secondaryLabel?: string;
  onSecondary?: () => void;
  danger?: boolean;
  busy?: boolean;
  confirmDisabled?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}

export function Dialog({
  open,
  title,
  children,
  confirmLabel = "确认",
  cancelLabel = "取消",
  secondaryLabel,
  onSecondary,
  danger = false,
  busy = false,
  confirmDisabled = false,
  onConfirm,
  onCancel,
}: DialogProps) {
  const panelRef = useRef<HTMLDivElement>(null);
  const dismiss = () => {
    if (!busy) onCancel();
  };
  useKeyboardLayer(panelRef, { open, level: 2, onEscape: dismiss });

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-[70] flex items-center justify-center"
      style={{ background: "var(--color-overlay)" }}
      onClick={dismiss}
    >
      <div
        ref={panelRef}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
        className="pop-shadow w-[440px] max-w-[92vw] rounded-card border border-line bg-surface p-6"
        onClick={(event) => event.stopPropagation()}
      >
        <p className="text-subheading text-text">{title}</p>
        {children && <div className="mt-3 text-body text-text-2">{children}</div>}

        <div className="mt-6 flex justify-end gap-2">
          <Button onClick={dismiss} disabled={busy}>
            {cancelLabel}
          </Button>
          {secondaryLabel && onSecondary && (
            <Button onClick={onSecondary} disabled={busy}>
              {secondaryLabel}
            </Button>
          )}
          <Button
            variant={danger ? "danger-solid" : "primary"}
            onClick={onConfirm}
            disabled={busy || confirmDisabled}
          >
            {confirmLabel}
          </Button>
        </div>
      </div>
    </div>
  );
}
