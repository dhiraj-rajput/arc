const UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

/** `1536` becomes `1.5 KB`. */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  const unit = Math.min(UNITS.length - 1, Math.floor(Math.log2(bytes) / 10));
  const value = bytes / 1024 ** unit;
  return unit === 0 ? `${Math.round(value)} B` : `${value.toFixed(1)} ${UNITS[unit]}`;
}

/** `75` becomes `1m15s`. */
export function formatEta(seconds: number): string {
  const total = Math.max(0, Math.floor(seconds));
  if (total < 60) {
    return `${total}s`;
  }
  if (total < 3600) {
    return `${Math.floor(total / 60)}m${total % 60}s`;
  }
  return `${Math.floor(total / 3600)}h${Math.floor((total % 3600) / 60)}m`;
}

/** A fixed-width bar such as `████░░░░░░` for a fraction between 0 and 1. */
export function progressBar(fraction: number, width: number): string {
  const safe = Number.isFinite(fraction) ? Math.min(1, Math.max(0, fraction)) : 0;
  const filled = Math.round(safe * width);
  return "█".repeat(filled) + "░".repeat(Math.max(0, width - filled));
}

/** Whole percent of `done` in `total`, clamped to 0 to 100. */
export function percent(done: number, total: number): number {
  if (!Number.isFinite(done) || !Number.isFinite(total) || total <= 0) {
    return 0;
  }
  return Math.min(100, Math.max(0, Math.floor((done / total) * 100)));
}

/** `3 days ago` style age of a Unix timestamp in seconds. */
export function timeAgo(unixSeconds: number, nowSeconds: number): string {
  const delta = Math.max(0, nowSeconds - unixSeconds);
  if (delta < 60) {
    return "just now";
  }
  if (delta < 3600) {
    return `${Math.floor(delta / 60)} min ago`;
  }
  if (delta < 86_400) {
    return `${Math.floor(delta / 3600)} h ago`;
  }
  return `${Math.floor(delta / 86_400)} d ago`;
}
