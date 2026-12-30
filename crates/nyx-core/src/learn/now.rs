//! One "right now" snapshot both engines read.
//!
//! Each app already knows pieces of this (quiet hours, a running turn, Halt,
//! the game guard, the power source), and each decider used to read its own.
//! The desktop shell publishes one [`SituationalContext`] through
//! [`super::hub::set_context`]; every decider reads the same picture.
//! [`Snapshot`] and [`super::hub::set_now`] stay as thin wrappers over that
//! single state.

use serde::Serialize;

use super::decide::Situation;

/// Yes / No / Unknown for signals a platform may not report (for example
/// gaming on macOS, where the game guard currently detects nothing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Tri {
    Yes,
    No,
    #[default]
    Unknown,
}

/// GPU busy percent buckets. Defaults: Low < 30%, Mid 30–79%, High ≥ 80%,
/// Unknown when unavailable. Callers should apply hysteresis at the
/// boundaries (see [`gpu_busy_from_pct`]) so a value oscillating at 30 or 80
/// does not flip every sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GpuBusy {
    #[default]
    Unknown,
    Low,
    Mid,
    High,
}

/// Printer phase for learning context. No cooldown; printing alone is not a
/// decision hold. Aggregated across printers by the desktop shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PrintPhase {
    #[default]
    None,
    Preparing,
    Printing,
    Paused,
    Done,
    Error,
    Unknown,
}

/// Local model sidecar phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LocalModel {
    #[default]
    NotLoaded,
    Idle,
    Busy,
    Starting,
}

/// Cached network state. Never probed from a learner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Net {
    Offline,
    #[default]
    Online,
    Degraded,
}

/// Bucketed counts: 0, 1, 2–3, 4+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CountBucket {
    #[default]
    Zero,
    One,
    Few,
    Many,
}

impl CountBucket {
    /// Map a raw count into the fixed buckets.
    pub fn from_count(n: u32) -> Self {
        match n {
            0 => Self::Zero,
            1 => Self::One,
            2 | 3 => Self::Few,
            _ => Self::Many,
        }
    }
}

/// GPU Low < 30, Mid 30–79, High ≥ 80. When `prev` is set, a 5-point band
/// around each boundary keeps the previous bucket so chatter at 30/80 does
/// not flip every second.
pub fn gpu_busy_from_pct(pct: Option<u8>, prev: GpuBusy) -> GpuBusy {
    let Some(p) = pct else {
        return GpuBusy::Unknown;
    };
    match prev {
        GpuBusy::Low if p < 35 => GpuBusy::Low,
        GpuBusy::Mid if (25..85).contains(&p) => GpuBusy::Mid,
        GpuBusy::High if p >= 75 => GpuBusy::High,
        _ => match p {
            0..=29 => GpuBusy::Low,
            30..=79 => GpuBusy::Mid,
            _ => GpuBusy::High,
        },
    }
}

/// The live "right now" picture. Only enums, booleans and numeric buckets —
/// no strings, paths, game names, printer names or identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SituationalContext {
    /// Unix ms when this copy was built.
    pub at_ms: u64,
    /// Local hour 0–23.
    pub local_hour: u8,
    /// Local weekday, 0 = Sunday.
    pub weekday: u8,
    /// True once a real UTC offset (including UTC+0) is known from the OS
    /// or the window clock. False only before any offset has been set.
    pub offset_known: bool,
    pub quiet_hours: bool,
    pub gaming: Tri,
    pub fullscreen: bool,
    pub gpu_busy: GpuBusy,
    pub on_battery: bool,
    pub contended: bool,
    pub print: PrintPhase,
    pub local_model: LocalModel,
    pub net: Net,
    pub cloud_limited: bool,
    /// A turn is running, or the user is typing / has a question waiting.
    pub turn_busy: bool,
    pub halted: bool,
    /// When a timed Halt hold ends (unix ms). `None` means not on a timed
    /// hold (cleared, or `haltHoldMin` 0 until send). Decision reads apply
    /// this so learning resumes after expiry even if no publisher refresh
    /// has run yet (e.g. local models off).
    pub halt_expires_at_ms: Option<u64>,
    /// Dismissals in the last 24 h, bucketed.
    pub recent_dismissals: CountBucket,
    /// Current-turn strike / repeat / stall count, bucketed.
    pub error_streak: CountBucket,
    /// Distinct from [`Self::error_streak`]: the active turn is stalled.
    pub stalled: bool,
}

