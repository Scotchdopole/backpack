const numbers = new Intl.NumberFormat("en-US");
const relative = new Intl.RelativeTimeFormat("en", { numeric: "auto" });

export function count(value: number): string {
  return numbers.format(value);
}

/** Binary units labelled the way Windows Explorer labels them (KB, MB, GB). */
export function bytes(value: number): string {
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let size = value;
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit += 1;
  }
  if (unit === 0) return `${size} ${size === 1 ? "byte" : "bytes"}`;
  const digits = size < 10 ? 1 : 0;
  return `${size.toFixed(digits)} ${units[unit]}`;
}

/** "just now", "2 minutes ago", "yesterday", … */
export function ago(timestamp: number, now: number = Date.now()): string {
  const seconds = Math.round((timestamp - now) / 1000);
  if (Math.abs(seconds) < 45) return "just now";
  // Each unit with how many of it make the next one.
  const steps: [Intl.RelativeTimeFormatUnit, number][] = [
    ["minute", 60],
    ["hour", 24],
    ["day", 7],
    ["week", Infinity],
  ];
  let value = seconds / 60;
  for (const [unit, perNext] of steps) {
    if (Math.abs(value) < perNext) return relative.format(Math.round(value), unit);
    value /= perNext;
  }
  throw new Error("unreachable: the last step is unbounded");
}
