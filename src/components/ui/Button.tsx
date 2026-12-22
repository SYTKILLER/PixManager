import type { ButtonHTMLAttributes, ReactNode } from "react";

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  /** 默认 outline → `.btn`；primary/danger/danger-solid 对应既有按钮类 */
  variant?: "outline" | "primary" | "danger" | "danger-solid";
  /** 有值时渲染在文字前，间距由 `.btn` 的 gap 提供 */
  icon?: ReactNode;
}

const VARIANT_CLASS: Record<NonNullable<ButtonProps["variant"]>, string> = {
  outline: "",
  primary: "btn-primary",
  danger: "btn-danger",
  "danger-solid": "btn-danger-solid",
};

export function Button({
  variant = "outline",
  icon,
  className,
  children,
  type = "button",
  ...rest
}: ButtonProps) {
  const classes = ["btn", VARIANT_CLASS[variant], className].filter(Boolean).join(" ");

  return (
    <button {...rest} type={type} className={classes}>
      {icon}
      {children}
    </button>
  );
}