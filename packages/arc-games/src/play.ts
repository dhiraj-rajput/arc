/** Terminal harness: plays a game without the TUI. */
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";
import { playGame } from "./runner.js";

const USAGE = `usage: play [dino|snake] [options]
  --seed <n>       fixed random seed
  --wrap           snake: wrap around the edges
  --data-dir <dir> where highscores.json lives (default: $ARC_DATA_DIR or ~/.arc)
  --ascii          ASCII glyphs only
  --simulate       fake transfer events: o offer, e error, t complete, f failed
  --stats          print frame rate and CPU use on exit`;

function main(): void {
  let parsed: ReturnType<typeof parseArgs>;
  try {
    parsed = parseArgs({
      allowPositionals: true,
      options: {
        seed: { type: "string" },
        wrap: { type: "boolean", default: false },
        "data-dir": { type: "string" },
        ascii: { type: "boolean", default: false },
        simulate: { type: "boolean", default: false },
        stats: { type: "boolean", default: false },
        help: { type: "boolean", default: false },
      },
    });
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    console.log(USAGE);
    process.exitCode = 2;
    return;
  }
  const { values, positionals } = parsed;
  const name = positionals[0] ?? "dino";
  const seed = values.seed === undefined ? Date.now() >>> 0 : Number(values.seed);
  if (values.help || (name !== "dino" && name !== "snake") || !Number.isInteger(seed)) {
    console.log(USAGE);
    process.exitCode = values.help ? 0 : 2;
    return;
  }
  if (!process.stdin.isTTY || !process.stdout.isTTY) {
    console.error("The games need an interactive terminal.");
    process.exitCode = 2;
    return;
  }
  void playGame(name, {
    seed,
    wrap: Boolean(values.wrap),
    ascii: Boolean(values.ascii),
    simulate: Boolean(values.simulate),
    stats: Boolean(values.stats),
    dataDir:
      typeof values["data-dir"] === "string"
        ? values["data-dir"]
        : process.env.ARC_DATA_DIR || path.join(os.homedir(), ".arc"),
  });
}

main();
