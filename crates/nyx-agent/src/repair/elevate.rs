//! Elevated repair steps: the OS admin prompt, never a typed password.
//!
//! Plans keep the raw command and an `elevated` flag. This module runs that
//! command through [`crate::elevate`] (`root_sh` / `admin_ps` / `admin_sh`) and
//! maps the [`Elevated`] answer onto a step mark and a STEP_OK / STEP_FAILED
//! reply.

use crate::elevate::{admin_ps, admin_sh, root_sh, Elevated};

use super::apply::{StepMark, STEP_FAILED, STEP_OK};
use super::probes::Os;

/// Run one elevated repair command behind the OS prompt.
pub fn run(os: Os, command: &str) -> Elevated {
    match os {
        Os::Linux => root_sh(command),
        Os::Windows => admin_ps(command),
        Os::Mac => admin_sh(command),
    }
}

/// Where the live checklist puts an elevated outcome.
pub fn step_mark(outcome: &Elevated) -> StepMark {
    match outcome {
        Elevated::Done => StepMark::Done,
        // The user closed or refused the prompt: the step never ran.
        Elevated::Dismissed => StepMark::Skipped,
        Elevated::NoPrompt | Elevated::Failed(_) => StepMark::Failed,
    }
}

/// What [`super::ApplyRun::step_finished`] would read for a non-elevated step.
/// Prefer [`step_mark`] + [`ApplyRun::step_elevated_finished`] for elevated.
pub fn step_reply(outcome: &Elevated) -> String {
    match outcome {
        Elevated::Done => STEP_OK.to_string(),
        Elevated::Dismissed => format!("{STEP_FAILED} the admin prompt was dismissed"),
        Elevated::NoPrompt => {
            format!("{STEP_FAILED} no admin prompt could be shown on this computer")
        }
        Elevated::Failed(why) => format!("{STEP_FAILED} {why}"),
    }
}

/// Plain stop line when elevation did not finish the step.
pub fn stop_reason(outcome: &Elevated, plain: &str) -> Option<String> {
    let step = plain.trim_end_matches('.');
    match outcome {
        Elevated::Done => None,
        Elevated::Dismissed => Some(format!(
            "You closed the admin prompt for \"{step}\", so I stopped there."
        )),
        Elevated::NoPrompt => Some(format!(
            "No admin prompt could be shown for \"{step}\", so I stopped there."
        )),
        Elevated::Failed(why) => Some(format!(
            "A step didn't work ({step}: {why}), so I stopped there."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevated_outcomes_map_to_marks_and_replies() {
        assert_eq!(step_mark(&Elevated::Done), StepMark::Done);
        assert_eq!(step_mark(&Elevated::Dismissed), StepMark::Skipped);
        assert_eq!(step_mark(&Elevated::NoPrompt), StepMark::Failed);
        assert_eq!(
            step_mark(&Elevated::Failed("nope".into())),
            StepMark::Failed
        );

        assert_eq!(step_reply(&Elevated::Done), STEP_OK);
        assert!(step_reply(&Elevated::Dismissed).starts_with(STEP_FAILED));
        assert_eq!(
            stop_reason(&Elevated::Dismissed, "Delete old copies."),
            Some(
                "You closed the admin prompt for \"Delete old copies\", so I stopped there."
                    .into()
            )
        );
        assert_eq!(stop_reason(&Elevated::Done, "Clear the list."), None);
    }
}
