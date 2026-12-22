#![forbid(unsafe_code)]
//! Real Linux `netns` execution harness with `CAP_NET_ADMIN` preflight, optional `arcd`
//! transfer + SHA-256 verification, `E13` mid-transfer recovery, and `E21` drop-counter checks.

use std::process::Command;

use anyhow::{Context, Result, bail};

use super::NetlabPlan;
#[cfg(target_os = "linux")]
use super::Scenario;

#[cfg(any(target_os = "linux", test))]
const CAP_NET_ADMIN_BIT: u64 = 1u64 << 12;

struct NetnsCleanupGuard<'a> {
    teardown: &'a [Vec<String>],
}

impl Drop for NetnsCleanupGuard<'_> {
    fn drop(&mut self) {
        for argv in self.teardown {
            if let Some((bin, args)) = argv.split_first() {
                let _ = Command::new(bin).args(args).status();
            }
        }
    }
}

/// Executes one [`NetlabPlan`] run (or prints the exact command sequence when `dry_run` is `true`).
pub fn execute_plan(plan: &NetlabPlan, run_idx: usize, dry_run: bool) -> Result<()> {
    println!(
        "[netlab] scenario={} run={run_idx} ({})",
        plan.scenario,
        plan.scenario.description()
    );

    if dry_run {
        for argv in &plan.setup_cmds {
            println!("  + {}", argv.join(" "));
        }
        for argv in &plan.restore_cmds {
            println!("  ~ {}", argv.join(" "));
        }
        for argv in &plan.teardown_cmds {
            println!("  - {}", argv.join(" "));
        }
        return Ok(());
    }

    ensure_linux_net_admin()?;

    let _cleanup = NetnsCleanupGuard {
        teardown: &plan.teardown_cmds,
    };

    run_cmd_list(&plan.setup_cmds)?;

    #[cfg(target_os = "linux")]
    {
        if let Some(daemon_bin) = std::env::var_os("ARC_DAEMON_BIN").filter(|v| !v.is_empty()) {
            linux_exec::run_arcd_transfer_check(plan, run_idx, std::path::Path::new(&daemon_bin))?;
        } else if !plan.restore_cmds.is_empty() {
            run_cmd_list(&plan.restore_cmds)?;
        }

        if plan.scenario == Scenario::E21ForceRelay {
            verify_zero_direct_udp_drops(&plan.namespaces.send)?;
        }
    }

    Ok(())
}

fn run_cmd_list(cmds: &[Vec<String>]) -> Result<()> {
    for argv in cmds {
        let Some((bin, args)) = argv.split_first() else {
            continue;
        };
        let status = Command::new(bin)
            .args(args)
            .status()
            .with_context(|| format!("failed spawning `{}`", argv.join(" ")))?;
        if !status.success() {
            bail!("command `{}` exited with status {status}", argv.join(" "));
        }
    }
    Ok(())
}

fn ensure_linux_net_admin() -> Result<()> {
    #[cfg(not(target_os = "linux"))]
    {
        bail!(
            "xtask netlab real execution requires Linux with CAP_NET_ADMIN (pass --dry-run on non-Linux hosts)"
        );
    }
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status")
            .context("failed reading /proc/self/status to check CAP_NET_ADMIN")?;
        if !cap_eff_has_net_admin(&status) {
            bail!(
                "missing CAP_NET_ADMIN capability (run with sudo or grant cap_net_admin=ep, or pass --dry-run)"
            );
        }
        Ok(())
    }
}

