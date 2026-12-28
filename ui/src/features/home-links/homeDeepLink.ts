import { SECTION_LABELS, type Section } from "../../sections";
import { VIEW_ORDER, type View } from "../views/viewRegistry";

/** A destination on Home. `entityId` names the item; `anchorId` names a
 * subpage or an element within the destination. */
export interface HomeDeepLink {
  tab: View;
  entityId?: string;
  anchorId?: string;
  action?: "open" | "focus" | "newChat";
}

/** The pages a Home tile may open. App still checks each page's capabilities. */
export const HOME_VIEWS: readonly View[] = VIEW_ORDER;

export function isHomeView(value: unknown): value is View {
  return typeof value === "string" && (HOME_VIEWS as readonly string[]).includes(value);
}

export function isSettingsSection(value: unknown): value is Section {
  return typeof value === "string" && Object.prototype.hasOwnProperty.call(SECTION_LABELS, value);
}

export interface HomeDeepLinkHandlers {
  openView: (view: View) => boolean;
  openSaved: (id: string) => void;
  newChat: () => void;
  focusPulse: (id: string) => void;
  openPrintLab: (tab: "viewport" | "printers", modelPath?: string) => void;
  openWorkboard: (id: string) => void;
  openSettings: (section: Section, targetText?: string) => void;
  focusAnchor: (tab: View, id: string) => void;
}

/** Route a Home link to the page and, when given, the exact item. */
export function routeHomeDeepLink(link: HomeDeepLink, to: HomeDeepLinkHandlers): boolean {
  if (!isHomeView(link.tab)) return false;
  if (link.action !== undefined && !["open", "focus", "newChat"].includes(link.action)) return false;
  const entity = link.entityId || undefined;
  const anchor = link.anchorId || undefined;

  if (link.tab === "print-lab") {
    const subpage = anchor ?? (entity === "printers" || entity === "viewport" ? entity : undefined);
    if (subpage !== undefined && subpage !== "printers" && subpage !== "viewport") return false;
    const model = entity && entity !== subpage ? entity : undefined;
    if (subpage === "printers") {
      if (!to.openView("print-lab")) return false;
      to.openPrintLab("printers");
      return true;
    }
    if (subpage === "viewport" || model) {
      if (!to.openView("print-lab")) return false;
      to.openPrintLab("viewport", model);
      return true;
    }
    return to.openView("print-lab");
  }

  if (link.tab === "chat") {
    if (link.action === "newChat") {
      to.newChat();
      return true;
    }
    if (entity) {
      to.openSaved(entity);
      return true;
    }
  }

  if (link.tab === "settings") {
    const section = entity ?? anchor;
    if (section !== undefined) {
      if (!isSettingsSection(section)) return false;
      to.openSettings(section, entity ? anchor : undefined);
      return true;
    }
  }

  if (!to.openView(link.tab)) return false;
  const target = entity ?? anchor;
  if (!target) return true;
  switch (link.tab) {
    case "pulse":
      to.focusPulse(target);
      break;
    case "workboard":
      to.openWorkboard(target);
      break;
    case "chat":
    case "settings":
      break;
    case "home":
    case "objectives":
    case "history":
    case "journal":
    case "automations":
    case "agents":
    case "team":
    case "memory":
    case "skills":
    case "connectors":
    case "marketplace":
    case "library":
    case "mods":
    case "devices":
    case "fleet":
    case "updates":
      to.focusAnchor(link.tab, target);
      break;
    default: {
      const unreachable: never = link.tab;
      return unreachable;
    }
  }
  return true;
}

/** Focus an element once its lazily loaded page has drawn it. */
export function focusHomeAnchor(tab: View, id: string): () => void {
  let observer: MutationObserver | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const stop = () => {
    observer?.disconnect();
    if (timer !== undefined) clearTimeout(timer);
  };
  const find = () => {
    const root = document.getElementById("main");
    if (!root) return false;
    for (const el of Array.from(root.querySelectorAll<HTMLElement>("[data-home-anchor]"))) {
      if (el.dataset.homeTab !== tab || el.dataset.homeAnchor !== id) continue;
      if (el.closest("[hidden]")) continue;
      if (!el.hasAttribute("tabindex")) el.setAttribute("tabindex", "-1");
      el.focus({ preventScroll: true });
      if (typeof el.scrollIntoView === "function") el.scrollIntoView({ block: "nearest" });
      stop();
      return true;
    }
    return false;
  };
  if (!find()) {
    observer = new MutationObserver(() => {
      find();
    });
    observer.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["hidden", "style"] });
    timer = setTimeout(stop, 5000);
  }
  return stop;
}
