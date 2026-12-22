import type { ReactNode } from "react";
import type { LucideIcon } from "lucide-react";

interface EmptyStateProps {
  title: string;
  hint?: string;
  icon?: LucideIcon;
  children?: ReactNode;
}

/** 空态：垂直居中，最大宽 400px（`05-设计系统.md` §7.9）。 */
export function EmptyState({ title, hint, icon: Icon, children }: EmptyStateProps) {
  return (
    <div className="empty-state">
      {Icon && <Icon size={24} className="text-text-2" aria-hidden="true" />}
      <h2 className="max-w-[400px] text-center text-subheading text-text">{title}</h2>
      {hint && <p className="max-w-[400px] text-center text-body text-text-2">{hint}</p>}
      {children}
    </div>
  );
}