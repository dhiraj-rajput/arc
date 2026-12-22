/** Parses human-friendly bandwidth caps like `0`, `500K`, `10M`, `2MB/s`, `1G` into bytes/sec. */
export function parseRateBytesPerSec(raw: string): number | undefined {
  const cleaned = raw
    .trim()
    .toUpperCase()
    .replace(/\/S(EC)?$/, "")
    .replace(/BPS$/, "");
  if (cleaned === "0" || cleaned === "UNLIMITED" || cleaned === "OFF") {
    return 0;
  }
  const match = /^(\d+(?:\.\d+)?)\s*(B|K|KB|KIB|M|MB|MIB|G|GB|GIB)?$/.exec(cleaned);
  if (!match) {
    return undefined;
  }
  const num = Number(match[1]);
  if (!Number.isFinite(num) || num < 0) {
    return undefined;
  }
  const unit = match[2] ?? "B";
  const mult =
    unit === "B"
      ? 1
      : unit === "K" || unit === "KB" || unit === "KIB"
        ? 1024
        : unit === "M" || unit === "MB" || unit === "MIB"
          ? 1024 * 1024
          : 1024 * 1024 * 1024;
  const bytes = Math.round(num * mult);
  return Number.isSafeInteger(bytes) && bytes >= 0 ? bytes : undefined;
}

/** Formats a byte-per-second cap cleanly for terminal display. */
export function formatRateBps(bps: number): string {
  if (bps <= 0) {
    return "0 (unlimited)";
  }
  if (bps >= 1024 * 1024) {
    return `${(bps / (1024 * 1024)).toFixed(1)} MiB/s (${bps} B/s)`;
  }
  if (bps >= 1024) {
    return `${(bps / 1024).toFixed(1)} KiB/s (${bps} B/s)`;
  }
  return `${bps} B/s`;
}
