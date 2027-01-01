// A clicked desktop notification: the desktop brings the window up and says
// where the notification leads (`NAVIGATE_EVENT` and `DeepLink` in
// src-tauri/src/os_extras.rs), and App opens that chat, printer or page.
import { subscribe, type UnlistenFn } from "../../transport";

export const NOTICE_NAVIGATE_EVENT = "notice://navigate";

/** Where a notification leads. `kind` matches the bell's buttons. */
export type NavigateTarget =
  | { kind: "chat"; id: string }
  | { kind: "printLab"; printer: string }
  | { kind: "automations" }
  | { kind: "workboard" }
  | { kind: "pulse" }
  | { kind: "channels" };

/** Reads the desktop's payload; anything else is no target. */
export function parseNavigateTarget(payload: unknown): NavigateTarget | null {
  if (typeof payload !== "object" || payload === null) return null;
  const { kind, id, printer } = payload as Record<string, unknown>;
  switch (kind) {
    case "chat":
      return typeof id === "string" && id ? { kind, id } : null;
    case "printLab":
      return { kind, printer: typeof printer === "string" ? printer : "" };
    case "automations":
    case "workboard":
    case "pulse":
    case "channels":
      return { kind };
    default:
      return null;
  }
}

export function onNoticeNavigate(handler: (target: NavigateTarget) => void): Promise<UnlistenFn> {
  return subscribe<unknown>(NOTICE_NAVIGATE_EVENT, (payload) => {
    const target = parseNavigateTarget(payload);
    if (target) handler(target);
  });
}
