//! Key-value settings RPC handlers (`config.get`, `config.set`).

use std::sync::Arc;

use arc_ipc::{
    ConfigGetParams, ConfigGetResult, ConfigSetParams, ConfigSetResult, JsonRpcId,
    RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS,
};
use arc_storage::StorageError;

use super::{DaemonContext, err_response, ok_response, parse_params};

const MAX_CONFIG_KEY_LEN: usize = 64;
const MAX_CONFIG_VALUE_BYTES: usize = 8 * 1024;

fn valid_config_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_CONFIG_KEY_LEN
        && key.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

pub(super) async fn handle_config_get(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ConfigGetParams = match parse_params(&id, "config.get", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if !valid_config_key(&parsed.key) {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            "key must be 1-64 characters from a-z 0-9 . _ -",
        );
    }

    let store = Arc::clone(&ctx.store);
    let key = parsed.key;
    let key_lookup = key.clone();
    match tokio::task::spawn_blocking(move || store.get_config(&key_lookup)).await {
        Ok(Ok(rec)) => ok_response(
            id,
            ConfigGetResult {
                key,
                version: rec.as_ref().map_or(0, |r| r.version),
                value: rec.map(|r| r.value_json),
            },
        ),
        Ok(Err(err)) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("config.get task failed: {join_err}"),
        ),
    }
}

pub(crate) const CONFIG_MAX_UPLOAD_BPS: &str = "transfer.max-upload-bps";
pub(crate) const CONFIG_MAX_DOWNLOAD_BPS: &str = "transfer.max-download-bps";

pub(crate) fn apply_live_transport_config(
    transport: &arc_transport_iroh::IrohTransport,
    key: &str,
    value_json: &str,
) {
    if let Ok(bps) = serde_json::from_str::<u64>(value_json) {
        if key == CONFIG_MAX_UPLOAD_BPS {
            transport.set_upload_limit_bps(bps);
        } else if key == CONFIG_MAX_DOWNLOAD_BPS {
            transport.set_download_limit_bps(bps);
        }
    }
}

pub(super) async fn handle_config_set(
    ctx: &DaemonContext,
    id: JsonRpcId,
    params: serde_json::Value,
) -> serde_json::Value {
    let parsed: ConfigSetParams = match parse_params(&id, "config.set", params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    if !valid_config_key(&parsed.key) {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            "key must be 1-64 characters from a-z 0-9 . _ -",
        );
    }
    if parsed.value.len() > MAX_CONFIG_VALUE_BYTES
        || serde_json::from_str::<serde_json::Value>(&parsed.value).is_err()
    {
        return err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            "value must be valid JSON of at most 8 KiB",
        );
    }

    let store = Arc::clone(&ctx.store);
    let key = parsed.key;
    let key_write = key.clone();
    let expected_version = parsed.expected_version;
    let value = parsed.value;
    let value_for_live = value.clone();
    match tokio::task::spawn_blocking(move || store.cas_config(&key_write, expected_version, value))
        .await
    {
        Ok(Ok(rec)) => {
            apply_live_transport_config(&ctx.transport, &key, &value_for_live);
            ok_response(
                id,
                ConfigSetResult {
                    key,
                    version: rec.version,
                },
            )
        }
        Ok(Err(StorageError::ConfigVersionConflict {
            expected, actual, ..
        })) => err_response(
            Some(id),
            RPC_INVALID_PARAMS,
            &format!(
                "config changed since you read it (expected version {expected}, now {actual})"
            ),
        ),
        Ok(Err(err)) => err_response(Some(id), RPC_INTERNAL_ERROR, &err.to_string()),
        Err(join_err) => err_response(
            Some(id),
            RPC_INTERNAL_ERROR,
            &format!("config.set task failed: {join_err}"),
        ),
    }
}
