//! Run one engine to its end: progress as it goes, a stop that takes everything
//! it started with it, and a stand-in screen when it turns out to need one.

use std::cell::RefCell;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use serde::Deserialize;

use super::super::engines::launch::{command_for, on_hidden_screen, Screen};
use super::super::engines::{engine, EngineId};
use super::super::slice_progress::ProgressPipe;
use super::super::slicer::exit_text;
use super::{Plan, SliceEngine, SliceError, SliceProgress};
use crate::proc_util::{capture_tapped, CaptureOutcome, Captured};

const OUTPUT_CAP: u64 = 4 * 1024 * 1024;
/// Longer than any progress line; junk without a newline can't grow past it.
const MAX_LINE: usize = 16 * 1024;

pub(super) struct Run<'a> {
    pub id: EngineId,
    pub program: &'a Path,
    pub dir: &'a Path,
    pub timeout: Duration,
    pub screen: &'a Screen,
}

/// `result.json`, which the Bambu family writes beside its output.
#[derive(Deserialize)]
struct ResultFile {
    #[serde(default)]
    return_code: i64,
    #[serde(default)]
    error_string: String,
}

impl Run<'_> {
    pub fn engine(
        &self,
        adapter: &dyn SliceEngine,
        plan: &Plan,
        cancelled: &dyn Fn() -> bool,
        on: &mut dyn FnMut(SliceProgress),
    ) -> Result<(), SliceError> {
        let on = RefCell::new(on);
        let pipe = plan
            .pipe_at
            .and_then(|at| Some((at, RefCell::new(ProgressPipe::open(self.dir)?))));
        let mut args = plan.args.clone();
        if let Some((at, pipe)) = &pipe {
            let pipe = pipe.borrow().path().into();
            args.splice(at..at, ["--pipe".into(), pipe]);
        }
        let mut cmd = command_for(self.id, self.program, Some(self.dir), &args)
            .map_err(SliceError::Refused)?;
        let read_pipe = || {
            if let Some((_, pipe)) = &pipe {
                pipe.borrow_mut().drain(&mut **on.borrow_mut());
            }
        };
        let once = |cmd: &mut Command| -> Result<Result<(), Failure>, SliceError> {
            let (tap, chunks) = mpsc::channel::<Vec<u8>>();
            let line = RefCell::new(Vec::new());
            let read = || {
                read_pipe();
                for byte in chunks.try_iter().flatten() {
                    let mut line = line.borrow_mut();
                    if byte != b'\n' && line.len() < MAX_LINE {
                        line.push(byte);
                        continue;
                    }
                    if let Some(progress) = adapter.progress(&String::from_utf8_lossy(&line)) {
                        (on.borrow_mut())(progress);
                    }
                    line.clear();
                }
            };
            let polled = || {
                read();
                cancelled()
            };
            let done = capture_tapped(cmd, self.timeout, OUTPUT_CAP, polled, Some(tap));
            read();
            match done {
                CaptureOutcome::Completed(captured) => Ok(self.judge(&captured)),
                CaptureOutcome::Cancelled => Err(SliceError::Cancelled),
                CaptureOutcome::TimedOut => Err(SliceError::TimedOut),
                CaptureOutcome::SpawnFailed(why) => Err(SliceError::SpawnFailed(why)),
            }
        };
        // These programs slice without a screen, so none is made up front. A
        // build that insists on one says so by failing.
        let Err(failure) = once(&mut cmd)? else {
            return Ok(());
        };
        if self.screen.present {
            return Err(failure.into());
        }
        let Some(asked) = &failure.wants_screen else {
            return Err(failure.into());
        };
        let Some(xvfb) = &self.screen.xvfb else {
            return Err(SliceError::Failed {
                detail: format!(
                    "{} seems to need a screen, and this computer has none. Install Xvfb (the `xvfb` package, or `xorg-server-xvfb` on Arch), or choose another slicer in Settings. It said: {asked} ({})",
                    engine(self.id).name,
                    failure.detail
                ),
            });
        };
        Ok(once(&mut on_hidden_screen(xvfb, &cmd))??)
    }

    /// Whether the engine did its work. Some end well after an error, and
    /// only their result file says so.
    fn judge(&self, captured: &Captured) -> Result<(), Failure> {
        let result = self.result_file();
        if captured.success && result.as_ref().is_none_or(|r| r.return_code == 0) {
            return Ok(());
        }
        if let Some(result) = result.filter(|r| r.return_code != 0) {
            let mut detail = match result.error_string.trim() {
                "" => self.ended(result.return_code),
                why => why.to_string(),
            };
            // The file has a general sentence; the output names the setting.
            let why = reason(&captured.stdout).or_else(|| reason(&captured.stderr));
            if let Some(why) = why.filter(|why| !detail.contains(why)) {
                detail = format!("{detail} ({why})");
            }
            return Err(Failure {
                detail,
                wants_screen: None,
            });
        }
        let output = format!("{}\n{}", captured.stdout, captured.stderr);
        Err(Failure {
            detail: last_words(&output).unwrap_or_else(|| match captured.code {
                Some(code) => self.ended(code.into()),
                None => "it crashed".into(),
            }),
            wants_screen: output
                .lines()
                .map(str::trim)
                .find(|line| mentions_screen(line))
                .map(|line| line.chars().take(300).collect()),
        })
    }

    /// What an exit code means. Only OrcaSlicer documents its own.
    fn ended(&self, code: i64) -> String {
        match self.id {
            EngineId::OrcaSlicer => exit_text(code),
            _ => format!("it ended with code {code}"),
        }
    }

    fn result_file(&self) -> Option<ResultFile> {
        let paths = [
            self.dir.join("out/result.json"),
            self.dir.join("result.json"),
        ];
        let text = paths.iter().find_map(|p| std::fs::read(p).ok())?;
        serde_json::from_slice(&text).ok()
    }
}

struct Failure {
    detail: String,
    /// The line that mentions one.
    wants_screen: Option<String>,
}

impl From<Failure> for SliceError {
    fn from(failure: Failure) -> Self {
        Self::Failed {
            detail: failure.detail,
        }
    }
}

const SCREEN_WORDS: [&str; 8] = [
    "display", "x server", "wayland", "glfw", "gtk", "egl", "opengl", "xcb",
];

fn mentions_screen(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    SCREEN_WORDS.iter().any(|word| text.contains(word))
}

/// What the Bambu family prints right before it gives up.
fn reason(output: &str) -> Option<&str> {
    const INVALID: &str = "got error when validate: ";
    if let Some((_, why)) = output.split_once(INVALID) {
        return why.lines().next().map(str::trim);
    }
    let mut lines = output.lines().rev().map(str::trim);
    lines.find(|l| l.starts_with("run found error"))?;
    // Lines with a time are for its developers.
    lines
        .next()
        .filter(|l| !l.is_empty() && !l.starts_with('['))
}

/// The lines that say why: those that name an error, or else the last ones.
fn last_words(output: &str) -> Option<String> {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !mentions_screen(l))
        .collect();
    let errors: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| {
            let l = l.to_ascii_lowercase();
            ["error", "fail", "cannot", "can't", "missing"]
                .iter()
                .any(|word| l.contains(word))
        })
        .collect();
    let from = if errors.is_empty() { &lines } else { &errors };
    let words = from[from.len().saturating_sub(3)..].join(" ");
    let short: String = words.chars().take(600).collect();
    (!short.is_empty()).then_some(short)
}
