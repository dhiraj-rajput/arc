import { useCallback, useEffect, useRef, useState } from "react";
import { IpcError } from "../ipc-error.js";
import type {
  ContactPresence,
  ContactSummary,
  ContactsListResult,
  ContactsPresenceResult,
  OfferItem,
  OffersListResult,
  TransferListItem,
  TransfersListResult,
} from "../ipc-types.js";
import { errMessage, type IpcConnectionLike } from "../runtime.js";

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

function isDisconnectError(err: unknown): boolean {
  if (err instanceof IpcError) {
    return err.code === "CLOSED" || err.code === "CONNECTION_FAILED";
  }
  return /closed|EPIPE|ECONNRESET|ECONNREFUSED/i.test(errMessage(err));
}

/** Keeps a snapshot of the daemon up to date from a poll plus its notifications, reconnecting if closed. */
export function useDaemon(
  initialConn: IpcConnectionLike,
  pollMs = 2_000,
  reconnect?: () => Promise<IpcConnectionLike>,
): { snapshot: DaemonSnapshot; conn: IpcConnectionLike; refresh: () => void } {
  const [snapshot, setSnapshot] = useState<DaemonSnapshot>(EMPTY);
  const [activeConn, setActiveConn] = useState<IpcConnectionLike>(initialConn);
  const load = useRef<() => void>(() => undefined);
  const contactCount = useRef(0);
  const ownedConn = useRef<IpcConnectionLike | undefined>(undefined);

  useEffect(() => {
    setActiveConn(initialConn);
  }, [initialConn]);

  useEffect(() => {
    let stopped = false;
    let loading = false;
    let queued = false;
    let reconnecting = false;
    let pending: NodeJS.Timeout | undefined;

    const tryReconnect = async (): Promise<boolean> => {
      if (!reconnect || reconnecting || stopped) {
        return false;
      }
      reconnecting = true;
      try {
        const next = await reconnect();
        if (stopped) {
          next.close();
          return false;
        }
        if (ownedConn.current && ownedConn.current !== initialConn) {
          ownedConn.current.close();
        }
        ownedConn.current = next;
        setActiveConn(next);
        return true;
      } catch {
        return false;
      } finally {
        reconnecting = false;
      }
    };

    const loadLists = async () => {
      if (stopped) {
        return;
      }
      if (loading) {
        queued = true;
        return;
      }
      loading = true;
      try {
        const [transfers, offers, contacts] = await Promise.allSettled([
          activeConn.call<TransfersListResult>("transfers.list"),
          activeConn.call<OffersListResult>("offers.list"),
          activeConn.call<ContactsListResult>("contacts.list"),
        ]);
        if (stopped) {
          return;
        }
        if (contacts.status === "fulfilled") {
          contactCount.current = contacts.value.contacts.length;
        }
        const failed = [transfers, offers, contacts].find((r) => r.status === "rejected");
        setSnapshot((prev) => ({
          ...prev,
          transfers: transfers.status === "fulfilled" ? transfers.value.transfers : prev.transfers,
          offers: offers.status === "fulfilled" ? offers.value.offers : prev.offers,
          contacts: contacts.status === "fulfilled" ? contacts.value.contacts : prev.contacts,
          error: failed?.status === "rejected" ? errMessage(failed.reason) : undefined,
          loaded: true,
        }));
        if (failed?.status === "rejected" && isDisconnectError(failed.reason)) {
          await tryReconnect();
        }
      } finally {
        loading = false;
        if (queued && !stopped) {
          queued = false;
          void loadLists();
        }
      }
    };

    const loadPresence = async () => {
      if (stopped || contactCount.current === 0) {
        return;
      }
      try {
        const result = await activeConn.call<ContactsPresenceResult>("contacts.presence", {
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
    void loadLists().then(() => loadPresence());
    const poll = setInterval(() => void loadLists(), pollMs);
    const presenceTimer = setInterval(() => void loadPresence(), PRESENCE_EVERY_MS);
    const unsubscribe = activeConn.onNotification((notification) => {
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
  }, [activeConn, initialConn, pollMs, reconnect]);

  useEffect(() => {
    return () => {
      if (ownedConn.current && ownedConn.current !== initialConn) {
        ownedConn.current.close();
        ownedConn.current = undefined;
      }
    };
  }, [initialConn]);

  const refresh = useCallback(() => load.current(), []);
  return { snapshot, conn: activeConn, refresh };
}
