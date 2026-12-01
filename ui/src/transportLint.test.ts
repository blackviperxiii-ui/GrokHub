import { ESLint } from "eslint";
import { describe, expect, it } from "vitest";

async function lintSnippet(code: string, filePath: string) {
  const eslint = new ESLint({
    overrideConfigFile: "eslint.config.mjs",
  });
  const [result] = await eslint.lintText(code, { filePath });
  return result.messages;
}

describe("frontend transport ESLint boundary", () => {
  it("rejects direct @tauri-apps/api/core and @tauri-apps/api/event imports", async () => {
    const coreMsgs = await lintSnippet(
      'import { invoke } from "@tauri-apps/api/core";\nvoid invoke("ping");\n',
      "src/ExamplePage.tsx",
    );
    expect(coreMsgs.some((m) => m.ruleId === "no-restricted-imports")).toBe(true);

    const eventMsgs = await lintSnippet(
      'import { listen } from "@tauri-apps/api/event";\nvoid listen("evt", () => {});\n',
      "src/ExamplePage.tsx",
    );
    expect(eventMsgs.some((m) => m.ruleId === "no-restricted-imports")).toBe(true);
  });

  it("allows ./transport in feature modules and @tauri-apps/api/* inside transport.ts", async () => {
    const featureMsgs = await lintSnippet(
      'import { call } from "./transport";\nvoid call("ping");\n',
      "src/ExamplePage.tsx",
    );
    expect(featureMsgs.filter((m) => m.ruleId === "no-restricted-imports")).toEqual([]);

    const transportMsgs = await lintSnippet(
      'import { invoke } from "@tauri-apps/api/core";\nvoid invoke("ping");\n',
      "src/transport.ts",
    );
    expect(transportMsgs.filter((m) => m.ruleId === "no-restricted-imports")).toEqual([]);
  });
});
