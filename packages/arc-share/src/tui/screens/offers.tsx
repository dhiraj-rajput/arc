import { Box, Text, useInput } from "ink";
import { useEffect, useRef, useState } from "react";
import { formatBytes, formatEta } from "../../format.js";
import type { OfferManifestResult } from "../../ipc-types.js";
import { errMessage, NO_TIMEOUT } from "../../runtime.js";
import { useSelection } from "../list-keys.js";
import type { ScreenProps } from "../types.js";
import { clean, Empty, Row, ScrollHint, useViewport } from "../widgets.js";

export function OffersScreen(props: ScreenProps) {
  const { snapshot, conn, say, refresh, setCapture } = props;
  const { offers, loaded } = snapshot;
  const [manifest, setManifest] = useState<OfferManifestResult | undefined>();
  const [inFlight, setInFlight] = useState(false);
  const busyRef = useRef(false);
  const mountedRef = useRef(true);
  const selected = useSelection(offers.length, manifest === undefined && !inFlight);
  const current = offers[selected];
  const view = useViewport(offers.length, selected, 3);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    setCapture(manifest !== undefined);
    return () => setCapture(false);
  }, [manifest, setCapture]);

  const respond = async (
    method: "offers.accept" | "offers.decline",
    offerId: string,
    selection?: number[],
  ) => {
    if (busyRef.current) {
      return;
    }
    busyRef.current = true;
    setInFlight(true);
    setManifest(undefined);
    if (method === "offers.accept") {
      say("Accepting offer…");
    }
    try {
      await conn.call(
        method,
        { offerId, ...(selection ? { selection } : {}) },
        method === "offers.accept" ? NO_TIMEOUT : undefined,
      );
      if (mountedRef.current) {
        say(method === "offers.accept" ? "Accepted. The download is starting." : "Declined.");
      }
    } catch (err) {
      if (mountedRef.current) {
        say(`${method} failed: ${errMessage(err)}`);
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setInFlight(false);
        refresh();
      }
    }
  };

  const openManifest = async (offerId: string) => {
    if (busyRef.current) {
      return;
    }
    busyRef.current = true;
    setInFlight(true);
    try {
      const result = await conn.call<OfferManifestResult>("offers.manifest", { offerId });
      if (mountedRef.current) {
        setManifest(result);
      }
    } catch (err) {
      if (mountedRef.current) {
        say(`offers.manifest failed: ${errMessage(err)}`);
      }
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setInFlight(false);
      }
    }
  };

  useInput(
    (input) => {
      if (!current || inFlight) {
        return;
      }
      if (input === "a") {
        void respond("offers.accept", current.offerId);
      } else if (input === "d") {
        void respond("offers.decline", current.offerId);
      } else if (input === "s") {
        void openManifest(current.offerId);
      }
    },
    { isActive: manifest === undefined && !inFlight },
  );

  if (manifest) {
    return (
      <Chooser
        manifest={manifest}
        onCancel={() => setManifest(undefined)}
        onAccept={(selection) => void respond("offers.accept", manifest.offerId, selection)}
        say={say}
      />
    );
  }
  if (offers.length === 0) {
    return <Empty loaded={loaded} text="No offers are waiting." />;
  }
  const now = Math.floor(Date.now() / 1000);
  const visible = offers.slice(view.start, view.end);
  return (
    <Box flexDirection="column">
      <ScrollHint count={view.above} direction="up" />
      {visible.map((offer, offset) => {
        const index = view.start + offset;
        return (
          <Box key={offer.offerId} flexDirection="column" marginBottom={1}>
            <Row selected={index === selected}>
              {clean(offer.fromLabel, "unknown sender")} offers {offer.fileCount}{" "}
              {offer.fileCount === 1 ? "file" : "files"} ({formatBytes(offer.totalBytes)})
            </Row>
            {index === selected && (
              <Box flexDirection="column" paddingLeft={4}>
                {offer.topNames.map((name, nameIndex) => (
                  <Text key={`${nameIndex}-${name}`}>{clean(name)}</Text>
                ))}
                {offer.fileCount > offer.topNames.length && (
                  <Text dimColor>and {offer.fileCount - offer.topNames.length} more</Text>
                )}
                {offer.note ? <Text italic>“{clean(offer.note)}”</Text> : null}
                <Text dimColor>
                  {offer.expiresAtUnix > now
                    ? `expires in ${formatEta(offer.expiresAtUnix - now)}`
                    : "expired"}
                </Text>
              </Box>
            )}
          </Box>
        );
      })}
      <ScrollHint count={view.below} direction="down" />
    </Box>
  );
}

/** Lets the receiver take only some of the files an offer lists. */
function Chooser(props: {
  manifest: OfferManifestResult;
  onCancel: () => void;
  onAccept: (selection: number[]) => void;
  say: (text: string) => void;
}) {
  const { manifest } = props;
  const [marked, setMarked] = useState<Set<number>>(
    () => new Set(manifest.names.map((_, index) => index)),
  );
  const cursor = useSelection(manifest.names.length, true);
  const view = useViewport(manifest.names.length, cursor, 1, 11);

  useInput((input, key) => {
    if (key.escape) {
      props.onCancel();
    } else if (input === " ") {
      setMarked((previous) => {
        const next = new Set(previous);
        if (!next.delete(cursor)) {
          next.add(cursor);
        }
        return next;
      });
    } else if (input === "a") {
      setMarked(new Set(manifest.names.map((_, index) => index)));
    } else if (key.return) {
      if (marked.size === 0) {
        props.say("Mark at least one file, or press Esc to go back.");
      } else {
        props.onAccept([...marked].sort((a, b) => a - b));
      }
    }
  });

  const visible = manifest.names.slice(view.start, view.end);
  return (
    <Box flexDirection="column">
      <Text bold>
        Files from {clean(manifest.fromLabel, "unknown sender")} ({manifest.fileCount} in total,{" "}
        {formatBytes(manifest.totalBytes)})
      </Text>
      <ScrollHint count={view.above} direction="up" />
      {visible.map((name, offset) => {
        const index = view.start + offset;
        return (
          <Row key={`${index}-${name}`} selected={index === cursor}>
            {marked.has(index) ? "[x]" : "[ ]"} {clean(name)}
          </Row>
        );
      })}
      <ScrollHint count={view.below} direction="down" />
      {manifest.namesComplete ? null : (
        <Text dimColor>
          The sender listed only {manifest.names.length} of {manifest.fileCount} names; you can pick
          among those.
        </Text>
      )}
      <Box marginTop={1}>
        <Text dimColor>Space mark · a mark all · Enter accept the marked files · Esc back</Text>
      </Box>
    </Box>
  );
}
