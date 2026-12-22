import { sanitizeTerminalText } from "./escape.js";
import { isObjectRecord } from "./ipc-endpoint.js";
import type { OfferChangedEvent, TransferDoneEvent } from "./ipc-types.js";
import { EXIT_CODES, type ExitCode, type IpcConnectionLike } from "./runtime.js";

/** How often the daemon is asked whether it is still there. */
const POLL_MS = 1_000;

export interface SendEnd {
  exitCode: ExitCode;
  summary: string;
}

const OFFER_ENDS: Readonly<Record<string, SendEnd>> = {
  declined: { exitCode: EXIT_CODES.DECLINED, summary: "The peer declined the offer." },
  cancelled: { exitCode: EXIT_CODES.CANCELLED, summary: "The transfer was cancelled." },
  expired: { exitCode: EXIT_CODES.GENERIC, summary: "The offer expired." },
  failed: { exitCode: EXIT_CODES.GENERIC, summary: "The transfer failed." },
};

const DELIVERED: SendEnd = { exitCode: EXIT_CODES.OK, summary: "The peer has the files." };

/**
 * Watches for the end of a share. Start before sending: a fast peer can finish before the
 * `send` reply is read.
 */
export function watchSendEnd(client: IpcConnectionLike): {
  wait: (transferId: string) => Promise<SendEnd>;
  stop: () => void;
} {
  const ends = new Map<string, SendEnd>();
  let wake: (() => void) | undefined;
  const record = (id: string, end: SendEnd) => {
    if (!ends.has(id)) {
      ends.set(id, end);
      wake?.();
    }
  };
  const stop = client.onNotification((notification) => {
    if (!isObjectRecord(notification.params)) {
      return;
    }
    if (notification.method === "offer.changed") {
      const offer = notification.params as unknown as Partial<OfferChangedEvent>;
      if (
        typeof offer.offerId === "string" &&
        typeof offer.state === "string" &&
        Object.hasOwn(OFFER_ENDS, offer.state)
      ) {
        const end = OFFER_ENDS[offer.state];
        if (end) {
          record(offer.offerId, end);
        }
      }
    } else if (notification.method === "transfer.done") {
      const done = notification.params as unknown as Partial<TransferDoneEvent>;
      if (typeof done.transferId !== "string") {
        return;
      }
      if (done.ok) {
        record(done.transferId, DELIVERED);
      } else {
        const summary =
          typeof done.error === "string" && done.error.trim().length > 0
            ? sanitizeTerminalText(done.error)
            : (OFFER_ENDS.failed as SendEnd).summary;
        record(done.transferId, { exitCode: EXIT_CODES.GENERIC, summary });
      }
    }
  });
  return {
    stop,
    wait: async (transferId) => {
      for (;;) {
        const end = ends.get(transferId);
        if (end) {
          return end;
        }
        let timer: NodeJS.Timeout | undefined;
        await new Promise<void>((resolve) => {
          wake = resolve;
          timer = setTimeout(resolve, POLL_MS);
        });
        clearTimeout(timer);
        // Fails once the daemon is gone, which would otherwise leave this waiting forever.
        if (!ends.has(transferId)) {
          await client.call("status");
        }
      }
    },
  };
}
