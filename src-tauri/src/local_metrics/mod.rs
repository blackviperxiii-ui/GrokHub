//! Live speed, time to first token and memory use of the loaded local model.

use nyx_agent::route::local_metrics::{self, Snapshot};

use crate::{capabilities, off_main};

/// `None` when no local model is loaded. The backend reads at most once a second.
#[tauri::command]
pub(crate) async fn get_local_metrics() -> Result<Option<Snapshot>, String> {
    if !capabilities::current().local_ai {
        return Ok(None);
    }
    off_main(local_metrics::snapshot).await
}
