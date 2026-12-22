//! Zero-dependency deterministic micro-benchmarks for `arc-proto`, `arc-safety`, and `arc-core`.

use std::{fs, hint::black_box, path::Path, time::Instant};

use anyhow::{Context, Result};
use arc_core::{
    DEFAULT_MAX_OFFER_BYTES, PeerTrustSnapshot, PolicyConfig, PolicyEvalInput, RateEstimator,
    UnknownRateLimiter, evaluate_offer_policy,
};
use arc_proto::{OfferSummary, Ticket, WireMessage};
use arc_safety::{ArcIgnore, sanitize_component, sanitize_rel_path};
use serde::Serialize;

use super::MIB;

#[derive(Debug, Clone, Serialize)]
pub(super) struct MicroBenchEntry {
    pub(super) name: &'static str,
    pub(super) iterations: usize,
    pub(super) total_ms: f64,
    pub(super) ns_per_op: f64,
    pub(super) ops_per_sec: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) mib_per_sec: Option<f64>,
}

#[derive(Debug, Serialize)]
pub(super) struct MicroBenchReport {
    pub(super) suite: &'static str,
    pub(super) benchmarks: Vec<MicroBenchEntry>,
}

#[allow(clippy::cast_precision_loss)]
fn measure(
    name: &'static str,
    iterations: usize,
    bytes_per_iter: Option<u64>,
    mut f: impl FnMut(usize),
) -> MicroBenchEntry {
    // Warmup a few iterations before timing.
    let warmup = iterations.min(32);
    for i in 0..warmup {
        f(i);
    }

    let start = Instant::now();
    for i in 0..iterations {
        f(i);
    }
    let elapsed = start.elapsed();
    let total_secs = elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
    let total_ms = total_secs * 1_000.0;
    let iters_f64 = iterations.max(1) as f64;
    let ns_per_op = (total_secs * 1_000_000_000.0) / iters_f64;
    let ops_per_sec = iters_f64 / total_secs;
    let mib_per_sec = bytes_per_iter.map(|b| {
        let total_mib = ((b as f64) * iters_f64) / (MIB as f64);
        total_mib / total_secs
    });

    MicroBenchEntry {
        name,
        iterations,
        total_ms,
        ns_per_op,
        ops_per_sec,
        mib_per_sec,
    }
}

