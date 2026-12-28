//! Project chat's logic, shared by the cabin and the Tauri shell: the
//! read-only repo view, test runs, the push guard and PRs, the checks before
//! a commit and before a push from the agent window, and keychain secrets.
//! No UI framework here; each app wraps these calls in its own commands or
//! widgets.

#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::expect_used))]

pub mod activity;
pub mod chat_merge;
pub mod chat_push;
pub mod claude_import;
pub mod commit;
pub mod conflict;
pub mod link;
pub mod locate;
pub mod push;
pub mod range;
pub mod repo;
pub mod rollback;
pub mod runs;
pub mod secrets;
pub mod ship;
