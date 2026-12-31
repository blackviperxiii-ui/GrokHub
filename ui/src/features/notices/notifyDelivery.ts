// Shared notification interruption gate for in-app toasts. Mirrors the
// precedence in src-tauri/src/os_extras.rs `decide_delivery`: Bell always
// records non-toastOnly events; this only decides whether a toast may interrupt.

import type { Notice } from "../../notices";

/** Settings the toast gate reads (same persisted shell.json fields as Rust). */
export interface NotifyPrefs {
  /** Desktop notifications master — OS only; toasts still follow the rest. */
  notifications: boolean;
  notifyImportant: boolish;
  dnd: boolish;
  notifyReplies: boolish;
  notifyPrintLab: boolish;
  notifyAutomations: boolish;
  notifyUpdates: boolish;
  notifyProactive: boolish;
  /** Allow critical print alerts during DND / Quiet Hours / gaming. */
  printCriticalAlerts: boolish;
}

type boolish = boolean | undefined;

/** Live hush state from Quiet Hours / DND / gaming. */
export interface NotifyHush {
  dnd: boolean;
  quiet: boolean;
  gaming: boolean;
}

export type NotifyChannel = "replies" | "printLab" | "automations" | "updates" | "proactive" | "other";

const flag = (value: boolish, whenMissing: boolean): boolean =>
  value === undefined ? whenMissing : value;

/** Map a Bell notice to a Settings category. Remaining system kinds are `other`
 * and still honor master / DND / Quiet Hours without a dedicated toggle. */
export function notifyChannel(notice: Notice): NotifyChannel {
  switch (notice.category) {
    case "printLab":
      return "printLab";
    case "automations":
      return "automations";
    case "chat":
    case "workboard":
      return "replies";
    case "system":
    case undefined: {
      if (notice.dedupKey?.startsWith("channel-pair:")) {
        return "replies";
      }
      if (notice.dedupKey?.startsWith("update:") || notice.from === "Settings › About") {
        return "updates";
      }
      if (
        notice.from === "Pulse" ||
        notice.from?.startsWith("Pulse") ||
        notice.from?.includes("Game")
      ) {
        return "proactive";
      }
      return "other";
    }
    default:
      return "other";
  }
}

function categoryEnabled(channel: NotifyChannel, prefs: NotifyPrefs): boolean {
  switch (channel) {
    case "replies":
      return flag(prefs.notifyReplies, true);
    case "printLab":
      return flag(prefs.notifyPrintLab, true);
    case "automations":
      return flag(prefs.notifyAutomations, true);
    case "updates":
      return flag(prefs.notifyUpdates, true);
    case "proactive":
      return flag(prefs.notifyProactive, true);
    case "other":
      return true;
    default: {
      const _exhaustive: never = channel;
      return _exhaustive;
    }
  }
}

function isCriticalPrint(notice: Notice): boolean {
  return notice.category === "printLab" && notice.priority === "critical";
}

/** Whether this notice may raise an in-app toast right now. toastOnly echoes
 * of the user's own click always interrupt. Suppressed events stay in the Bell
 * and are not replayed when DND or Quiet Hours end. */
export function toastAllowed(notice: Notice, prefs: NotifyPrefs, hush: NotifyHush): boolean {
  if (notice.toastOnly || notice.delivery === "toastOnly") return true;
  if (notice.delivery === "bell") return false;

  const channel = notifyChannel(notice);
  if (!categoryEnabled(channel, prefs)) return false;

  const criticalPrint = isCriticalPrint(notice) && flag(prefs.printCriticalAlerts, true);
  if (criticalPrint) return true;

  if (hush.dnd || hush.quiet || hush.gaming) return false;
  if (flag(prefs.notifyImportant, false) && notice.priority !== "critical" && notice.priority !== "high") {
    return false;
  }
  return true;
}

export const NO_HUSH: NotifyHush = { dnd: false, quiet: false, gaming: false };
