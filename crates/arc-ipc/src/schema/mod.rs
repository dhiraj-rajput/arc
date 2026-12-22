//! JSON-RPC 2.0 schema types, exported with `ts-rs` and re-exported by
//! `packages/arc-share/src/ipc-types.ts`.

#[cfg(feature = "ts-export")]
use std::fmt::Write as _;
#[cfg(feature = "ts-export")]
use std::fs;
#[cfg(feature = "ts-export")]
use std::path::{Path, PathBuf};

#[cfg(feature = "ts-export")]
use ts_rs::{Config, TS};

#[cfg(feature = "ts-export")]
use crate::error::IpcError;

mod contacts;
mod daemon;
mod diagnostics;
mod envelope;
mod history;
mod offers;
mod pairing;
mod phase5;
mod transfer;

pub use contacts::*;
pub use daemon::*;
pub use diagnostics::*;
pub use envelope::*;
pub use history::*;
pub use offers::*;
pub use pairing::*;
pub use phase5::*;
pub use transfer::*;

/// Exports all `arc-ipc` TypeScript bindings into `target_file` atomically via a temporary directory.
///
/// Using an isolated temporary export directory inside a single call avoids `ts-rs`'s global
/// in-process `EXPORT_PATHS` overwrite behavior when `cargo nextest` spawns separate test processes.
#[cfg(feature = "ts-export")]
pub fn export_ts_bindings(target_file: &Path) -> Result<PathBuf, IpcError> {
    let parent = target_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // nosemgrep: rust.lang.security.temp-dir.temp-dir
    let staging_dir = std::env::temp_dir().join(format!("arc-ipc-ts-export-{pid}-{nanos}"));
    fs::create_dir_all(&staging_dir)?;

    let cfg = Config::new().with_out_dir(&staging_dir);
    let export_result = export_all_types(&cfg);

    let generated_path = staging_dir.join("ipc.ts");
    let content_res = export_result.and_then(|()| {
        fs::read_to_string(&generated_path).map_err(|e| IpcError::TsExport(e.to_string()))
    });
    let _ = fs::remove_dir_all(&staging_dir);
    let mut content = content_res?;

    // Append protocol version constant matching `ipc-types.ts`.
    if !content.contains("export const IPC_PROTOCOL_VERSION") {
        let _ = writeln!(
            content,
            "\nexport const IPC_PROTOCOL_VERSION = {IPC_PROTOCOL_VERSION} as const;"
        );
    }

    let tmp_target = parent.join(format!(".ipc.ts.tmp.{pid}.{nanos}"));
    fs::write(&tmp_target, content.as_bytes())?;
    fs::rename(&tmp_target, target_file)?;

    Ok(target_file.to_path_buf())
}

#[cfg(feature = "ts-export")]
fn export_all_types(cfg: &Config) -> Result<(), IpcError> {
    macro_rules! export_one {
        ($ty:ty) => {
            <$ty as TS>::export_all(cfg).map_err(|e| IpcError::TsExport(e.to_string()))?;
        };
    }

    export_one!(JsonRpcId);
    export_one!(JsonRpcRequest<ts_rs::Dummy>);
    export_one!(JsonRpcError);
    export_one!(JsonRpcSuccessResponse<ts_rs::Dummy>);
    export_one!(JsonRpcErrorResponse);
    export_one!(JsonRpcResponse<ts_rs::Dummy>);
    export_one!(JsonRpcNotification<ts_rs::Dummy>);
    export_one!(HandshakeParams);
    export_one!(Handshake);
    export_one!(SendParams);
    export_one!(SendState);
    export_one!(SendResult);
    export_one!(GetParams);
    export_one!(GetResult);
    export_one!(RecvParams);
    export_one!(RecvResult);
    export_one!(DoctorCheckStatus);
    export_one!(DoctorCheck);
    export_one!(DoctorParams);
    export_one!(DoctorResult);
    export_one!(StatusResult);
    export_one!(ShutdownResult);
    export_one!(TransferProgressEvent);
    export_one!(RouteChangedEvent);
    export_one!(TransferDoneEvent);
    export_one!(VerifyParams);
    export_one!(VerifyResult);
    export_one!(BenchmarkParams);
    export_one!(BenchmarkRunMetrics);
    export_one!(BenchmarkResult);
    export_one!(ApprovalItem);
    export_one!(ApprovalsListResult);
    export_one!(ApprovalRespondParams);
    export_one!(ApprovalRespondResult);
    export_one!(HistoryParams);
    export_one!(HistoryEntry);
    export_one!(HistoryResult);
    export_one!(TransferControlParams);
    export_one!(TransferControlResult);
    export_one!(WhoamiResult);
    export_one!(PairStartParams);
    export_one!(PairStartResult);
    export_one!(PairStatusResult);
    export_one!(PairJoinParams);
    export_one!(PairJoinResult);
    export_one!(PairConfirmParams);
    export_one!(PairConfirmResult);
    export_one!(ContactSummary);
    export_one!(ContactsListResult);
    export_one!(ContactTrustParams);
    export_one!(ContactRevokeParams);
    export_one!(ContactRevokeResult);
    export_one!(OfferItem);
    export_one!(OfferChangedEvent);
    export_one!(OffersListResult);
    export_one!(OfferRespondParams);
    export_one!(DaemonServiceParams);
    export_one!(DaemonServiceResult);
    export_one!(EventsReplayParams);
    export_one!(EventsReplayResult);
    export_one!(TransferListItem);
    export_one!(TransfersListResult);
    export_one!(OfferManifestParams);
    export_one!(OfferManifestResult);
    export_one!(ConfigGetParams);
    export_one!(ConfigGetResult);
    export_one!(ConfigSetParams);
    export_one!(ConfigSetResult);
    export_one!(ContactsPresenceParams);
    export_one!(ContactPresence);
    export_one!(ContactsPresenceResult);
    export_one!(PairChangedEvent);
    Ok(())
}

