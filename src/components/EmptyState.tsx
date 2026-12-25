import type { ReactNode } from "react";

interface EmptyStateProps {
  /** A lucide icon at size 24, strokeWidth 1.5. */
  icon?: ReactNode;
  title: string;
  text?: string;
  /** Usually one Button. Use it for "Try again" in error states. */
  action?: ReactNode;
  tone?: "empty" | "error";
}

export function EmptyState({ icon, title, text, action, tone = "empty" }: EmptyStateProps) {
  return (
    <div className="empty" role={tone === "error" ? "alert" : undefined}>
      {icon}
      <p className="empty-title">{title}</p>
      {text && <p className="empty-text">{text}</p>}
      {action && <div className="empty-action">{action}</div>}
    </div>
  );
}
