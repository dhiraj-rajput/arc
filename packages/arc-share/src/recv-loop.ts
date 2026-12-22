import { sanitizeTerminalText } from "./escape.js";
import type { OfferItem, OfferRespondParams, OffersListResult, RecvParams } from "./ipc-types.js";
import { errMessage, type IpcConnectionLike, NO_TIMEOUT } from "./runtime.js";

const POLL_MS = 1_000;

export interface ReceiveLoopOptions {
  client: IpcConnectionLike;
  stdout: { write: (chunk: string) => unknown };
  /** Asks the user a question and resolves with what they typed. */
  ask: (question: string) => Promise<string>;
  outDir?: string | undefined;
  /** Finishes a redrawn progress line before the loop prints its own text. */
  endStatusLine?: (() => void) | undefined;
  /** Accept offers from paired contacts without asking. */
  auto: boolean;
}

function describeOffer(offer: OfferItem): string {
  const names = offer.topNames.map((name) => sanitizeTerminalText(name)).join(", ");
  const note = offer.note ? `\n  Note: ${sanitizeTerminalText(offer.note)}` : "";
  return (
    `\nOffer from ${sanitizeTerminalText(offer.fromLabel)}: ` +
    `${offer.fileCount} file(s), ${offer.totalBytes} bytes\n  ${names}${note}\n`
  );
}

/** Returns `false` once the user asks to stop or closes stdin (Ctrl+D). */
async function answerOffer(options: ReceiveLoopOptions, offer: OfferItem): Promise<boolean> {
  const { client, stdout, outDir } = options;
  stdout.write(describeOffer(offer));
  let raw: string;
  try {
    raw = await options.ask("Accept? [y]es / [n]o / [s]kip / [q]uit: ");
  } catch (err) {
    if ((err as NodeJS.ErrnoException | undefined)?.code === "ERR_USE_AFTER_CLOSE") {
      return false;
    }
    throw err;
  }
  const answer = raw.trim().toLowerCase();
  if (answer === "q") {
    return false;
  }
  if (answer !== "y" && answer !== "n") {
    stdout.write("Left pending.\n");
    return true;
  }
  const method = answer === "y" ? "offers.accept" : "offers.decline";
  const params: OfferRespondParams = {
    offerId: offer.offerId,
    ...(answer === "y" && outDir ? { outDir } : {}),
  };
  try {
    await client.call(method, params, NO_TIMEOUT);
    options.endStatusLine?.();
    stdout.write(answer === "y" ? "Received.\n" : "Declined.\n");
  } catch (err) {
    options.endStatusLine?.();
    stdout.write(`Failed: ${sanitizeTerminalText(errMessage(err))}\n`);
  }
  return true;
}

/** Waits for offers and handles each one until the user quits or interrupts. */
export async function runReceiveLoop(options: ReceiveLoopOptions): Promise<void> {
  const { client, stdout, outDir, auto } = options;
  const seen = new Set<string>();
  stdout.write("Waiting for offers (Ctrl+C to stop)...\n");
  for (;;) {
    if (auto) {
      const params: RecvParams = { auto: true, ...(outDir ? { outDir } : {}) };
      await client.call("recv", params, NO_TIMEOUT);
    }
    const { offers } = await client.call<OffersListResult>("offers.list");
    for (const offer of offers.filter((item) => !seen.has(item.offerId))) {
      seen.add(offer.offerId);
      if (auto) {
        stdout.write(`${describeOffer(offer)}Not a paired contact; left pending.\n`);
      } else if (!(await answerOffer(options, offer))) {
        return;
      }
    }
    await new Promise((resolve) => setTimeout(resolve, POLL_MS));
  }
}
