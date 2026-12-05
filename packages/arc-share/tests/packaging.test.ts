import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import {
  detectLinuxLibc,
  type LinuxLibc,
  resolveDaemonBinary,
  resolveTargetTriple,
  type TargetTriple,
} from "../src/binary.js";
import { assertNodeVersion } from "../src/node-check.js";

const PLATFORM_PACKAGE_SPECS = [
  {
    dirName: "arcd-darwin-arm64",
    packageName: "@arc-share/arcd-darwin-arm64",
    os: ["darwin"],
    cpu: ["arm64"],
  },
  {
    dirName: "arcd-darwin-x64",
    packageName: "@arc-share/arcd-darwin-x64",
    os: ["darwin"],
    cpu: ["x64"],
  },
  {
    dirName: "arcd-linux-x64-gnu",
    packageName: "@arc-share/arcd-linux-x64-gnu",
    os: ["linux"],
    cpu: ["x64"],
    libc: ["glibc"],
  },
  {
    dirName: "arcd-linux-x64-musl",
    packageName: "@arc-share/arcd-linux-x64-musl",
    os: ["linux"],
    cpu: ["x64"],
    libc: ["musl"],
  },
  {
    dirName: "arcd-linux-arm64-gnu",
    packageName: "@arc-share/arcd-linux-arm64-gnu",
    os: ["linux"],
    cpu: ["arm64"],
    libc: ["glibc"],
  },
  {
    dirName: "arcd-linux-arm64-musl",
    packageName: "@arc-share/arcd-linux-arm64-musl",
    os: ["linux"],
    cpu: ["arm64"],
    libc: ["musl"],
  },
  {
    dirName: "arcd-win32-x64-msvc",
    packageName: "@arc-share/arcd-win32-x64-msvc",
    os: ["win32"],
    cpu: ["x64"],
  },
  {
    dirName: "arcd-win32-arm64-msvc",
    packageName: "@arc-share/arcd-win32-arm64-msvc",
    os: ["win32"],
    cpu: ["arm64"],
  },
] as const;

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const tempDirs: string[] = [];

function makeTempDir(prefix: string): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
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

describe("K05: Node.js version enforcement", () => {
  it("accepts Node >= 22", () => {
    expect(() => assertNodeVersion("22.0.0")).not.toThrow();
    expect(() => assertNodeVersion("v22.14.1")).not.toThrow();
    expect(() => assertNodeVersion("v24.0.0")).not.toThrow();
    expect(() => assertNodeVersion("26.14.0")).not.toThrow();
  });

  it("rejects Node < 22 with a clear upgrade error", () => {
    expect(() => assertNodeVersion("v20.18.0")).toThrow(/Node\.js >= 22\.0\.0.*v20\.18\.0/);
    expect(() => assertNodeVersion("18.19.1")).toThrow(/Node\.js >= 22\.0\.0/);
    expect(() => assertNodeVersion("not-a-version")).toThrow(/could not parse/);
  });
});

