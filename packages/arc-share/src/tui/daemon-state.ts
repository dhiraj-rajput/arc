import { useCallback, useEffect, useRef, useState } from "react";
import type {
  ContactPresence,
  ContactSummary,
  ContactsListResult,
  ContactsPresenceResult,
  OfferItem,
  OffersListResult,
  TransferListItem,
  TransfersListResult,
} from "../generated/ipc.js";
import type { IpcConnectionLike } from "../runtime.js";

/** What the screens show; the daemon is the only source of truth. */
export interface DaemonSnapshot {
  transfers: TransferListItem[];
  offers: OfferItem[];
  contacts: ContactSummary[];
  /** Keyed by contact fingerprint. */
  presence: Record<string, ContactPresence>;
  /** The latest failure to reach the daemon, cleared by the next good reply. */
  error: string | undefined;
  /** False until the first reply, so screens can say "loading" instead of "nothing here". */
  loaded: boolean;
}

const EMPTY: DaemonSnapshot = {
  transfers: [],
  offers: [],
  contacts: [],
  presence: {},
  error: undefined,
  loaded: false,
};

const EVENT_PREFIXES = ["transfer.", "offer.", "route.", "pair.", "contact."];

/** Events arrive in bursts while a transfer runs, so refreshes are batched. */
const REFRESH_DELAY_MS = 200;
const PRESENCE_EVERY_MS = 20_000;

function reason(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Keeps a snapshot of the daemon up to date from a poll plus its notifications. */
export function useDaemon(
  conn: IpcConnectionLike,
  pollMs = 2_000,
): { snapshot: DaemonSnapshot; refresh: () => void } {
  const [snapshot, setSnapshot] = useState<DaemonSnapshot>(EMPTY);
  const load = useRef<() => void>(() => undefined);

  useEffect(() => {
    let stopped = false;
    let pending: NodeJS.Timeout | undefined;

    const loadLists = async () => {
      const [transfers, offers, contacts] = await Promise.allSettled([
        conn.call<TransfersListResult>("transfers.list"),
        conn.call<OffersListResult>("offers.list"),
        conn.call<ContactsListResult>("contacts.list"),
      ]);
      if (stopped) {
        return;
      }
      const failed = [transfers, offers, contacts].find((r) => r.status === "rejected");
      setSnapshot((prev) => ({
        ...prev,
        transfers: transfers.status === "fulfilled" ? transfers.value.transfers : prev.transfers,
        offers: offers.status === "fulfilled" ? offers.value.offers : prev.offers,
        contacts: contacts.status === "fulfilled" ? contacts.value.contacts : prev.contacts,
        error: failed?.status === "rejected" ? reason(failed.reason) : undefined,
        loaded: true,
      }));
    };

    const loadPresence = async () => {
      try {
        const result = await conn.call<ContactsPresenceResult>("contacts.presence", {
          timeoutSecs: 2,
        });
        if (!stopped) {
          const presence = Object.fromEntries(result.contacts.map((c) => [c.fingerprint, c]));
          setSnapshot((prev) => ({ ...prev, presence }));
        }
      } catch {
        // Presence is a nicety; the lists already report a broken connection.
      }
    };

    const schedule = () => {
      if (pending) {
        return;
      }
      pending = setTimeout(() => {
        pending = undefined;
        void loadLists();
      }, REFRESH_DELAY_MS);
    };

    load.current = schedule;
    void loadLists();
    void loadPresence();
    const poll = setInterval(() => void loadLists(), pollMs);
    const presenceTimer = setInterval(() => void loadPresence(), PRESENCE_EVERY_MS);
    const unsubscribe = conn.onNotification((notification) => {
      if (EVENT_PREFIXES.some((prefix) => notification.method.startsWith(prefix))) {
        schedule();
      }
    });

    return () => {
      stopped = true;
      unsubscribe();
      clearInterval(poll);
      clearInterval(presenceTimer);
      if (pending) {
        clearTimeout(pending);
      }
    };
  }, [conn, pollMs]);

  const refresh = useCallback(() => load.current(), []);
  return { snapshot, refresh };
}
