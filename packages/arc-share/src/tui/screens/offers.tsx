import { Box, Text, useInput } from "ink";
import { useState } from "react";
import { formatBytes, formatEta } from "../../format.js";
import type { OfferManifestResult } from "../../generated/ipc.js";
import { useSelection } from "../list-keys.js";
import type { ScreenProps } from "../types.js";
import { clean, Empty, Row } from "../widgets.js";

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export function OffersScreen(props: ScreenProps) {
  const { snapshot, conn, active, say, refresh } = props;
  const { offers, loaded } = snapshot;
  const [manifest, setManifest] = useState<OfferManifestResult | undefined>();
  const selected = useSelection(offers.length, active && manifest === undefined);
  const current = offers[selected];

  const respond = async (
    method: "offers.accept" | "offers.decline",
    offerId: string,
    selection?: number[],
  ) => {
    try {
      await conn.call(method, { offerId, ...(selection ? { selection } : {}) });
      say(method === "offers.accept" ? "Accepted. The download is starting." : "Declined.");
    } catch (err) {
      say(`${method} failed: ${message(err)}`);
    }
    setManifest(undefined);
    refresh();
  };

  const openManifest = async (offerId: string) => {
    try {
      setManifest(await conn.call<OfferManifestResult>("offers.manifest", { offerId }));
    } catch (err) {
      say(`offers.manifest failed: ${message(err)}`);
    }
  };

  useInput(
    (input) => {
      if (!current) {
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
    { isActive: active && manifest === undefined },
  );

  if (manifest) {
    return (
      <Chooser
        manifest={manifest}
        active={active}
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
  return (
    <Box flexDirection="column">
      {offers.map((offer, index) => (
        <Box key={offer.offerId} flexDirection="column" marginBottom={1}>
          <Row selected={index === selected}>
            {clean(offer.fromLabel, "unknown sender")} offers {offer.fileCount}{" "}
            {offer.fileCount === 1 ? "file" : "files"} ({formatBytes(offer.totalBytes)})
          </Row>
          {index === selected && (
            <Box flexDirection="column" paddingLeft={4}>
              {offer.topNames.map((name) => (
                <Text key={name}>{clean(name)}</Text>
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
      ))}
    </Box>
  );
}

/** Lets the receiver take only some of the files an offer lists. */
function Chooser(props: {
  manifest: OfferManifestResult;
  active: boolean;
  onCancel: () => void;
  onAccept: (selection: number[]) => void;
  say: (text: string) => void;
}) {
  const { manifest } = props;
  const [marked, setMarked] = useState<Set<number>>(
    () => new Set(manifest.names.map((_, index) => index)),
  );
  const cursor = useSelection(manifest.names.length, props.active);

  useInput(
    (input, key) => {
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
    },
    { isActive: props.active },
  );

  return (
    <Box flexDirection="column">
      <Text bold>
        Files from {clean(manifest.fromLabel, "unknown sender")} ({manifest.fileCount} in total,{" "}
        {formatBytes(manifest.totalBytes)})
      </Text>
      {manifest.names.map((name, index) => (
        <Row key={`${index}-${name}`} selected={index === cursor}>
          {marked.has(index) ? "[x]" : "[ ]"} {clean(name)}
        </Row>
      ))}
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
