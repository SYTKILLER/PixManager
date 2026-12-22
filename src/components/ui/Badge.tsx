import type { ReactNode } from "react";

export type BadgeTone = "r18" | "ai" | "gif" | "deleted" | "local" | "page";

export interface BadgeProps {
  tone: BadgeTone;
  children: ReactNode;
  className?: string;
}

export function Badge({ tone, children, className }: BadgeProps) {
  const classes = ["badge", `badge-${tone}`, className].filter(Boolean).join(" ");

  return <span className={classes}>{children}</span>;
}