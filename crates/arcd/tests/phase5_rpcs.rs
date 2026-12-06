#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::too_many_lines
)]

//! Transfer list, offer manifest, settings, presence and pairing-event RPCs.

use arc_ipc::{
    ContactsPresenceResult, HandshakeParams, IPC_PROTOCOL_VERSION, LocalIpcStream,
    MAX_IPC_LINE_BYTES, TransfersListResult, read_bounded_line, write_json_line,
};
use arc_transport_iroh::{MdnsMode, NetworkMode};
use arcd::{DaemonConfig, start_daemon};
use tempfile::TempDir;
use tokio::io::BufReader;

type Reader = BufReader<tokio::io::ReadHalf<LocalIpcStream>>;
type Writer = tokio::io::WriteHalf<LocalIpcStream>;

async fn rpc(
    w: &mut Writer,
    r: &mut Reader,
    id: i64,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let req = serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
    write_json_line(w, &req).await.unwrap();
    loop {
        let line = read_bounded_line(r, MAX_IPC_LINE_BYTES)
            .await
            .unwrap()
            .expect("EOF");
        let val: serde_json::Value = serde_json::from_str(&line).unwrap();
        if val.get("id").and_then(serde_json::Value::as_i64) == Some(id) {
            return val;
        }
    }
}

#[tokio::test]
async fn settings_transfers_manifest_and_presence_rpcs() {
    let tmp = TempDir::new().unwrap();
    #[cfg(unix)]
    let ipc = tmp.path().join("p5.sock");
    #[cfg(windows)]
    let ipc = std::path::PathBuf::from(format!(r"\.\pipe\arc-p5-{}", std::process::id()));
    let daemon = start_daemon(DaemonConfig {
        mode: NetworkMode::LanOnly,
        data_dir: Some(tmp.path().join("data")),
        ipc_path: Some(ipc.clone()),
        mdns: MdnsMode::Off,
        loopback_only: true,
        ..DaemonConfig::default()
    })
    .await
    .unwrap();
    let (rd, mut w) = tokio::io::split(LocalIpcStream::connect(&ipc).await.unwrap());
    let mut r = BufReader::new(rd);
    let hs = serde_json::to_value(HandshakeParams {
        client_version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: IPC_PROTOCOL_VERSION,
    })
    .unwrap();
    rpc(&mut w, &mut r, 1, "handshake", hs).await;

    // Settings: never written, then written, then a stale write is refused.
    let got = rpc(
        &mut w,
        &mut r,
        2,
        "config.get",
        serde_json::json!({"key":"ui.theme"}),
    )
    .await;
    assert_eq!(got["result"]["version"], 0);
    assert!(got["result"].get("value").is_none());
    let set = rpc(
        &mut w,
        &mut r,
        3,
        "config.set",
        serde_json::json!({"key":"ui.theme","value":"\"dark\"","expectedVersion":0}),
    )
    .await;
    assert_eq!(set["result"]["version"], 1);
    let got = rpc(
        &mut w,
        &mut r,
        4,
        "config.get",
        serde_json::json!({"key":"ui.theme"}),
    )
    .await;
    assert_eq!(got["result"]["value"], "\"dark\"");
    let stale = rpc(
        &mut w,
        &mut r,
        5,
        "config.set",
        serde_json::json!({"key":"ui.theme","value":"\"light\"","expectedVersion":0}),
    )
    .await;
    assert!(
        stale["error"]["message"]
            .as_str()
            .unwrap()
            .contains("changed since")
    );
    for (id, key, value) in [(6, "Bad Key", "1"), (7, "ok.key", "not json")] {
        let bad = rpc(
            &mut w,
            &mut r,
            id,
            "config.set",
            serde_json::json!({"key":key,"value":value,"expectedVersion":0}),
        )
        .await;
        assert!(bad.get("error").is_some(), "{key}/{value} must be refused");
    }

    // Nothing is transferring, nobody is paired, and unknown offers are refused.
    let list = rpc(&mut w, &mut r, 8, "transfers.list", serde_json::Value::Null).await;
    let list: TransfersListResult = serde_json::from_value(list["result"].clone()).unwrap();
    assert_eq!(list.transfers.len(), 0);
    let pres = rpc(
        &mut w,
        &mut r,
        9,
        "contacts.presence",
        serde_json::Value::Null,
    )
    .await;
    let pres: ContactsPresenceResult = serde_json::from_value(pres["result"].clone()).unwrap();
    assert_eq!(pres.contacts.len(), 0);
    let unknown = rpc(
        &mut w,
        &mut r,
        10,
        "offers.manifest",
        serde_json::json!({"offerId":"00000000000000000000000000000000"}),
    )
    .await;
    assert!(
        unknown["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown offer")
    );

    daemon.shutdown().await.unwrap();
}
