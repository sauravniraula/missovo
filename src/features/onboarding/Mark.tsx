import type { CSSProperties, ReactNode } from "react";
import "./onboarding.css";

export type Hue = "ink" | "blue" | "green" | "amber" | "orange" | "red" | "purple" | "pink" | "gray";

/** A letter or an icon on a tinted square. Decorative: the name always stands next to it. */
export function Mark({ hue, size = 28, children }: { hue: Hue; size?: number; children: ReactNode }) {
  const style = { "--mark": `var(--hue-${hue})`, "--mark-bg": `var(--hue-${hue}-bg)`, "--mark-size": `${size}px` } as CSSProperties;
  return <span className="mark" style={style} aria-hidden>{children}</span>;
}
