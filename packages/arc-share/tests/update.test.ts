import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { EXIT_CODES, type IpcConnectionLike, runCli } from "../src/cli.js";
import {
  checkForUpdate,
  compareSemver,
  detectInstallCommand,
  isUpdateAvailable,
  maybePrintUpdateNotice,
  parseSemver,
  resolveUpdateCachePath,
  validateRegistryUrl,
} from "../src/update.js";

const tempDirs: string[] = [];

function makeTempDir(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "arc-update-test-"));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop();
    if (dir) {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }
});

describe("update module", () => {
  it("parses and compares semantic versions safely", () => {
    expect(parseSemver("0.1.0")).toEqual({
      major: 0,
      minor: 1,
      patch: 0,
      prerelease: [],
      raw: "0.1.0",
    });
    expect(parseSemver("1.2.3; rm -rf /")).toBeNull();
    expect(compareSemver("0.2.0", "0.1.9")).toBeGreaterThan(0);
    expect(compareSemver("1.0.0", "1.0.0-rc.1")).toBeGreaterThan(0);
    expect(isUpdateAvailable("0.1.0", "0.1.1")).toBe(true);
    expect(isUpdateAvailable("0.1.0", "0.1.0")).toBe(false);
    expect(isUpdateAvailable("0.2.0", "0.1.0")).toBe(false);
  });

  it("rejects insecure non-loopback http registry URLs and accepts IPv4/IPv6 loopback", () => {
    expect(validateRegistryUrl("https://registry.npmjs.org/arc-share/latest")).toContain(
      "https://",
    );
    expect(validateRegistryUrl("http://127.0.0.1:4873/arc-share/latest")).toContain("127.0.0.1");
    expect(validateRegistryUrl("http://[::1]:4873/arc-share/latest")).toContain("[::1]");
    expect(() => validateRegistryUrl("http://evil.example.com/pkg")).toThrow(/https:\/\//i);
  });

  it("detects package manager install commands cleanly", () => {
    expect(detectInstallCommand("0.2.0", {}, "/usr/local/bin/arc").displayCommand).toBe(
      "npm install -g arc-share@0.2.0",
    );
    expect(
      detectInstallCommand("0.2.0", { npm_config_user_agent: "bun/1.2.0" }).displayCommand,
    ).toBe("bun add -g arc-share@0.2.0");
    expect(
      detectInstallCommand("0.2.0", { npm_config_user_agent: "pnpm/10.0.0" }).displayCommand,
    ).toBe("pnpm add -g arc-share@0.2.0");
  });

  it("caches registry responses for 24h and surfaces passive stderr notice on older versions", async () => {
    const home = makeTempDir();
    const calls = vi.fn(
      async () =>
        new Response(JSON.stringify({ version: "9.9.9" }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
    );

    const env: NodeJS.ProcessEnv = {
      ARC_HOME: home,
      ARC_UPDATE_REGISTRY: "https://registry.example.test/arc-share/latest",
    };

    const first = await checkForUpdate({
      currentVersion: "0.1.0",
      env,
      fetchImpl: calls as unknown as typeof fetch,
      nowUnix: () => 1_700_000_000,
    });
    expect(first.updateAvailable).toBe(true);
    expect(first.fromCache).toBe(false);
    expect(calls).toHaveBeenCalledTimes(1);

    const cacheFile = resolveUpdateCachePath(env);
    expect(fs.existsSync(cacheFile)).toBe(true);

    // Second check within 24h uses cache without calling fetch.
    let errText = "";
    await maybePrintUpdateNotice({
      currentVersion: "0.1.0",
      command: "doctor",
      jsonFlag: false,
      isTTY: true,
      env,
      stderr: {
        write: (s: string) => {
          errText += s;
        },
      },
      fetchImpl: calls as unknown as typeof fetch,
      nowUnix: () => 1_700_000_500,
    });
    expect(calls).toHaveBeenCalledTimes(1);
    expect(errText).toContain("0.1.0 -> 9.9.9");
    expect(errText).toContain("arc update");

    // Suppressed cleanly under --json or CI=1.
    let jsonErr = "";
    await maybePrintUpdateNotice({
      currentVersion: "0.1.0",
      command: "doctor",
      jsonFlag: true,
      isTTY: true,
      env,
      stderr: {
        write: (s: string) => {
          jsonErr += s;
        },
      },
    });
    expect(jsonErr).toBe("");
  });

  it("arc update drains running daemon and executes package manager upgrade against live mock server", async () => {
    const server = http.createServer((_req, res) => {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ version: "2.0.0" }));
    });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const address = server.address();
    const port = typeof address === "object" && address ? address.port : 0;
    const registryUrl = `http://127.0.0.1:${port}/arc-share/latest`;

    try {
      const home = makeTempDir();
      const shutdownCalled = vi.fn(async () => ({ stopping: true }));
      const runInstaller = vi.fn();

      const fakeConn: IpcConnectionLike = {
        handshake: async () => ({
          daemonVersion: "0.1.0",
          protocolVersion: 1,
          capabilities: [],
        }),
        call: shutdownCalled as IpcConnectionLike["call"],
        onNotification: () => () => {},
        close: () => {},
      };

      let out = "";
      let err = "";
      const code = await runCli(["update", "--yes", "--registry", registryUrl, "--json"], {
        isTTY: false,
        env: { ARC_HOME: home, npm_config_user_agent: "npm/10.9.0" },
        stdout: {
          write: (s: string) => {
            out += s;
          },
        },
        stderr: {
          write: (s: string) => {
            err += s;
          },
        },
        probeIpc: async () => fakeConn,
        runInstaller,
      });

      expect(code).toBe(EXIT_CODES.OK);
      expect(err).toBe("");
      expect(shutdownCalled).toHaveBeenCalledWith("shutdown", {});
      expect(runInstaller).toHaveBeenCalledWith(
        "npm",
        ["install", "-g", "arc-share@2.0.0"],
        expect.any(Object),
      );
      const parsed = JSON.parse(out.trim()) as {
        updateAvailable: boolean;
        updated: boolean;
        latestVersion: string;
      };
      expect(parsed.updateAvailable).toBe(true);
      expect(parsed.updated).toBe(true);
      expect(parsed.latestVersion).toBe("2.0.0");
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
  });
});
