import { Bell, Flag, Megaphone, Newspaper, UserRound, type LucideIcon } from "lucide-react";
import type { Category } from "./types";

/** `hue` names the --hue-* tokens. */
export const CATEGORY: Record<Category, { label: string; icon: LucideIcon; hue: string }> = {
  important: { label: "Important", icon: Flag, hue: "amber" },
  personal: { label: "Personal", icon: UserRound, hue: "blue" },
  updates: { label: "Updates", icon: Bell, hue: "green" },
  newsletters: { label: "Newsletters", icon: Newspaper, hue: "purple" },
  promotions: { label: "Promotions", icon: Megaphone, hue: "pink" },
};
