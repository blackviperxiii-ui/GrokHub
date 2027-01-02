//! The shell's own settings file, `shell.json` in the GrokHub config folder.
//! The API key is never written here; it lives in the OS keychain. No model or
//! effort is kept: the router picks both, and a model or effort an older build
//! saved is dropped when the file loads.

use nyx_core::personality::Heat;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub const FILE: &str = "shell.json";

/// How chat handles tools that change things, as the cabin's permission mode.
/// No value asks: nothing waits on a person, and a hard step runs on its rail
/// or is refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Approvals {
    /// Runs soft steps; a judge reviews them on an unattended run.
    Auto,
    /// Writes and commands run. A value this build does not know, such as
    /// the old "ask", reads as Always (serde wants it last).
    #[default]
    #[serde(other)]
    Always,
}

impl Approvals {
    pub fn mode(self) -> nyx_agent::PermMode {
        match self {
            Self::Auto => nyx_agent::PermMode::Auto,
            Self::Always => nyx_agent::PermMode::Always,
        }
    }
}

/// Settings → Appearance. A value this build does not know reads as System.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    /// Legacy id; same tokens as Ops Dark.
    Dark,
    OpsDark,
    OledBlack,
    SoftCharcoal,
    Light,
    /// Follows the OS (serde wants the fallback last).
    #[default]
    #[serde(other)]
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ShellSettings {
    pub close_to_tray: bool,
    /// The folder the agent works in. Empty means the cabin's default.
    pub workspace: String,
    pub approvals: Approvals,
    /// Settings → Defaults → Always collapse: thoughts start folded in every
    /// chat. Off until the person turns it on. Same camelCase key as the
    /// cabin (`alwaysCollapseThoughts`).
    pub always_collapse_thoughts: bool,
    /// Settings → Defaults → Show thinking. On by default; the person can
    /// turn it off, so a Hangout reply opens no Thought process card. A Code
    /// session still shows its thoughts.
    pub show_thinking: bool,
    /// The one-time move of `show_thinking` to its on-by-default value has
    /// run. Works as `desktop_control_migrated` does.
    #[serde(default)]
    pub show_thinking_migrated: bool,
    /// Settings → Let Grok control the desktop. On by default wherever the
    /// platform can do it; the person can turn it off.
    pub desktop_control: bool,
    /// The one-time move of `desktop_control` to its on-by-default value has
    /// run (or the file was written by a build that has it). A file without
    /// this key comes from an older build whose stored `false` was only its
    /// default, so [`load`] turns the switch on once and saves this as true.
    /// Every choice made after that stays.
    #[serde(default)]
    pub desktop_control_migrated: bool,
    /// Settings → Bot Desktop: the desktop tools work on a private screen
    /// of their own (Linux). Off until the person turns it on.
    pub bot_desktop: bool,
    /// Always empty: Nyx is the only voice. A preset id an older build saved
    /// reads as empty, and the next save writes it that way.
    #[serde(skip_deserializing)]
    pub personality: String,
    /// Settings → Personality → Adults-only personalities. Off hides the
    /// explicit presets, and a stored pick of one speaks in the default voice.
    /// It only turns on after the one-time 18+ check ([`Self::adult_confirmed`]).
    pub explicit_personalities: bool,
    /// The person confirmed once that they are 18 or older. Asked the first
    /// time adults-only turns on, then never again. No birth date is kept.
    pub adult_confirmed: bool,
    /// When that 18+ yes was given (Unix ms). Empty for a yes carried over
    /// from before it was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adult_confirmed_at_ms: Option<u64>,
    /// Settings → Personality → Dynamic chat: another voice can step in while
    /// the topic calls for it, then hand back. On until the person turns it off.
    #[serde(default = "on")]
    pub dynamic_chat: bool,
    /// Settings → Personality → Heat: how crude the jokes get, used only while
    /// adults-only is on. Cheeky until the person moves it.
    pub quip_heat: Heat,
    pub theme: Theme,
    /// The chat the window had open, reopened at the next launch. Empty after
    /// New chat.
    pub last_chat: String,
    /// Settings → General → the summon hotkey (`os_extras::SUMMON_HOTKEY`).
    /// Off until the person turns it on.
    pub summon_hotkey: bool,
    /// Settings → General → notifications while the window is in the
    /// background: an OK to give, a reply or an automation that finished.
    pub notifications: bool,
    /// Settings → Behavior. A value this build cannot read loads as its default.
    #[serde(deserialize_with = "lenient_behavior")]
    pub behavior: Behavior,
    /// Settings → Appearance → Text size, in percent: one of auto setup's
    /// steps. The window zooms to it.
    #[serde(deserialize_with = "text_size")]
    pub text_size: u16,
    /// Settings → Appearance → Reduce motion: no animations or slides.
    pub reduce_motion: bool,
    /// Notifications only for what needs you: an OK to give or a reply, not
    /// a finished automation (auto setup's "only important").
    pub notify_important: bool,
    /// Settings → General → Do Not Disturb: pause toasts and non-critical OS
    /// notifications while the Bell still records them. Off by default.
    #[serde(default)]
    pub dnd: bool,
    /// Settings → General → Replies & agent runs. On until turned off.
    #[serde(default = "on")]
    pub notify_replies: bool,
    /// Settings → General → Print Lab alerts. On until turned off. Off also
    /// silences safety-critical print alerts (Bell only).
    #[serde(default = "on")]
    pub notify_print_lab: bool,
    /// Settings → General → Automations. On until turned off.
    #[serde(default = "on")]
    pub notify_automations: bool,
    /// Settings → General → App updates. On until turned off.
    #[serde(default = "on")]
    pub notify_updates: bool,
    /// Settings → General → Pulse & proactive. On until turned off.
    #[serde(default = "on")]
    pub notify_proactive: bool,
    /// Settings → General → a failing print alerts in quiet hours and
    /// mid-game. On until the person turns it off.
    #[serde(default = "on")]
    pub print_critical_alerts: bool,
    /// Settings → General → Print Lab alerts play a chime. Off until the
    /// person turns it on.
    #[serde(default)]
    pub alert_chime: bool,
    /// Settings → Code → Pushes and PRs. An unreadable block loads as Ask.
    #[serde(deserialize_with = "crate::code_ship::lenient")]
    pub code_ship: crate::code_ship::CodeShip,
    /// Settings → Labs → Desktop companion. Off until the person turns it on.
    /// Same camelCase key as the cabin (`desktopNyx`).
    #[serde(default)]
    pub desktop_nyx: bool,
    /// She is popped out onto the desktop right now.
    #[serde(default)]
    pub desktop_nyx_undocked: bool,
    /// Her window sits behind other windows instead of floating on top.
    #[serde(default)]
    pub desktop_nyx_behind: bool,
    /// Where her window last settled, in points from the monitor's corner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_nyx_pos: Option<[i32; 2]>,
    /// Adults-only outfits may show on the desktop. Off by default.
    #[serde(default)]
    pub desktop_nyx_adult: bool,
    /// Outfit pinned from the wardrobe; `None` lets her default mode choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_nyx_outfit: Option<String>,
    /// Settings → Appearance → Objectives beside chat: the open objective's
    /// steps and recent chats on the chat's left, a PC snapshot on its right,
    /// in place of the companion dock. Off by default. Same camelCase key as
    /// the cabin (`chatObjectives`).
    pub chat_objectives: bool,
    /// Settings → Behavior → Dockable panels. Off until the person turns it
    /// on; off, the pages keep today's fixed single-page layout.
    #[serde(default)]
    pub dock_panels: bool,
    /// The dock's pane layout, kept across restarts in this file. Read
    /// leniently: a value this build cannot read resets the layout alone.
    #[serde(default, deserialize_with = "lenient_dock_layout")]
    pub dock_layout: DockLayout,
    /// Unofficial Grok CLI proxy toggle under Settings → Account. On by default.
    #[serde(default = "on")]
    pub grok_cli_proxy: bool,
    /// Settings → Local AI → "Retry refused tasks on my local model": when an
    /// online model refuses, the best local model does the task. On by default.
    #[serde(default = "on")]
    pub retry_refused_locally: bool,
}

