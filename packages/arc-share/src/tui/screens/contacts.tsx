import { Box, Text } from "ink";
import { useSelection } from "../list-keys.js";
import type { ScreenProps } from "../types.js";
import { clean, Dot, Empty, Row } from "../widgets.js";

export function ContactsScreen({ snapshot, active }: ScreenProps) {
  const { contacts, presence, loaded } = snapshot;
  const selected = useSelection(contacts.length, active);

  if (contacts.length === 0) {
    return <Empty loaded={loaded} text="No contacts yet. Pair with someone using `arc pair`." />;
  }
  return (
    <Box flexDirection="column">
      {contacts.map((contact, index) => {
        const seen = presence[contact.fingerprint];
        return (
          <Box key={contact.fingerprint} flexDirection="column">
            <Row selected={index === selected}>
              <Dot online={seen ? seen.presence === "online" : undefined} />{" "}
              {clean(contact.displayName, contact.handle)}{" "}
              <Text dimColor>
                {clean(contact.handle)} · {clean(contact.trustMode)}
                {contact.fullyTrusted ? " · fully trusted" : ""}
              </Text>
            </Row>
            {index === selected && (
              <Box flexDirection="column" paddingLeft={4}>
                <Text dimColor>fingerprint {clean(contact.fingerprint)}</Text>
                <Text dimColor>
                  {contact.deviceCount} {contact.deviceCount === 1 ? "device" : "devices"}
                  {seen?.route ? ` · ${clean(seen.route)}` : ""}
                  {seen?.rttMs === undefined ? "" : ` · ${Math.round(seen.rttMs)} ms`}
                </Text>
              </Box>
            )}
          </Box>
        );
      })}
    </Box>
  );
}
