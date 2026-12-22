import { useLayoutEffect, useRef, type RefObject } from "react";

const FOCUSABLE = [
  'button', 'a[href]', 'input', 'select', 'textarea',
  '[contenteditable]:not([contenteditable="false"])', '[tabindex]',
].join(', ');

interface Layer {
  panel: HTMLElement;
  level: number;
}

const layers: Layer[] = [];

function topLayer() {
  for (let index = layers.length - 1; index >= 0; index -= 1) {
    if (layers[index].panel.getClientRects().length > 0) return layers[index];
  }
  return undefined;
}

export function hasKeyboardLayer() {
  return topLayer() !== undefined;
}

function focusableElements(panel: HTMLElement) {
  return Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
    (element) => element.tabIndex >= 0 && !element.matches(":disabled") &&
      !element.closest("[inert]") && element.getClientRects().length > 0 &&
      getComputedStyle(element).visibility === "visible",
  );
}

export function isEditingText(target: EventTarget | null) {
  return target instanceof Element && Boolean(target.closest(
    'input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role="textbox"], [role="combobox"]',
  ));
}

interface Options {
  open?: boolean;
  level?: number;
  initialFocus?: RefObject<HTMLElement | null>;
  onEscape: (event: KeyboardEvent) => void;
  onKeyDown?: (event: KeyboardEvent) => void;
}

export function useKeyboardLayer<T extends HTMLElement>(
  ref: RefObject<T | null>,
  { open = true, level = 0, initialFocus, onEscape, onKeyDown }: Options,
) {
  const handlers = useRef({ onEscape, onKeyDown });
  useLayoutEffect(() => {
    handlers.current = { onEscape, onKeyDown };
  }, [onEscape, onKeyDown]);

  useLayoutEffect(() => {
    const panel = ref.current;
    if (!open || !panel) return;

    const previous = document.activeElement;
    const layer = { panel, level };
    const insertAt = layers.findIndex((entry) => entry.level > level || panel.contains(entry.panel));
    layers.splice(insertAt < 0 ? layers.length : insertAt, 0, layer);
    queueMicrotask(() => {
      if (topLayer() === layer && !panel.contains(document.activeElement)) {
        (initialFocus?.current ?? focusableElements(panel)[0] ?? panel).focus({ preventScroll: true });
      }
    });

    const handleKey = (event: KeyboardEvent) => {
      if (topLayer() !== layer || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      if (event.key === "Escape") {
        if (document.querySelector(":popover-open")) return;
        event.preventDefault();
        handlers.current.onEscape(event);
        return;
      }
      if (event.key === "Tab") {
        const items = focusableElements(panel);
        const current = document.activeElement;
        const first = items[0];
        const last = items[items.length - 1];
        if (!items.some((item) => item === current) || current === (event.shiftKey ? first : last)) {
          event.preventDefault();
          ((event.shiftKey ? last : first) ?? panel).focus();
        }
        return;
      }
      handlers.current.onKeyDown?.(event);
    };

    document.addEventListener("keydown", handleKey);
    return () => {
      document.removeEventListener("keydown", handleKey);
      const wasTop = topLayer() === layer;
      layers.splice(layers.indexOf(layer), 1);
      if (wasTop && previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length > 0) {
        previous.focus();
      }
    };
  }, [ref, open, level, initialFocus]);
}
