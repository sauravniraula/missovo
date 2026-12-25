import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

/** Wraps one element. Visual only: the element still needs its own accessible name. */
export function Tooltip({ label, kbd, children }: { label: string; kbd?: string; children: ReactNode }) {
  const [target, setTarget] = useState<DOMRect | null>(null);
  const timer = useRef(0);
  const tip = useRef<HTMLDivElement>(null);

  const hide = () => {
    window.clearTimeout(timer.current);
    setTarget(null);
  };
  useEffect(() => () => window.clearTimeout(timer.current), []);

  useLayoutEffect(() => {
    const el = tip.current;
    if (!el || !target) return;
    const { width, height } = el.getBoundingClientRect();
    const below = target.bottom + 6 + height < window.innerHeight;
    el.style.top = `${below ? target.bottom + 6 : target.top - height - 6}px`;
    el.style.left = `${Math.max(6, Math.min(target.left + target.width / 2 - width / 2, window.innerWidth - width - 6))}px`;
  }, [target]);

  return (
    <span
      className="tip-target"
      onPointerEnter={(event) => {
        const el = event.currentTarget.firstElementChild;
        if (event.pointerType === "touch" || !el) return;
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => el.isConnected && setTarget(el.getBoundingClientRect()), 500);
      }}
      onPointerLeave={hide}
      onPointerDown={hide}
    >
      {children}
      {target &&
        createPortal(
          <div ref={tip} className="tip" aria-hidden>
            {label}
            {kbd && <kbd>{kbd}</kbd>}
          </div>,
          document.body,
        )}
    </span>
  );
}
