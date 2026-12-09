import { ESLint } from "eslint";
import { describe, expect, it } from "vitest";

async function lintSnippet(code: string, filePath: string) {
  const eslint = new ESLint({
    overrideConfigFile: "eslint.config.mjs",
  });
  const [result] = await eslint.lintText(code, { filePath });
  return result.messages;
}

describe("lucide-react import guard", () => {
  it("rejects star and default imports from lucide-react", async () => {
    const star = await lintSnippet(
      'import * as Icons from "lucide-react";\nvoid Icons.Copy;\n',
      "src/ExamplePage.tsx",
    );
    expect(star.some((m) => m.ruleId === "no-restricted-imports")).toBe(true);

    const def = await lintSnippet(
      'import Lucide from "lucide-react";\nvoid Lucide;\n',
      "src/ExamplePage.tsx",
    );
    expect(def.some((m) => m.ruleId === "no-restricted-imports")).toBe(true);

    const deep = await lintSnippet(
      'import Copy from "lucide-react/dist/esm/icons/copy";\nvoid Copy;\n',
      "src/ExamplePage.tsx",
    );
    expect(deep.some((m) => m.ruleId === "no-restricted-imports")).toBe(true);
  });

  it("allows named imports from lucide-react", async () => {
    const msgs = await lintSnippet(
      'import { Copy, Mic } from "lucide-react";\nvoid Copy;\nvoid Mic;\n',
      "src/ExamplePage.tsx",
    );
    expect(msgs.filter((m) => m.ruleId === "no-restricted-imports")).toEqual([]);
  });
});
