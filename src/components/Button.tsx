import type { ButtonHTMLAttributes, ReactNode, Ref } from "react";
import { Spinner } from "./Spinner";
import { Tooltip } from "./Tooltip";

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "default" | "primary" | "quiet" | "danger";
  size?: "s" | "m";
  icon?: ReactNode;
  /** Shows a spinner and blocks clicks. */
  busy?: boolean;
  ref?: Ref<HTMLButtonElement>;
}

export function Button({ variant = "default", size = "m", icon, busy, className = "", children, disabled, ...rest }: ButtonProps) {
  return (
    <button
      type="button"
      className={`btn btn-${variant} ${size === "s" ? "btn-s" : ""} ${className}`}
      disabled={disabled || busy}
      aria-busy={busy || undefined}
      {...rest}
    >
      {busy ? <Spinner size={13} /> : icon}
      {children}
    </button>
  );
}

interface IconButtonProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "aria-label" | "title"> {
  /** Accessible name and tooltip. */
  label: string;
  /** Shortcut shown in the tooltip. */
  kbd?: string;
  size?: "s" | "m";
  /** For toggles. */
  pressed?: boolean;
  ref?: Ref<HTMLButtonElement>;
}

export function IconButton({ label, kbd, size = "m", pressed, className = "", children, ...rest }: IconButtonProps) {
  return (
    <Tooltip label={label} kbd={kbd}>
      <button
        type="button"
        className={`icon-btn ${size === "s" ? "icon-btn-s" : ""} ${className}`}
        aria-label={label}
        aria-pressed={pressed}
        {...rest}
      >
        {children}
      </button>
    </Tooltip>
  );
}
