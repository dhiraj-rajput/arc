#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::too_many_lines
)]

//! Transfer list, offer manifest, settings, presence and pairing-event RPCs.

mod common;

use arc_ipc::{ContactsPresenceResult, TransfersListResult};
use common::{connect_and_handshake, rpc_raw, start_loopback_daemon};
use tempfile::TempDir;

#[tokio::test]
async fn settings_transfers_manifest_and_presence_rpcs() {
    let tmp = TempDir::new().unwrap();
    let daemon = start_loopback_daemon(tmp.path(), "p5").await;
    let (mut r, mut w) = connect_and_handshake(&daemon.ipc_path).await;

    // Settings: never written, then written, then a stale write is refused.
    let (got, _) = rpc_raw(
        &mut w,
        &mut r,
        2,
        "config.get",
        Some(serde_json::json!({"key":"ui.theme"})),
    )
    .await;
    assert_eq!(got["result"]["version"], 0);
    assert!(got["result"].get("value").is_none());
    let (set, _) = rpc_raw(
        &mut w,
        &mut r,
        3,
        "config.set",
        Some(serde_json::json!({"key":"ui.theme","value":"\"dark\"","expectedVersion":0})),
    )
    .await;
    assert_eq!(set["result"]["version"], 1);
    let (got, _) = rpc_raw(
        &mut w,
        &mut r,
        4,
        "config.get",
        Some(serde_json::json!({"key":"ui.theme"})),
    )
    .await;
    assert_eq!(got["result"]["value"], "\"dark\"");
    let (stale, _) = rpc_raw(
        &mut w,
        &mut r,
        5,
        "config.set",
        Some(serde_json::json!({"key":"ui.theme","value":"\"light\"","expectedVersion":0})),
    )
    .await;
    assert!(
        stale["error"]["message"]
            .as_str()
            .unwrap()
            .contains("changed since")
    );
    for (id, key, value) in [(6, "Bad Key", "1"), (7, "ok.key", "not json")] {
        let (bad, _) = rpc_raw(
            &mut w,
            &mut r,
            id,
            "config.set",
            Some(serde_json::json!({"key":key,"value":value,"expectedVersion":0})),
        )
        .await;
        assert!(bad.get("error").is_some(), "{key}/{value} must be refused");
    }

    // Nothing is transferring, nobody is paired, and unknown offers are refused.
    let (list, _) = rpc_raw(&mut w, &mut r, 8, "transfers.list", None).await;
    let list: TransfersListResult = serde_json::from_value(list["result"].clone()).unwrap();
    assert_eq!(list.transfers.len(), 0);
    let (pres, _) = rpc_raw(&mut w, &mut r, 9, "contacts.presence", None).await;
    let pres: ContactsPresenceResult = serde_json::from_value(pres["result"].clone()).unwrap();
    assert_eq!(pres.contacts.len(), 0);
    let (unknown, _) = rpc_raw(
        &mut w,
        &mut r,
        10,
        "offers.manifest",
        Some(serde_json::json!({"offerId":"00000000000000000000000000000000"})),
    )
    .await;
    assert!(
        unknown["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown offer")
    );

    drop((r, w));
    daemon.shutdown().await.unwrap();
}
