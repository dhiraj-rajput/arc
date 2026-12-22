//! IPC protocol & semver compatibility handshake checks (`I03`).

use crate::error::IpcError;
use crate::schema::{Handshake, HandshakeParams, IPC_PROTOCOL_VERSION};

/// Validates a client [`HandshakeParams`] against `daemon_version` and [`IPC_PROTOCOL_VERSION`] (`I03`).
pub fn check_handshake(
    params: &HandshakeParams,
    daemon_version: &str,
    capabilities: Vec<String>,
) -> Result<Handshake, IpcError> {
    if params.protocol_version != IPC_PROTOCOL_VERSION
        || !versions_compatible(&params.client_version, daemon_version)
    {
        return Err(IpcError::VersionMismatch {
            client_version: params.client_version.clone(),
            daemon_version: daemon_version.to_owned(),
            client_protocol: params.protocol_version,
            daemon_protocol: IPC_PROTOCOL_VERSION,
        });
    }

    Ok(Handshake {
        daemon_version: daemon_version.to_owned(),
        protocol_version: IPC_PROTOCOL_VERSION,
        capabilities,
    })
}

fn parse_semver_pair(version: &str) -> Option<(u64, u64)> {
    let trimmed = version.trim().strip_prefix('v').unwrap_or(version.trim());
    let mut parts = trimmed.split('.');
    let major_str = parts.next()?;
    let minor_raw = parts.next()?;
    let minor_digits: String = minor_raw.chars().take_while(char::is_ascii_digit).collect();
    if major_str.is_empty() || minor_digits.is_empty() {
        return None;
    }
    let major = major_str.parse::<u64>().ok()?;
    let minor = minor_digits.parse::<u64>().ok()?;
    Some((major, minor))
}

fn versions_compatible(client_version: &str, daemon_version: &str) -> bool {
    match (
        parse_semver_pair(client_version),
        parse_semver_pair(daemon_version),
    ) {
        (Some((c_maj, c_min)), Some((d_maj, d_min))) => {
            if c_maj != d_maj {
                return false;
            }
            if c_maj == 0 && c_min != d_min {
                return false;
            }
            true
        }
        _ => client_version.trim() == daemon_version.trim(),
    }
}
