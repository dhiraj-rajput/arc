// Fails a release early when the tag and the manifests disagree.
//
// Usage: node .github/scripts/check-release.mjs <tag> [owner/repo]

import fs from "node:fs";

const [tag, slug = process.env.GITHUB_REPOSITORY] = process.argv.slice(2);
const pkg = JSON.parse(fs.readFileSync("packages/arc-share/package.json", "utf8"));
const cargo = fs.readFileSync("Cargo.toml", "utf8");
const cargoVersion = /\[workspace\.package\][^[]*?\nversion\s*=\s*"([^"]+)"/.exec(cargo)?.[1];

const problems = [];
if (tag !== `v${pkg.version}`) {
  problems.push(`tag ${tag} does not match arc-share version ${pkg.version}`);
}
if (cargoVersion !== pkg.version) {
  problems.push(`Cargo workspace version ${cargoVersion} does not match ${pkg.version}`);
}
const optional = Object.entries(pkg.optionalDependencies ?? {});
if (optional.length !== 8) {
  problems.push(`expected 8 optionalDependencies, found ${optional.length}`);
}
for (const [name, version] of optional) {
  if (version !== pkg.version) {
    problems.push(`${name} is pinned to ${version}, not ${pkg.version}`);
  }
}
const url = typeof pkg.repository === "string" ? pkg.repository : pkg.repository?.url;
if (!slug) {
  if (!url?.startsWith("git+https://github.com/") || !url.endsWith(".git")) {
    problems.push(
      `packages/arc-share/package.json needs "repository": {"type": "git", "url": "git+https://github.com/<owner>/<repo>.git"} (found ${url ?? "none"})`,
    );
  }
} else {
  const expected = `git+https://github.com/${slug}.git`;
  if (url !== expected) {
    problems.push(
      `packages/arc-share/package.json needs "repository": {"type": "git", "url": "${expected}"} for npm provenance (found ${url ?? "none"})`,
    );
  }
}

if (problems.length > 0) {
  console.error(problems.map((p) => `- ${p}`).join("\n"));
  process.exit(1);
}
console.log(`release ${tag} is consistent`);
