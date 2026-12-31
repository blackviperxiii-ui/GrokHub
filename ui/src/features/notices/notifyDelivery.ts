// Shared notification interruption rules for in-app toasts.
// Mirrors src-tauri/src/os_extras.rs `decide_delivery` precedence for toasts:
// Bell always records non-toastOnly events; this only gates interruptions.

import type { Notice } from "../../notices";

/** Preference categories with Yes/No Settings toggles. */
export type NotifyPrefCategory =
  | "replies"
  | "printLab"
  | "automations"
  | "updates"
  | "proactive"
  | "system";

/** Persisted notify prefs the UI reads from Settings. */
export interface NotifyPrefs {
  /** Master desktop notifications (OS only when off still allows toasts). */
  notifications: boolean;
  notifyImportant?: boolean;
  dnd?: boolean;
  notifyReplies?: boolean;
  notifyPrintLab?: boolean;
  notifyAutomations?: boolean;
  notifyUpdates?: boolean;
  notifyProactive?: boolean;
  /** Allow critical Print Lab through Nyx DND / Quiet Hours / gaming. */
  printCriticalAlerts?: boolean;
}

export interface HushState {
  dnd: boolean;
  quiet: boolean;
  gaming: boolean;
}

const on = (v: boolean | undefined, fallback = true): boolean => (v === undefined ? fallback : v);

/** Maps a Bell notice onto one preference category. */
export function prefCategory(notice: Pick<Notice, "category" | "from">): NotifyPrefCategory {
  switch (notice.category) {
    case "chat":
    case "workboard":
      return "replies";
    case "printLab":
      return "printLab";
    case "automations":
      return "automations";
    case "updates":
      return "updates";
    case "proactive":
      return "proactive";
    case "system":
    case undefined:
      break;
    default: {
      const _exhaustive: never = notice.category;
      void _exhaustive;
      break;
    }
  }
  const from = (notice.from ?? "").toLowerCase();
  if (from.includes("pulse") || from.includes("proactive")) return "proactive";
  if (from.includes("update")) return "updates";
  return "system";
}

function categoryOn(prefs: NotifyPrefs, cat: NotifyPrefCategory): boolean {
  switch (cat) {
    case "replies":
      return on(prefs.notifyReplies);
    case "printLab":
      return on(prefs.notifyPrintLab);
    case "automations":
      return on(prefs.notifyAutomations);
    case "updates":
      return on(prefs.notifyUpdates);
    case "proactive":
      return on(prefs.notifyProactive);
    case "system":
      return true;
    default: {
      const _exhaustive: never = cat;
      return _exhaustive;
    }
  }
}

/** Safety-critical Print Lab: Vision, failure, stalled, filament (priority critical). */
export function isCriticalPrint(notice: Pick<Notice, "category" | "priority">): boolean {
  return notice.category === "printLab" && notice.priority === "critical";
}

/**
 * Whether an in-app toast may interrupt now.
 * Always record in the Bell first; this only gates the toast.
 * toastOnly echoes (Undo) always show.
 * Enabling a category never upgrades a Bell-only event.
 */
export function toastAllowed(
  notice: Notice,
  prefs: NotifyPrefs,
  hush: HushState,
): boolean {
  if (notice.toastOnly) return true;
  if (notice.delivery === "bell") return false;

  const cat = prefCategory(notice);
  if (!categoryOn(prefs, cat)) return false;

  const hushed = hush.dnd || hush.quiet || hush.gaming;
  const criticalPrint = isCriticalPrint(notice);
  const override = on(prefs.printCriticalAlerts);

  if (criticalPrint && override) return true;
  if (hushed) return false;

  // Important only: keep critical/high; drop normal/low (and non-critical print status).
  if (on(prefs.notifyImportant, false)) {
    return notice.priority === "critical" || notice.priority === "high";
  }
  return true;
}

/** Quiet hours active for `HH:MM` start/end at local `now` (ms). Equal start/end → not quiet. */
export function quietHoursActive(start: string, end: string, nowMs = Date.now()): boolean {
  const toMin = (hm: string): number | null => {
    const m = hm.trim().match(/^(\d{1,2}):(\d{2})$/);
    if (!m) return null;
    const h = Number(m[1]);
    const min = Number(m[2]);
    if (h > 23 || min > 59) return null;
    return h * 60 + min;
  };
  const s = toMin(start);
  const e = toMin(end);
  if (s === null || e === null) return false;
  if (s === e) return false;
  const d = new Date(nowMs);
  const at = d.getHours() * 60 + d.getMinutes();
  return s < e ? at >= s && at < e : at >= s || at < e;
}

/** Display label helper for Settings/Bell. */
export function categoryLabelForPref(cat: NotifyPrefCategory): string {
  switch (cat) {
    case "replies":
      return "Replies & agent runs";
    case "printLab":
      return "Print Lab alerts";
    case "automations":
      return "Automations";
    case "updates":
      return "App updates";
    case "proactive":
      return "Pulse & proactive";
    case "system":
      return "System";
    default: {
      const _exhaustive: never = cat;
      return _exhaustive;
    }
  }
}

