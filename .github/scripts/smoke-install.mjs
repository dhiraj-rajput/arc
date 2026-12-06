// Installs packed tarballs into an empty folder and runs the daemon through the installed `arc`.
//
// Usage: node .github/scripts/smoke-install.mjs <arc-share.tgz> <platform.tgz>

import { execSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const tarballs = process.argv.slice(2).map((p) => path.resolve(p));
if (tarballs.length !== 2 || !tarballs.every((p) => fs.existsSync(p))) {
  console.error("Usage: smoke-install.mjs <arc-share.tgz> <platform.tgz>");
  process.exit(2);
}

// Short root: Unix socket paths are limited to about 100 bytes.
const root = fs.mkdtempSync(path.join(os.tmpdir(), "arcpk-"));
const env = {
  ...process.env,
  ARC_IPC_PATH:
    process.platform === "win32"
      ? `\\\\.\\pipe\\arc-smoke-${path.basename(root)}`
      : path.join(root, "ipc", "arcd.sock"),
  ARC_DATA_DIR: path.join(root, "data"),
  ARC_NO_UPDATE_NOTIFIER: "1",
  ARC_INSECURE_DEV_KEY: "1",
};
// The point is to resolve the binary from the installed platform package.
delete env.ARC_DAEMON_BIN;

const run = (command) => {
  console.log(`> ${command}`);
  execSync(command, { cwd: root, env, stdio: "inherit", timeout: 180_000 });
};
const bin = (name) => `"${path.join(root, "node_modules", ".bin", name)}"`;

fs.writeFileSync(path.join(root, "package.json"), '{"private":true}\n');
run(
  `npm install --ignore-scripts --no-audit --no-fund ${tarballs.map((p) => `"${p}"`).join(" ")}`,
);
run(`${bin("arc")} --version`);
run(`${bin("arcsend")} --version`);
run(`${bin("arc")} daemon start --lan-only`);
try {
  run(`${bin("arc")} doctor`);
} finally {
  run(`${bin("arc")} daemon stop`);
}
fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
console.log("smoke install passed");
