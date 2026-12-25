const HOUR = 3_600_000;

export interface TimeChoice { label: string; at: number }

function at(base: Date, days: number, hour: number): number {
  return new Date(base.getFullYear(), base.getMonth(), base.getDate() + days, hour).getTime() / 1000;
}
/** Days until the next given weekday (0 Sunday), never today. */
const until = (base: Date, weekday: number) => (weekday - base.getDay() + 7) % 7 || 7;

export function snoozeChoices(now = new Date()): TimeChoice[] {
  const choices: TimeChoice[] = [];
  const hour = now.getHours();
  if (hour < 15) choices.push({ label: "Later today", at: at(now, 0, 18) });
  else if (hour < 20) choices.push({ label: "Later today", at: Math.ceil((now.getTime() + 2 * HOUR) / HOUR) * 3600 });
  choices.push({ label: "Tomorrow morning", at: at(now, 1, 8) });
  const day = now.getDay();
  // On Friday and at the weekend "this weekend" is tomorrow or already here.
  if (day >= 1 && day <= 4) choices.push({ label: "This weekend", at: at(now, until(now, 6), 9) });
  choices.push({ label: "Next week", at: at(now, until(now, 1), 8) });
  // On Sunday, next week starts tomorrow morning.
  return choices.filter((c, i) => choices.findIndex((d) => d.at === c.at) === i);
}

export function sendLaterChoices(now = new Date()): TimeChoice[] {
  const choices: TimeChoice[] = [];
  if (now.getHours() < 17) choices.push({ label: "This evening", at: at(now, 0, 18) });
  choices.push({ label: "Tomorrow morning", at: at(now, 1, 8) }, { label: "Monday morning", at: at(now, until(now, 1), 8) });
  return choices.filter((c, i) => choices.findIndex((d) => d.at === c.at) === i);
}

/** Value for <input type="datetime-local">, in local time. */
export function toLocalInput(ts: number): string {
  const date = new Date(ts * 1000);
  return new Date(date.getTime() - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}
