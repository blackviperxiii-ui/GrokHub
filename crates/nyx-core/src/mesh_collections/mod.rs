//! Shared mesh collection framework (Sync 05): typed E2EE item envelopes for
//! workboard, open loops, chat pins/folders, notification read state, Print Lab,
//! adaptive learning, and owner-gated routines/automations.
//!
//! Category policy lives in `mesh-sync-categories.json` (outside
//! `SAFE_APP_PREF_KEYS`). Disabling a category stops export and import without
//! deleting local data; re-enabling backfills idempotently.

mod category;
mod hlc;
mod payloads;
mod sync_ops;

#[cfg(test)]
mod tests;

pub use category::{
    advertise_local_kinds, category_enabled, category_resume_generation, list_categories,
    peer_accepts_kind, peer_has_caps, record_peer_kinds, set_category, SyncCategory,
    CATEGORIES_FILE, PEER_CAPS_FILE,
};
pub use hlc::{hlc_cmp, hlc_dominates, hlc_now};
pub use payloads::{
    AutomationPayload, ChatFolderPayload, ChatStatePayload, LearningBeliefPayload,
    LearningHabitPayload, NoticeStatePayload, OpenLoopPayload, PrintPayload, RoutinePayload,
    WorkCardPayload, SCHEMA_VERSION,
};
pub use sync_ops::{
    acknowledge_routine_claim, apply_collections, category_for_kind_token, claim_routine_owner,
    collection_digest, finalize_routine_claim_if_due, is_placeholder_device_id,
    local_device_may_run_automation, local_device_may_run_routine, local_hub_device_id,
    portable_trigger_label, record_print_usage, remember_local_device_id, remote_automations,
    remote_routines, retained_present_keys, routine_owner_meta, scan_live_collections,
    set_chat_pin_explicit, strip_unsupported_collections, this_device_owns_automation,
    this_device_owns_routine, transfer_routine_owner, RoutineClaimOutcome, RoutineSyncMeta,
    AUTOMATION_OWNERS_FILE, CHAT_STATE_FILE, COLLECTION_META_FILE, NOTICE_STATE_FILE,
    PRINT_PRINTERS_FILE, PRINT_USAGE_FILE, ROUTINE_CLAIM_TIMEOUT_MS, ROUTINE_SYNC_SIDECAR,
    WORK_DELETED_FILE,
};
