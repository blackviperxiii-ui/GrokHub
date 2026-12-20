//! The control under a click on Windows, through UI Automation: read-only,
//! one read at a time, capped at [`HIT_CAP`] like the AT-SPI read on Linux.
//! Nothing here sends input or touches a game: reading other apps' controls
//! waits while an anti-cheat runs, as reading their window titles does.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use ::windows::Win32::Foundation::POINT;
use ::windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use ::windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, UIA_InvokePatternId,
    UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
};
use nyx_core::desktop_mcp::{ClickTarget, ScreenControl};

/// How long the read may take before the click counts as unknown (Linux's cap).
pub const HIT_CAP: Duration = Duration::from_millis(300);
/// How many parents a hit may climb to reach a control, for text inside a button.
const MAX_CLIMB: usize = 4;
/// How long a focused-window walk may take.
pub const LIST_CAP: Duration = Duration::from_millis(1500);
const LIST_DEPTH: usize = 12;
const LIST_NODES: usize = 80;

/// A read still running past its cap: the next click is unknown until it ends,
/// so a hung app never piles up reader threads.
static BUSY: AtomicBool = AtomicBool::new(false);

/// The control at a screen point. `None` on a timeout, a COM failure, no
/// control there, or while an anti-cheat runs.
pub fn target_at(x: i32, y: i32) -> Option<ClickTarget> {
    if crate::game_guard::current()
        .blocks(crate::game_guard::Guarded::WindowCheck)
        .is_some()
    {
        return None;
    }
    if BUSY.swap(true, Ordering::AcqRel) {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("uia-hit".into())
        .spawn(move || {
            let found = read(x, y);
            BUSY.store(false, Ordering::Release);
            let _ = tx.send(found);
        });
    if spawned.is_err() {
        BUSY.store(false, Ordering::Release);
        return None;
    }
    rx.recv_timeout(HIT_CAP).ok().flatten()
}

/// COM up, one hit test, COM down, all on this thread.
fn read(x: i32, y: i32) -> Option<ClickTarget> {
    // SAFETY: COM is initialized for this thread only and torn down below, after
    // every interface `hit` made has been dropped.
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return None;
    }
    let found = hit(x, y);
    // SAFETY: pairs with the successful CoInitializeEx above.
    unsafe { CoUninitialize() };
    found
}

/// The nearest control at or above the element under the point, with its name,
/// or the name of the text inside it when the control has none.
fn hit(x: i32, y: i32) -> Option<ClickTarget> {
    // SAFETY: plain read-only UI Automation calls on interfaces created here.
    unsafe {
        let uia: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let walker = uia.ControlViewWalker().ok()?;
        let first = uia.ElementFromPoint(POINT { x, y }).ok()?;
        let inner = name_of(&first);
        let mut el = first;
        for _ in 0..=MAX_CLIMB {
            let kind = el.CurrentControlType().ok()?;
            if let Some(role) = nyx_core::uia_role(kind.0) {
                let own = name_of(&el);
                let label = if own.is_empty() { inner } else { own };
                return (!label.is_empty()).then(|| ClickTarget {
                    label,
                    role: role.into(),
                });
            }
            el = walker.GetParentElement(&el).ok()?;
        }
        None
    }
}

/// Actionable controls of the focused window. Times out with the list cap.
pub fn list_controls() -> Result<Vec<ScreenControl>, String> {
    if crate::game_guard::current()
        .blocks(crate::game_guard::Guarded::WindowCheck)
        .is_some()
    {
        return Err(nyx_core::desktop_mcp::CONTROLS_UNAVAILABLE.into());
    }
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err("Screen controls are busy. Read the controls again.".into());
    }
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("uia-list".into())
        .spawn(move || {
            let found = read_list();
            BUSY.store(false, Ordering::Release);
            let _ = tx.send(found);
        });
    if spawned.is_err() {
        BUSY.store(false, Ordering::Release);
        return Err(nyx_core::desktop_mcp::CONTROLS_UNAVAILABLE.into());
    }
    match rx.recv_timeout(LIST_CAP) {
        Ok(found) => found,
        Err(_) => Err("Screen controls timed out. Read the controls again.".into()),
    }
}

fn read_list() -> Result<Vec<ScreenControl>, String> {
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return Err(nyx_core::desktop_mcp::CONTROLS_UNAVAILABLE.into());
    }
    let found = walk_focused();
    unsafe { CoUninitialize() };
    found
}