describe("K01, K03, K04: Cross-OS binary resolution & libc detection", () => {
  const allTargets: Array<{
    platform: string;
    arch: string;
    libc?: LinuxLibc;
    expectedTriple: TargetTriple;
    expectedPkg: string;
    expectedBin: string;
  }> = [
    {
      platform: "darwin",
      arch: "arm64",
      expectedTriple: "darwin-arm64",
      expectedPkg: "@arc-share/arcd-darwin-arm64",
      expectedBin: path.join("bin", "arcd"),
    },
    {
      platform: "darwin",
      arch: "x64",
      expectedTriple: "darwin-x64",
      expectedPkg: "@arc-share/arcd-darwin-x64",
      expectedBin: path.join("bin", "arcd"),
    },
    {
      platform: "linux",
      arch: "x64",
      libc: "gnu",
      expectedTriple: "linux-x64-gnu",
      expectedPkg: "@arc-share/arcd-linux-x64-gnu",
      expectedBin: path.join("bin", "arcd"),
    },
    {
      platform: "linux",
      arch: "x64",
      libc: "musl",
      expectedTriple: "linux-x64-musl",
      expectedPkg: "@arc-share/arcd-linux-x64-musl",
      expectedBin: path.join("bin", "arcd"),
    },
    {
      platform: "linux",
      arch: "arm64",
      libc: "gnu",
      expectedTriple: "linux-arm64-gnu",
      expectedPkg: "@arc-share/arcd-linux-arm64-gnu",
      expectedBin: path.join("bin", "arcd"),
    },
    {
      platform: "linux",
      arch: "arm64",
      libc: "musl",
      expectedTriple: "linux-arm64-musl",
      expectedPkg: "@arc-share/arcd-linux-arm64-musl",
      expectedBin: path.join("bin", "arcd"),
    },
    {
      platform: "win32",
      arch: "x64",
      expectedTriple: "win32-x64-msvc",
      expectedPkg: "@arc-share/arcd-win32-x64-msvc",
      expectedBin: path.join("bin", "arcd.exe"),
    },
    {
      platform: "win32",
      arch: "arm64",
      expectedTriple: "win32-arm64-msvc",
      expectedPkg: "@arc-share/arcd-win32-arm64-msvc",
      expectedBin: path.join("bin", "arcd.exe"),
    },
  ];

  it.each(allTargets)(
    "resolves $expectedTriple -> $expectedPkg",
    ({ platform, arch, libc, expectedTriple, expectedPkg, expectedBin }) => {
      const triple = resolveTargetTriple({ platform, arch, libc });
      expect(triple).toBe(expectedTriple);

      const fakeRoot = path.join(os.tmpdir(), "fake-pkg", expectedTriple);
      const fakePkgJson = path.join(fakeRoot, "package.json");
      const expectedPath = path.join(fakeRoot, expectedBin);

      const resolved = resolveDaemonBinary(
        {},
        {
          platform,
          arch,
          libc,
          resolvePackageJson: (pkg) => {
            expect(pkg).toBe(expectedPkg);
            return fakePkgJson;
          },
          existsSync: (p) => p === expectedPath,
        },
      );
      expect(resolved).toBe(expectedPath);
    },
  );

  it("detects glibc vs musl via report header and /lib/ld-musl-* fallback", () => {
    expect(
      detectLinuxLibc({
        getReport: () => ({ header: { glibcVersionRuntime: "2.39" } }),
        readdirSync: () => [],
      }),
    ).toBe("gnu");

    expect(
      detectLinuxLibc({
        getReport: () => ({ header: {}, sharedObjects: ["/lib/ld-musl-x86_64.so.1"] }),
        readdirSync: () => [],
      }),
    ).toBe("musl");

    expect(
      detectLinuxLibc({
        getReport: () => ({ header: {} }),
        readdirSync: () => ["ld-musl-aarch64.so.1", "libc.musl-aarch64.so.1"],
      }),
    ).toBe("musl");
  });

  it("supports ARC_DAEMON_BIN override and rejects missing override binary", () => {
    const tmp = makeTempDir("arc-bin-");
    const customBin = path.join(tmp, "arcd");
    fs.writeFileSync(customBin, "stub");

    expect(resolveDaemonBinary({ ARC_DAEMON_BIN: customBin })).toBe(customBin);
    expect(() => resolveDaemonBinary({ ARC_DAEMON_BIN: path.join(tmp, "missing") })).toThrow(
      /ARC_DAEMON_BIN points to a missing binary/,
    );
  });

  it("reports clear --omit=optional guidance when platform package is missing (K03)", () => {
    expect(() =>
      resolveDaemonBinary(
        {},
        {
          platform: "linux",
          arch: "x64",
          libc: "gnu",
          resolvePackageJson: () => {
            throw new Error("Cannot find module");
          },
        },
      ),
    ).toThrow(/--omit=optional/);
  });

  it("rejects unsupported OS/arch tuple", () => {
    expect(() => resolveDaemonBinary({}, { platform: "freebsd", arch: "riscv64" })).toThrow(
      /Unsupported platform\/architecture/,
    );
  });
});

describe("K02, K08: Package manifest & platform generator hygiene", () => {
  it("root arc-share package.json has zero postinstall scripts and pins all 8 optionalDependencies", () => {
    const raw = fs.readFileSync(path.join(REPO_ROOT, "packages/arc-share/package.json"), "utf8");
    const pkg = JSON.parse(raw) as {
      version: string;
      scripts?: Record<string, string>;
      optionalDependencies?: Record<string, string>;
      files?: string[];
      engines?: { node?: string };
    };

    expect(pkg.scripts?.postinstall).toBeUndefined();
    expect(pkg.scripts?.preinstall).toBeUndefined();
    expect(pkg.scripts?.install).toBeUndefined();
    expect(pkg.engines?.node).toBe(">=22.0.0");
    expect(pkg.files).toEqual(expect.arrayContaining(["dist"]));

    for (const spec of PLATFORM_PACKAGE_SPECS) {
      expect(pkg.optionalDependencies?.[spec.packageName]).toBe(pkg.version);
    }
    expect(Object.keys(pkg.optionalDependencies ?? {})).toHaveLength(8);
  });

  it("generates all 8 platform packages with accurate os/cpu/libc, files:['bin'], and zero postinstall", () => {
    const outDir = makeTempDir("arc-platform-");
    const rootPkgPath = path.join(REPO_ROOT, "packages/arc-share/package.json");
    const scriptPath = path.join(REPO_ROOT, "scripts/gen-platform-pkgs.ts");
    const rootPkg = JSON.parse(fs.readFileSync(rootPkgPath, "utf8")) as { version: string };

    execFileSync("bun", [scriptPath, "--root", rootPkgPath, "--out", outDir], {
      encoding: "utf8",
    });

    for (const spec of PLATFORM_PACKAGE_SPECS) {
      const pkgFile = path.join(outDir, spec.dirName, "package.json");
      const binDir = path.join(outDir, spec.dirName, "bin");
      expect(fs.existsSync(pkgFile)).toBe(true);
      expect(fs.existsSync(binDir)).toBe(true);

      const manifest = JSON.parse(fs.readFileSync(pkgFile, "utf8")) as Record<string, unknown>;
      expect(manifest.name).toBe(spec.packageName);
      expect(manifest.version).toBe(rootPkg.version);
      expect(manifest.os).toEqual(spec.os);
      expect(manifest.cpu).toEqual(spec.cpu);
      if ("libc" in spec) {
        expect(manifest.libc).toEqual(spec.libc);
      } else {
        expect(manifest.libc).toBeUndefined();
      }
      expect(manifest.files).toEqual(["bin"]);
      expect(manifest.scripts).toBeUndefined();
    }
  });
});
