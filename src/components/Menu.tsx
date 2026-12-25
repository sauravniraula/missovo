import { Check } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, type KeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useLayer } from "../lib/layers";

export type MenuItem =
  | {
      label: string;
      icon?: ReactNode;
      /** Right-aligned detail: a time, a shortcut. */
      hint?: string;
      checked?: boolean;
      danger?: boolean;
      disabled?: boolean;
      /** Keep the menu open after choosing this. */
      stay?: boolean;
      run: () => void;
    }
  | { heading: string }
  | "separator";

interface MenuProps {
  /** Open while this is set. An element, or a point for context menus. */
  anchor: Element | { x: number; y: number } | null;
  onClose: () => void;
  label: string;
  items: MenuItem[];
  align?: "start" | "end";
  /** Extra content under the items, such as a date field. */
  children?: ReactNode;
}

export function Menu(props: MenuProps) {
  return props.anchor ? <OpenMenu {...props} anchor={props.anchor} /> : null;
}

function OpenMenu({ anchor, onClose, label, items, align = "start", children }: MenuProps & { anchor: NonNullable<MenuProps["anchor"]> }) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  useLayer(true, onClose);

  useLayoutEffect(() => {
    const el = ref.current!;
    const place = () => {
      const { width, height } = el.getBoundingClientRect();
      const box = anchor instanceof Element ? anchor.getBoundingClientRect() : new DOMRect(anchor.x, anchor.y, 0, 0);
      const left = align === "end" ? box.right - width : box.left;
      const fitsBelow = box.bottom + 4 + height <= window.innerHeight - 8;
      const top = fitsBelow ? box.bottom + 4 : box.top - 4 - height;
      el.style.left = `${Math.max(8, Math.min(left, window.innerWidth - width - 8))}px`;
      el.style.top = `${Math.max(8, Math.min(top, window.innerHeight - height - 8))}px`;
    };
    place();
    const observer = new ResizeObserver(place);
    observer.observe(el);
    return () => observer.disconnect();
  }, [anchor, align]);

  useEffect(() => {
    const before = document.activeElement;
    const el = ref.current!;
    (el.querySelector<HTMLElement>(".menu-item:not(:disabled)") ?? el).focus();
    const outside = (event: PointerEvent) => {
      const target = event.target as Node;
      // Clicks on the anchor are left to its own handler, which toggles.
      if (el.contains(target) || (anchor instanceof Element && anchor.contains(target))) return;
      close.current();
    };
    const blur = () => close.current();
    document.addEventListener("pointerdown", outside, true);
    window.addEventListener("blur", blur);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("blur", blur);
      if (el.contains(document.activeElement) || document.activeElement === document.body) {
        if (before instanceof HTMLElement && before.isConnected) before.focus();
      }
    };
  }, [anchor]);

  const onKeyDown = (event: KeyboardEvent) => {
    event.stopPropagation();
    if ((event.target as HTMLElement).matches("input, select, textarea")) return;
    const all = [...ref.current!.querySelectorAll<HTMLElement>(".menu-item:not(:disabled)")];
    const at = all.indexOf(document.activeElement as HTMLElement);
    let next: HTMLElement | undefined;
    if (event.key === "ArrowDown") next = all[(at + 1) % all.length];
    else if (event.key === "ArrowUp") next = all[(at - 1 + all.length) % all.length];
    else if (event.key === "Home") next = all[0];
    else if (event.key === "End") next = all[all.length - 1];
    else if (event.key === "Tab" && !children) close.current();
    else if (event.key.length === 1 && event.key !== " " && !event.metaKey && !event.ctrlKey) {
      const letter = event.key.toLowerCase();
      next = [...all.slice(at + 1), ...all].find((el) => el.textContent?.toLowerCase().startsWith(letter));
    } else return;
    event.preventDefault();
    next?.focus();
  };

  return createPortal(
    <div ref={ref} className="menu" role="menu" aria-label={label} tabIndex={-1} onKeyDown={onKeyDown}>
      {items.map((item, i) => {
        if (item === "separator") return <div key={i} className="menu-sep" role="separator" />;
        if ("heading" in item) return <div key={i} className="menu-heading">{item.heading}</div>;
        const checkable = item.checked !== undefined;
        return (
          <button
            key={i}
            type="button"
            className="menu-item"
            role={checkable ? "menuitemcheckbox" : "menuitem"}
            aria-checked={checkable ? item.checked : undefined}
            tabIndex={-1}
            data-danger={item.danger || undefined}
            disabled={item.disabled}
            onPointerMove={(event) => event.currentTarget.focus()}
            onClick={(event) => {
              event.stopPropagation();
              if (!item.stay) onClose();
              item.run();
            }}
          >
            {item.icon}
            <span className="menu-label truncate">{item.label}</span>
            {item.hint && <span className="menu-hint">{item.hint}</span>}
            {item.checked && <Check size={14} aria-hidden />}
          </button>
        );
      })}
      {children}
    </div>,
    document.body,
  );
}
