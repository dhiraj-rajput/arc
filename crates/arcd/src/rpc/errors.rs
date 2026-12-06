//! Maps engine errors to the stable RPC codes the CLI turns into exit codes.

use arc_core::CoreError;
use arc_ipc::{
    RPC_CANCELLED, RPC_DECLINED, RPC_DISK_FULL, RPC_INTEGRITY, RPC_INTERNAL_ERROR, RPC_PERMISSION,
    RPC_UNREACHABLE,
};
use arc_safety::SafetyError;

pub(super) fn rpc_code(err: &CoreError) -> i32 {
    match err {
        CoreError::Declined { .. } => RPC_DECLINED,
        CoreError::Transport(_) | CoreError::Undelivered { .. } => RPC_UNREACHABLE,
        CoreError::IntegrityMismatch { .. }
        | CoreError::SizeMismatch { .. }
        | CoreError::Safety(SafetyError::HashMismatch { .. } | SafetyError::SizeMismatch { .. }) => {
            RPC_INTEGRITY
        }
        CoreError::Cancelled | CoreError::AlreadyCancelled { .. } => RPC_CANCELLED,
        CoreError::InsufficientSpace { .. }
        | CoreError::Safety(SafetyError::InsufficientSpace { .. }) => RPC_DISK_FULL,
        CoreError::Safety(SafetyError::DestinationReadOnly { .. }) => RPC_PERMISSION,
        CoreError::Safety(SafetyError::Io(io))
            if io.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            RPC_PERMISSION
        }
        _ => RPC_INTERNAL_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_errors_keep_their_meaning() {
        assert_eq!(rpc_code(&CoreError::Cancelled), RPC_CANCELLED);
        let full = CoreError::InsufficientSpace {
            required: 2,
            available: 1,
        };
        assert_eq!(rpc_code(&full), RPC_DISK_FULL);
        assert_eq!(rpc_code(&CoreError::EmptyPaths), RPC_INTERNAL_ERROR);
    }
}
