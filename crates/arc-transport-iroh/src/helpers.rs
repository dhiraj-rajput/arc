//! Endpoint construction helpers: custom relays, QUIC transport config and mDNS lookup.

use std::time::Duration;

use iroh_blobs::util::connection_pool;

use super::{
    Arc, Bbr3Config, CongestionControllerKind, CubicConfig, Endpoint, FromStr, IrohConfig,
    MdnsAddressLookup, MdnsMode, MdnsState, NetworkMode, QuicTransportConfig, RelayMap, RelayMode,
    RelayUrl, TransportError, VarInt, info, warn,
};

/// Connection settings for downloads.
///
/// The downloader allows only one second to connect unless told otherwise, which is too short
/// to look a peer up and reach it through a relay on another continent.
pub(crate) fn download_pool_options(connect_timeout: Duration) -> connection_pool::Options {
    let mut options = connection_pool::Options::default();
    options.connect_timeout = connect_timeout;
    options
}

pub(crate) fn apply_custom_relays(
    builder: iroh::endpoint::Builder,
    relay_urls: &[String],
) -> Result<iroh::endpoint::Builder, TransportError> {
    if relay_urls.is_empty() {
        return Ok(builder);
    }
    let mut parsed = Vec::with_capacity(relay_urls.len());
    for raw in relay_urls {
        let url = RelayUrl::from_str(raw.trim()).map_err(|e| {
            TransportError::Endpoint(format!("invalid custom relay URL `{raw}`: {e}"))
        })?;
        parsed.push(url);
    }
    Ok(builder.relay_mode(RelayMode::Custom(RelayMap::from_iter(parsed))))
}

pub(crate) fn log_platform_datapath(
    mode: NetworkMode,
    cc: CongestionControllerKind,
    endpoint: &Endpoint,
) {
    let bound_count = endpoint.bound_sockets().len();
    #[cfg(target_os = "linux")]
    let platform_note = "linux GSO/GRO + recvmmsg";
    #[cfg(target_os = "windows")]
    let platform_note = "windows USO/URO";
    #[cfg(target_os = "macos")]
    let platform_note = "macos Apple datapath";
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    let platform_note = "generic UDP datapath";

    info!(
        id = %endpoint.id().fmt_short(),
        mode = ?mode,
        cc = ?cc,
        bound_sockets = bound_count,
        datapath = platform_note,
        "bound IrohTransport"
    );
}

pub(crate) fn build_quic_transport_config(config: &IrohConfig) -> QuicTransportConfig {
    let mut quic_builder = QuicTransportConfig::builder();
    quic_builder = match config.congestion_controller {
        CongestionControllerKind::Cubic => {
            quic_builder.congestion_controller_factory(Arc::new(CubicConfig::default()))
        }
        CongestionControllerKind::Bbr => {
            quic_builder.congestion_controller_factory(Arc::new(Bbr3Config::default()))
        }
    };
    if config.tuned_quic_windows {
        quic_builder = quic_builder
            .stream_receive_window(VarInt::from_u32(config.stream_receive_window))
            .send_window(config.send_window);
    }
    quic_builder.build()
}

pub(crate) fn attach_mdns_lookup(endpoint: &Endpoint, mdns: MdnsMode) -> MdnsState {
    match mdns {
        MdnsMode::Off => MdnsState::Disabled,
        MdnsMode::ListenOnly | MdnsMode::Advertise => {
            let advertise = mdns == MdnsMode::Advertise;
            match MdnsAddressLookup::builder()
                .advertise(advertise)
                .build(endpoint.id())
            {
                Ok(lookup) => match endpoint.address_lookup() {
                    Ok(lookup_set) => {
                        lookup_set.add(lookup);
                        MdnsState::Bound { advertise }
                    }
                    Err(e) => {
                        warn!(error = %e, "endpoint address_lookup unavailable for mDNS");
                        MdnsState::BindFailed(e.to_string())
                    }
                },
                Err(e) => {
                    warn!(error = %e, "mDNS address lookup bind failed; falling back to direct/memory lookup");
                    MdnsState::BindFailed(e.to_string())
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_use_the_configured_connect_timeout() {
        let timeout = crate::DEFAULT_CONNECT_TIMEOUT;
        assert_eq!(download_pool_options(timeout).connect_timeout, timeout);
        assert!(timeout >= Duration::from_secs(10));
    }
}
