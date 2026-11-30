//! Portable helpers for tests that run on Linux and Windows.
//!
//! Prefer [`shell`] over raw `echo word word`, hardcoded `/tmp/`, or
//! hand-joined `/` path strings so both CI hosts see the same literals.

pub mod shell;
