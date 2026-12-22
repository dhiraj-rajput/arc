import { parseArgs } from "node:util";

const OPTIONS = {
  version: { type: "boolean", short: "v" },
  help: { type: "boolean", short: "h" },
  to: { type: "string" },
  note: { type: "string" },
  wait: { type: "boolean" },
  "lan-only": { type: "boolean" },
  "force-relay": { type: "boolean" },
  "relay-url": { type: "string" },
  port: { type: "string" },
  peer: { type: "string" },
  out: { type: "string" },
  select: { type: "string" },
  auto: { type: "boolean" },
  limit: { type: "string" },
  search: { type: "string" },
  follow: { type: "boolean", short: "f" },
  lines: { type: "string", short: "n" },
  json: { type: "boolean" },
  "no-color": { type: "boolean" },
  "no-tui": { type: "boolean" },
  "peer-addr": { type: "string" },
  yes: { type: "boolean", short: "y" },
  reject: { type: "boolean" },
  ask: { type: "boolean" },
  "auto-accept": { type: "boolean" },
  block: { type: "boolean" },
  "max-bytes": { type: "string" },
  "fully-trusted": { type: "boolean" },
  device: { type: "string" },
  reason: { type: "string" },
  "config-root": { type: "string" },
  "dry-run": { type: "boolean" },
  check: { type: "boolean" },
  registry: { type: "string" },
  approve: { type: "boolean" },
  clipboard: { type: "boolean" },
  "limit-rate": { type: "string" },
  "debounce-ms": { type: "string" },
  workload: { type: "string" },
  "size-mb": { type: "string" },
  "small-count": { type: "string" },
  runs: { type: "string" },
  cc: { type: "string" },
} as const;

export function parseCliArgs(argv: string[]) {
  return parseArgs({ args: argv, options: OPTIONS, allowPositionals: true, strict: true });
}

export type ParsedValues = ReturnType<typeof parseCliArgs>["values"];
