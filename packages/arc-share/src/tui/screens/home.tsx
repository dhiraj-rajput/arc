import { Box, Text } from "ink";
import { formatBytes, percent } from "../../format.js";
import { isTransferTerminal } from "../../runtime.js";
import type { ScreenProps } from "../types.js";
import { Bar, clean, Dot, Empty, Panel } from "../widgets.js";

const SHOWN = 5;

export function HomeScreen({ snapshot }: ScreenProps) {
  const { contacts, offers, transfers, presence, loaded } = snapshot;
  const running = transfers.filter((t) => !isTransferTerminal(t.state));
  return (
    <Box flexDirection="column">
      <Panel title={`Contacts (${contacts.length})`}>
        {contacts.length === 0 ? (
          <Empty loaded={loaded} text="No contacts yet. Pair with someone using `arc pair`." />
        ) : (
          contacts.slice(0, SHOWN).map((contact) => {
            const seen = presence[contact.fingerprint];
            return (
              <Text key={contact.fingerprint}>
                <Dot online={seen ? seen.presence === "online" : undefined} />{" "}
                {clean(contact.displayName, contact.handle)}
                <Text dimColor>
                  {" "}
                  {clean(contact.handle)}
                  {seen?.route ? ` · ${clean(seen.route)}` : ""}
                </Text>
              </Text>
            );
          })
        )}
      </Panel>
      <Panel title={`Waiting for you (${offers.length})`}>
        {offers.length === 0 ? (
          <Empty loaded={loaded} text="No offers are waiting." />
        ) : (
          offers.slice(0, SHOWN).map((offer) => (
            <Text key={offer.offerId}>
              {clean(offer.fromLabel, "unknown sender")} offers {offer.fileCount}{" "}
              {offer.fileCount === 1 ? "file" : "files"}
              <Text dimColor> ({formatBytes(offer.totalBytes)})</Text>
            </Text>
          ))
        )}
      </Panel>
      <Panel title={`Transfers (${running.length} running)`}>
        {transfers.length === 0 ? (
          <Empty loaded={loaded} text="Nothing is being transferred." />
        ) : (
          transfers.slice(0, SHOWN).map((transfer) => (
            <Text key={transfer.transferId}>
              {transfer.direction === "out" ? "↑" : "↓"}{" "}
              <Bar
                fraction={percent(transfer.bytesTransferred, transfer.totalBytes) / 100}
                width={12}
              />{" "}
              {percent(transfer.bytesTransferred, transfer.totalBytes)}%{" "}
              <Text dimColor>{clean(transfer.state)}</Text>
            </Text>
          ))
        )}
      </Panel>
    </Box>
  );
}
