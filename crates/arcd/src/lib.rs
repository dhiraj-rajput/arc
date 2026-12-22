//! `arcd` daemon library wiring `arc-core`, `arc-safety`, `arc-storage`, `arc-ipc`, and `arc-transport-iroh`.

pub mod cli;
mod config;
pub mod env;
pub mod events;
pub mod identity;
mod inbound;
mod janitor;
mod pumps;
pub mod rpc;
mod server;
pub mod service;
mod settings;
mod startup;

use std::time::Duration;

pub use config::DaemonConfig;
use inbound::handle_incoming_wire_message;
use pumps::{
    BackgroundPumps, spawn_outbox_pump, spawn_route_pump, spawn_upload_pump, spawn_wire_pump,
};
use server::run_accept_loop;
pub use server::run_daemon;
pub use startup::{StartedDaemon, start_daemon, start_daemon_with_store};

const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const PUMP_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

const TMP_JANITOR_MAX_AGE_SECS: u64 = 86_400;