impl SituationalContext {
    /// What the decision engine holds changes back for.
    ///
    /// Busy = turn busy, or gaming = Yes. Unknown gaming falls back to
    /// fullscreen or contention so macOS (no game probe) still holds under
    /// a fullscreen or contended machine without blocking the app when both
    /// are clear.
    /// Halt still holds right now, honouring a timed deadline without a
    /// publisher refresh.
    pub fn halted_now(self) -> bool {
        if !self.halted {
            return false;
        }
        match self.halt_expires_at_ms {
            Some(until) => crate::now_ms() < until,
            None => true,
        }
    }

    pub fn situation(self) -> Situation {
        let gaming_busy = match self.gaming {
            Tri::Yes => true,
            Tri::No => false,
            Tri::Unknown => self.fullscreen || self.contended,
        };
        Situation {
            quiet: self.quiet_hours,
            busy: self.turn_busy || gaming_busy,
            halted: self.halted_now(),
        }
    }

    /// Compatibility snapshot derived from this single state.
    pub fn snapshot(self) -> Snapshot {
        Snapshot {
            quiet: self.quiet_hours,
            busy: self.turn_busy,
            halted: self.halted_now(),
            gaming: matches!(self.gaming, Tri::Yes),
            on_battery: self.on_battery,
        }
    }

    /// Versioned hash of enum fields excluding `at_ms`, so identical
    /// situations hash identically across clock ticks.
    pub fn context_hash(self) -> u64 {
        // FNV-1a 64 over the stable fields. Version byte first so a layout
        // change gets a new family of hashes.
        const VER: u64 = 1;
        let mut h = 0xcbf29ce484222325u64 ^ VER;
        let mut mix = |b: u8| {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        };
        mix(self.local_hour);
        mix(self.weekday);
        mix(u8::from(self.offset_known));
        mix(u8::from(self.quiet_hours));
        mix(self.gaming as u8);
        mix(u8::from(self.fullscreen));
        mix(self.gpu_busy as u8);
        mix(u8::from(self.on_battery));
        mix(u8::from(self.contended));
        mix(self.print as u8);
        mix(self.local_model as u8);
        mix(self.net as u8);
        mix(u8::from(self.cloud_limited));
        mix(u8::from(self.turn_busy));
        mix(u8::from(self.halted));
        mix(self.recent_dismissals as u8);
        mix(self.error_streak as u8);
        mix(u8::from(self.stalled));
        h
    }
}

/// What is going on at this moment. Derived from [`SituationalContext`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// Inside the user's quiet hours.
    pub quiet: bool,
    /// A turn is running, or the user is typing or has a question waiting.
    pub busy: bool,
    /// Halt is on.
    pub halted: bool,
    /// A game is running (gaming = Yes only; Unknown is false here).
    pub gaming: bool,
    /// The PC runs from its battery.
    pub on_battery: bool,
}

impl Snapshot {
    const QUIET: u8 = 1;
    const BUSY: u8 = 2;
    const HALTED: u8 = 4;
    const GAMING: u8 = 8;
    const ON_BATTERY: u8 = 16;

