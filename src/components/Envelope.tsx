import type { ReactNode } from "react";

/** The envelope of the logo, for places with nothing to show:
 *  letter - a letter looks out, nothing chosen yet
 *  empty - open, with nothing in it
 *  search - looking for something that is not there
 *  torn - something went wrong */
export type EnvelopeState = "letter" | "empty" | "search" | "torn";

const PAPER = "var(--text)";
const PAGE = "var(--bg)";
const FAINT = "var(--line-strong)";

const line = { strokeWidth: 3, strokeLinecap: "round" as const, strokeLinejoin: "round" as const };

/** The inside, what sticks out of it, and the front, on a 160 x 120 stage. */
function Body({ children }: { children?: ReactNode }) {
  return (
    <>
      <path d="M30 56q0-5 4-8l40-29q6-4 12 0l40 29q4 3 4 8v44q0 12-12 12H42q-12 0-12-12Z" fill={PAGE} stroke={FAINT} {...line} />
      {children}
      <path d="M30 58q0-7 6-3l38 26q6 4 12 0l38-26q6-4 6 3v42q0 12-12 12H42q-12 0-12-12Z" fill={PAGE} stroke={FAINT} {...line} />
    </>
  );
}

const STATES: Record<EnvelopeState, ReactNode> = {
  letter: (
    <Body>
      <rect x="42" y="10" width="76" height="90" rx="8" fill={PAPER} />
      <path d="M55 27h34M55 39h50" fill="none" stroke={PAGE} opacity=".35" {...line} />
    </Body>
  ),
  empty: <Body />,
  search: (
    <>
      <Body />
      <circle cx="116" cy="82" r="17" fill={PAGE} stroke={PAPER} strokeWidth="5" />
      <path d="M129 95l14 14" fill="none" stroke={PAPER} {...line} strokeWidth={6} />
    </>
  ),
  torn: (
    <Body>
      <path d="M42 18q0-8 8-8h60q8 0 8 8v20l-13 7-12-8-13 9-13-9-12 8-13-7Z" fill={PAPER} transform="rotate(-7 80 28) translate(0 -5)" />
      <path d="M42 56l13 7 12-8 13 9 13-9 12 8 13-7v44H42Z" fill={PAPER} />
    </Body>
  ),
};

/** Decorative: the text next to it says the same. */
export function Envelope({ state, width = 128 }: { state: EnvelopeState; width?: number }) {
  return (
    <svg width={width} height={(width * 3) / 4} viewBox="0 0 160 120" aria-hidden>
      {STATES[state]}
    </svg>
  );
}
