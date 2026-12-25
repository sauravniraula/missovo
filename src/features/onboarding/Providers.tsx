import { AtSign, Cloud } from "lucide-react";
import type { ReactNode } from "react";
import { domainOf } from "./server";
import { Mark, type Hue } from "./Mark";

interface Provider { id: string; name: string; hue: Hue; mark: ReactNode; domains: string[] }

// Drawn here on purpose: a letter each, not the companies' logos.
const PROVIDERS: Provider[] = [
  { id: "gmail", name: "Gmail", hue: "red", mark: "G", domains: ["gmail.com", "googlemail.com"] },
  { id: "outlook", name: "Outlook", hue: "blue", mark: "O", domains: ["outlook.com", "hotmail.com", "live.com", "msn.com"] },
  { id: "icloud", name: "iCloud", hue: "blue", mark: <Cloud />, domains: ["icloud.com", "me.com", "mac.com"] },
  { id: "yahoo", name: "Yahoo", hue: "purple", mark: "Y", domains: ["yahoo.com", "ymail.com"] },
  { id: "fastmail", name: "Fastmail", hue: "amber", mark: "F", domains: ["fastmail.com", "fastmail.fm"] },
];
const OTHER: Provider = { id: "other", name: "Other", hue: "gray", mark: <AtSign />, domains: [] };

export function ProviderMark({ id, size }: { id: string; size: number }) {
  const { hue, mark } = PROVIDERS.find((p) => p.id === id) ?? OTHER;
  return <Mark hue={hue} size={size}>{mark}</Mark>;
}

const providerOf = (email: string) => {
  const domain = email.includes("@") ? domainOf(email.trim()) : "";
  return domain.includes(".") ? (PROVIDERS.find((p) => p.domains.includes(domain)) ?? OTHER).id : null;
};

/** Fills in the part after the @. The tile for the typed address lights up by itself. */
export function ProviderTiles({ email, disabled, onPick }: { email: string; disabled: boolean; onPick: (domain: string) => void }) {
  const current = providerOf(email);
  return (
    <div className="onboarding-tiles" role="group" aria-label="Mail provider">
      {[...PROVIDERS, OTHER].map(({ id, name, domains }) => (
        <button key={id} type="button" aria-pressed={id === current} disabled={disabled} onClick={() => id !== current && onPick(domains[0] ?? "")}>
          <ProviderMark id={id} size={32} />
          {name}
        </button>
      ))}
    </div>
  );
}
