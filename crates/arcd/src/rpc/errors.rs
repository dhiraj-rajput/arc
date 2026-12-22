//! Maps engine errors to the stable RPC codes the CLI turns into exit codes.

use arc_core::CoreError;
use arc_ipc::{
    RPC_CANCELLED, RPC_DISK_FULL, RPC_INTEGRITY, RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS,
    RPC_PERMISSION, RPC_UNREACHABLE,
};
use arc_safety::SafetyError;

pub(super) fn rpc_code(err: &CoreError) -> i32 {
    match err {
        CoreError::Transport(_) | CoreError::Undelivered { .. } | CoreError::DataPlane(_) => {
            RPC_UNREACHABLE
        }
        CoreError::IntegrityMismatch { .. }
        | CoreError::SizeMismatch { .. }
        | CoreError::SourceDrift { .. }
        | CoreError::Safety(
            SafetyError::HashMismatch { .. }
            | SafetyError::SizeMismatch { .. }
            | SafetyError::SourceChanged { .. }
            | SafetyError::SourceDeleted { .. },
        ) => RPC_INTEGRITY,
        CoreError::Cancelled | CoreError::AlreadyCancelled { .. } => RPC_CANCELLED,
        CoreError::InsufficientSpace { .. }
        | CoreError::Safety(SafetyError::InsufficientSpace { .. }) => RPC_DISK_FULL,
        CoreError::Safety(SafetyError::DestinationReadOnly { .. }) => RPC_PERMISSION,
        CoreError::Safety(SafetyError::Io(io))
            if io.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            RPC_PERMISSION
        }
        CoreError::OfferNotFound { .. }
        | CoreError::TransferNotFound { .. }
        | CoreError::OfferExpired { .. }
        | CoreError::DuplicateOffer { .. }
        | CoreError::EmptyPaths
        | CoreError::InvalidEndpointId(_)
        | CoreError::InvalidStateTransition { .. }
        | CoreError::Proto(_)
        | CoreError::Safety(
            SafetyError::PathNotFound { .. }
            | SafetyError::InvalidPath(_)
            | SafetyError::SymlinkAtDestination { .. },
        ) => RPC_INVALID_PARAMS,
        _ => RPC_INTERNAL_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn engine_errors_keep_their_meaning() {
        assert_eq!(rpc_code(&CoreError::Cancelled), RPC_CANCELLED);
        let full = CoreError::InsufficientSpace {
            required: 2,
            available: 1,
        };
        assert_eq!(rpc_code(&full), RPC_DISK_FULL);
        assert_eq!(rpc_code(&CoreError::EmptyPaths), RPC_INVALID_PARAMS);
        assert_eq!(
            rpc_code(&CoreError::OfferNotFound {
                offer_id: "00".to_owned(),
            }),
            RPC_INVALID_PARAMS
        );
        assert_eq!(
            rpc_code(&CoreError::TransferNotFound {
                transfer_id: "00".to_owned(),
            }),
            RPC_INVALID_PARAMS
        );
        assert_eq!(
            rpc_code(&CoreError::OfferExpired {
                offer_id: "00".to_owned(),
            }),
            RPC_INVALID_PARAMS
        );
        assert_eq!(
            rpc_code(&CoreError::InvalidStateTransition {
                offer_id: "00".to_owned(),
                from: "complete",
                to: "paused",
            }),
            RPC_INVALID_PARAMS
        );
        assert_eq!(
            rpc_code(&CoreError::SourceDrift {
                path: PathBuf::from("a.bin"),
            }),
            RPC_INTEGRITY
        );
        assert_eq!(
            rpc_code(&CoreError::DataPlane("peer reset".to_owned())),
            RPC_UNREACHABLE
        );
    }
}
