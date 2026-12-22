import { IpcError } from "./ipc-error.js";

export const MAX_IPC_LINE_BYTES = 1_048_576;

/** Accumulates newline-delimited UTF-8 JSON-RPC frames with a strict byte ceiling. */
export class LineFramer {
  private readonly maxLineBytes: number;
  private pendingChunks: Buffer[] = [];
  private pendingByteLen = 0;

  constructor(maxLineBytes: number = MAX_IPC_LINE_BYTES) {
    this.maxLineBytes = maxLineBytes;
  }

  reset(): void {
    this.pendingChunks = [];
    this.pendingByteLen = 0;
  }

  push(chunk: Buffer, onLine: (line: string) => void): IpcError | undefined {
    let offset = 0;

    while (offset < chunk.length) {
      const nlIndex = chunk.indexOf(0x0a, offset);
      if (nlIndex === -1) {
        const remaining = chunk.length - offset;
        if (this.pendingByteLen + remaining > this.maxLineBytes) {
          this.reset();
          return new IpcError(
            "LINE_TOO_LARGE",
            `Incoming IPC line exceeded ${this.maxLineBytes} byte limit.`,
          );
        }
        this.pendingChunks.push(offset === 0 ? chunk : chunk.subarray(offset));
        this.pendingByteLen += remaining;
        return undefined;
      }

      const segmentLen = nlIndex - offset;
      if (this.pendingByteLen + segmentLen > this.maxLineBytes) {
        this.reset();
        return new IpcError(
          "LINE_TOO_LARGE",
          `Incoming IPC line exceeded ${this.maxLineBytes} byte limit.`,
        );
      }

      const segment = chunk.subarray(offset, nlIndex);
      const lineBuffer =
        this.pendingChunks.length === 0
          ? segment
          : Buffer.concat([...this.pendingChunks, segment], this.pendingByteLen + segmentLen);

      this.reset();
      offset = nlIndex + 1;

      const line = lineBuffer.toString("utf8").replace(/\r$/, "");
      if (line.length > 0) {
        onLine(line);
      }
    }
    return undefined;
  }
}
