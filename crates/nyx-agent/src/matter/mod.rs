//! Matter controller: sidecar JSON-RPC, sealed fabric credentials, lazy download.

pub mod bridge;
pub mod ensure;
pub mod rpc;
pub mod store;

pub use bridge::{forward_command, BridgeDeviceSpec, BridgeStatus, BridgedCommand};

pub use ensure::{
    already_sealed, ensure, ensure_after_lan_scan, ensure_for_home_action, kick_background,
    lan_needs_sidecar, Ensured,
};
pub use rpc::{Client, Launch, MatterError};
pub use store::{
    classify_key, delete_fabric_key, fabric_account, fabric_dir, fabric_dir_contains,
    get_fabric_key, get_sealed_state, os_backend, put_fabric_key, put_sealed_state, storage_delete,
    storage_get, storage_set, StorageKey,
};
