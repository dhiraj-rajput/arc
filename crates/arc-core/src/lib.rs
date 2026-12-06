#![forbid(unsafe_code)]
//! Pure transfer/offer state machine and trait boundaries.

pub mod engine;
pub mod error;
#[cfg(any(test, feature = "test-util"))]
pub mod fakes;
pub mod outbox;
pub mod policy;
pub mod state;
pub mod telemetry;
pub mod traits;

pub use arc_storage::{ArcStore, HistoryFile, HistoryRecord, HistoryStatus};
pub use engine::{
    ArcEngine, DISPLAY_WIDTH_CAP, GetOutcome, InterruptedDownload, OfferAction, SendOutcome,
    SendOutcomeState, UploadReport, VerifyOutcome, parse_endpoint_id,
};
pub use error::CoreError;
pub use outbox::{
    OUTBOX_BACKOFF_CAP_SECS, OUTBOX_BACKOFF_INITIAL_SECS, OUTBOX_DEFAULT_TTL_SECS, OutboxItem,
    OutboxQueue, next_backoff_secs,
};
pub use policy::{
    AutoAcceptRule, DEFAULT_MAX_OFFER_BYTES, DEFAULT_MAX_PENDING_OFFERS,
    DEFAULT_MAX_PENDING_PER_PEER, DEFAULT_UNKNOWN_PER_HOUR, PeerTrustSnapshot, PolicyConfig,
    PolicyDecision, PolicyEvalInput, QuietHours, UnknownRateLimiter, evaluate_offer_policy,
};
pub use state::{
    DECLINE_COOLDOWN_SECS, DEFAULT_OFFER_TTL_SECS, InboundInsertOutcome, MAX_PENDING_OFFERS,
    OfferDirection, OfferRecord, OfferState, PendingOfferStore, decode_hex, encode_hex,
};
pub use telemetry::{DEFAULT_EWMA_ALPHA, RateEstimator, TransferSnapshot};
pub use traits::{
    BoxFuture, Clock, CoreEvent, DataPlane, EndpointId, EventSink, FetchResult, Fs, OfferId,
    PreparedShare, ProbeCheck, ProbeStatus, ProgressFn, RealFs, RootHash, SystemClock, Transport,
};
