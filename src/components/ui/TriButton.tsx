import type { ButtonHTMLAttributes } from "react";

export interface TriButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  /** 写入 data-active，沿用 `.tri-btn[data-active="true"]` 样式 */
  active: boolean;
}

export function TriButton({
  active,
  className,
  type = "button",
  children,
  ...rest
}: TriButtonProps) {
  const classes = ["tri-btn", className].filter(Boolean).join(" ");

  return (
    <button {...rest} type={type} className={classes} data-active={active}>
      {children}
    </button>
  );
}