import { initials } from "../lib/format";
import type { Address } from "../lib/types";

const HUES = ["blue", "amber", "purple", "red", "green", "orange", "pink", "gray"];

/** Round initials in a colour that stays the same for one address. Decorative. */
export function Avatar({ address, size = 28 }: { address: Address; size?: number }) {
  let hash = 0;
  for (const c of address.email.toLowerCase()) hash = (hash * 31 + c.charCodeAt(0)) >>> 0;
  const hue = HUES[hash % HUES.length];
  return (
    <span
      className="avatar"
      aria-hidden
      style={{
        width: size,
        height: size,
        fontSize: Math.round(size * 0.37),
        background: `var(--hue-${hue}-bg)`,
        color: `var(--hue-${hue})`,
      }}
    >
      {initials(address)}
    </span>
  );
}
