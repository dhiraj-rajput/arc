//! Local JSON-RPC 2.0 schema and cross-OS secure socket/pipe transport.

pub mod error;
pub mod framing;
pub mod lock;
pub mod platform_ipc;
pub mod schema;

pub use error::IpcError;
pub use framing::{
    IncomingFrame, IpcLineReader, MAX_IPC_LINE_BYTES, MAX_MALFORMED_JSON_STRIKES, check_handshake,
    read_bounded_line, write_json_line,
};
pub use lock::InstanceLock;
#[cfg(unix)]
pub use platform_ipc::current_unix_uid;
pub use platform_ipc::{
    LocalIpcListener, LocalIpcStream, resolve_ipc_endpoint, resolve_ipc_endpoint_with,
};
#[cfg(feature = "ts-export")]
pub use schema::export_ts_bindings;
pub use schema::{
    ApprovalItem, ApprovalRespondParams, ApprovalRespondResult, ApprovalsListResult,
    BenchmarkParams, BenchmarkResult, BenchmarkRunMetrics, ConfigGetParams, ConfigGetResult,
    ConfigSetParams, ConfigSetResult, ContactPresence, ContactRevokeParams, ContactRevokeResult,
    ContactSummary, ContactTrustParams, ContactsListResult, ContactsPresenceParams,
    ContactsPresenceResult, DaemonServiceParams, DaemonServiceResult, DoctorCheck,
    DoctorCheckStatus, DoctorParams, DoctorResult, EventsReplayParams, EventsReplayResult,
    GetParams, GetResult, Handshake, HandshakeParams, HistoryEntry, HistoryParams, HistoryResult,
    IPC_PROTOCOL_VERSION, JSONRPC_VERSION, JsonRpcError, JsonRpcErrorResponse, JsonRpcId,
    JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, JsonRpcSuccessResponse,
    OfferChangedEvent, OfferItem, OfferManifestParams, OfferManifestResult, OfferRespondParams,
    OffersListResult, PairChangedEvent, PairConfirmParams, PairConfirmResult, PairJoinParams,
    PairJoinResult, PairStartParams, PairStartResult, PairStatusResult, RPC_CANCELLED,
    RPC_DECLINED, RPC_DISK_FULL, RPC_INTEGRITY, RPC_INTERNAL_ERROR, RPC_INVALID_PARAMS,
    RPC_INVALID_REQUEST, RPC_METHOD_NOT_FOUND, RPC_PARSE_ERROR, RPC_PERMISSION, RPC_UNREACHABLE,
    RPC_VERSION_MISMATCH, RecvParams, RecvResult, RouteChangedEvent, SendParams, SendResult,
    SendState, ShutdownResult, StatusResult, TransferControlParams, TransferControlResult,
    TransferDoneEvent, TransferListItem, TransferProgressEvent, TransfersListResult, VerifyParams,
    VerifyResult, WhoamiResult,
};
