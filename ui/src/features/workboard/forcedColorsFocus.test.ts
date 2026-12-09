import { describe, expect, it } from "vitest";
import automationsCss from "../automations/Automations.css?raw";
import fleetCss from "../fleet/Fleet.css?raw";
import teamCss from "../team/Team.css?raw";
import workboardCss from "./Workboard.css?raw";

const SHEETS = [
  ["Workboard.css", workboardCss],
  ["Fleet.css", fleetCss],
  ["Team.css", teamCss],
  ["Automations.css", automationsCss],
] as const;

describe("page-shell forced-colors focus", () => {
  it.each(SHEETS)("%s uses a transparent outline plus ring", (_name, raw) => {
    const css = raw.replace(/\r\n/g, "\n");
    expect(css).toContain("outline: 2px solid transparent;");
    expect(css).toContain("box-shadow: var(--ring);");
  });
});
