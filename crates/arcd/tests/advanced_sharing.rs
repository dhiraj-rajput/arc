#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::too_many_lines
)]

mod common;

use std::fs;
use std::time::Duration;

use arc_ipc::{
    ApprovalRespondParams, ApprovalRespondResult, ApprovalsListResult, ConfigSetParams,
    ConfigSetResult, GetParams, GetResult, OfferManifestParams, OfferManifestResult,
    OffersListResult, SendParams, SendResult,
};
use common::{connect_and_handshake, deterministic_bytes, rpc_ok, start_loopback_daemon};
use tempfile::TempDir;

#[tokio::test]
async fn phase8_manifest_browsing_approve_throttle_and_dedup_telemetry() {
    let tmp = TempDir::new().unwrap();
    let folder = tmp.path().join("project-bundle");
    let out_a = tmp.path().join("out-a");
    let out_b = tmp.path().join("out-b");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&out_a).unwrap();
    fs::create_dir_all(&out_b).unwrap();

    // 12 files (> MAX_TOP_NAMES = 5) so the offer preview is truncated and must fetch full manifest.
    for idx in 0..12 {
        fs::write(
            folder.join(format!("item_{idx:02}.txt")),
            format!("payload-{idx}"),
        )
        .unwrap();
    }

    let sender = start_loopback_daemon(tmp.path(), "p8-sender").await;
    let recv = start_loopback_daemon(tmp.path(), "p8-recv").await;
    sender
        .transport
        .add_peer_addr(recv.transport.endpoint_addr());
    recv.transport
        .add_peer_addr(sender.transport.endpoint_addr());

    let (mut s_r, mut s_w) = connect_and_handshake(&sender.ipc_path).await;
    let (mut r_r, mut r_w) = connect_and_handshake(&recv.ipc_path).await;

    // 1. Send 12-file folder offer to receiver and browse full manifest BEFORE accepting.
    let offer_send = serde_json::to_value(SendParams {
        paths: vec![folder.to_string_lossy().into_owned()],
        to: Some(recv.transport.endpoint_id_hex()),
        note: Some("full folder".to_owned()),
        lan_only: Some(true),
        ..Default::default()
    })
    .unwrap();
    let (_send_res, _): (SendResult, _) =
        rpc_ok(&mut s_w, &mut s_r, 2, "send", Some(offer_send)).await;

    let mut offer_id = None;
    for _ in 0..40 {
        let (list, _): (OffersListResult, _) =
            rpc_ok(&mut r_w, &mut r_r, 3, "offers.list", None).await;
        if let Some(first) = list.offers.first() {
            offer_id = Some(first.offer_id.clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let offer_id = offer_id.expect("receiver should receive folder offer");

    let (manifest, _): (OfferManifestResult, _) = rpc_ok(
        &mut r_w,
        &mut r_r,
        4,
        "offers.manifest",
        Some(serde_json::to_value(OfferManifestParams { offer_id }).unwrap()),
    )
    .await;
    assert!(
        manifest.names_complete,
        "expected full pre-download manifest"
    );
    assert_eq!(manifest.names.len(), 12);

    // 2. Live bandwidth throttling via config.set updates transport immediately.
    let set_dl = serde_json::to_value(ConfigSetParams {
        key: "transfer.max-download-bps".to_owned(),
        value: "2097152".to_owned(),
        expected_version: 0,
    })
    .unwrap();
    let (_cfg_res, _): (ConfigSetResult, _) =
        rpc_ok(&mut r_w, &mut r_r, 5, "config.set", Some(set_dl)).await;
    assert_eq!(recv.transport.download_limit_bps(), 2_097_152);

    let clear_dl = serde_json::to_value(ConfigSetParams {
        key: "transfer.max-download-bps".to_owned(),
        value: "0".to_owned(),
        expected_version: 1,
    })
    .unwrap();
    let (_cfg_res, _): (ConfigSetResult, _) =
        rpc_ok(&mut r_w, &mut r_r, 6, "config.set", Some(clear_dl)).await;
    assert_eq!(recv.transport.download_limit_bps(), 0);

    // 3. Sender-approved ticket transfer (`--approve`) + local dedup telemetry on second get.
    let single_file = tmp.path().join("approved.bin");
    let payload = deterministic_bytes(64 * 1024, 99);
    fs::write(&single_file, &payload).unwrap();

    let send_approve = serde_json::to_value(SendParams {
        paths: vec![single_file.to_string_lossy().into_owned()],
        lan_only: Some(true),
        approve: Some(true),
        ..Default::default()
    })
    .unwrap();
    let (approved_send, _): (SendResult, _) =
        rpc_ok(&mut s_w, &mut s_r, 7, "send", Some(send_approve)).await;
    let ticket = approved_send.ticket.expect("ticket missing");

    let (pending, _): (ApprovalsListResult, _) =
        rpc_ok(&mut s_w, &mut s_r, 8, "approvals.list", None).await;
    assert_eq!(pending.approvals.len(), 1);
    let approval_tid = pending.approvals[0].transfer_id.clone();

    let recv_ipc = recv.ipc_path.clone();
    let ticket_clone = ticket.clone();
    let out_a_clone = out_a.clone();
    let get_task = tokio::spawn(async move {
        let (mut gr, mut gw) = connect_and_handshake(&recv_ipc).await;
        let get_p = serde_json::to_value(GetParams {
            ticket: ticket_clone,
            out_dir: Some(out_a_clone.to_string_lossy().into_owned()),
            lan_only: Some(true),
            ..Default::default()
        })
        .unwrap();
        let (res, _): (GetResult, _) = rpc_ok(&mut gw, &mut gr, 2, "get", Some(get_p)).await;
        res
    });

    tokio::time::sleep(Duration::from_millis(150)).await;
    let respond_p = serde_json::to_value(ApprovalRespondParams {
        transfer_id: approval_tid,
        allow: true,
    })
    .unwrap();
    let (resp, _): (ApprovalRespondResult, _) =
        rpc_ok(&mut s_w, &mut s_r, 9, "approvals.respond", Some(respond_p)).await;
    assert!(resp.allowed);

    let first_get = get_task.await.unwrap();
    assert_eq!(
        first_get.bytes_received,
        u64::try_from(payload.len()).unwrap()
    );
    assert_eq!(first_get.dedup_bytes, None);

    // 4. Second get of the same ticket hits local dedup and surfaces dedup_bytes!
    let get_dup = serde_json::to_value(GetParams {
        ticket,
        out_dir: Some(out_b.to_string_lossy().into_owned()),
        lan_only: Some(true),
        ..Default::default()
    })
    .unwrap();
    let (second_get, _): (GetResult, _) =
        rpc_ok(&mut r_w, &mut r_r, 10, "get", Some(get_dup)).await;
    assert_eq!(
        second_get.dedup_bytes,
        Some(u64::try_from(payload.len()).unwrap())
    );

    sender.shutdown().await.unwrap();
    recv.shutdown().await.unwrap();
}
