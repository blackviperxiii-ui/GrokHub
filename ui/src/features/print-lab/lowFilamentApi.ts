import { call } from "../../transport";

export interface LowFilamentPrefs {
  enabled: boolean;
  answered: boolean;
}

export type LowFilamentAsk = "now" | "never";

export function lowFilamentPrefs(): Promise<LowFilamentPrefs> {
  return call<LowFilamentPrefs>("print_lab_low_filament_prefs");
}

export function setLowFilamentPrefs(enabled: boolean): Promise<LowFilamentPrefs> {
  return call<LowFilamentPrefs>("print_lab_low_filament_set_prefs", { enabled });
}

export function askLowFilament(): Promise<LowFilamentAsk> {
  return call<LowFilamentAsk>("print_lab_low_filament_ask");
}
