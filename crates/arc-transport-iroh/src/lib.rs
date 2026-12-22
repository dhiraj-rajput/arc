//! `iroh` 1.x + `iroh-blobs` + mDNS transport and data-plane adapter for `arc-core`.

mod approval;
mod config;
mod control;
mod doctor;
mod error;
mod helpers;
mod plane;
pub mod telemetry;
mod throttle;
mod trait_impls;
mod transport;
mod transport_telemetry;
mod upload;

pub use crate::approval::PendingApproval;
pub use crate::config::{
    CongestionControllerKind, DEFAULT_CONNECT_TIMEOUT, IrohConfig, MdnsMode, NetworkMode,
    SEND_WND_64_MIB, STREAM_RWND_32_MIB,
};
pub use crate::error::TransportError;
pub use crate::plane::MAX_CONCURRENT_SMALL_IMPORTS;
pub use crate::telemetry as path_telemetry;
pub use crate::telemetry::{
    InterfaceSummary, PathInfoSnapshot, PathTelemetry, RouteKind, RouteTransition,
    classify_interface_addrs, path_info_from_connection, path_telemetry, telemetry_from_connection,
};
pub use crate::throttle::{BandwidthLimiter, effective_rate};
pub use crate::transport::IrohTransport;
