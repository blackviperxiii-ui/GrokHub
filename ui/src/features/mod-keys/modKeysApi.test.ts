import { expect, it, vi } from "vitest";
import { isKeyedSource, modsForgetKey, modsKeys, modsSaveKey } from "./modKeysApi";

const transport = vi.hoisted(() => ({ call: vi.fn(() => Promise.resolve(null)) }));
vi.mock("../../transport", () => transport);

it("sends each key change to its shell command", async () => {
  await modsKeys();
  await modsSaveKey("workshop", "sk-abcdefghijklmnopqrstuv");
  await modsForgetKey("nexus");
  expect(transport.call.mock.calls).toEqual([
    ["mods_keys"],
    ["mods_save_key", { source: "workshop", key: "sk-abcdefghijklmnopqrstuv" }],
    ["mods_forget_key", { source: "nexus" }],
  ]);
});

it("knows which sources take a key", () => {
  expect(["workshop", "nexus", "modrinth", "curseforge", undefined].filter(isKeyedSource)).toEqual(["workshop", "nexus"]);
});
