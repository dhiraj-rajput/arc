import fs from "node:fs/promises";
import path from "node:path";

export interface BrowserEntry {
  name: string;
  /** Absolute path. */
  path: string;
  isDirectory: boolean;
}

/** Folders first, then files, each in name order. Hidden names are left out unless asked for. */
export async function listDirectory(dir: string, showHidden: boolean): Promise<BrowserEntry[]> {
  const found = await fs.readdir(dir, { withFileTypes: true });
  return found
    .filter((entry) => showHidden || !entry.name.startsWith("."))
    .map((entry) => ({
      name: entry.name,
      path: path.join(dir, entry.name),
      isDirectory: entry.isDirectory(),
    }))
    .sort((a, b) =>
      a.isDirectory === b.isDirectory ? a.name.localeCompare(b.name) : a.isDirectory ? -1 : 1,
    );
}
