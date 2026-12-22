import { writeNdjson } from "./output.js";
import { type CliIo, EXIT_CODES, type ExitCode } from "./runtime.js";

/** Reports Ctrl-C and friends; returns a function that removes the handlers. */
export function watchSignals(options: {
  io: CliIo;
  command: string;
  jsonFlag: boolean;
  stdout: { write: (chunk: string) => unknown };
  stderr: { write: (chunk: string) => unknown };
  /** Return `true` when the command caught the signal and will exit cleanly on its own. */
  interrupt: (signal: "SIGINT" | "SIGTERM" | "SIGBREAK") => boolean;
}): () => void {
  const { io, command, jsonFlag, stdout, stderr } = options;

  const handleSignal = (signal: "SIGINT" | "SIGTERM" | "SIGBREAK") => {
    if (options.interrupt(signal)) {
      return;
    }
    const exitCode: ExitCode = signal === "SIGTERM" ? EXIT_CODES.CANCELLED : EXIT_CODES.SIGINT;
    if (jsonFlag) {
      writeNdjson(stdout, {
        type: "interrupted",
        command,
        ok: false,
        signal,
        exitCode,
      });
    } else {
      stderr.write(`\nInterrupted (${signal}); daemon transfers continue unless cancelled.\n`);
    }
    if (io.onExit) {
      io.onExit(exitCode);
    } else {
      process.exit(exitCode);
    }
  };

  const onSigint = () => handleSignal("SIGINT");
  const onSigterm = () => handleSignal("SIGTERM");
  const onSigbreak = () => handleSignal("SIGBREAK");
  process.once("SIGINT", onSigint);
  process.once("SIGTERM", onSigterm);
  if (process.platform === "win32") {
    process.once("SIGBREAK", onSigbreak);
  }
  return () => {
    process.removeListener("SIGINT", onSigint);
    process.removeListener("SIGTERM", onSigterm);
    if (process.platform === "win32") {
      process.removeListener("SIGBREAK", onSigbreak);
    }
  };
}
