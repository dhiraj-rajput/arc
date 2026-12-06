# Releasing

Pushing a tag `vX.Y.Z` runs [`release.yml`](workflows/release.yml): version checks, CI, eight native builds, checksums and a build attestation, a draft GitHub release, then npm.

Nothing is published until the setup below is done. Without `NPM_PUBLISH_ENABLED` a tag stops at the draft release.

## One-time setup

1. **Repository field.** `packages/arc-share/package.json` needs this, or provenance is refused and the release check fails:

   ```json
   "repository": { "type": "git", "url": "git+https://github.com/dhiraj-rajput/arc.git" }
   ```

2. **npm account and scope.** Turn on two-factor authentication. Create the npm organisation `arc-share` (this claims the `@arc-share` scope). Check that the package name `arc-share` is still free.
3. **GitHub environment.** In the repository settings create an environment named `npm-release`. Add yourself as a required reviewer and limit it to tags matching `v*`. Add a tag ruleset so that only you can create `v*` tags.
4. **First publish, by hand.** npm only accepts a trusted publisher for a package that already exists. Push the first tag, wait for the draft release, download its nine `.tgz` files into an empty folder with `SHA256SUMS`, check them (`sha256sum -c --ignore-missing SHA256SUMS`), then `npm login` and publish the eight `arc-share-arcd-*` files before the root one:

   ```sh
   npm publish ./arc-share-arcd-<target>-X.Y.Z.tgz --access public   # eight times
   npm publish ./arc-share-X.Y.Z.tgz --access public
   ```

   This first version has no npm provenance. A prerelease version such as `0.1.0-rc.0` (add `--tag next`) keeps `latest` clean.
5. **Trusted publishers.** For each of the nine packages, in its settings on npmjs.com (or with `npm trust github <package> --file release.yml --repo dhiraj-rajput/arc --env npm-release --allow-publish`, npm 11.15 or newer):

   | Field                | Value                                                        |
   | -------------------- | ------------------------------------------------------------ |
   | Organisation or user | `dhiraj-rajput`                                              |
   | Repository           | `arc`                                                        |
   | Workflow filename    | `release.yml`                                                |
   | Environment          | `npm-release`                                                |
   | Allowed actions      | `npm publish` (new setups default to staged publishing only) |

   npm drops a new trusted publisher that has not published within 2 days, so do this right before the next release. Then set each package to "Require two-factor authentication and disallow tokens".
6. **Switch it on.** Add the repository variable `NPM_PUBLISH_ENABLED` with the value `true`. No npm token or secret is needed.

## Each release

1. Set the same version in `Cargo.toml` (`[workspace.package]`), `packages/arc-share/package.json` and its eight `optionalDependencies`; run `cargo check` and `bun install` to refresh the lock files; merge to `main`.
2. `git tag vX.Y.Z && git push origin vX.Y.Z`
3. Approve the `npm-release` deployment.

Versions with a hyphen are published under the `next` dist-tag. If publishing stops halfway, re-run the failed job: versions already on npm are skipped.

## Signing

| What                                      | State                                                                                                                              |
| ----------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `SHA256SUMS` and GitHub build attestation | Automatic. Check with `gh attestation verify <file> --repo dhiraj-rajput/arc`                                                      |
| npm provenance and registry signatures    | Automatic from the second version on                                                                                               |
| Apple signing and notarisation            | Not set up. Needs an Apple Developer Program membership, a "Developer ID Application" certificate and an App Store Connect API key |
| Windows code signing                      | Not set up. Needs a code-signing certificate or a service such as Azure Trusted Signing                                            |
| SBOM                                      | Not set up                                                                                                                         |

Until the binaries are signed, expect macOS Gatekeeper warnings on downloaded copies and possible SmartScreen or antivirus warnings on Windows.
