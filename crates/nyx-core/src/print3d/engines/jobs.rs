//! One install, update or remove per engine at a time, as steps Settings can
//! show. A job that ends well disappears; one that fails stays with its reason
//! until the next try.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;

use crate::model_download::Control;

use super::EngineId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "step", rename_all = "camelCase")]
pub enum Step {
    Resolving,
    Downloading { done: u64, total: Option<u64> },
    Verifying,
    Unpacking,
    Checking,
    Removing,
}

impl Step {
    /// Install steps only move forward; removing is on its own.
    fn rank(&self) -> u8 {
        match self {
            Self::Resolving => 0,
            Self::Downloading { .. } => 1,
            Self::Verifying => 2,
            Self::Unpacking => 3,
            Self::Checking => 4,
            Self::Removing => 5,
        }
    }

    pub fn can_cancel(&self) -> bool {
        matches!(self, Self::Resolving | Self::Downloading { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Done,
    Cancelled,
    Failed(String),
}

enum Job {
    Running { step: Step, ctl: Arc<Control> },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum JobView {
    Running {
        #[serde(flatten)]
        step: Step,
        can_cancel: bool,
    },
    Failed {
        message: String,
    },
}

#[derive(Default)]
pub struct Jobs(Mutex<BTreeMap<EngineId, Job>>);

impl Jobs {
    fn map(&self) -> MutexGuard<'_, BTreeMap<EngineId, Job>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn begin_install(self: &Arc<Self>, id: EngineId) -> Result<Ticket, String> {
        self.begin(id, Step::Resolving)
    }

    pub fn begin_remove(self: &Arc<Self>, id: EngineId) -> Result<Ticket, String> {
        self.begin(id, Step::Removing)
    }

    fn begin(self: &Arc<Self>, id: EngineId, step: Step) -> Result<Ticket, String> {
        let mut map = self.map();
        if matches!(map.get(&id), Some(Job::Running { .. })) {
            return Err(format!(
                "{} is already being changed.",
                super::engine(id).name
            ));
        }
        let ctl = Arc::new(Control::default());
        let job = Job::Running {
            step,
            ctl: ctl.clone(),
        };
        map.insert(id, job);
        Ok(Ticket {
            jobs: self.clone(),
            id,
            ctl,
            open: true,
        })
    }

    /// Stop a download. False once the files are being put in place.
    pub fn cancel(&self, id: EngineId) -> bool {
        match self.map().get(&id) {
            Some(Job::Running { step, ctl }) if step.can_cancel() => {
                ctl.cancel();
                true
            }
            _ => false,
        }
    }

    /// Drop a failure the user has dealt with another way.
    pub fn dismiss(&self, id: EngineId) {
        let mut map = self.map();
        if matches!(map.get(&id), Some(Job::Failed(_))) {
            map.remove(&id);
        }
    }

    pub fn view(&self, id: EngineId) -> Option<JobView> {
        Some(match self.map().get(&id)? {
            Job::Running { step, ctl } => JobView::Running {
                step: step.clone(),
                can_cancel: step.can_cancel() && !ctl.cancelled(),
            },
            Job::Failed(message) => JobView::Failed {
                message: message.clone(),
            },
        })
    }
}

/// The right to change one engine. Dropped without [`Ticket::end`] (a panic),
/// it frees the engine with an error instead of leaving it busy for good.
pub struct Ticket {
    jobs: Arc<Jobs>,
    id: EngineId,
    pub ctl: Arc<Control>,
    open: bool,
}

impl Ticket {
    pub fn step(&self, next: Step) {
        if let Some(Job::Running { step, .. }) = self.jobs.map().get_mut(&self.id) {
            if next.rank() >= step.rank() {
                *step = next;
            }
        }
    }

    pub fn end(mut self, end: End) {
        self.close(end);
    }

    fn close(&mut self, end: End) {
        self.open = false;
        let mut map = self.jobs.map();
        match end {
            End::Done | End::Cancelled => {
                map.remove(&self.id);
            }
            End::Failed(message) => {
                map.insert(self.id, Job::Failed(message));
            }
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if self.open {
            self.close(End::Failed("That stopped unexpectedly. Try again.".into()));
        }
    }
}
