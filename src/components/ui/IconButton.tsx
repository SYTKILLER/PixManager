import type { ButtonHTMLAttributes, CSSProperties } from "react";

export interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  /** 必填：同时写入 aria-label 与 title */
  label: string;
  active?: boolean;
  /** 文字色改为危险色 */
  danger?: boolean;
}

export function IconButton({
  label,
  active,
  danger,
  className,
  style,
  type = "button",
  children,
  ...rest
}: IconButtonProps) {
  const classes = ["icon-btn", className].filter(Boolean).join(" ");
  const mergedStyle: CSSProperties | undefined = danger
    ? { color: "var(--color-danger)", ...style }
    : style;

  return (
    <button
      {...rest}
      type={type}
      className={classes}
      aria-label={label}
      title={label}
      aria-pressed={active}
      data-active={active}
      style={mergedStyle}
    >
      {children}
    </button>
  );
}