/// One pane of the dock: its page tabs, the tab showing, and its share of
/// the row. A page id is the shell's page name (`chat`, `pulse`, …).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DockPane {
    /// The pane's stable name: it survives tab moves, so the page mounted in
    /// the pane is not remounted when its tabs change.
    pub id: String,
    pub tabs: Vec<String>,
    /// The showing tab: an index into `tabs`.
    pub active: usize,
    /// This pane's share of the row, per-mille. 0 reads as an equal share.
    pub share: u32,
}

/// Settings → Behavior → Dockable panels: the main pages as rearrangeable
/// tabs in side-by-side panes (the cabin's dock, kept in `shell.json` here).
/// A page sits in exactly one pane; the focused pane's active tab is the
/// page the window is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DockLayout {
    pub panes: Vec<DockPane>,
    /// The pane nav and focus follow: an index into `panes`.
    pub focused: usize,
}

impl Default for DockLayout {
    fn default() -> Self {
        Self {
            panes: vec![DockPane {
                id: "pane-1".to_string(),
                tabs: vec!["chat".to_string()],
                active: 0,
                share: 1000,
            }],
            focused: 0,
        }
    }
}

impl DockLayout {
    /// The same layout with the dock's rules enforced: a page keeps only its
    /// first pane, no pane is left empty, indexes point at real tabs, and a
    /// zero share reads as a full share. Nothing usable left is the default.
    pub fn cleaned(self) -> Self {
        let mut seen = std::collections::HashSet::new();
        let mut panes: Vec<DockPane> = Vec::new();
        for pane in self.panes {
            let tabs: Vec<String> = pane
                .tabs
                .into_iter()
                .filter(|tab| !tab.is_empty() && seen.insert(tab.clone()))
                .collect();
            if tabs.is_empty() {
                continue;
            }
            panes.push(DockPane {
                id: pane.id,
                active: pane.active.min(tabs.len() - 1),
                share: if pane.share == 0 { 1000 } else { pane.share },
                tabs,
            });
        }
        if panes.is_empty() {
            return Self::default();
        }
        Self {
            focused: self.focused.min(panes.len() - 1),
            panes,
        }
    }
}

/// A layout this build cannot read (a hand edit, a newer build's shape)
/// resets to the default; the rest of the file still loads.
fn lenient_dock_layout<'de, D: Deserializer<'de>>(d: D) -> Result<DockLayout, D::Error> {
    let raw = Value::deserialize(d)?;
    Ok(serde_json::from_value::<DockLayout>(raw)
        .map(|layout| layout.cleaned())
        .unwrap_or_default())
}

/// A size this build doesn't offer reads as the step at or below it.
fn text_size<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    let pct = Value::deserialize(d)?.as_u64().unwrap_or(100).min(400);
    Ok(nyx_core::autotune::settings::text_step_for(pct as u16))
}

/// Settings → Behavior: the composer and the limits on scheduled work.
/// Everything but Suggestions starts off, and empty quiet hours are none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Behavior {
    /// Sentence autocomplete in the composer.
    pub autocomplete: bool,
    /// Soft light around the composer while a reply comes in. Off until
    /// Settings turns it on.
    #[serde(default)]
    pub composer_glow: bool,
    /// A few next steps to tap, under the box, on Home and after replies.
    /// On until the person turns it off; off, no chip shows and the reply's
    /// chips block leaves the chat's rules.
    #[serde(default = "on")]
    pub suggestions: bool,
    /// A tap on a reply's own suggestion sends it at once. Off, it goes in
    /// the box to edit first.
    #[serde(default)]
    pub send_reply_chips: bool,
    /// Quiet hours for automations, as `HH:MM`. Both empty is none.
    pub quiet_start: String,
    pub quiet_end: String,
    /// Which way the composer's suggestions lean when two are close.
    #[serde(default)]
    pub lane: Lane,
}

/// Coding or Life: the composer's near-tied suggestions lean this way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lane {
    #[default]
    Coding,
    Life,
}

impl Lane {
    /// Any spelling of "life" is Life; anything else is Coding.
    pub fn read(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("life") {
            Lane::Life
        } else {
            Lane::Coding
        }
    }
}

fn on() -> bool {
    true
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            autocomplete: false,
            composer_glow: false,
            suggestions: true,
            send_reply_chips: false,
            quiet_start: String::new(),
            quiet_end: String::new(),
            lane: Lane::Coding,
        }
    }
}

impl Behavior {
    /// The same choices with quiet hours written as `HH:MM`, or why not.
    pub fn checked(self) -> Result<Self, String> {
        let (quiet_start, quiet_end) = quiet_hours(&self.quiet_start, &self.quiet_end)?;
        Ok(Self {
            quiet_start,
            quiet_end,
            ..self
        })
    }
}

