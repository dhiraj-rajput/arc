//! Deterministic in-memory fake implementations for `arc-core` traits.

mod clock;
mod data_plane;
mod events;
mod fs;
mod transport;

pub use clock::FakeClock;
pub use data_plane::FakeDataPlane;
pub use events::RecordingEventSink;
pub use fs::FakeFs;
pub use transport::{FakeTransport, SentWire};
