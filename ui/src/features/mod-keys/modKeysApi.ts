// Source keys on the Mods page (src-tauri/src/mod_keys/). The shell only
// says whether a key is saved; the key itself never comes back.
import { call } from "../../transport";

export type KeyedSource = "workshop" | "nexus";

export type ModKeys = Record<KeyedSource, boolean> & {
  /** Game id → its Workshop on the web. */
  workshopPages: Record<string, string>;
};

export function isKeyedSource(id: string | undefined): id is KeyedSource {
  return id === "workshop" || id === "nexus";
}

export function modsKeys(): Promise<ModKeys> {
  return call<ModKeys>("mods_keys");
}

export function modsSaveKey(source: KeyedSource, key: string): Promise<ModKeys> {
  return call<ModKeys>("mods_save_key", { source, key });
}

export function modsForgetKey(source: KeyedSource): Promise<ModKeys> {
  return call<ModKeys>("mods_forget_key", { source });
}