/// Quiet hours as typed: both empty is none, otherwise two different clocks.
pub fn quiet_hours(start: &str, end: &str) -> Result<(String, String), String> {
    let (start, end) = (start.trim(), end.trim());
    if start.is_empty() && end.is_empty() {
        return Ok((String::new(), String::new()));
    }
    if start.is_empty() || end.is_empty() {
        return Err("Set both times, or clear both for no quiet hours.".into());
    }
    let clock = |text: &str| {
        let fixed = nyx_core::normalize_hm(text, "");
        if fixed.is_empty() {
            Err(format!("{text} isn't a time. Use one like 22:00."))
        } else {
            Ok(fixed)
        }
    };
    let (start, end) = (clock(start)?, clock(end)?);
    if start == end {
        return Err("Start and end are the same. Clear both for no quiet hours.".into());
    }
    Ok((start, end))
}

/// Reads each Behavior field on its own, so one value this build can't read
/// (a typo, a newer build's choice) resets that field, never the whole file.
fn lenient_behavior<'de, D: Deserializer<'de>>(d: D) -> Result<Behavior, D::Error> {
    let raw = Value::deserialize(d)?;
    let flag = |key: &str| raw.get(key).and_then(Value::as_bool).unwrap_or(false);
    let text = |key: &str| raw.get(key).and_then(Value::as_str).unwrap_or("");
    let (quiet_start, quiet_end) =
        quiet_hours(text("quietStart"), text("quietEnd")).unwrap_or_default();
    Ok(Behavior {
        autocomplete: flag("autocomplete"),
        composer_glow: flag("composerGlow"),
        suggestions: raw
            .get("suggestions")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        send_reply_chips: flag("sendReplyChips"),
        quiet_start,
        quiet_end,
        lane: Lane::read(text("lane")),
    })
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            workspace: String::new(),
            approvals: Approvals::Always,
            always_collapse_thoughts: false,
            show_thinking: true,
            show_thinking_migrated: true,
            desktop_control: crate::capabilities::current().desktop_app,
            desktop_control_migrated: true,
            bot_desktop: false,
            personality: String::new(),
            explicit_personalities: false,
            adult_confirmed: false,
            adult_confirmed_at_ms: None,
            dynamic_chat: true,
            quip_heat: Heat::Cheeky,
            theme: Theme::System,
            last_chat: String::new(),
            behavior: Behavior::default(),
            summon_hotkey: false,
            notifications: true,
            text_size: 100,
            reduce_motion: false,
            notify_important: false,
            dnd: false,
            notify_replies: true,
            notify_print_lab: true,
            notify_automations: true,
            notify_updates: true,
            notify_proactive: true,
            print_critical_alerts: true,
            alert_chime: false,
            code_ship: crate::code_ship::CodeShip::default(),
            desktop_nyx: false,
            desktop_nyx_undocked: false,
            desktop_nyx_behind: false,
            desktop_nyx_pos: None,
            desktop_nyx_adult: false,
            desktop_nyx_outfit: None,
            chat_objectives: false,
            dock_panels: false,
            dock_layout: DockLayout::default(),
            grok_cli_proxy: true,
            retry_refused_locally: true,
        }
    }
}

impl ShellSettings {
    /// Adults-only personalities in effect: switched on and the 18+ check answered.
    pub fn adults_on(&self) -> bool {
        self.explicit_personalities && self.adult_confirmed
    }

    /// The heat every voice jokes at, or `None` while adults-only is off or the
    /// 18+ check was never answered.
    pub fn adult_heat(&self) -> Option<Heat> {
        self.adults_on().then_some(self.quip_heat)
    }

    /// Adults-only personalities switched `on`, or `None` while turning it on
    /// still needs the one-time 18+ check: nothing changes until it is answered.
    pub fn adults_only(self, on: bool) -> Option<Self> {
        (!on || self.adult_confirmed).then_some(Self {
            explicit_personalities: on,
            ..self
        })
    }

    /// The 18+ check's yes at `now_ms`: remembered for good, with when it was
    /// given (never a birth date), and adults-only turns on.
    pub fn confirm_adult(self, now_ms: u64) -> Self {
        Self {
            adult_confirmed: true,
            adult_confirmed_at_ms: Some(now_ms),
            explicit_personalities: true,
            ..self
        }
    }
}

/// A stop on the Heat dial: anything off the dial (Clean) is Cheeky.
pub fn dial_heat(heat: Heat) -> Heat {
    if Heat::DIAL.contains(&heat) {
        heat
    } else {
        Heat::Cheeky
    }
}

/// Settings → Behavior as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BehaviorView {
    pub close_to_tray: bool,
    pub behavior: Behavior,
}

pub fn behavior_view(settings: &ShellSettings) -> BehaviorView {
    BehaviorView {
        close_to_tray: settings.close_to_tray,
        behavior: settings.behavior.clone(),
    }
}

pub fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE)
}

/// A missing or unreadable file gives the defaults, so a bad edit never blocks startup.
pub fn load(config_dir: &Path) -> ShellSettings {
    // A `model` or `effort` an older build saved is an unknown key now: it is
    // ignored here and gone from the file at the next save.
    let parsed = std::fs::read_to_string(path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str::<ShellSettings>(&raw).ok());
    let readable = parsed.is_some();
    let mut settings = parsed.unwrap_or_default();
    // Desktop control became on by default: an older file has no record of a
    // choice, so it moves to the new default once. Nothing else is touched.
    if readable && !settings.desktop_control_migrated {
        settings.desktop_control = crate::capabilities::current().desktop_app;
        settings.desktop_control_migrated = true;
        let _ = save(config_dir, &settings);
    }
    // Show thinking became on by default the same way.
    if readable && !settings.show_thinking_migrated {
        settings.show_thinking = true;
        settings.show_thinking_migrated = true;
        let _ = save(config_dir, &settings);
    }
    // Adults-only already on from before the 18+ check: that was the person's
    // own opt-in, as the cabin reads it.
    if settings.explicit_personalities {
        settings.adult_confirmed = true;
    }
    settings
}

static SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static SAVE_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Writes through a unique temp file, sync, and rename, so concurrent saves
/// never collide and a crash never leaves half a file.
pub fn save(config_dir: &Path, settings: &ShellSettings) -> Result<(), String> {
    let _guard = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let next = match serde_json::to_value(settings).map_err(|e| e.to_string())? {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    nyx_core::app_json::save_shell_prefs(config_dir, next, |kept| {
        let raw = match kept {
            Some(map) => serde_json::to_string_pretty(map),
            None => serde_json::to_string_pretty(settings),
        }
        .map_err(|e| e.to_string())?;
        write(config_dir, &raw)
    })
}

/// `settings` with the values sync brought from another computer laid over.
pub(crate) fn with_synced(
    settings: ShellSettings,
    synced: Map<String, Value>,
) -> Result<ShellSettings, String> {
    let mut all = serde_json::to_value(&settings).map_err(|e| e.to_string())?;
    if let Value::Object(map) = &mut all {
        map.extend(synced);
    }
    serde_json::from_value(all).map_err(|e| e.to_string())
}

fn write(config_dir: &Path, raw: &str) -> Result<(), String> {
    use std::io::Write;
    let seq = SAVE_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = config_dir.join(format!("{FILE}.{}.{seq}.tmp", std::process::id()));
    let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    if let Err(e) = file
        .write_all(raw.as_bytes())
        .and_then(|()| file.sync_all())
    {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    drop(file);
    if let Err(e) = std::fs::rename(&tmp, path(config_dir)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

/// Unified "Forget learned patterns" entry point for the Settings UI.
pub(crate) fn forget_learned_patterns(
    config_dir: &Path,
) -> Result<nyx_core::learn::hub::ForgetReport, String> {
    #[cfg(desktop)]
    crate::situational::bump_generation();
    nyx_core::learn::hub::forget_learned_patterns_in(config_dir, nyx_core::now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn concurrent_saves_stay_valid_and_clean() {
        let dir = temp_dir("concurrent");
        std::thread::scope(|s| {
            for i in 0..8 {
                let d = &dir;
                s.spawn(move || {
                    for j in 0..5 {
                        let st = ShellSettings {
                            workspace: format!("/home/user/p-{i}-{j}"),
                            ..ShellSettings::default()
                        };
                        save(d, &st).expect("save ok");
                    }
                });
            }
        });
        let raw = std::fs::read_to_string(path(&dir)).expect("shell.json exists");
        let parsed: ShellSettings = serde_json::from_str(&raw).expect("valid json");
        assert!(parsed.workspace.starts_with("/home/user/p-"));
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_shell_json_without_notify_categories_loads_defaults() {
        let dir = temp_dir("notify-migrate");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            path(&dir),
            r#"{"notifications":true,"notifyImportant":true,"printCriticalAlerts":false}"#,
        )
        .expect("write");
        let loaded = load(&dir);
        assert!(loaded.notifications);
        assert!(loaded.notify_important);
        assert!(!loaded.dnd);
        assert!(loaded.notify_replies);
        assert!(loaded.notify_print_lab);
        assert!(loaded.notify_automations);
        assert!(loaded.notify_updates);
        assert!(loaded.notify_proactive);
        assert!(!loaded.print_critical_alerts);
        assert!(!loaded.alert_chime);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = temp_dir("missing");
        assert_eq!(
            load(&dir),
            ShellSettings {
                close_to_tray: true,
                workspace: String::new(),
                approvals: Approvals::Always,
                always_collapse_thoughts: false,
                show_thinking: true,
                show_thinking_migrated: true,
                desktop_control: true,
                desktop_control_migrated: true,
                bot_desktop: false,
                personality: String::new(),
                explicit_personalities: false,
                adult_confirmed: false,
                adult_confirmed_at_ms: None,
                dynamic_chat: true,
                quip_heat: Heat::Cheeky,
                theme: Theme::System,
                last_chat: String::new(),
                behavior: Behavior::default(),
                summon_hotkey: false,
                notifications: true,
                text_size: 100,
                reduce_motion: false,
                notify_important: false,
                dnd: false,
                notify_replies: true,
                notify_print_lab: true,
                notify_automations: true,
                notify_updates: true,
                notify_proactive: true,
                print_critical_alerts: true,
                alert_chime: false,
                code_ship: crate::code_ship::CodeShip::default(),
                desktop_nyx: false,
                desktop_nyx_undocked: false,
                desktop_nyx_behind: false,
                desktop_nyx_pos: None,
                desktop_nyx_adult: false,
                desktop_nyx_outfit: None,
                chat_objectives: false,
                dock_panels: false,
                dock_layout: DockLayout::default(),
                grok_cli_proxy: true,
                retry_refused_locally: true,
            }
        );
    }

    #[test]
    fn a_legacy_personality_pick_reads_as_nyx_and_saves_empty() {
        let dir = temp_dir("nyx");
        assert_eq!(load(&dir).personality, "");
        std::fs::create_dir_all(&dir).expect("dir");
        for old in ["pirate", "whore", "default", "nyx", "my-own-copy"] {
            std::fs::write(path(&dir), format!(r#"{{"personality":"{old}"}}"#)).expect("write");
            let loaded = load(&dir);
            assert_eq!(loaded.personality, "", "{old}");
            save(&dir, &loaded).expect("save");
            let raw = std::fs::read_to_string(path(&dir)).expect("read");
            assert!(raw.contains("\"personality\": \"\""), "{raw}");
            assert!(!raw.contains(old), "{old}: {raw}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = temp_dir("roundtrip");
        let wanted = ShellSettings {
            close_to_tray: false,
            workspace: "/work/notes".into(),
            approvals: Approvals::Always,
            always_collapse_thoughts: true,
            show_thinking: true,
            show_thinking_migrated: true,
            desktop_control: true,
            desktop_control_migrated: true,
            bot_desktop: true,
            personality: String::new(),
            explicit_personalities: true,
            adult_confirmed: true,
            adult_confirmed_at_ms: Some(1_700_000_000_000),
            dynamic_chat: false,
            quip_heat: Heat::Spicy,
            theme: Theme::Dark,
            last_chat: "shell-abc-123".into(),
            behavior: Behavior {
                autocomplete: true,
                composer_glow: true,
                // Off round-trips, though a missing value reads as on.
                suggestions: false,
                send_reply_chips: true,
                quiet_start: "22:00".into(),
                quiet_end: "07:00".into(),
                lane: Lane::Life,
            },
            summon_hotkey: true,
            notifications: false,
            text_size: 100,
            reduce_motion: false,
            notify_important: false,
            dnd: false,
            notify_replies: true,
            notify_print_lab: true,
            notify_automations: true,
            notify_updates: true,
            notify_proactive: true,
            print_critical_alerts: false,
            alert_chime: true,
            code_ship: crate::code_ship::CodeShip::default(),
            desktop_nyx: true,
            desktop_nyx_undocked: true,
            desktop_nyx_behind: false,
            desktop_nyx_pos: Some([100, 200]),
            desktop_nyx_adult: false,
            desktop_nyx_outfit: Some("gaming".into()),
            chat_objectives: true,
            dock_panels: true,
            dock_layout: DockLayout {
                panes: vec![
                    DockPane {
                        id: "left".into(),
                        tabs: vec!["chat".into(), "pulse".into()],
                        active: 1,
                        share: 600,
                    },
                    DockPane {
                        id: "right".into(),
                        tabs: vec!["skills".into()],
                        active: 0,
                        share: 400,
                    },
                ],
                focused: 1,
            },
            grok_cli_proxy: false,
            retry_refused_locally: false,
        };
        save(&dir, &wanted).expect("save");
        assert_eq!(load(&dir), wanted);
        let raw = std::fs::read_to_string(path(&dir)).expect("file");
        assert!(raw.contains("\"closeToTray\": false"), "{raw}");
        assert!(raw.contains("\"workspace\": \"/work/notes\""), "{raw}");
        assert!(raw.contains("\"approvals\": \"always\""), "{raw}");
        assert!(raw.contains("\"alwaysCollapseThoughts\": true"), "{raw}");
        assert!(raw.contains("\"showThinking\": true"), "{raw}");
        assert!(raw.contains("\"desktopControl\": true"), "{raw}");
        assert!(raw.contains("\"personality\": \"\""), "{raw}");
        assert!(raw.contains("\"explicitPersonalities\": true"), "{raw}");
        assert!(raw.contains("\"adultConfirmed\": true"), "{raw}");
        assert!(
            raw.contains("\"adultConfirmedAtMs\": 1700000000000"),
            "{raw}"
        );
        assert!(raw.contains("\"dynamicChat\": false"), "{raw}");
        assert!(raw.contains("\"quipHeat\": \"spicy\""), "{raw}");
        assert!(raw.contains("\"theme\": \"dark\""), "{raw}");
        assert!(raw.contains("\"lastChat\": \"shell-abc-123\""), "{raw}");
        assert!(raw.contains("\"quietStart\": \"22:00\""), "{raw}");
        assert!(raw.contains("\"lane\": \"life\""), "{raw}");
        assert!(raw.contains("\"summonHotkey\": true"), "{raw}");
        assert!(raw.contains("\"notifications\": false"), "{raw}");
        assert!(raw.contains("\"desktopNyx\": true"), "{raw}");
        assert!(raw.contains("\"desktopNyxUndocked\": true"), "{raw}");
        assert!(raw.contains("\"desktopNyxOutfit\": \"gaming\""), "{raw}");
        assert!(raw.contains("\"chatObjectives\": true"), "{raw}");
        assert!(raw.contains("\"dockPanels\": true"), "{raw}");
        assert!(raw.contains("\"dockLayout\""), "{raw}");
        assert!(raw.contains("\"tabs\": [\n          \"chat\","), "{raw}");
        assert!(!dir.join("shell.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thoughts_start_open_until_always_collapse_is_saved() {
        let dir = temp_dir("collapse");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(path(&dir), r#"{"closeToTray":false}"#).expect("write");
        assert!(!load(&dir).always_collapse_thoughts);
        std::fs::write(path(&dir), r#"{"alwaysCollapseThoughts":true}"#).expect("write");
        assert!(load(&dir).always_collapse_thoughts);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn show_thinking_is_on_and_an_older_off_moves_to_on_once() {
        let dir = temp_dir("thinking-migrate");
        assert!(load(&dir).show_thinking, "a new install");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            path(&dir),
            r#"{"closeToTray":false,"showThinking":false,"desktopControl":false,"desktopControlMigrated":true}"#,
        )
        .expect("write");
        let moved = load(&dir);
        assert!(moved.show_thinking);
        assert!(!moved.close_to_tray);
        assert!(!moved.desktop_control, "a choice the person already made");
        let raw = std::fs::read_to_string(path(&dir)).expect("read");
        assert!(raw.contains("\"showThinking\": true"), "{raw}");
        assert!(raw.contains("\"showThinkingMigrated\": true"), "{raw}");
        // Turning it off after the move sticks.
        save(
            &dir,
            &ShellSettings {
                show_thinking: false,
                ..moved
            },
        )
        .expect("save");
        assert!(!load(&dir).show_thinking);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn junk_falls_back_to_the_defaults() {
        let dir = temp_dir("junk");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(path(&dir), "{not json").expect("write");
        assert_eq!(load(&dir), ShellSettings::default());
        std::fs::write(path(&dir), r#"{"model":"  ","closeToTray":false}"#).expect("write");
        assert_eq!(
            load(&dir),
            ShellSettings {
                close_to_tray: false,
                workspace: String::new(),
                approvals: Approvals::Always,
                always_collapse_thoughts: false,
                show_thinking: true,
                show_thinking_migrated: true,
                desktop_control: true,
                desktop_control_migrated: true,
                bot_desktop: false,
                personality: String::new(),
                explicit_personalities: false,
                adult_confirmed: false,
                adult_confirmed_at_ms: None,
                dynamic_chat: true,
                quip_heat: Heat::Cheeky,
                theme: Theme::System,
                last_chat: String::new(),
                behavior: Behavior::default(),
                summon_hotkey: false,
                notifications: true,
                text_size: 100,
                reduce_motion: false,
                notify_important: false,
                dnd: false,
                notify_replies: true,
                notify_print_lab: true,
                notify_automations: true,
                notify_updates: true,
                notify_proactive: true,
                print_critical_alerts: true,
                alert_chime: false,
                code_ship: crate::code_ship::CodeShip::default(),
                desktop_nyx: false,
                desktop_nyx_undocked: false,
                desktop_nyx_behind: false,
                desktop_nyx_pos: None,
                desktop_nyx_adult: false,
                desktop_nyx_outfit: None,
                chat_objectives: false,
                dock_panels: false,
                dock_layout: DockLayout::default(),
                grok_cli_proxy: true,
                retry_refused_locally: true,
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_control_is_on_by_default_on_a_desktop() {
        assert!(ShellSettings::default().desktop_control);
        assert!(ShellSettings::default().desktop_control_migrated);
    }

    #[test]
    fn an_older_file_with_desktop_control_off_moves_to_on_once_and_keeps_everything_else() {
        let dir = temp_dir("desktop-migrate");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            path(&dir),
            r#"{"closeToTray":false,"workspace":"/work/notes","desktopControl":false,"personality":"pirate","theme":"light"}"#,
        )
        .expect("write");
        let loaded = load(&dir);
        assert!(loaded.desktop_control);
        assert!(loaded.desktop_control_migrated);
        assert!(!loaded.close_to_tray);
        assert_eq!(loaded.workspace, "/work/notes");
        assert_eq!(loaded.personality, "");
        assert_eq!(loaded.theme, Theme::Light);
        let raw = std::fs::read_to_string(path(&dir)).expect("read");
        assert!(raw.contains("\"desktopControl\": true"), "{raw}");
        assert!(raw.contains("\"desktopControlMigrated\": true"), "{raw}");
        assert!(raw.contains("\"workspace\": \"/work/notes\""), "{raw}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_choice_made_after_the_move_to_on_is_never_overridden() {
        let dir = temp_dir("desktop-optout");
        let mut chosen = load(&dir);
        chosen.desktop_control = false;
        save(&dir, &chosen).expect("save");
        assert!(!load(&dir).desktop_control);
        assert!(!load(&dir).desktop_control, "a second load keeps it off");
        // The same holds for a file an older build wrote, once it has moved.
        std::fs::write(path(&dir), r#"{"desktopControl":false}"#).expect("write");
        assert!(load(&dir).desktop_control);
        let mut off = load(&dir);
        off.desktop_control = false;
        save(&dir, &off).expect("save");
        assert!(!load(&dir).desktop_control);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_file_is_not_rewritten_by_the_desktop_control_move() {
        let dir = temp_dir("desktop-unreadable");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(path(&dir), "{not json").expect("write");
        let _ = load(&dir);
        assert_eq!(
            std::fs::read_to_string(path(&dir)).expect("read"),
            "{not json"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_model_or_effort_pick_still_loads_and_is_dropped() {
        let dir = temp_dir("retired-pick");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            path(&dir),
            r#"{"model":"grok-5","effort":"high","reasoningEffort":"low","closeToTray":false,"approvals":"auto","personality":"pirate"}"#,
        )
        .expect("write");
        let loaded = load(&dir);
        assert_eq!(
            loaded,
            ShellSettings {
                close_to_tray: false,
                workspace: String::new(),
                approvals: Approvals::Auto,
                always_collapse_thoughts: false,
                show_thinking: true,
                show_thinking_migrated: true,
                desktop_control: true,
                desktop_control_migrated: true,
                bot_desktop: false,
                personality: String::new(),
                explicit_personalities: false,
                adult_confirmed: false,
                adult_confirmed_at_ms: None,
                dynamic_chat: true,
                quip_heat: Heat::Cheeky,
                theme: Theme::System,
                last_chat: String::new(),
                behavior: Behavior::default(),
                summon_hotkey: false,
                notifications: true,
                text_size: 100,
                reduce_motion: false,
                notify_important: false,
                dnd: false,
                notify_replies: true,
                notify_print_lab: true,
                notify_automations: true,
                notify_updates: true,
                notify_proactive: true,
                print_critical_alerts: true,
                alert_chime: false,
                code_ship: crate::code_ship::CodeShip::default(),
                desktop_nyx: false,
                desktop_nyx_undocked: false,
                desktop_nyx_behind: false,
                desktop_nyx_pos: None,
                desktop_nyx_adult: false,
                desktop_nyx_outfit: None,
                chat_objectives: false,
                dock_panels: false,
                dock_layout: DockLayout::default(),
                grok_cli_proxy: true,
                retry_refused_locally: true,
            }
        );
        save(&dir, &loaded).expect("save");
        let raw = std::fs::read_to_string(path(&dir)).expect("file");
        assert!(!raw.contains("\"model\""), "{raw}");
        assert!(!raw.contains("grok-5"), "{raw}");
        assert!(!raw.contains("\"effort\""), "{raw}");
        assert!(!raw.contains("reasoningEffort"), "{raw}");
        assert!(raw.contains("\"approvals\": \"auto\""), "{raw}");
        assert_eq!(load(&dir), loaded);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// AC-3: no saved value asks. The old "ask" (and any unknown value)
    /// loads cleanly as Always, and project chat runs `cargo test` on it.
    #[test]
    fn an_old_ask_or_unknown_approvals_value_reads_as_always() {
        let dir = temp_dir("approvals");
        std::fs::create_dir_all(&dir).expect("dir");
        assert_eq!(ShellSettings::default().approvals, Approvals::Always);
        std::fs::write(path(&dir), r#"{"closeToTray":false,"approvals":"ask"}"#).expect("write");
        let loaded = load(&dir);
        assert_eq!(loaded.approvals, Approvals::Always);
        assert!(!loaded.close_to_tray);
        assert_eq!(loaded.approvals.mode(), nyx_agent::PermMode::Always);
        std::fs::write(path(&dir), r#"{"model":"grok-5","approvals":"yolo"}"#).expect("write");
        assert_eq!(load(&dir).approvals, Approvals::Always);
        std::fs::write(path(&dir), r#"{"approvals":"auto"}"#).expect("write");
        assert_eq!(load(&dir).approvals, Approvals::Auto);
        // Project chat's gate on the loaded setting: the agent crate's
        // `a_code_tab_first_turn_runs_cargo_test` runs `cargo test` on it.
        assert_eq!(
            crate::agent::shell_gate(
                loaded.approvals.mode(),
                false,
                crate::agent::SessionMode::Chat
            ),
            nyx_agent::Gate {
                mode: nyx_agent::PermMode::Always,
                readonly_session: false,
                attended: true,
                desktop: false,
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unknown_theme_reads_as_system() {
        let dir = temp_dir("theme");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(path(&dir), r#"{"theme":"sepia"}"#).expect("write");
        assert_eq!(load(&dir).theme, Theme::System);
        std::fs::write(path(&dir), r#"{"theme":"light"}"#).expect("write");
        assert_eq!(load(&dir).theme, Theme::Light);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn behavior_values_this_build_cannot_read_load_as_the_defaults() {
        let dir = temp_dir("behavior");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            path(&dir),
            r#"{"model":"grok-5","behavior":{"autocomplete":"yes","composerGlow":"on","suggestions":"nope","sendReplyChips":"yes","quietStart":"bedtime","quietEnd":"07:00","dailyTokenBudget":123,"pauseOverBudget":1,"lane":"travel"}}"#,
        )
        .expect("write");
        assert_eq!(
            load(&dir).behavior,
            Behavior {
                autocomplete: false,
                composer_glow: false,
                suggestions: true,
                send_reply_chips: false,
                quiet_start: String::new(),
                quiet_end: String::new(),
                lane: Lane::Coding,
            }
        );
        std::fs::write(path(&dir), r#"{"model":"grok-5","behavior":"loud"}"#).expect("write");
        assert_eq!(load(&dir).behavior, Behavior::default());
        // One bad field leaves the good ones alone, and legacy pauseOverBudget is ignored.
        std::fs::write(
            path(&dir),
            r#"{"behavior":{"autocomplete":true,"composerGlow":true,"suggestions":false,"sendReplyChips":true,"quietStart":"23:00","quietEnd":"6:30","dailyTokenBudget":"lots","pauseOverBudget":true,"lane":" Life "}}"#,
        )
        .expect("write");
        assert_eq!(
            load(&dir).behavior,
            Behavior {
                autocomplete: true,
                composer_glow: true,
                suggestions: false,
                send_reply_chips: true,
                quiet_start: "23:00".into(),
                quiet_end: "06:30".into(),
                lane: Lane::Life,
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quiet_hours_are_both_or_neither() {
        assert_eq!(quiet_hours(" ", ""), Ok((String::new(), String::new())));
        assert_eq!(
            quiet_hours("22:00", " 7:05 "),
            Ok(("22:00".to_string(), "07:05".to_string()))
        );
        assert_eq!(
            quiet_hours("22:00", ""),
            Err("Set both times, or clear both for no quiet hours.".to_string())
        );
        assert_eq!(
            quiet_hours("25:00", "07:00"),
            Err("25:00 isn't a time. Use one like 22:00.".to_string())
        );
        assert_eq!(
            quiet_hours("07:00", "07:00"),
            Err("Start and end are the same. Clear both for no quiet hours.".to_string())
        );
        let picked = Behavior {
            quiet_start: "9:00".into(),
            quiet_end: "17:00".into(),
            ..Behavior::default()
        };
        let checked = picked.checked().unwrap();
        assert_eq!(checked.quiet_start, "09:00");
    }

    #[test]
    fn an_old_shell_json_with_a_token_cap_loads_cleanly() {
        let dir = temp_dir("old-budget");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            path(&dir),
            r#"{"closeToTray":false,"behavior":{"autocomplete":true,"quietStart":"22:00","quietEnd":"07:00","dailyTokenBudget":500000,"pauseOverBudget":true}}"#,
        )
        .expect("write");
        let loaded = load(&dir);
        assert!(!loaded.close_to_tray);
        assert!(loaded.behavior.autocomplete);
        assert_eq!(loaded.behavior.quiet_start, "22:00");
        assert_eq!(loaded.behavior.quiet_end, "07:00");
        let view = serde_json::to_value(behavior_view(&loaded)).expect("view");
        assert!(view["behavior"].get("dailyTokenBudget").is_none());
        assert!(view.get("budgets").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hotkey_starts_off_and_notifications_on() {
        let fresh = ShellSettings::default();
        assert_eq!((fresh.summon_hotkey, fresh.notifications), (false, true));
        // A shell.json from before these switches keeps both defaults.
        let dir = temp_dir("basics");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(path(&dir), r#"{"model":"grok-5","closeToTray":false}"#).expect("write");
        let old = load(&dir);
        assert_eq!((old.summon_hotkey, old.notifications), (false, true));
        std::fs::write(path(&dir), r#"{"summonHotkey":true,"notifications":false}"#)
            .expect("write");
        let set = load(&dir);
        assert_eq!((set.summon_hotkey, set.notifications), (true, false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dynamic_chat_starts_on_and_heat_cheeky_even_in_an_old_file() {
        let fresh = ShellSettings::default();
        assert!(fresh.dynamic_chat);
        assert_eq!(fresh.quip_heat, Heat::Cheeky);
        assert!(!fresh.adult_confirmed);
        assert_eq!(fresh.adult_confirmed_at_ms, None);
        // A shell.json from before these settings.
        let dir = temp_dir("voice-flow");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            path(&dir),
            r#"{"closeToTray":false,"personality":"pirate"}"#,
        )
        .expect("write");
        let old = load(&dir);
        assert!(old.dynamic_chat);
        assert_eq!(old.quip_heat, Heat::Cheeky);
        assert!(!old.adult_confirmed);
        // No timestamp is written until there is one.
        save(&dir, &old).expect("save");
        let raw = std::fs::read_to_string(path(&dir)).expect("read");
        assert!(!raw.contains("adultConfirmedAtMs"), "{raw}");
        assert!(raw.contains("\"dynamicChat\": true"), "{raw}");
        assert!(raw.contains("\"quipHeat\": \"cheeky\""), "{raw}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adults_only_from_before_the_check_counts_as_confirmed() {
        let dir = temp_dir("adult-migrate");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(path(&dir), r#"{"explicitPersonalities":true}"#).expect("write");
        let old = load(&dir);
        assert!(old.explicit_personalities && old.adult_confirmed);
        assert_eq!(old.adult_confirmed_at_ms, None);
        assert!(old.adults_on());
        assert_eq!(old.adult_heat(), Some(Heat::Cheeky));
        // Off stays unconfirmed.
        std::fs::write(path(&dir), r#"{"explicitPersonalities":false}"#).expect("write");
        let off = load(&dir);
        assert!(!off.adult_confirmed && !off.adults_on());
        assert_eq!(off.adult_heat(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn heat_needs_both_the_switch_and_the_18_check() {
        let mut s = ShellSettings {
            quip_heat: Heat::Filthy,
            ..ShellSettings::default()
        };
        assert_eq!(s.adult_heat(), None);
        s.explicit_personalities = true;
        assert_eq!(s.adult_heat(), None, "on without the check is still off");
        s.adult_confirmed = true;
        assert_eq!(s.adult_heat(), Some(Heat::Filthy));
        s.explicit_personalities = false;
        assert_eq!(s.adult_heat(), None);
    }

    #[test]
    fn adults_only_waits_for_the_18_check_then_switches_freely() {
        let fresh = ShellSettings::default();
        // Before the check: refused, nothing changes.
        assert_eq!(fresh.clone().adults_only(true), None);
        // Off is always fine.
        let off = fresh.clone().adults_only(false).expect("off");
        assert!(!off.explicit_personalities);
        let yes = fresh.confirm_adult(1_700_000_000_000);
        assert!(yes.adult_confirmed && yes.explicit_personalities && yes.adults_on());
        assert_eq!(yes.adult_confirmed_at_ms, Some(1_700_000_000_000));
        // After it: off and back on with no second check, the yes kept.
        let off = yes.adults_only(false).expect("off");
        assert!(!off.adults_on() && off.adult_confirmed);
        let on = off.adults_only(true).expect("on again");
        assert!(on.adults_on());
        assert_eq!(on.adult_confirmed_at_ms, Some(1_700_000_000_000));
    }

    #[test]
    fn the_dial_has_no_clean_stop() {
        assert_eq!(dial_heat(Heat::Clean), Heat::Cheeky);
        for heat in Heat::DIAL {
            assert_eq!(dial_heat(heat), heat);
        }
    }

    #[test]
    fn objectives_beside_chat_is_off_until_turned_on() {
        assert!(!ShellSettings::default().chat_objectives);
        let dir = temp_dir("chat-objectives");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(path(&dir), r#"{"theme":"light"}"#).expect("write");
        assert!(!load(&dir).chat_objectives);
        std::fs::write(path(&dir), r#"{"chatObjectives":true}"#).expect("write");
        assert!(load(&dir).chat_objectives);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dock_layout_round_trips_through_the_file() {
        let dir = temp_dir("dock-roundtrip");
        let wanted = ShellSettings {
            dock_panels: true,
            dock_layout: DockLayout {
                panes: vec![
                    DockPane {
                        id: "main".into(),
                        tabs: vec!["chat".into(), "imagine".into()],
                        active: 0,
                        share: 700,
                    },
                    DockPane {
                        id: "side".into(),
                        tabs: vec!["workboard".into()],
                        active: 0,
                        share: 300,
                    },
                ],
                focused: 0,
            },
            ..ShellSettings::default()
        };
        save(&dir, &wanted).expect("save");
        assert_eq!(load(&dir), wanted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dock_layout_keeps_a_page_in_one_pane_only() {
        let messy = DockLayout {
            panes: vec![
                DockPane {
                    id: "a".into(),
                    tabs: vec!["chat".into(), "pulse".into()],
                    active: 9,
                    share: 0,
                },
                DockPane {
                    id: "b".into(),
                    tabs: vec!["pulse".into(), "skills".into()],
                    active: 0,
                    share: 250,
                },
                DockPane {
                    id: "c".into(),
                    tabs: vec![],
                    active: 0,
                    share: 250,
                },
            ],
            focused: 7,
        };
        assert_eq!(
            messy.cleaned(),
            DockLayout {
                panes: vec![
                    DockPane {
                        id: "a".into(),
                        tabs: vec!["chat".into(), "pulse".into()],
                        active: 1,
                        share: 1000,
                    },
                    DockPane {
                        id: "b".into(),
                        tabs: vec!["skills".into()],
                        active: 0,
                        share: 250,
                    },
                ],
                focused: 1,
            }
        );
        // Nothing usable left is the default layout.
        let empty = DockLayout {
            panes: vec![DockPane::default()],
            focused: 0,
        };
        assert_eq!(empty.cleaned(), DockLayout::default());
    }

    #[test]
    fn an_unreadable_dock_layout_resets_alone() {
        let dir = temp_dir("dock-junk");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(
            path(&dir),
            r#"{"closeToTray":false,"dockPanels":true,"dockLayout":{"panes":"wide"}}"#,
        )
        .expect("write");
        let loaded = load(&dir);
        assert!(!loaded.close_to_tray);
        assert!(loaded.dock_panels);
        assert_eq!(loaded.dock_layout, DockLayout::default());
        // A layout saved by hand with a page in two panes loads cleaned.
        std::fs::write(
            path(&dir),
            r#"{"dockLayout":{"panes":[{"tabs":["chat","pulse"],"active":0,"share":500},{"tabs":["pulse"],"active":0,"share":500}],"focused":1}}"#,
        )
        .expect("write");
        assert_eq!(
            load(&dir).dock_layout,
            DockLayout {
                panes: vec![DockPane {
                    id: String::new(),
                    tabs: vec!["chat".into(), "pulse".into()],
                    active: 0,
                    share: 500,
                }],
                focused: 0,
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forget_learned_patterns_clears_learned_stores_and_keeps_shell_settings() {
        let dir = temp_dir("forget-patterns");
        let shell = ShellSettings {
            close_to_tray: false,
            ..ShellSettings::default()
        };
        save(&dir, &shell).expect("save shell");
        std::fs::write(nyx_core::autotune::store::path(&dir), "{}").expect("auto");
        std::fs::write(dir.join(nyx_core::reactions::FILE_NAME), "{}").expect("reactions");
        let _store = nyx_core::learn::events::EventStore::open(&dir).expect("events");

        let report = forget_learned_patterns(&dir).expect("forget");
        assert!(report.cleared_stores.contains(&"events".to_string()));
        assert!(report.cleared_stores.contains(&"autotune".to_string()));
        assert!(!nyx_core::autotune::store::path(&dir).exists());
        assert!(!load(&dir).close_to_tray);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn synced_keys_match_what_the_app_saves() {
        let dir = temp_dir("synced-keys");
        let defaults = ShellSettings::default();
        save(&dir, &defaults).unwrap();
        assert!(nyx_core::app_json::export_safe_app_prefs(&dir, 1_000)
            .unwrap()
            .is_empty());

        let mut chosen = ShellSettings {
            theme: Theme::SoftCharcoal,
            reduce_motion: true,
            chat_objectives: true,
            dynamic_chat: false,
            always_collapse_thoughts: true,
            show_thinking: false,
            ..ShellSettings::default()
        };
        chosen.behavior = Behavior {
            autocomplete: true,
            composer_glow: true,
            suggestions: false,
            send_reply_chips: true,
            quiet_start: "21:30".into(),
            quiet_end: "06:00".into(),
            lane: Lane::Life,
        };
        save(&dir, &chosen).unwrap();
        let sent: Map<String, Value> = nyx_core::app_json::export_safe_app_prefs(&dir, 2_000)
            .unwrap()
            .into_iter()
            .map(|p| (p.key, p.value))
            .collect();
        let saved = serde_json::to_value(&chosen).unwrap();
        assert_eq!(sent.len(), 7);
        for (key, value) in &sent {
            assert_eq!(&saved[key], value, "{key}");
        }
        assert_eq!(with_synced(defaults, sent).unwrap(), chosen);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