    /// The snapshot as one byte, for tests and thin callers.
    pub fn bits(self) -> u8 {
        [
            (self.quiet, Self::QUIET),
            (self.busy, Self::BUSY),
            (self.halted, Self::HALTED),
            (self.gaming, Self::GAMING),
            (self.on_battery, Self::ON_BATTERY),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(0, |bits, (_, bit)| bits | bit)
    }

    pub fn from_bits(bits: u8) -> Self {
        Self {
            quiet: bits & Self::QUIET != 0,
            busy: bits & Self::BUSY != 0,
            halted: bits & Self::HALTED != 0,
            gaming: bits & Self::GAMING != 0,
            on_battery: bits & Self::ON_BATTERY != 0,
        }
    }

    /// Merge this thin snapshot into a full context (tests and wrappers).
    pub fn into_context(self) -> SituationalContext {
        SituationalContext {
            quiet_hours: self.quiet,
            turn_busy: self.busy,
            halted: self.halted,
            gaming: if self.gaming { Tri::Yes } else { Tri::No },
            on_battery: self.on_battery,
            ..SituationalContext::default()
        }
    }

    /// What the decision engine holds changes back for. A game counts as
    /// busy: nothing should change under a running game.
    pub fn situation(self) -> Situation {
        Situation {
            quiet: self.quiet,
            busy: self.busy || self.gaming,
            halted: self.halted,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_buckets_and_hysteresis() {
        assert_eq!(gpu_busy_from_pct(None, GpuBusy::Unknown), GpuBusy::Unknown);
        assert_eq!(gpu_busy_from_pct(Some(10), GpuBusy::Unknown), GpuBusy::Low);
        assert_eq!(gpu_busy_from_pct(Some(50), GpuBusy::Unknown), GpuBusy::Mid);
        assert_eq!(gpu_busy_from_pct(Some(90), GpuBusy::Unknown), GpuBusy::High);
        // Stay Low through the 30 boundary until 35.
        assert_eq!(gpu_busy_from_pct(Some(32), GpuBusy::Low), GpuBusy::Low);
        assert_eq!(gpu_busy_from_pct(Some(35), GpuBusy::Low), GpuBusy::Mid);
        // Stay High down to 75.
        assert_eq!(gpu_busy_from_pct(Some(78), GpuBusy::High), GpuBusy::High);
        assert_eq!(gpu_busy_from_pct(Some(74), GpuBusy::High), GpuBusy::Mid);
    }

    #[test]
    fn count_buckets() {
        assert_eq!(CountBucket::from_count(0), CountBucket::Zero);
        assert_eq!(CountBucket::from_count(1), CountBucket::One);
        assert_eq!(CountBucket::from_count(2), CountBucket::Few);
        assert_eq!(CountBucket::from_count(3), CountBucket::Few);
        assert_eq!(CountBucket::from_count(4), CountBucket::Many);
        assert_eq!(CountBucket::from_count(99), CountBucket::Many);
    }

    #[test]
    fn unknown_gaming_falls_back_to_fullscreen_or_contention() {
        let clear = SituationalContext {
            gaming: Tri::Unknown,
            ..Default::default()
        };
        assert!(!clear.situation().busy);

        let full = SituationalContext {
            gaming: Tri::Unknown,
            fullscreen: true,
            ..Default::default()
        };
        assert!(full.situation().busy);

        let contended = SituationalContext {
            gaming: Tri::Unknown,
            contended: true,
            ..Default::default()
        };
        assert!(contended.situation().busy);

        let yes = SituationalContext {
            gaming: Tri::Yes,
            ..Default::default()
        };
        assert!(yes.situation().busy);
        assert!(yes.snapshot().gaming);
    }

    #[test]
    fn timed_halt_expires_on_read_without_publisher() {
        let active = SituationalContext {
            halted: true,
            halt_expires_at_ms: Some(crate::now_ms().saturating_add(60_000)),
            ..Default::default()
        };
        assert!(active.halted_now());
        assert!(active.situation().halted);

        let expired = SituationalContext {
            halted: true,
            halt_expires_at_ms: Some(1),
            ..Default::default()
        };
        assert!(!expired.halted_now());
        assert!(!expired.situation().halted);
        assert!(!expired.snapshot().halted);

        let until_send = SituationalContext {
            halted: true,
            halt_expires_at_ms: None,
            ..Default::default()
        };
        assert!(until_send.halted_now());
    }

    #[test]
    fn context_hash_ignores_at_ms() {
        let a = SituationalContext {
            at_ms: 1,
            quiet_hours: true,
            ..Default::default()
        };
        let b = SituationalContext {
            at_ms: 2,
            quiet_hours: true,
            ..Default::default()
        };
        let c = SituationalContext {
            at_ms: 1,
            quiet_hours: false,
            ..Default::default()
        };
        assert_eq!(a.context_hash(), b.context_hash());
        assert_ne!(a.context_hash(), c.context_hash());
    }

    #[test]
    fn snapshot_round_trip_bits() {
        let s = Snapshot {
            quiet: true,
            busy: true,
            halted: false,
            gaming: true,
            on_battery: true,
        };
        assert_eq!(Snapshot::from_bits(s.bits()), s);
    }
}
