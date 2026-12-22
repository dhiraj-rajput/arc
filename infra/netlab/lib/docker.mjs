import { execFileSync, spawn } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const NETLAB_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
export const REPO_ROOT = path.resolve(NETLAB_DIR, "../..");
export const COMPOSE_FILE = path.join(NETLAB_DIR, "docker-compose.yml");

export function composeEnv(binDir, repoDir = REPO_ROOT) {
  return {
    ...process.env,
    ARC_NETLAB_BIN_DIR: binDir,
    ARC_NETLAB_REPO_DIR: repoDir,
  };
}

export function dockerCompose(args, env, { capture = true, timeoutMs = 180_000 } = {}) {
  const full = ["compose", "-p", "arc-netlab", "-f", COMPOSE_FILE, ...args];
  return execFileSync("docker", full, {
    cwd: NETLAB_DIR,
    env,
    encoding: "utf8",
    timeout: timeoutMs,
    stdio: capture ? ["ignore", "pipe", "pipe"] : "inherit",
  });
}

export function execIn(service, cmd, env, { timeoutMs = 180_000, allowFail = false } = {}) {
  const full = [
    "compose",
    "-p",
    "arc-netlab",
    "-f",
    COMPOSE_FILE,
    "exec",
    "-T",
    service,
    "sh",
    "-c",
    cmd,
  ];
  try {
    const stdout = execFileSync("docker", full, {
      cwd: NETLAB_DIR,
      env,
      encoding: "utf8",
      timeout: timeoutMs,
      stdio: ["ignore", "pipe", "pipe"],
    });
    return { ok: true, code: 0, stdout, stderr: "" };
  } catch (err) {
    if (!allowFail) {
      const detail = (err.stderr || err.stdout || err.message || "").toString().trim();
      throw new Error(`docker exec ${service} failed: ${cmd}\n${detail}`);
    }
    return {
      ok: false,
      code: typeof err.status === "number" ? err.status : 1,
      stdout: (err.stdout || "").toString(),
      stderr: (err.stderr || "").toString(),
    };
  }
}

export function spawnIn(service, cmd, env) {
  const full = [
    "compose",
    "-p",
    "arc-netlab",
    "-f",
    COMPOSE_FILE,
    "exec",
    "-T",
    service,
    "sh",
    "-c",
    cmd,
  ];
  const child = spawn("docker", full, {
    cwd: NETLAB_DIR,
    env,
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (d) => {
    stdout += d.toString();
  });
  child.stderr.on("data", (d) => {
    stderr += d.toString();
  });
  const done = new Promise((resolve) => {
    child.on("close", (code) => resolve({ code: code ?? 1, stdout, stderr }));
  });
  return { child, done, getOutput: () => ({ stdout, stderr }) };
}

export function parseNdjson(stdout) {
  return stdout
    .split("\n")
    .filter(Boolean)
    .flatMap((line) => {
      try {
        return [JSON.parse(line)];
      } catch {
        return [];
      }
    });
}

export function arcCmd(service, runId, args, env, { timeoutMs = 180_000, allowFail = false } = {}) {
  const ipc = `/tmp/arc-${runId}.sock`;
  const dataDir = `/tmp/arc-data-${runId}`;
  const envPrefix = [
    `ARC_DAEMON_BIN=/opt/arc/bin/arcd`,
    `ARC_IPC_PATH=${ipc}`,
    `ARC_DATA_DIR=${dataDir}`,
    `ARC_DISPLAY_NAME=${service}`,
    `ARC_INSECURE_DEV_KEY=1`,
    `ARC_NO_UPDATE_CHECK=1`,
  ].join(" ");
  const quoted = args.map((a) => `'${String(a).replace(/'/g, "'\\''")}'`).join(" ");
  const res = execIn(
    service,
    `${envPrefix} node /opt/arc/repo/packages/arc-share/dist/cli.js ${quoted} --json`,
    env,
    {
      timeoutMs,
      allowFail,
    },
  );
  const lines = parseNdjson(res.stdout);
  const result = lines.findLast((item) => item.type !== "event") ?? {};
  return { ...res, lines, result };
}

export function startDaemon(service, runId, arcdArgs, env) {
  const ipc = `/tmp/arc-${runId}.sock`;
  const dataDir = `/tmp/arc-data-${runId}`;
  const logFile = `/tmp/arcd-${runId}.log`;
  const quoted = arcdArgs.map((a) => `'${String(a).replace(/'/g, "'\\''")}'`).join(" ");
  execIn(
    service,
    [
      `rm -f '${ipc}' '${logFile}'`,
      `mkdir -p '${dataDir}'`,
      `ARC_INSECURE_DEV_KEY=1 nohup /opt/arc/bin/arcd --data-dir '${dataDir}' --ipc-path '${ipc}' ${quoted} >'${logFile}' 2>&1 </dev/null &`,
      `for i in $(seq 1 60); do [ -S '${ipc}' ] && exit 0; sleep 0.25; done; cat '${logFile}' >&2; exit 1`,
    ].join(" && "),
    env,
    { timeoutMs: 30_000 },
  );
  // Confirm daemon answers JSON-RPC handshake before returning.
  return arcCmd(service, runId, ["whoami"], env, { timeoutMs: 20_000 });
}

export function stopDaemon(service, runId, env) {
  arcCmd(service, runId, ["daemon", "stop"], env, { allowFail: true, timeoutMs: 20_000 });
  execIn(
    service,
    `rm -rf /tmp/arc-${runId}.sock /tmp/arc-data-${runId} /tmp/arcd-${runId}.log`,
    env,
    {
      allowFail: true,
    },
  );
}

export function parseNftCounter(output, matchSubstr) {
  for (const line of output.split("\n")) {
    if (matchSubstr && !line.includes(matchSubstr)) {
      continue;
    }
    const m = line.match(/packets\s+(\d+)\s+bytes\s+(\d+)/);
    if (m) {
      return { packets: Number(m[1]), bytes: Number(m[2]) };
    }
  }
  return null;
}
