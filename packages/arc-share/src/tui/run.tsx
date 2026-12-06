import { render } from "ink";
import type { IpcConnectionLike } from "../runtime.js";
import { App } from "./app.js";

/** Shows the interface until the user quits; resolves when it has been closed. */
export async function runTui(
  conn: IpcConnectionLike,
  version: string,
  io: { stdout?: NodeJS.WriteStream; stdin?: NodeJS.ReadStream } = {},
): Promise<void> {
  const instance = render(<App conn={conn} version={version} />, {
    stdout: io.stdout ?? process.stdout,
    stdin: io.stdin ?? process.stdin,
    exitOnCtrlC: false,
  });
  await instance.waitUntilExit();
}
