interface PlatformPackageSpec {
  dirName: string;
  packageName: string;
  os: string[];
  cpu: string[];
  libc?: string[] | undefined;
}

interface GeneratedPlatformManifest {
  name: string;
  version: string;
  description: string;
  license: string;
  os: string[];
  cpu: string[];
  libc?: string[];
  files: string[];
  engines: { node: string };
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

async function run(): Promise<void> {
  const fs = await import("node:fs");
  const path = await import("node:path");
  const { parseArgs } = await import("node:util");

  const { values } = parseArgs({
    args: process.argv.slice(2),
    options: {
      root: { type: "string" },
      out: { type: "string" },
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
  };
  if (typeof rootPkg.version !== "string" || rootPkg.version.length === 0) {
    throw new Error(`Invalid or missing version in ${rootPkgPath}`);
  }
  const license = typeof rootPkg.license === "string" ? rootPkg.license : "MIT OR Apache-2.0";

  fs.mkdirSync(outDir, { recursive: true });
  const generated: Array<{ dir: string; manifest: GeneratedPlatformManifest }> = [];

  for (const spec of PLATFORM_PACKAGES) {
    const pkgDir = path.join(outDir, spec.dirName);
    const binDir = path.join(pkgDir, "bin");
    fs.mkdirSync(binDir, { recursive: true });

    const manifest: GeneratedPlatformManifest = {
      name: spec.packageName,
      version: rootPkg.version,
      description: `Prebuilt arcd daemon binary for ${spec.dirName.replace(/^arcd-/, "")}`,
      license,
      os: spec.os,
      cpu: spec.cpu,
      ...(spec.libc ? { libc: spec.libc } : {}),
      files: ["bin"],
      engines: { node: ">=22.0.0" },
    };

    fs.writeFileSync(
      path.join(pkgDir, "package.json"),
      `${JSON.stringify(manifest, null, 2)}\n`,
      "utf8",
    );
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