#[cfg(all(test, feature = "ts-export"))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn normalize_newlines(s: &str) -> String {
        s.replace("\r\n", "\n")
    }

    #[test]
    fn export_ipc_ts_bindings() {
        let checked_in = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packages/arc-share/src/generated/ipc.ts");
        let update_in_place = std::env::var("ARC_UPDATE_IPC_TS").as_deref() == Ok("1");

        let text = if update_in_place {
            let written = export_ts_bindings(&checked_in).expect("ts-rs export should succeed");
            fs::read_to_string(&written).expect("generated ipc.ts must be readable")
        } else {
            let tmp = tempfile::tempdir().expect("tempdir for drift check");
            let out = tmp.path().join("ipc.ts");
            let written = export_ts_bindings(&out).expect("ts-rs export should succeed");
            let generated = fs::read_to_string(&written).expect("generated ipc.ts readable");
            let existing = fs::read_to_string(&checked_in).expect(
                "checked-in generated/ipc.ts must exist; set ARC_UPDATE_IPC_TS=1 to regenerate",
            );
            assert_eq!(
                normalize_newlines(&generated),
                normalize_newlines(&existing),
                "packages/arc-share/src/generated/ipc.ts drifted; run with ARC_UPDATE_IPC_TS=1"
            );
            generated
        };

        assert!(text.contains("export type Handshake ="));
        assert!(text.contains("export type SendParams ="));
        assert!(text.contains("export type StatusResult ="));
        assert!(text.contains("export type ShutdownResult ="));
        assert!(text.contains("export type TransferProgressEvent ="));
        assert!(text.contains("export type TransferDoneEvent ="));
        assert!(text.contains("export type VerifyParams ="));
        assert!(text.contains("export type VerifyResult ="));
        assert!(text.contains("export type BenchmarkParams ="));
        assert!(text.contains("export type BenchmarkRunMetrics ="));
        assert!(text.contains("export type BenchmarkResult ="));
        assert!(text.contains("export type ApprovalItem ="));
        assert!(text.contains("export type ApprovalsListResult ="));
        assert!(text.contains("export type ApprovalRespondParams ="));
        assert!(text.contains("export type ApprovalRespondResult ="));
        assert!(text.contains("export type HistoryParams ="));
        assert!(text.contains("export type HistoryEntry ="));
        assert!(text.contains("export type HistoryResult ="));
        assert!(text.contains("export type DoctorParams ="));
        assert!(text.contains("export type RouteChangedEvent ="));
        assert!(text.contains("export type TransferControlParams ="));
        assert!(text.contains("export type TransferControlResult ="));
        assert!(text.contains("export type WhoamiResult ="));
        assert!(text.contains("export type PairJoinResult ="));
        assert!(text.contains("export type ContactTrustParams ="));
        assert!(text.contains("export type OffersListResult ="));
        assert!(text.contains("export type DaemonServiceResult ="));
        assert!(text.contains("export type EventsReplayResult ="));
        assert!(text.contains("export type TransferListItem ="));
        assert!(text.contains("export type TransfersListResult ="));
        assert!(text.contains("export type OfferManifestParams ="));
        assert!(text.contains("export type OfferManifestResult ="));
        assert!(text.contains("export type ConfigGetParams ="));
        assert!(text.contains("export type ConfigGetResult ="));
        assert!(text.contains("export type ConfigSetParams ="));
        assert!(text.contains("export type ConfigSetResult ="));
        assert!(text.contains("export type ContactsPresenceParams ="));
        assert!(text.contains("export type ContactPresence ="));
        assert!(text.contains("export type ContactsPresenceResult ="));
        assert!(text.contains("export type PairChangedEvent ="));
    }
}
