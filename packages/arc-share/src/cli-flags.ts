import type { ParsedValues } from "./args.js";
import type { NetworkFlags } from "./commands/context.js";

/** Treats `CI=0` and `CI=false` as non-CI so local overrides do not disable the TUI. */
export function isCiEnv(env: NodeJS.ProcessEnv): boolean {
  const ci = env.CI?.trim().toLowerCase();
  return ci !== undefined && ci !== "" && ci !== "0" && ci !== "false";
}

export type DaemonFlagsResult =
  | { ok: true; network: NetworkFlags; daemonArgs: string[] }
  | { ok: false; message: string };

export function parseDaemonFlags(values: ParsedValues): DaemonFlagsResult {
  const lanOnly = Boolean(values["lan-only"]);
  const forceRelay = Boolean(values["force-relay"]);
  const relayUrl = typeof values["relay-url"] === "string" ? values["relay-url"].trim() : undefined;

  if (lanOnly && forceRelay) {
    return { ok: false, message: "--lan-only and --force-relay cannot be combined." };
  }
  if (
    relayUrl !== undefined &&
    !relayUrl.startsWith("https://") &&
    !relayUrl.startsWith("http://")
  ) {
    return { ok: false, message: "--relay-url must start with https:// or http://." };
  }

  const port = typeof values.port === "string" ? values.port.trim() : undefined;
  if (port !== undefined && !(/^[1-9][0-9]{0,4}$/.test(port) && Number(port) <= 65535)) {
    return { ok: false, message: "--port must be a UDP port between 1 and 65535." };
  }

  const daemonArgs: string[] = [];
  if (port) {
    daemonArgs.push("--port", port);
  }
  if (lanOnly) {
    daemonArgs.push("--lan-only");
  }
  if (forceRelay) {
    daemonArgs.push("--force-relay");
  }
  if (relayUrl) {
    daemonArgs.push("--relay-url", relayUrl);
  }

  return {
    ok: true,
    network: { lanOnly, forceRelay, relayUrl },
    daemonArgs,
  };
}
