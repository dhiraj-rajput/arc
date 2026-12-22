interface PlatformPackageSpec {
  dirName: string;
  packageName: string;
  os: string[];
  cpu: string[];
  libc?: string[] | undefined;
}

interface Repository {
  type: string;
  url: string;
}

interface GeneratedPlatformManifest {
  name: string;
  version: string;
  description: string;
  license: string;
  repository?: Repository;
  os: string[];
  cpu: string[];
  libc?: string[];
  files: string[];
  engines: { node: string };
  publishConfig: { access: "public" };
}

const PLATFORM_PACKAGES: readonly PlatformPackageSpec[] = [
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
];

// Usage: bun run scripts/gen-platform-pkgs.ts [--root <package.json>] [--out <dir>]
//        [--only <target, e.g. linux-x64-gnu> [--bin <built arcd>]]
async function run(): Promise<void> {
  const fs = await import("node:fs");
  const path = await import("node:path");
  const { parseArgs } = await import("node:util");

  const { values } = parseArgs({
    args: process.argv.slice(2),
    options: {
      root: { type: "string" },
      out: { type: "string" },
      only: { type: "string" },
      bin: { type: "string" },
    },
    strict: true,
  });

  const scriptFile = process.argv[1];
  const repoRoot = scriptFile
    ? path.resolve(path.dirname(fs.realpathSync(scriptFile)), "..")
    : process.cwd();
  const rootPkgPath = values.root ?? path.join(repoRoot, "packages", "arc-share", "package.json");
  const outDir = values.out ?? path.join(repoRoot, "packages", "platform");

  const rootPkg = JSON.parse(fs.readFileSync(rootPkgPath, "utf8")) as {
    version?: unknown;
    license?: unknown;
    repository?: Repository | string;
  };
  if (typeof rootPkg.version !== "string" || rootPkg.version.length === 0) {
    throw new Error(`Invalid or missing version in ${rootPkgPath}`);
  }
  const license = typeof rootPkg.license === "string" ? rootPkg.license : "MIT OR Apache-2.0";
  // npm provenance rejects a package whose repository does not match the publishing repository.
  const slug = process.env.GITHUB_REPOSITORY;
  const normalizedRepo =
    typeof rootPkg.repository === "string"
      ? { type: "git", url: rootPkg.repository }
      : rootPkg.repository;
  const repository =
    normalizedRepo ??
    (slug ? { type: "git", url: `git+https://github.com/${slug}.git` } : undefined);

  const specs = values.only
    ? PLATFORM_PACKAGES.filter((spec) => spec.dirName === `arcd-${values.only}`)
    : PLATFORM_PACKAGES;
  if (specs.length === 0) {
    throw new Error(`Unknown target "${values.only}"`);
  }
  if (values.bin !== undefined && values.only === undefined) {
    throw new Error("--bin requires --only <target>");
  }

  const licenseText = ["LICENSE-MIT", "LICENSE-APACHE"]
    .map((name) => fs.readFileSync(path.join(repoRoot, name), "utf8"))
    .join("\n\n");

  fs.mkdirSync(outDir, { recursive: true });
  const generated: Array<{ dir: string; manifest: GeneratedPlatformManifest }> = [];

  for (const spec of specs) {
    const pkgDir = path.join(outDir, spec.dirName);
    const binDir = path.join(pkgDir, "bin");
    fs.mkdirSync(binDir, { recursive: true });
    const target = spec.dirName.replace(/^arcd-/, "");

    const manifest: GeneratedPlatformManifest = {
      name: spec.packageName,
      version: rootPkg.version,
      description: `Prebuilt arcd daemon binary for ${target}`,
      license,
      ...(repository ? { repository } : {}),
      os: spec.os,
      cpu: spec.cpu,
      ...(spec.libc ? { libc: spec.libc } : {}),
      files: ["bin"],
      engines: { node: ">=22.0.0" },
      publishConfig: { access: "public" },
    };

    fs.writeFileSync(
      path.join(pkgDir, "package.json"),
      `${JSON.stringify(manifest, null, 2)}\n`,
      "utf8",
    );
    // npm always packs README and LICENSE, whatever `files` says.
    fs.writeFileSync(
      path.join(pkgDir, "README.md"),
      `# ${spec.packageName}\n\nPrebuilt \`arcd\` for ${target}. Install \`arc-share\` instead of this package.\n`,
      "utf8",
    );
    fs.writeFileSync(path.join(pkgDir, "LICENSE"), licenseText, "utf8");

    if (values.bin !== undefined) {
      if (fs.statSync(values.bin).size === 0) {
        throw new Error(`Binary is empty: ${values.bin}`);
      }
      const dest = path.join(binDir, spec.os[0] === "win32" ? "arcd.exe" : "arcd");
      fs.copyFileSync(values.bin, dest);
      // CI artifact transfers drop the executable bit.
      fs.chmodSync(dest, 0o755);
    }
    generated.push({ dir: pkgDir, manifest });
  }

  console.log(`Generated ${generated.length} platform packages under ${outDir}`);
  for (const item of generated) {
    console.log(`- ${item.manifest.name}@${item.manifest.version} -> ${item.dir}`);
  }
}

run().catch((err: unknown) => {
  const msg = err instanceof Error ? err.message : String(err);
  console.error(`gen-platform-pkgs failed: ${msg}`);
  process.exitCode = 1;
});
