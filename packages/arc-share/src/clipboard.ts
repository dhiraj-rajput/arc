import { execFileSync } from "node:child_process";

/** Maximum clipboard text payload read or written (`1 MiB`). */
export const MAX_CLIPBOARD_BYTES = 1024 * 1024;

function tryExec(cmd: string, args: string[], input?: string): string | undefined {
  try {
    return execFileSync(cmd, args, {
      encoding: "utf8",
      input,
      maxBuffer: MAX_CLIPBOARD_BYTES + 65_536,
      stdio: [input !== undefined ? "pipe" : "ignore", "pipe", "ignore"],
      timeout: 5_000,
    });
  } catch {
    return undefined;
  }
}

/** Reads plain text from the OS clipboard (macOS `pbpaste`, Windows PowerShell, Linux Wayland/X11). */
export function readOsClipboard(platform: NodeJS.Platform = process.platform): string {
  if (platform === "darwin") {
    const out = tryExec("pbpaste", []);
    if (out !== undefined) return out;
  } else if (platform === "win32") {
    const out = tryExec("powershell.exe", ["-NoProfile", "-Command", "Get-Clipboard -Raw"]);
    if (out !== undefined) return out;
  } else {
    for (const [cmd, args] of [
      ["wl-paste", ["--no-newline"]],
      ["xclip", ["-o", "-selection", "clipboard"]],
      ["xsel", ["--clipboard", "--output"]],
    ] as const) {
      const out = tryExec(cmd, [...args]);
      if (out !== undefined) return out;
    }
  }
  throw new Error(
    "Could not read the system clipboard. Install wl-clipboard/xclip/xsel on Linux, or pass a file path.",
  );
}

/** Writes plain text to the OS clipboard (macOS `pbcopy`, Windows PowerShell, Linux Wayland/X11). */
export function writeOsClipboard(text: string, platform: NodeJS.Platform = process.platform): void {
  if (Buffer.byteLength(text, "utf8") > MAX_CLIPBOARD_BYTES) {
    throw new Error(`Clipboard payload exceeds ${MAX_CLIPBOARD_BYTES} bytes.`);
  }
  if (platform === "darwin") {
    if (tryExec("pbcopy", [], text) !== undefined) return;
  } else if (platform === "win32") {
    if (
      tryExec(
        "powershell.exe",
        ["-NoProfile", "-Command", "$input | Out-String -NoNewline | Set-Clipboard"],
        text,
      ) !== undefined
    ) {
      return;
    }
  } else {
    for (const [cmd, args] of [
      ["wl-copy", []],
      ["xclip", ["-i", "-selection", "clipboard"]],
      ["xsel", ["--clipboard", "--input"]],
    ] as const) {
      if (tryExec(cmd, [...args], text) !== undefined) return;
    }
  }
  throw new Error(
    "Could not write to the system clipboard. Install wl-clipboard/xclip/xsel on Linux.",
  );
}
