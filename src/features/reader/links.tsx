import { createContext, useContext, useState, type CSSProperties, type KeyboardEvent, type MouseEvent, type ReactNode } from "react";
import { Menu } from "../../components";
import { useApp } from "../../lib/app";
import { safeUrl } from "../../lib/links";

interface LinkApi {
  /** The destination shown at the bottom of the reader. */
  point(url: string | null): void;
  menu(at: { x: number; y: number; url: string; text: string }): void;
}
const Links = createContext<LinkApi>({ point: () => undefined, menu: () => undefined });

/** What every link in a message does, however it is drawn. None has an href,
 *  so nothing but openLink can follow it. */
function useLink(url: string, text: string) {
  const { point, menu } = useContext(Links);
  const open = () => useApp.getState().openLink(url, text);
  return {
    role: "link",
    onClick: (event: MouseEvent) => {
      event.preventDefault();
      open();
    },
    onAuxClick: (event: MouseEvent) => {
      if (event.button !== 1) return;
      event.preventDefault();
      open();
    },
    onContextMenu: (event: MouseEvent) => {
      event.preventDefault();
      menu({ x: event.clientX, y: event.clientY, url, text });
    },
    onKeyDown: (event: KeyboardEvent) => {
      if (event.key !== "Enter") return;
      event.preventDefault();
      event.stopPropagation();
      open();
    },
    onPointerEnter: () => point(url),
    onPointerLeave: () => point(null),
    onFocus: () => point(url),
    onBlur: () => point(null),
  };
}

export function TextLink({ url, text }: { url: string; text: string }) {
  return <a className="r-link" tabIndex={0} {...useLink(url, text)}>{text}</a>;
}

/** The transparent area above a link inside a message frame. */
export function LinkArea({ url, text, label, first, style }: { url: string; text: string; label: string; first: boolean; style: CSSProperties }) {
  return <a className="r-link-area" tabIndex={first ? 0 : -1} aria-label={first ? label : undefined} aria-hidden={first ? undefined : true} style={style} {...useLink(url, text)} />;
}

/** Shows where a link really goes, and its context menu. */
export function LinkLayer({ children }: { children: ReactNode }) {
  const [url, setUrl] = useState<string | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; url: string; text: string } | null>(null);
  const [api] = useState<LinkApi>(() => ({ point: setUrl, menu: setMenu }));
  const target = url && safeUrl(url);
  return (
    <Links value={api}>
      {children}
      {target && (
        <div className="r-destination" aria-hidden data-testid="link-destination">
          <Destination url={target} />
        </div>
      )}
      <Menu
        anchor={menu}
        label="Link"
        onClose={() => setMenu(null)}
        items={menu ? [
          { label: "Open link", run: () => useApp.getState().openLink(menu.url, menu.text) },
          { label: menu.url.startsWith("mailto:") ? "Copy address" : "Copy link", run: () => void copyText(menu.url.replace(/^mailto:([^?]*).*$/, "$1"), "Copied") },
        ] : []}
      />
    </Links>
  );
}

function Destination({ url }: { url: URL }) {
  if (url.protocol === "mailto:") return <>{url.href}</>;
  const at = url.href.indexOf(url.host, url.protocol.length);
  return <>{url.href.slice(0, at)}<strong>{url.host}</strong>{url.href.slice(at + url.host.length)}</>;
}

export async function copyText(text: string, done: string) {
  const { toast, fail } = useApp.getState();
  try {
    await navigator.clipboard.writeText(text);
    toast({ text: done });
  } catch {
    fail("Could not copy to the clipboard.");
  }
}