pub(super) fn run_micro_benchmarks() -> MicroBenchReport {
    let mut benchmarks = Vec::with_capacity(8);

    // 1. Ticket encode + decode_with_skew
    let ticket = Ticket {
        endpoint_id: [0x42; 32],
        root_hash: [0xAB; 32],
        file_name: "project-release-2026.tar.zst".to_owned(),
        total_bytes: 512 * MIB,
        expires_at_unix: 2_000_000_000,
    };
    benchmarks.push(measure("proto.ticket_encode_decode", 20_000, None, |_| {
        if let Ok(encoded) = ticket.encode()
            && let Ok(decoded) = Ticket::decode_with_skew(&encoded, 1_900_000_000, 3_600)
        {
            black_box(decoded);
        }
    }));

    // 2. WireMessage::Offer postcard serialize + deserialize
    let offer_summary = OfferSummary {
        offer_id: [0x11; 16],
        root_hash: [0x22; 32],
        total_bytes: 128 * MIB,
        file_count: 42,
        top_names: vec![
            "report.pdf".to_owned(),
            "dataset.parquet".to_owned(),
            "images/hero.png".to_owned(),
        ],
        note: Some("Q4 release bundle".to_owned()),
        expires_at_unix: 2_000_000_000,
    };
    let offer_msg = WireMessage::Offer(offer_summary.clone());
    benchmarks.push(measure("proto.wire_offer_roundtrip", 20_000, None, |_| {
        if let Ok(bytes) = postcard::to_allocvec(&offer_msg)
            && let Ok(decoded) = postcard::from_bytes::<WireMessage>(&bytes)
        {
            black_box(decoded);
        }
    }));

    // 3. Path component sanitization (with unicode + control chars)
    let tricky_component = "report_\u{202E}gpj.exe\x1b[31m";
    benchmarks.push(measure("safety.sanitize_component", 50_000, None, |_| {
        let out = sanitize_component(black_box(tricky_component));
        black_box(out);
    }));

    // 4. Relative path sanitization
    let rel_input = "photos/2026/summer-trip/DSC_0042.JPG";
    benchmarks.push(measure("safety.sanitize_rel_path", 50_000, None, |_| {
        let out = sanitize_rel_path(black_box(rel_input));
        let _ = black_box(out);
    }));

    // 5. ArcIgnore matcher against realistic ruleset
    let ignore_rules = ArcIgnore::parse(
        "*.tmp\nnode_modules/\ntarget/\n.git/\nbuild/**\n!build/release.bin\n*.log\n.DS_Store\n",
    );
    let probe_path = Path::new("packages/app/build/artifacts/debug.log");
    benchmarks.push(measure("safety.arcignore_match", 50_000, None, |_| {
        let matched = ignore_rules.is_ignored(black_box(probe_path), false);
        black_box(matched);
    }));

    // 6. BLAKE3 in-memory throughput (16 MiB buffer)
    let buf_len = usize::try_from(16 * MIB).unwrap_or(16 * 1024 * 1024);
    let mut payload = vec![0_u8; buf_len];
    for (idx, byte) in payload.iter_mut().enumerate() {
        *byte = u8::try_from(idx % 251).unwrap_or(0);
    }
    benchmarks.push(measure(
        "safety.blake3_hash_16mib",
        8,
        Some(16 * MIB),
        |_| {
            let mut hasher = blake3::Hasher::new();
            hasher.update_rayon(black_box(&payload));
            black_box(hasher.finalize());
        },
    ));

    // 7. Offer policy evaluation
    let policy_cfg = PolicyConfig::default();
    let trust = PeerTrustSnapshot {
        is_known: true,
        is_blocked_or_revoked: false,
        fully_trusted: false,
        auto_accept: None,
    };
    let mut rate_limiter = UnknownRateLimiter::default();
    let peer_id = [0x7F; 32];
    let policy_input = PolicyEvalInput {
        peer: peer_id,
        summary: &offer_summary,
        trust: &trust,
        pending_total: 2,
        pending_from_peer: 1,
        available_dest_bytes: 1024 * MIB,
        hour_utc: 14,
        config: &policy_cfg,
        now_unix: 1_900_000_000,
    };
    benchmarks.push(measure("core.offer_policy_eval", 50_000, None, |_| {
        let decision = evaluate_offer_policy(black_box(&policy_input), &mut rate_limiter);
        black_box(decision);
    }));

    // 8. EWMA throughput & ETA estimator
    let mut estimator = RateEstimator::default();
    benchmarks.push(measure("core.rate_estimator_update", 50_000, None, |i| {
        let bytes = u64::try_from(i).unwrap_or(0).saturating_mul(65_536);
        let t_ms = u64::try_from(i).unwrap_or(0).saturating_mul(10);
        estimator.record(bytes, DEFAULT_MAX_OFFER_BYTES, t_ms);
        black_box(estimator.eta_secs(bytes, DEFAULT_MAX_OFFER_BYTES));
    }));

    MicroBenchReport {
        suite: "arc-micro",
        benchmarks,
    }
}

pub(super) fn print_micro_report(report: &MicroBenchReport) {
    println!("arc-bench micro-benchmarks ({}):", report.suite);
    for entry in &report.benchmarks {
        if let Some(mib_s) = entry.mib_per_sec {
            println!(
                "  {:<30} iters={:<6} total={:>7.2}ms  {:>10.1} ns/op  ({:.1} MiB/s)",
                entry.name, entry.iterations, entry.total_ms, entry.ns_per_op, mib_s
            );
        } else {
            println!(
                "  {:<30} iters={:<6} total={:>7.2}ms  {:>10.1} ns/op  ({:.0} ops/s)",
                entry.name, entry.iterations, entry.total_ms, entry.ns_per_op, entry.ops_per_sec
            );
        }
    }
}

pub(super) fn write_micro_json_report(path: &Path, report: &MicroBenchReport) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("create json parent dir {}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(report).context("serialize micro JSON report")?;
    fs::write(path, format!("{json}\n"))
        .with_context(|| format!("write micro JSON report {}", path.display()))?;
    Ok(())
}
