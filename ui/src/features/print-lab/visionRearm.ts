import { getCapabilities } from "../../api";
import { currentWindow, inShell } from "../../transport";
import { printLabFleet } from "./api";
import {
  listSavedVisionSettings,
  reportVisionStopped,
  SAVED_PRINTER_CHANGED,
  saveVisionSettings,
  startVisionMonitor,
  type VisionConfig,
  type VisionSettings,
} from "./visionMonitor";

export const VISION_REARM_MAX_TRIES = 4;

function configFromSettings(settings: VisionSettings): VisionConfig {
  return {
    enabled: true,
    obicoPort: settings.obicoPort,
    dockerBridge: settings.dockerBridge,
    vlm: settings.model ? { model: settings.model, port: settings.modelPort } : null,
  };
}

async function canRearmHere(): Promise<"yes" | "no" | "retry"> {
  if (!inShell()) return "no";
  try {
    const win = await currentWindow();
    if (win.label !== "main") return "no";
  } catch {
    // Fall through to capabilities check when window metadata is unavailable.
  }
  let caps;
  try {
    caps = await getCapabilities();
  } catch {
    return "retry";
  }
  if (!caps.printLab || caps.remote) return "no";
  return "yes";
}

/** Re-arms saved vision failure guards in the background after desktop startup. */
export function resumeSavedVisionGuards(): () => void {
  if (!inShell()) return () => {};
  if (listSavedVisionSettings().every((entry) => !entry.settings.enabled)) return () => {};

  let stopped = false;
  let tries = 0;
  let inFlight = false;
  let listeningFocus = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const removeFocus = () => {
    if (listeningFocus && typeof window !== "undefined") {
      window.removeEventListener("focus", onFocus);
      listeningFocus = false;
    }
  };

  const addFocus = () => {
    if (!listeningFocus && !stopped && typeof window !== "undefined") {
      window.addEventListener("focus", onFocus);
      listeningFocus = true;
    }
  };

  const onFocus = () => {
    removeFocus();
    void run();
  };

  async function run() {
    if (stopped || inFlight || tries >= VISION_REARM_MAX_TRIES) return;
    inFlight = true;
    tries += 1;
    try {
      const pending = listSavedVisionSettings().filter((entry) => entry.settings.enabled);
      if (pending.length === 0) return;

      const eligibility = await canRearmHere();
      if (stopped || eligibility === "no") return;
      if (eligibility === "retry") {
        if (tries < VISION_REARM_MAX_TRIES) addFocus();
        return;
      }

      let fleet;
      try {
        fleet = await printLabFleet();
      } catch {
        if (!stopped && tries < VISION_REARM_MAX_TRIES) addFocus();
        return;
      }
      if (stopped) return;

      const enabled = listSavedVisionSettings().filter((entry) => entry.settings.enabled);
      const byName = new Map(fleet.printers.map((card) => [card.name, card]));
      for (const { printer, settings } of enabled) {
        const card = byName.get(printer);
        if (!card || !settings.link || card.link !== settings.link) {
          saveVisionSettings(printer, { enabled: false });
          reportVisionStopped(printer, card?.link ?? "", SAVED_PRINTER_CHANGED);
          continue;
        }
        void startVisionMonitor(printer, card.link, configFromSettings(settings)).catch(() => undefined);
      }
    } catch {
      if (!stopped && tries < VISION_REARM_MAX_TRIES) addFocus();
    } finally {
      inFlight = false;
    }
  }

  timer = setTimeout(() => {
    timer = undefined;
    void run();
  }, 0);

  return () => {
    stopped = true;
    if (timer !== undefined) clearTimeout(timer);
    removeFocus();
  };
}
