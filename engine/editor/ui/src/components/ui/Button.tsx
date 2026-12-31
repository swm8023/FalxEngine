import React from "react";

export type ButtonVariant = "default" | "primary" | "ghost" | "danger" | "ok-tint";
export type ButtonSize = "md" | "sm" | "micro";

export interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  iconOnly?: boolean;
  active?: boolean;
  readOnlyState?: boolean;
}

export const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(
  (
    {
      variant = "default",
      size = "md",
      iconOnly = false,
      active = false,
      readOnlyState = false,
      type = "button",
      className = "",
      ...rest
    },
    ref
  ) => {
    const classes = [
      "btn",
      variant !== "default" ? variant : "",
      size === "sm" ? "sm" : size === "micro" ? "micro" : "",
      iconOnly ? "icon-only" : "",
      active ? "active" : "",
      readOnlyState ? "is-readonly" : "",
      className,
    ]
      .filter(Boolean)
      .join(" ");

    return <button ref={ref} type={type} className={classes} {...rest} />;
  }
);

Button.displayName = "Button";
