//! Portable helpers for tests that run on Linux and Windows.
//!
//! Prefer [`shell`] over raw `echo word word`, hardcoded `/tmp/`, or
//! hand-joined `/` path strings so both CI hosts see the same literals.

#[cfg(any(test, feature = "test-support"))]
pub mod data_dir;
#[cfg(any(test, feature = "test-support"))]
pub mod files_root;
#[cfg(any(test, feature = "test-support"))]
pub mod http;
#[cfg(any(test, feature = "test-support"))]
pub mod mesh_worker;
pub mod shell;