fn walk_focused() -> Result<Vec<ScreenControl>, String> {
    unsafe {
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| nyx_core::desktop_mcp::CONTROLS_UNAVAILABLE.to_string())?;
        let walker = uia
            .ControlViewWalker()
            .map_err(|_| nyx_core::desktop_mcp::CONTROLS_UNAVAILABLE.to_string())?;
        let root = uia
            .GetFocusedElement()
            .map_err(|_| nyx_core::desktop_mcp::CONTROLS_UNAVAILABLE.to_string())?;
        let mut window = root.clone();
        for _ in 0..8 {
            let kind = window.CurrentControlType().map(|t| t.0).unwrap_or(0);
            if kind == 50032 {
                break;
            }
            match walker.GetParentElement(&window) {
                Ok(parent) => window = parent,
                Err(_) => break,
            }
        }
        let mut rows = Vec::new();
        let mut seen = 0usize;
        walk_el(&walker, &window, "0", 0, &mut seen, &mut rows);
        Ok(rows)
    }
}

fn walk_el(
    walker: &::windows::Win32::UI::Accessibility::IUIAutomationTreeWalker,
    el: &IUIAutomationElement,
    path: &str,
    depth: usize,
    seen: &mut usize,
    rows: &mut Vec<ScreenControl>,
) {
    if *seen >= LIST_NODES || depth > LIST_DEPTH {
        return;
    }
    unsafe {
        let enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false);
        let offscreen = el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(true);
        let kind = el.CurrentControlType().map(|t| t.0).unwrap_or(0);
        if enabled && !offscreen {
            if let Some(role) = nyx_core::uia_role(kind) {
                let rect = el.CurrentBoundingRectangle().unwrap_or_default();
                let w = rect.right.saturating_sub(rect.left);
                let h = rect.bottom.saturating_sub(rect.top);
                if w > 0 && h > 0 {
                    let password = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
                    let label = name_of(el);
                    rows.push(ScreenControl {
                        id: path.to_string(),
                        role: role.into(),
                        label,
                        x: rect.left,
                        y: rect.top,
                        w,
                        h,
                        actions: actions_of(el),
                        password,
                    });
                    *seen += 1;
                }
            }
        }
        let Ok(mut child) = walker.GetFirstChildElement(el) else {
            return;
        };
        let mut i = 0usize;
        loop {
            let child_path = format!("{path}/{i}");
            walk_el(walker, &child, &child_path, depth + 1, seen, rows);
            match walker.GetNextSiblingElement(&child) {
                Ok(next) => child = next,
                Err(_) => break,
            }
            i += 1;
            if *seen >= LIST_NODES {
                break;
            }
        }
    }
}

fn actions_of(el: &IUIAutomationElement) -> Vec<String> {
    let mut actions = Vec::new();
    unsafe {
        if el.GetCurrentPattern(UIA_InvokePatternId).is_ok() {
            actions.push("invoke".into());
        }
        if el.GetCurrentPattern(UIA_ValuePatternId).is_ok() {
            actions.push("set".into());
        }
        if el.GetCurrentPattern(UIA_TogglePatternId).is_ok() {
            actions.push("toggle".into());
        }
        if el.GetCurrentPattern(UIA_SelectionItemPatternId).is_ok() {
            actions.push("select".into());
        }
    }
    if actions.is_empty() {
        actions.push("click".into());
    }
    actions
}

fn name_of(el: &IUIAutomationElement) -> String {
    // SAFETY: a read-only property of a live element.
    unsafe { el.CurrentName() }
        .map(|name| name.to_string().trim().to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn focused_window_walk_returns_refs_or_a_clear_miss() {
        let started = Instant::now();
        let listed = list_controls();
        assert!(
            started.elapsed() < LIST_CAP + Duration::from_secs(2),
            "walk ran past the cap: {:?}",
            started.elapsed()
        );
        match listed {
            Ok(rows) => {
                for row in &rows {
                    assert!(!row.id.is_empty(), "{row:?}");
                    assert!(!row.role.is_empty(), "{row:?}");
                    assert!(row.w > 0 && row.h > 0, "{row:?}");
                    assert!(!row.actions.is_empty(), "{row:?}");
                }
            }
            Err(msg) => {
                assert!(
                    msg.contains("not available")
                        || msg.contains("Read the controls again")
                        || msg.contains("timed out"),
                    "{msg}"
                );
            }
        }
    }

    #[test]
    fn a_second_list_while_busy_asks_to_read_again() {
        BUSY.store(true, Ordering::Release);
        let err = list_controls().unwrap_err();
        BUSY.store(false, Ordering::Release);
        assert!(err.contains("Read the controls again"), "{err}");
    }
}
