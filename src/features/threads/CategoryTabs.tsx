import { Inbox, type LucideIcon } from "lucide-react";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import { call } from "../../lib/api";
import { useApp } from "../../lib/app";
import { CATEGORY } from "../../lib/categories";
import type { Category, ThreadQuery, ThreadSummary } from "../../lib/types";

const TABS: [category: Category | null, label: string, icon: LucideIcon, hue: string][] = [
  [null, "All", Inbox, "ink"],
  ...Object.entries(CATEGORY).map(([id, c]) => [id as Category, c.label, c.icon, c.hue] as [Category, string, LucideIcon, string]),
];

/** Only a connected app sets categories, so most mailboxes have none and no
 *  tabs. The loaded rows usually tell; if not, ask the core for one of each. */
export function useHasCategories(query: ThreadQuery, rows: ThreadSummary[], ready: boolean, hasMore: boolean): boolean {
  const version = useApp((s) => s.mailVersion);
  const [known, setKnown] = useState<{ accountId: number | null; has: boolean }>({ accountId: null, has: false });
  const accountId = query.accountId ?? null;
  const inbox = query.folderId == null && (query.view ?? "inbox") === "inbox" && !query.search;
  const seen = rows.some((t) => t.category);
  const unfiltered = !query.category && !query.unreadOnly;

  useEffect(() => {
    if (!inbox || !ready) return;
    if (seen) return setKnown({ accountId, has: true });
    if (unfiltered && !hasMore) return setKnown({ accountId, has: false });
    let live = true;
    Promise.all(
      TABS.slice(1).map(([category]) => call("list_threads", { query: { view: "inbox", accountId, category, unreadOnly: false, limit: 1 } })),
    ).then((pages) => live && setKnown({ accountId, has: pages.some((p) => p.items.length > 0) }), console.error);
    return () => {
      live = false;
    };
  }, [inbox, ready, seen, unfiltered, hasMore, accountId, version]);

  return inbox && ((known.has && known.accountId === accountId) || !!query.category || seen);
}

export function CategoryTabs({ value }: { value: Category | null }) {
  const active = useRef<HTMLButtonElement>(null);
  // Braces: newer engines return a promise from scrollIntoView, which React would take for a clean-up.
  useEffect(() => {
    active.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [value]);
  const pick = (category: Category | null) => useApp.getState().show({ ...useApp.getState().query, category });
  return (
    <div
      className="tabs"
      role="tablist"
      aria-label="Categories"
      onKeyDown={(event) => {
        const step = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
        if (!step) return;
        event.preventDefault();
        const at = TABS.findIndex(([c]) => c === value);
        const next = (at + step + TABS.length) % TABS.length;
        pick(TABS[next][0]);
        (event.currentTarget.children[next] as HTMLElement).focus();
      }}
    >
      {TABS.map(([category, label, Icon, hue]) => (
        <button
          key={label}
          ref={category === value ? active : undefined}
          type="button"
          role="tab"
          className="tab"
          title={label}
          aria-label={label}
          style={{ "--tab": `var(--hue-${hue})`, "--tab-bg": `var(--hue-${hue}-bg)` } as CSSProperties}
          aria-selected={category === value}
          tabIndex={category === value ? 0 : -1}
          onClick={() => pick(category)}
        >
          <Icon size={15} aria-hidden />
          {category === value && <span>{label}</span>}
        </button>
      ))}
    </div>
  );
}