#[cfg(any(target_os = "linux", test))]
fn cap_eff_has_net_admin(proc_status: &str) -> bool {
    for line in proc_status.lines() {
        if let Some(rest) = line.strip_prefix("CapEff:")
            && let Some(hex) = rest.split_whitespace().next()
            && let Ok(mask) = u64::from_str_radix(hex.trim(), 16)
        {
            return (mask & CAP_NET_ADMIN_BIT) != 0;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn verify_zero_direct_udp_drops(ns_send: &str) -> Result<()> {
    let output = Command::new("ip")
        .args([
            "netns",
            "exec",
            ns_send,
            "nft",
            "list",
            "chain",
            "inet",
            "arcisolated",
            "output",
        ])
        .output()
        .context("failed querying nft drop counter for E21ForceRelay")?;
    if !output.status.success() {
        bail!(
            "nft list chain failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let dropped = parse_nft_drop_packets(&stdout)
        .ok_or_else(|| anyhow::anyhow!("could not find nft drop packet counter in:\n{stdout}"))?;
    if dropped > 0 {
        bail!(
            "E21ForceRelay violation: observed {dropped} direct packet(s) hitting drop rule in {ns_send}"
        );
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn parse_nft_drop_packets(nft_output: &str) -> Option<u64> {
    for line in nft_output.lines() {
        if !line.contains("drop") {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for pair in tokens.windows(2) {
            if pair[0] == "packets"
                && let Ok(count) = pair[1].parse::<u64>()
            {
                return Some(count);
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
mod linux_exec {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use anyhow::{Context, Result, anyhow, bail};

    use super::run_cmd_list;
    use crate::netlab::{NetlabPlan, Scenario};

    const PAYLOAD_BYTES: usize = 256 * 1024;
    const IPC_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
    const BLACKHOLE_HOLD: Duration = Duration::from_millis(600);

    struct DirGuard(PathBuf);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    pub(super) fn run_arcd_transfer_check(
        plan: &NetlabPlan,
        run_idx: usize,
        daemon_bin: &Path,
    ) -> Result<()> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        // nosemgrep: rust.lang.security.temp-dir.temp-dir
        let base = std::env::temp_dir().join(format!(
            "arc-netlab-{}-{}-{run_idx}-{nanos}",
            plan.scenario.slug(),
            std::process::id()
        ));
        let mut dir_builder = fs::DirBuilder::new();
        dir_builder.mode(0o700);
        dir_builder
            .create(&base)
            .context("create netlab temp dir")?;
        let _dir_guard = DirGuard(base.clone());

        let src_dir = base.join("src");
        let dst_dir = base.join("dst");
        fs::create_dir_all(&src_dir)?;
        fs::create_dir_all(&dst_dir)?;

        let src_file = src_dir.join("netlab-payload.bin");
        let payload = deterministic_payload(PAYLOAD_BYTES, u64::try_from(run_idx).unwrap_or(0));
        fs::write(&src_file, &payload)?;
        let expected_sha = sha256_file(&src_file)?;

        let send_sock = base.join("send.sock");
        let recv_sock = base.join("recv.sock");
        let _send_proc = spawn_arcd(
            &plan.namespaces.send,
            daemon_bin,
            &base.join("send-data"),
            &send_sock,
            plan.scenario,
        )?;
        let _recv_proc = spawn_arcd(
            &plan.namespaces.recv,
            daemon_bin,
            &base.join("recv-data"),
            &recv_sock,
            plan.scenario,
        )?;

        wait_for_socket(&send_sock)?;
        wait_for_socket(&recv_sock)?;

        run_transfer_rpcs(plan, &send_sock, &recv_sock, &src_file, &dst_dir)?;

        let received_file = dst_dir.join("netlab-payload.bin");
        let actual_sha = sha256_file(&received_file)?;
        if actual_sha != expected_sha {
            bail!(
                "SHA-256 mismatch after netlab transfer: expected {expected_sha}, got {actual_sha}"
            );
        }
        Ok(())
    }

    fn run_transfer_rpcs(
        plan: &NetlabPlan,
        send_sock: &Path,
        recv_sock: &Path,
        src_file: &Path,
        dst_dir: &Path,
    ) -> Result<()> {
        let mut send_rpc = IpcConn::connect(send_sock)?;
        let mut recv_rpc = IpcConn::connect(recv_sock)?;

        let hs = format!(
            r#"{{"clientVersion":"{}","protocolVersion":1}}"#,
            env!("CARGO_PKG_VERSION")
        );
        send_rpc.call(1, "handshake", &hs)?;
        recv_rpc.call(1, "handshake", &hs)?;

        let mode_flag = if plan.scenario == Scenario::E21ForceRelay {
            r#","forceRelay":true"#
        } else {
            ""
        };
        let send_params = format!(
            r#"{{"paths":["{}"]{mode_flag}}}"#,
            json_escape(&src_file.to_string_lossy())
        );
        let send_resp = send_rpc.call(2, "send", &send_params)?;
        let ticket = extract_json_string(&send_resp, "ticket")
            .ok_or_else(|| anyhow!("missing ticket in send response: {send_resp}"))?;

        let get_params = format!(
            r#"{{"ticket":"{}","outDir":"{}"{mode_flag}}}"#,
            json_escape(&ticket),
            json_escape(&dst_dir.to_string_lossy())
        );

        if plan.scenario == Scenario::E13Blackhole && !plan.restore_cmds.is_empty() {
            let restore = plan.restore_cmds.clone();
            let restorer = std::thread::spawn(move || {
                std::thread::sleep(BLACKHOLE_HOLD);
                run_cmd_list(&restore)
            });
            let get_res = recv_rpc.call(3, "get", &get_params);
            let restore_res = restorer
                .join()
                .map_err(|_| anyhow!("blackhole restorer thread panicked"))?;
            restore_res?;
            get_res?;
        } else {
            recv_rpc.call(3, "get", &get_params)?;
        }

        let _ = send_rpc.call(4, "shutdown", "null");
        let _ = recv_rpc.call(4, "shutdown", "null");
        Ok(())
    }

    fn spawn_arcd(
        ns: &str,
        daemon_bin: &Path,
        data_dir: &Path,
        ipc_path: &Path,
        scenario: Scenario,
    ) -> Result<ChildGuard> {
        let mut cmd = Command::new("ip");
        cmd.args(["netns", "exec", ns])
            .arg(daemon_bin)
            .arg("--data-dir")
            .arg(data_dir)
            .arg("--ipc-path")
            .arg(ipc_path);
        match scenario {
            Scenario::E21ForceRelay => {
                cmd.arg("--force-relay");
                if let Ok(relay) = std::env::var("ARC_NETLAB_RELAY_URL")
                    && !relay.trim().is_empty()
                {
                    cmd.args(["--relay-url", relay.trim(), "--no-public-relays"]);
                }
            }
            Scenario::E03FirewallRelay => {
                if let Ok(relay) = std::env::var("ARC_NETLAB_RELAY_URL")
                    && !relay.trim().is_empty()
                {
                    cmd.args(["--relay-url", relay.trim(), "--no-public-relays"]);
                }
            }
            _ => {
                cmd.arg("--lan-only");
            }
        }
        cmd.env("ARC_INSECURE_DEV_KEY", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = cmd
            .spawn()
            .with_context(|| format!("failed spawning arcd in netns {ns}"))?;
        Ok(ChildGuard(child))
    }

    fn wait_for_socket(path: &Path) -> Result<()> {
        let deadline = Instant::now()
            .checked_add(IPC_WAIT_TIMEOUT)
            .unwrap_or_else(Instant::now);
        while Instant::now() < deadline {
            if path.exists() && UnixStream::connect(path).is_ok() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        bail!("timed out waiting for arcd IPC socket {}", path.display());
    }

    struct IpcConn {
        writer: UnixStream,
        reader: BufReader<UnixStream>,
    }

    impl IpcConn {
        fn connect(path: &Path) -> Result<Self> {
            let stream = UnixStream::connect(path)
                .with_context(|| format!("connect IPC {}", path.display()))?;
            stream.set_read_timeout(Some(Duration::from_secs(60)))?;
            let read_clone = stream.try_clone()?;
            Ok(Self {
                writer: stream,
                reader: BufReader::new(read_clone),
            })
        }

        fn call(&mut self, id: u32, method: &str, params_json: &str) -> Result<String> {
            let line = format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"{method}\",\"params\":{params_json}}}\n"
            );
            self.writer.write_all(line.as_bytes())?;
            self.writer.flush()?;
            let id_needle = format!("\"id\":{id}");
            let mut buf = String::new();
            loop {
                buf.clear();
                let n = self.reader.read_line(&mut buf)?;
                if n == 0 {
                    bail!("unexpected EOF waiting for RPC response to {method}");
                }
                if buf.contains(&id_needle) {
                    if buf.contains("\"error\":") {
                        bail!("RPC {method} returned error: {}", buf.trim());
                    }
                    return Ok(buf);
                }
            }
        }
    }

    fn sha256_file(path: &Path) -> Result<String> {
        let out = Command::new("sha256sum")
            .arg(path)
            .output()
            .with_context(|| format!("failed running sha256sum on {}", path.display()))?;
        if !out.status.success() {
            bail!(
                "sha256sum failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        stdout
            .split_whitespace()
            .next()
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("unexpected sha256sum output: {stdout}"))
    }

    fn deterministic_payload(len: usize, seed: u64) -> Vec<u8> {
        let mut out = vec![0u8; len];
        let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
        for chunk in out.chunks_mut(8) {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let bytes = z.to_le_bytes();
            let n = chunk.len();
            chunk.copy_from_slice(&bytes[..n]);
        }
        out
    }

    fn json_escape(raw: &str) -> String {
        raw.replace('\\', "\\\\").replace('"', "\\\"")
    }

    fn extract_json_string(json: &str, key: &str) -> Option<String> {
        let needle = format!("\"{key}\":\"");
        let start = json.find(&needle)?.saturating_add(needle.len());
        let rest = &json[start..];
        let end = rest.find('"')?;
        Some(rest[..end].to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_eff_parser_detects_cap_net_admin_bit_12() {
        assert!(cap_eff_has_net_admin(
            "Name:\txtask\nCapEff:\t0000000000001000\n"
        ));
        assert!(cap_eff_has_net_admin("CapEff:\t000001ffffffffff\n"));
        assert!(!cap_eff_has_net_admin("CapEff:\t0000000000000000\n"));
        assert!(!cap_eff_has_net_admin("CapEff:\t0000000000000fff\n"));
    }

    #[test]
    fn nft_drop_counter_parser_extracts_packet_count() {
        let sample = "\
table inet arcisolated {
    chain output {
        type filter hook output priority filter; policy accept;
        ip daddr 10.99.0.2 counter packets 0 bytes 0 drop
    }
}";
        assert_eq!(parse_nft_drop_packets(sample), Some(0));

        let non_zero = "ip daddr 10.99.0.2 counter packets 7 bytes 420 drop";
        assert_eq!(parse_nft_drop_packets(non_zero), Some(7));
    }
}
