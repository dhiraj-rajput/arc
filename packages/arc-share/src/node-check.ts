const MIN_NODE_MAJOR = 22;

function parseNodeMajor(versionString: string): number | null {
  const match = /^v?(\d+)(?:\.\d+)?(?:\.\d+)?/.exec(versionString.trim());
  if (!match || match[1] === undefined) {
    return null;
  }
  const major = Number.parseInt(match[1], 10);
  return Number.isNaN(major) ? null : major;
}

export function assertNodeVersion(versionString: string = process.versions.node): void {
  const major = parseNodeMajor(versionString);
  if (major === null) {
    throw new Error(
      `arc-share requires Node.js >= ${MIN_NODE_MAJOR}.0.0, but could not parse Node version "${versionString}".`,
    );
  }
  if (major < MIN_NODE_MAJOR) {
    throw new Error(
      `arc-share requires Node.js >= ${MIN_NODE_MAJOR}.0.0 (detected ${versionString}). Please upgrade Node.js from https://nodejs.org/.`,
    );
  }
}
