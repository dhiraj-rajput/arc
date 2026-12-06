//! Key confirmation MACs and the spoken security words.

pub(super) const CONFIRM_DOMAIN_INIT: &[u8] = b"arc/pair/confirm-initiator/v1";

pub(super) const CONFIRM_DOMAIN_RESP: &[u8] = b"arc/pair/confirm-responder/v1";

const SAS_DOMAIN: &[u8] = b"arc/pair/sas/v1";

/// PGp-inspired 256-word clear spoken dictionary for 4-word SAS comparison (§4.2).
const SAS_WORDS: [&str; 256] = [
    "acorn", "amber", "anchor", "apple", "apron", "arctic", "arrow", "atlas", "august", "autumn",
    "badge", "bamboo", "banjo", "barley", "barrel", "basil", "basket", "beacon", "beaver", "bison",
    "blazer", "bloom", "boulder", "breeze", "bridge", "bronze", "brook", "bucket", "cactus",
    "camel", "candle", "canyon", "carbon", "carpet", "carrot", "castle", "cedar", "celery",
    "chalk", "cherry", "chisel", "cider", "circle", "citrus", "clamor", "clever", "cliff", "clock",
    "clover", "cobble", "cocoa", "comet", "compass", "copper", "coral", "cotton", "crater",
    "creek", "cricket", "crown", "crystal", "daisy", "dancer", "delta", "desert", "diamond",
    "dolphin", "donkey", "dragon", "driver", "eagle", "ember", "emerald", "engine", "falcon",
    "feather", "fender", "fern", "fiddle", "filter", "finches", "fjord", "flame", "flannel",
    "flicker", "flint", "flower", "forest", "fossil", "foxglove", "frame", "frost", "galaxy",
    "garden", "garlic", "gazelle", "gecko", "ginger", "glacier", "glider", "globe", "gopher",
    "granite", "grape", "gravel", "griffin", "groove", "guitar", "hammer", "harbor", "harvest",
    "hazel", "helmet", "heron", "hickory", "hollow", "honey", "horizon", "hornet", "hunter",
    "igloo", "indigo", "insect", "island", "ivory", "jacket", "jaguar", "jasper", "javelin",
    "jelly", "juniper", "kayak", "kettle", "kestrel", "kitchen", "kitten", "knuckle", "koala",
    "ladder", "lagoon", "lantern", "larch", "laurel", "ledger", "lemon", "leopard", "lichen",
    "lilac", "linden", "lizard", "lobster", "locket", "locust", "lotus", "lumber", "magnet",
    "magpie", "mango", "mantis", "maple", "marble", "marmot", "meadow", "melon", "meteor",
    "mineral", "minnow", "mirror", "mitten", "monkey", "monsoon", "mortar", "mosaic", "mossy",
    "muffin", "mulberry", "mustard", "narwhal", "nectar", "needle", "nettle", "nickel", "nimbus",
    "noodle", "nutmeg", "oasis", "obsidian", "ocelot", "octave", "octopus", "olive", "onion",
    "opal", "orange", "orchard", "orchid", "oriole", "osprey", "otter", "outlet", "oyster",
    "paddle", "panda", "panther", "papaya", "parade", "parcel", "parrot", "parsley", "pebble",
    "pelican", "pencil", "pepper", "falconet", "picnic", "pigeon", "pillar", "pinecone", "pioneer",
    "pirate", "planet", "plover", "plumage", "pocket", "pollen", "poncho", "poplar", "porch",
    "portal", "possum", "potato", "prairie", "pretzel", "puffin", "pulley", "pumpkin", "pyramid",
    "python", "quail", "quartz", "quiver", "rabbit", "raccoon", "radish", "rafter", "rainbow",
    "raisin", "raptor", "raven", "redwood", "ripple", "river", "robin", "rocket", "rooster",
    "rosebud",
];

pub(super) fn compute_confirm_mac(
    domain: &[u8],
    key: &[u8; 32],
    session_id: &[u8; 16],
    init_record: &[u8],
    resp_record: &[u8],
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(key);
    hasher.update(domain);
    hasher.update(session_id);
    let init_len = u32::try_from(init_record.len()).unwrap_or(u32::MAX);
    hasher.update(&init_len.to_le_bytes());
    hasher.update(init_record);
    let resp_len = u32::try_from(resp_record.len()).unwrap_or(u32::MAX);
    hasher.update(&resp_len.to_le_bytes());
    hasher.update(resp_record);
    *hasher.finalize().as_bytes()
}

/// Derives four deterministic human-readable SAS words from the `CPace` key and transcript session ID.
#[must_use]
pub fn derive_sas_words(key: &[u8; 32], session_id: &[u8; 16]) -> [String; 4] {
    let mut hasher = blake3::Hasher::new_keyed(key);
    hasher.update(SAS_DOMAIN);
    hasher.update(session_id);
    let hash = hasher.finalize();
    let bytes = hash.as_bytes();
    [
        SAS_WORDS[usize::from(bytes[0])].to_owned(),
        SAS_WORDS[usize::from(bytes[1])].to_owned(),
        SAS_WORDS[usize::from(bytes[2])].to_owned(),
        SAS_WORDS[usize::from(bytes[3])].to_owned(),
    ]
}
