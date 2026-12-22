import type { ReactNode } from "react";

export interface ChipProps {
  title?: string;
  onClick: () => void;
  children: ReactNode;
  className?: string;
}

export function Chip({ title, onClick, children, className }: ChipProps) {
  const classes = ["viewer-chip", className].filter(Boolean).join(" ");

  return (
    <button type="button" className={classes} title={title} onClick={onClick}>
      {children}
    </button>
  );
}