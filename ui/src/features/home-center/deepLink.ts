import type { ActivityItem } from "../../activity";
import { isHomeView, type HomeDeepLink } from "../home-links/homeDeepLink";
import type { View } from "../views/viewRegistry";
import type {
  AttentionItem,
  LiveBgJob,
  LivePrinter,
  QuickActionMeta,
  WhatsNewItem,
} from "./api";

/** Normalize legacy target view names (e.g. cached snapshots with `print_lab`)
 * into Home 1's canonical `View` union. */
export function normalizeHomeView(raw: string): View | null {
  const mapped = raw === "print_lab" ? "print-lab" : raw;
  return isHomeView(mapped) ? mapped : null;
}

export function attentionDeepLink(item: AttentionItem): HomeDeepLink | null {
  switch (item.source) {
    case "printer_alert":
      return { tab: "print-lab", anchorId: "printers", action: "open" };
    case "decision_inbox":
    case "helper_question":
    case "agent_inbox":
      return {
        tab: "chat",
        ...(item.targetId ? { entityId: item.targetId } : {}),
        action: "open",
      };
    case "workboard": {
      const view = normalizeHomeView(item.targetView);
      if (view === "chat" && item.targetId) {
        return { tab: "chat", entityId: item.targetId, action: "open" };
      }
      return {
        tab: "workboard",
        ...(item.targetId ? { entityId: item.targetId } : {}),
        action: "focus",
      };
    }
    case "open_loop": {
      const view = normalizeHomeView(item.targetView) ?? "chat";
      return { tab: view, action: "open" };
    }
    default: {
      const tab = normalizeHomeView(item.targetView);
      if (!tab) return null;
      return {
        tab,
        ...(item.targetId ? { entityId: item.targetId } : {}),
        action: "open",
      };
    }
  }
}

export function livePrinterDeepLink(_printer: LivePrinter): HomeDeepLink {
  return { tab: "print-lab", anchorId: "printers", action: "open" };
}

export function liveBgJobDeepLink(job: LiveBgJob): HomeDeepLink {
  const rawId = job.id.replace(/^(bg|resumed):/, "");
  return {
    tab: "workboard",
    ...(rawId ? { entityId: rawId } : {}),
    action: "focus",
  };
}

export function activityDeepLink(item: ActivityItem): HomeDeepLink {
  if (item.kind === "chat") {
    const rawChat = item.key.replace(/^chat:/, "");
    const chatId = rawChat.split("~side-")[0];
    return {
      tab: "chat",
      ...(chatId ? { entityId: chatId } : {}),
      action: "open",
    };
  }
  if (item.kind === "routine") {
    return { tab: "automations", action: "open" };
  }
  return { tab: "chat", action: "open" };
}

export function whatsNewDeepLink(item: WhatsNewItem): HomeDeepLink | null {
  switch (item.source) {
    case "model_drop":
      return {
        tab: "print-lab",
        anchorId: "viewport",
        ...(item.targetId ? { entityId: item.targetId } : {}),
        action: "open",
      };
    case "pulse":
    case "idea":
      return {
        tab: "pulse",
        ...(item.targetId ? { entityId: item.targetId } : {}),
        action: "focus",
      };
    case "updates_tile":
    case "app_update":
      return { tab: "updates", action: "open" };
    default: {
      const tab = normalizeHomeView(item.targetView);
      if (!tab) return null;
      return {
        tab,
        ...(item.targetId ? { entityId: item.targetId } : {}),
        action: "open",
      };
    }
  }
}

export function quickActionDeepLink(action: QuickActionMeta): HomeDeepLink | null {
  if (action.id === "new_chat") {
    return { tab: "chat", action: "newChat" };
  }
  if (action.id === "open_print_lab") {
    return { tab: "print-lab", anchorId: "printers", action: "open" };
  }
  const tab = normalizeHomeView(action.targetView);
  if (!tab) return null;
  return {
    tab,
    ...(action.targetId ? { entityId: action.targetId } : {}),
    action: "open",
  };
}
