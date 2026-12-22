import { createContext, useContext, useLayoutEffect, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

const NotificationContainer = createContext<HTMLDivElement | null>(null);

export function NotificationStack({ children }: { children: ReactNode }) {
  const [container, setContainer] = useState<HTMLDivElement | null>(null);

  return (
    <NotificationContainer.Provider value={container}>
      <div
        ref={setContainer}
        className="fixed bottom-4 right-4 z-[70] flex max-h-[calc(100dvh-2rem)] w-[320px] max-w-[calc(100vw-2rem)] flex-col gap-2 overflow-y-auto empty:hidden"
        aria-label="通知"
        role="region"
      />
      {children}
    </NotificationContainer.Provider>
  );
}

export function NotificationCard({ children, className = "", role }: {
  children: ReactNode;
  className?: string;
  role?: "status";
}) {
  const container = useContext(NotificationContainer);

  useLayoutEffect(() => {
    if (container) container.scrollTop = container.scrollHeight;
  }, [container]);

  return container
    ? createPortal(<div className={`shrink-0 ${className}`} role={role}>{children}</div>, container)
    : null;
}
