//! How the engine reads the model file (mapped, copied, locked in RAM) and
//! spreads its threads over NUMA nodes: the plan for this machine, and the
//! flags the installed build takes for it. llama.cpp folded `--no-mmap` and
//! `--mlock` into `--load-mode`, so both spellings are in use.

use std::collections::BTreeSet;

use nyx_core::local_profile::Backend;

use super::local_autoconfig::Placement;

/// How one launch reads its model file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LoadMode {
    /// The engine's default: mapped where the device supports it.
    #[default]
    Auto,
    /// Mapped, so a model bigger than the free RAM pages in from disk.
    Mmap,
    /// Read through a small buffer, with no copy left in the process.
    NoMmap,
    /// Mapped and locked, so the system never swaps the weights out.
    Locked,
}

impl LoadMode {
    /// Its `--load-mode` value; `None` leaves the flag out.
    pub fn value(self) -> Option<&'static str> {
        match self {
            LoadMode::Auto => None,
            LoadMode::Mmap => Some("mmap"),
            LoadMode::NoMmap => Some("none"),
            LoadMode::Locked => Some("mmap+mlock"),
        }
    }
}

/// What the load mode depends on.
#[derive(Debug, Clone, Copy)]
pub struct LoadPlan {
    pub windows: bool,
    pub backend: Backend,
    pub placement: Placement,
    /// MB of RAM this launch fills: its share of the weights, KV and buffers.
    /// On Metal that is everything, since the GPU runs from the mapped file.
    pub need_ram_mb: u64,
    /// MB a lock could pin: the whole file, KV and buffers. The engine locks
    /// from the start of the file to the last weight it keeps in RAM, so part
    /// of what went to the GPU is locked too.
    pub lock_mb: u64,
    pub ram_mb: u64,
    pub free_ram_mb: Option<u64>,
    /// A game or low battery has the machine: nothing is locked.
    pub shared: bool,
}

/// Machines with less RAM than this never lock a model.
pub const LOCK_MIN_RAM_MB: u64 = 12 * 1_024;
/// RAM left free beside a locked model, at least; a quarter of all RAM on
/// bigger machines, because locked pages can't be given back.
pub const LOCK_HEADROOM_MB: u64 = 4 * 1_024;

/// The load mode for one launch.
///
/// - Weights wholly in GPU memory: ROCm copies slowly out of a mapped file,
///   and Windows counts the mapped file against the engine while it loads, so
///   both read it unmapped. Others keep the engine's default.
/// - Weights in RAM: locked when there is clear room, mapped when they don't
///   fit the free RAM (unmapped they would go to swap), else the default.
pub fn plan(p: LoadPlan) -> LoadMode {
    if p.placement == Placement::Gpu && p.backend != Backend::Metal {
        return if p.windows || p.backend == Backend::Rocm {
            LoadMode::NoMmap
        } else {
            LoadMode::Auto
        };
    }
    let Some(free) = p.free_ram_mb else {
        return LoadMode::Auto;
    };
    let headroom = LOCK_HEADROOM_MB.max(p.ram_mb / 4);
    if !p.shared && p.ram_mb >= LOCK_MIN_RAM_MB && free > p.lock_mb.saturating_add(headroom) {
        LoadMode::Locked
    } else if p.need_ram_mb > free {
        LoadMode::Mmap
    } else {
        LoadMode::Auto
    }
}

/// `--numa`: how the engine's threads spread over the memory nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Numa {
    /// Evenly over every node.
    Distribute,
    /// Only on the node the engine starts on.
    Isolate,
}

impl Numa {
    pub fn value(self) -> &'static str {
        match self {
            Numa::Distribute => "distribute",
            Numa::Isolate => "isolate",
        }
    }

    /// The saved Advanced choice; anything else is off.
    pub fn parse(s: &str) -> Option<Self> {
        [Numa::Distribute, Numa::Isolate]
            .into_iter()
            .find(|n| n.value() == s)
    }
}

/// The user's choice, on a machine with more than one node and an engine
/// that has the flag.
pub fn numa(want: Option<Numa>, nodes: u32, options: &BTreeSet<String>) -> Option<Numa> {
    want.filter(|_| nodes > 1 && options.contains("--numa"))
}

/// Whether the engine's `--help` offers `mode` under `--load-mode`. The modes
/// are listed on the option's own line or on the indented lines after it.
pub fn offers_mode(help: &str, mode: &str) -> bool {
    let mut lines = help
        .lines()
        .skip_while(|l| !(l.starts_with('-') && l.contains("--load-mode")));
    let own = lines.next().into_iter();
    own.chain(lines.take_while(|l| !l.starts_with('-')))
        .flat_map(|l| l.split(|c: char| !(c.is_ascii_alphanumeric() || c == '+')))
        .any(|word| word == mode)
}

/// `value` of `--load-mode` as (flag, value) for a build with these
/// `options`; `None` when the build has no flag for it and its default stands.
pub fn flag_for(value: &str, options: &BTreeSet<String>) -> Option<(&'static str, Option<String>)> {
    if options.contains("--load-mode") {
        return Some(("--load-mode", Some(value.to_string())));
    }
    let old = match value {
        "none" => "--no-mmap",
        "mmap+mlock" => "--mlock",
        // Mapping was the old builds' default.
        _ => return None,
    };
    options.contains(old).then_some((old, None))
}

/// `args` with its `--load-mode` set to `value`.
pub fn set_mode(args: &mut Vec<String>, value: &str) {
    take_mode(args);
    args.extend(["--load-mode".to_string(), value.to_string()]);
}

/// Remove `--load-mode` from `args` and return its value.
pub fn take_mode(args: &mut Vec<String>) -> Option<String> {
    let at = args.iter().position(|a| a == "--load-mode")?;
    args.drain(at..(at + 2).min(args.len())).nth(1)
}

/// Rewrite `args`' `--load-mode` to what this build takes: an unknown flag
/// stops the engine before it loads.
pub fn fit_to_build(args: &mut Vec<String>, options: &BTreeSet<String>) {
    if options.contains("--load-mode") {
        return;
    }
    if let Some((flag, value)) = take_mode(args).and_then(|v| flag_for(&v, options)) {
        args.push(flag.to_string());
        args.extend(value);
    }
}

#[cfg(test)]
#[path = "local_load_tests.rs"]
mod tests;
