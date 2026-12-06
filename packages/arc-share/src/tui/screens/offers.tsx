import { Box, Text, useInput } from "ink";
import { formatBytes, formatEta } from "../../format.js";
import { useSelection } from "../list-keys.js";
import type { ScreenProps } from "../types.js";
import { clean, Empty, Row } from "../widgets.js";

export function OffersScreen({ snapshot, conn, active, say, refresh }: ScreenProps) {
  const { offers, loaded } = snapshot;
  const selected = useSelection(offers.length, active);
  const current = offers[selected];

  const respond = async (method: "offers.accept" | "offers.decline", offerId: string) => {
    try {
      await conn.call(method, { offerId });
      say(method === "offers.accept" ? "Accepted. The download is starting." : "Declined.");
    } catch (err) {
      say(`${method} failed: ${err instanceof Error ? err.message : String(err)}`);
    }
    refresh();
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
      }
    },
    { isActive: active },
  );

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
