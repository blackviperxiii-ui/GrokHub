//! Thin re-export so `nyx-hub code-task` and tests share the agent implementation.

pub use nyx_agent::code_task::{help, parse_cli, run, run_cli, CodeTaskRequest, CodeTaskResult};
